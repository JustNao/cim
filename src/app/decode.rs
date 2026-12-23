//! Background decode pool plumbing and texture preparation.
//!
//! The UI submits per-pane decode jobs and drains finished frames each update;
//! sequence length is discovered lazily (one page of lookahead while browsing,
//! or driven to the end by "Load all").

use super::workers::Flown;
use super::*;

impl CimApp {
    pub(super) fn pump_decoder(&mut self) {
        let clock = self.clock;
        let debug = crate::debug::enabled();
        for d in self.work.decoder.drain() {
            self.work.inflight.remove(&(d.id, d.frame));
            // Decoded for media the pane has since replaced (a reload, a
            // re-level, a Scale change): whatever it says — a frame, a page's
            // existence, an error — is about other data. Not in `inflight` any
            // more, so the frame is simply re-requested if still wanted.
            if self
                .panes
                .iter()
                .find(|p| p.id == d.id)
                .is_some_and(|p| p.render_gen != d.gen)
            {
                continue;
            }
            match d.result {
                Ok(Decoded::Frame(frame)) => {
                    // Only a real decode (not a metadata-only probe) counts.
                    // The TIFF path splits file I/O from CPU decompress (`d.io`);
                    // a standalone-file job can't and reports it all as decode.
                    if debug {
                        self.metrics.decode.record(d.elapsed.saturating_sub(d.io));
                        if !d.io.is_zero() {
                            self.metrics.read.record(d.io);
                        }
                    }
                    // Always-on latency EMA (α = 1/8) driving adaptive prefetch depth.
                    let s = d.elapsed.as_secs_f32();
                    self.decode_ema_secs = if self.decode_ema_secs <= 0.0 {
                        s
                    } else {
                        self.decode_ema_secs + (s - self.decode_ema_secs) / 8.0
                    };
                    if let Some(p) = self.panes.iter_mut().find(|p| p.id == d.id) {
                        // Decoded for a Scale target the pane has since left
                        // (toggled, or its Control changed): drop it — it is no
                        // longer in `inflight`, so it is simply re-requested.
                        if d.scale != p.media.scale_to() {
                            continue;
                        }
                        p.media.insert(d.frame, frame.clone());
                        p.media.touch(d.frame, clock); // freshly decoded → most recent
                        p.error = None; // a good frame clears any stale error
                    }
                    // Its replicas take it too, within the length they know.
                    if let Some(s) = self.panes.iter().position(|p| p.id == d.id) {
                        for r in self.replicas_of(s) {
                            let m = &mut self.panes[r].media;
                            if d.frame <= m.frame_count() {
                                m.insert(d.frame, frame.clone());
                                m.touch(d.frame, clock);
                            }
                        }
                    }
                }
                Ok(Decoded::Exists) => {
                    // Metadata-only probe confirmed a page without decoding it:
                    // grow the known length by one empty slot (the seek fast-path).
                    if let Some(p) = self.panes.iter_mut().find(|p| p.id == d.id) {
                        p.media.note_frontier_at(d.frame, d.at);
                    }
                }
                Ok(Decoded::End) => {
                    // No page here: a TIFF has ended; a concatenation rolls over
                    // to the next file. `frontier_ended` ignores a miss away from
                    // the true frontier: probes run ahead (`probe_ahead`), so a
                    // miss past the end can land while earlier pages are still
                    // in flight.
                    if let Some(p) = self.panes.iter_mut().find(|p| p.id == d.id) {
                        p.media.frontier_ended_at(d.frame, d.at);
                    }
                }
                Err(e) => {
                    if let Some(p) = self.panes.iter_mut().find(|p| p.id == d.id) {
                        p.error = Some(t!("error.frame", n = d.frame + 1, err = e).into_owned());
                        // A page that can't be read **at the frontier** ends
                        // discovery there, as a missing page does: a TIFF ends,
                        // a concatenation rolls on to its next file (a non-TIFF
                        // or broken file contributes no frames). Otherwise the
                        // frontier never moves and every discovery loop — Load
                        // offsets, lookahead, a windowless export waiting on the
                        // length — re-probes the same file forever. Away from
                        // the frontier this is a no-op, like a miss.
                        p.media.frontier_ended_at(d.frame, d.at);
                    }
                }
            }
        }
    }

    /// The index of the pane replica `p` shows (§19.5), while it is open.
    pub(super) fn mirror_index(&self, p: &Pane) -> Option<usize> {
        let of = p.mirror_of?;
        self.panes.iter().position(|q| q.id == of)
    }

    /// The pane whose decodes replica `i` takes its frames from, when it does
    /// (`Pane::mirror_of`, its media pane open, at the same Scale); `None` for
    /// a pane decoding for itself.
    pub(super) fn decode_owner(&self, i: usize) -> Option<usize> {
        let s = self.mirror_index(&self.panes[i])?;
        (self.panes[s].media.scale_to() == self.panes[i].media.scale_to()).then_some(s)
    }

    /// The replicas sharing pane `s`'s decodes.
    fn replicas_of(&self, s: usize) -> Vec<usize> {
        (0..self.panes.len())
            .filter(|&i| i != s && self.decode_owner(i) == Some(s))
            .collect()
    }

    /// Bytes replica `i` holds that are its media pane's very frames (shared,
    /// so counted once, there).
    fn shared_bytes(&self, i: usize) -> usize {
        let Some(s) = self.decode_owner(i) else {
            return 0;
        };
        let (m, o) = (&self.panes[i].media, &self.panes[s].media);
        (0..m.frame_count())
            .filter_map(|f| Some((m.resident(f)?, o.resident(f)?)))
            .filter(|(a, b)| std::sync::Arc::ptr_eq(a, b))
            .map(|(a, _)| a.byte_len())
            .sum()
    }

    pub(super) fn request(&mut self, idx: usize, frame: usize) {
        // A replica takes the frame from its media pane: at once when that
        // pane holds it, else from its decode (`pump_decoder` hands it over) —
        // decoding for itself only what that pane can't decode yet (a frame
        // past its known length, the replica being ahead of it).
        if let Some(s) = self.decode_owner(idx) {
            if let Some(f) = self.panes[s].media.resident(frame) {
                if frame <= self.panes[idx].media.frame_count() {
                    let clock = self.clock;
                    let m = &mut self.panes[idx].media;
                    m.insert(frame, f);
                    m.touch(frame, clock);
                    return;
                }
            } else if self.panes[s].media.decode_job(frame).is_some() {
                self.request(s, frame);
                return;
            }
        }
        let id = self.panes[idx].id;
        if self.work.inflight.contains(&(id, frame)) {
            return;
        }
        if let Some(req) = self.panes[idx].media.decode_job(frame) {
            let scale = self.panes[idx].media.scale_to();
            let bounds = self.bounds_hint(idx);
            let gen = self.panes[idx].render_gen;
            self.work
                .decoder
                .request(id, frame, req, scale, gen, bounds);
            self.work.inflight.insert((id, frame));
        }
    }

    /// The whole-frame bounds pane `idx` will render with, for the decode
    /// worker to compute ahead — `None` when they come from elsewhere (a region,
    /// or the Control's shared clip).
    fn bounds_hint(&self, idx: usize) -> Option<crate::tone::Stretch> {
        let v = self.visual(idx);
        if self.tone_region(idx).is_some()
            || (!v.contrast.full_range() && (v.tone.share_clip || v.tone.global))
        {
            return None;
        }
        Some(crate::tone::stretch(v.contrast, &v.tone))
    }

    /// Like `request`, but a **metadata-only** frontier probe: confirms the page
    /// exists without decoding its pixels. Used by `drive_seek` to fast-forward
    /// length discovery during a seek so the intervening pages aren't
    /// decompressed — only the landed target frame is. Shares the `inflight`
    /// dedupe set with `request`; the two never contend for the same (id, frame)
    /// because a probe only targets the undiscovered frontier.
    pub(super) fn probe(&mut self, idx: usize, frame: usize) {
        let id = self.panes[idx].id;
        if self.work.inflight.contains(&(id, frame)) {
            return;
        }
        if let Some(req) = self.panes[idx].media.probe_job(frame) {
            let scale = self.panes[idx].media.scale_to();
            let gen = self.panes[idx].render_gen;
            self.work.decoder.request(id, frame, req, scale, gen, None);
            self.work.inflight.insert((id, frame));
        }
    }

    /// Discover pane `i`'s pages up to frame `to` by a **header walk** on the
    /// probe thread (`BackgroundDecoder::walk`): one message, answered page by
    /// page in order, instead of a run of probes per update. A pane that can't
    /// be walked (its end known, an error) asks for nothing.
    pub(super) fn walk_ahead(&mut self, i: usize, to: usize) {
        let p = &self.panes[i];
        if p.error.is_some() {
            return;
        }
        if let Some(start) = p.media.walk_start() {
            let scale = p.media.scale_to();
            self.work.decoder.walk(p.id, p.render_gen, scale, start, to);
        }
    }

    /// How far ahead of the playhead a playing pane's frontier is walked: about
    /// a second of playback, and never less than the decode prefetch's reach.
    pub(super) fn walk_lookahead(&self) -> usize {
        let ff = self.playback.stride();
        let second = (self.playback.fps.max(1.0) * ff as f32).ceil() as usize;
        second.max(ff * (PREFETCH_CAP + 1))
    }

    /// "Load all": decode every frame of every sequence and drive its frontier to
    /// the end. If the frame cache fills mid-load, `enforce_cache_budget` downgrades
    /// it to offsets-only (headers) so length discovery still finishes.
    pub(super) fn load_all(&mut self) {
        for p in &mut self.panes {
            p.eager = Eager::Full;
        }
        self.load_cache_exhausted = false;
        self.export_load_pending = false; // only the export button sets this
        self.status.set_load(t!("status.load_all_queued"));
        self.decoding_all = true;
    }

    /// "Load offsets": drive every sequence's frontier to its true end with
    /// **metadata-only** probes (discover the length via headers alone, decoding
    /// no pixels), so the timeline is complete without filling the frame cache. A
    /// pane already doing a full "Load all" keeps it (a superset).
    pub(super) fn load_offsets(&mut self) {
        for p in &mut self.panes {
            if p.eager != Eager::Full {
                p.eager = Eager::Offsets;
            }
        }
        self.status.set_load(t!("status.discovering_length"));
        self.decoding_all = true;
    }

    /// Queue a background fast-offset scan for pane `i` when its length is still
    /// being discovered and its layout might be fast-scannable (a lone TIFF or a
    /// concatenation). Runs off the UI thread (`crate::offsets`); the result is
    /// applied by `pump_offset_scans`. Media that isn't fast-scannable Errs there
    /// and is left to lazy discovery — no classic probe storm is started, and no
    /// file I/O touches the UI thread (only a cheap variant match here).
    pub(super) fn request_offset_scan(&mut self, i: usize) {
        let Some(p) = self.panes.get_mut(i) else {
            return;
        };
        if p.media.at_end() {
            return; // length already fully known (a still / numbered run / done)
        }
        let Some(paths) = media::offset_paths(&p.media) else {
            return; // not a lazily-discovered TIFF sequence
        };
        let id = p.id;
        self.work.scanner.request(id, paths);
    }

    /// Drain finished background offset scans and apply their page counts to the
    /// still-matching pane. A scan whose generation no longer matches (the pane
    /// was reloaded, or closed) is discarded; an `Err` (layout not fast-scannable)
    /// is ignored, leaving the sequence to discover its length lazily.
    pub(super) fn pump_offset_scans(&mut self) {
        for (id, result) in self.work.scanner.drain() {
            let Some(i) = self.panes.iter().position(|p| p.id == id) else {
                continue; // pane closed
            };
            if let Ok(counts) = result {
                // Skip if lazy discovery already reached the end meanwhile; else
                // apply (a ConcatSeq re-verifies against the discovered prefix).
                if !self.panes[i].media.at_end() {
                    let _ = media::apply_offset_counts(&mut self.panes[i].media, &counts);
                }
            }
        }
    }

    /// Cancel any in-progress bulk load ("Load all" / "Load offsets").
    pub(super) fn stop_load(&mut self) {
        for p in &mut self.panes {
            p.eager = Eager::Off;
        }
        self.decoding_all = false;
        self.export_load_pending = false;
        // Flipping `eager` only stops *queuing* new frames; a "Load all" over an
        // already-length-known (e.g. offsets-loaded) sequence has already queued
        // its whole backlog, and the worker pool would keep grinding through it.
        // Cancel that backlog and drop the now-orphaned inflight markers so the
        // frames the user actually views re-request cleanly.
        self.work.decoder.cancel_pending();
        self.work.inflight.clear();
        self.status.set(t!("status.load_stopped"));
    }

    /// Drive the active bulk loads each update. A **Full** pane requests every
    /// missing known frame plus one frontier decode, clearing itself once fully
    /// resident and ended. An **Offsets** pane only probes the frontier (headers,
    /// no pixel decode), clearing itself once the end is found.
    pub(super) fn drive_eager(&mut self) {
        for i in 0..self.panes.len() {
            // A generated sequence has nothing to decode; its frames fill in as
            // its inputs load (`drive_binary_compute`).
            if self.panes[i].media.is_computed() {
                self.panes[i].eager = Eager::Off;
                continue;
            }
            match self.panes[i].eager {
                Eager::Off => continue,
                Eager::Full => {
                    let known = self.panes[i].media.frame_count();
                    let ff = self.playback.stride();
                    let mut pending = false;
                    // Decode 1 of every `ff` frames (all of them when ff == 1). The
                    // frames in between are never decoded — they're discovered as
                    // headers only while the frontier advances below.
                    for f in (0..known).step_by(ff) {
                        if self.panes[i].media.resident(f).is_none() {
                            self.request(i, f);
                            pending = true;
                        }
                    }
                    if !self.panes[i].media.at_end() {
                        // Extend the known length by **walking** the headers on
                        // the probe thread, never by decoding a page. Two reasons:
                        // a decode landing at `idx > len` is dropped by `insert`
                        // (which only grows the length contiguously), so
                        // speculating with decodes would throw away whole frame
                        // reads; and a walk runs ahead on its own, so the loop
                        // above can queue many frames each update, which is the
                        // difference between the pool running dry between frames
                        // and running back to back.
                        self.walk_ahead(i, usize::MAX);
                        pending = true;
                    }
                    if !pending {
                        self.panes[i].eager = Eager::Off;
                    }
                }
                Eager::Offsets => {
                    if self.panes[i].media.at_end() {
                        self.panes[i].eager = Eager::Off;
                    } else {
                        // Headers only, no pixel decode — walked by the probe
                        // thread a chunk at a time, not a run per update.
                        self.walk_ahead(i, usize::MAX);
                    }
                }
            }
        }
    }

    /// Walk lazy length-discovery forward until a pending `--frame`/replay seek
    /// becomes reachable, then land the shared timeline on it. Frames are only
    /// discovered contiguously (one page past the frontier at a time), so a
    /// requested frame beyond the known end can't be shown until every page up
    /// to it has been probed. Until then the timeline rides the frontier so the
    /// user sees load progress; once the length passes the target (or the real
    /// end is found first) it snaps to the requested frame.
    pub(super) fn drive_seek(&mut self) {
        let Some(target) = self.pending_seek else {
            return;
        };
        // Manual playback fights an automatic seek — let the user win.
        if self.playback.playing || self.panes.is_empty() {
            self.pending_seek = None;
            return;
        }
        let i = self.loop_control();
        let known = self.panes[i].media.frame_count();
        if known > target {
            self.shared_frame = target;
            self.pending_seek = None;
        } else if self.panes[i].media.at_end() {
            // Sequence ended before the target — clamp to its last frame.
            self.shared_frame = known - 1;
            self.pending_seek = None;
        } else {
            // Ride the frontier with a metadata-only probe: confirm the next
            // page exists (growing the known length) without decoding it, so a
            // far seek walks IFD headers instead of decompressing every frame it
            // passes. Only the target lands as a real decode, once discovery
            // reaches it (`known > target`, above). `ensure_lookahead` is
            // suppressed during a `pending_seek` so it can't fire a full decode
            // of the same frontier page and defeat this.
            self.shared_frame = known - 1;
            self.probe(i, known);
        }
    }

    /// Keep the next page discovered for panes the user is browsing, so stepping
    /// forward and the timeline length stay ahead of the cursor without ever
    /// decoding past what's actually being viewed. Only panes actually on screen
    /// (see `displayed_indices`) are probed — a loaded-but-hidden sequence would
    /// otherwise keep decoding its frontier and starve the shown pane, making the
    /// UI laggy even when a single media is displayed.
    pub(super) fn ensure_lookahead(&mut self) {
        // During a seek, frontier discovery is `drive_seek`'s job — via a
        // metadata-only probe. Skip lookahead so it can't issue a *full* decode
        // of the frontier page (the panes are frozen and nothing is browsing
        // anyway); it resumes the update after the seek lands.
        if self.panes.is_empty() || self.pending_seek.is_some() {
            return;
        }
        // The loop-driving pane drives the shared timeline/scrubber even when it
        // isn't on screen, so it must keep discovering its frontier too — as does
        // the transport-driven pane when an unsynced one owns the scrubber (§8).
        let mut targets = self.displayed_indices();
        for extra in [self.loop_control(), self.transport()] {
            if !targets.contains(&extra) {
                targets.push(extra);
            }
        }
        // How far past the shown frame the frontier must stay discovered. Browsing
        // needs one page. **While playing, keep a whole prefetch window ahead**:
        // `prefetch_playback` never queues past the known length, so a frontier
        // only a page or two out leaves it able to see exactly one frame — the
        // decode pool then empties between frames and playback runs at the update
        // loop's round-trip latency instead of the decode rate. With a
        // fast-forward stride the window is measured in strides, so the next
        // strided target (`frame + ff`) is always already known and
        // `advance_playback` can skim rather than landing on every frontier frame.
        let ff = self.playback.stride();
        let pass = self.timeline_pass();
        let margin = if self.playback.playing {
            ff * FRONTIER_PROBES + 1
        } else {
            2
        };
        for i in targets {
            if self.panes[i].eager != Eager::Off || self.panes[i].media.at_end() {
                continue; // a bulk load (drive_eager) already drives this pane's frontier
            }
            let known = self.panes[i].media.frame_count();
            let id = self.panes[i].id;
            if self.catching_up(i) {
                // Target far past the frontier (a sequence behind an advanced
                // timeline): walk the headers to it so the pages in between
                // aren't decoded — only the target lands (see `stage`).
                self.walk_ahead(i, self.wanted_frame(i) + margin);
            } else if self.playback.playing || ff > 1 {
                // **Playing** (or skimming with a stride): the frontier is
                // walked by headers about a second ahead, asked again once it
                // is down to half that. The pages crossed must not be decoded,
                // and the length has to stay far enough ahead for
                // `prefetch_playback` to have anything to queue; the frames
                // actually shown are decoded by prefetch / `stage`.
                let ahead = self.walk_lookahead().max(margin);
                let mut shown = self.frame_disp(i);
                // Under a DAI filter the next frame to play may be anywhere:
                // until enough of the known ones pass, the walk goes on from
                // the frontier, not from the frame shown.
                if self.playback.playing
                    && self.playback.loop_range.is_none_or(|(_, hi)| hi >= known)
                    && pass.as_ref().is_some_and(|p| {
                        p.within(shown + 1, known.saturating_sub(1)).len() < margin
                    })
                {
                    shown = known;
                }
                if shown + ahead / 2 > known {
                    self.walk_ahead(i, shown + ahead);
                }
            } else if self.work.decoder.walking(id, known) {
                // A walk is still answering: a decode of the frontier page
                // would only race it.
            } else if self.frame_disp(i) + margin > known {
                // At the frontier, browsing: keep decoding the single next page
                // — stepping frame by frame wants it resident, not merely known.
                // The shown frame first: a lookahead queued ahead of it would
                // delay it (`stage` only asks once the pane is fitted).
                let shown = self.frame_disp(i);
                if self.panes[i].media.resident(shown).is_none() {
                    self.request(i, shown);
                }
                self.request(i, known);
            }
        }
    }

    /// While playing, pre-decode the next few frames for each on-screen pane so
    /// playback overlaps decode with display instead of stalling on decode
    /// latency when it reaches a not-yet-resident frame (worst on the first pass
    /// through a sequence, and amplified when several sequences advance in
    /// lock-step). Follows the same loop-window logic as `advance_playback`;
    /// requests are deduped by `inflight`, and nothing is requested past the known
    /// length — lazy frontier discovery stays with `ensure_lookahead` — so
    /// re-running it every update is cheap.
    pub(super) fn prefetch_playback(&mut self) {
        if !self.playback.playing || self.panes.is_empty() {
            return;
        }
        // Decoding must stay ahead of rendering ahead: a frame `render_ahead`
        // would render but that isn't decoded yet is simply skipped.
        let depth = prefetch_depth(
            self.decode_ema_secs,
            self.playback.fps,
            self.resolve_decode_threads(),
            self.advancing_panes().len(),
        )
        .max(self.render_ahead_depth() + 1);

        // Each pane's ordered list of the next frames it will show, dispatched
        // round-robin *by distance* (every pane's +1, then every pane's +2, …).
        // The lock-step commit waits on the slowest pane, and the decode pool is
        // one shared queue — so requesting one pane's whole burst before the
        // next's would front-load the queue and starve the very pane that gates
        // the commit. Interleaving keeps each pane's nearest-needed frame near
        // the front.
        let skip = self.commit_stride();
        let plans = self.upcoming(self.advancing_panes(), depth, skip);
        for (i, f) in interleave_prefetch(&plans) {
            if self.panes[i].media.resident(f).is_none() {
                self.request(i, f);
            }
        }
    }

    /// The panes playback actually moves. When an unsynced pane owns the
    /// transport that is just that pane (nothing else advances with it, §8);
    /// otherwise the on-screen *synced* panes plus the loop-driving one (which
    /// drives the shared timeline even when it isn't displayed). A pane holding
    /// its parked frame has nothing upcoming.
    fn advancing_panes(&self) -> Vec<usize> {
        if self.transport_own() {
            return vec![self.transport()];
        }
        let ctrl = self.loop_control();
        let mut t: Vec<usize> = self
            .displayed_indices()
            .into_iter()
            .filter(|&i| self.panes[i].sync_temporal)
            .collect();
        if !t.contains(&ctrl) {
            t.push(ctrl);
        }
        t
    }

    /// The next `depth` frames each of `panes` will show while playing, nearest
    /// first, after the one already staged (`playback.prefetch`, else the
    /// playhead). Follows `advance_playback` exactly — the loop window, its
    /// hold at the slowest still-discovering pane's frontier, the fast-forward
    /// stride — so neither the decode prefetch nor `render_ahead` works on a
    /// frame playback won't land on; and nothing past the known length (lazy
    /// frontier discovery stays with `ensure_lookahead`).
    ///
    /// When the display can't keep up with `fps` and frames are skipped, the
    /// walk takes `skip` steps at a time: the stride the commits are actually
    /// taking (`commit_stride`) for the decode prefetch, so it decodes the
    /// frames shown; every step for `render_ahead` while renders are cheap
    /// (`ahead_stride`).
    fn upcoming(&self, panes: Vec<usize>, depth: usize, skip: usize) -> Vec<(usize, Vec<usize>)> {
        let (tl, at_end) = self.playback_limit();
        let (lo, hi) = self.loop_bounds(tl);
        let full = self.loop_to_end();
        let ff = self.playback.stride() * skip.max(1);
        let walk = super::input::Walk {
            lo,
            hi,
            full,
            at_end,
            looping: self.playback.loop_playback,
            reverse: self.playback.reverse,
            pass: self.timeline_pass(),
        };
        // Where playback is on the driven timeline — the shared one, or the
        // owning pane's own frame. Every pane advances along it (a synced pane
        // shorter than the window simply stops at its own `known`).
        let base = self.playback.prefetch.unwrap_or(self.transport_frame());
        panes
            .into_iter()
            .map(|i| {
                let known = self.panes[i].media.frame_count();
                // A pane driving its own playhead walks its own frames.
                let own = !self.panes[i].sync_temporal;
                let mut frames = Vec::with_capacity(depth);
                let mut at = base;
                for _ in 0..depth {
                    // `advance_playback`'s very stride decision — never a
                    // partial stride onto the undiscovered frontier (which
                    // would decode a frame the stride is meant to skim). A hold
                    // there is ensure_lookahead's to resolve; a stop ends it.
                    at = match walk.land(at, ff) {
                        super::input::Land::To(next) => next,
                        _ => break,
                    };
                    let f = match own {
                        true => at,
                        false => self.timeline_frame(i, at),
                    };
                    if f >= known {
                        break;
                    }
                    // Held over several positions: once.
                    if frames.last() != Some(&f) {
                        frames.push(f);
                    }
                }
                (i, frames)
            })
            .collect()
    }

    /// Evict least-recently-viewed frames once resident memory exceeds the
    /// budget. Each pane's currently shown frame is protected so the view never
    /// blanks. A running **full** "Load all" that can't fit is **downgraded to
    /// offsets-only** (headers) rather than stopped, so the sequence length still
    /// finishes discovering — decoding just stops adding frames the cache can't hold.
    pub(super) fn enforce_cache_budget(&mut self) {
        let budget = self.cache_budget_bytes();
        let mut total: usize = self.panes.iter().map(|p| p.media.resident_bytes()).sum();
        if total <= budget {
            return;
        }
        // A replica's frames shared with its media pane count once, there
        // (looked at only past the budget: it walks the replicas' frames).
        total -= (0..self.panes.len())
            .map(|i| self.shared_bytes(i))
            .sum::<usize>();
        if total <= budget {
            return;
        }

        // The sequence(s) can't all fit — a full "Load all" would just fight
        // eviction forever. Downgrade it to offsets-only so it keeps discovering
        // the length via headers (no more pixel decode) instead of thrashing.
        if self.panes.iter().any(|p| p.eager == Eager::Full) {
            for p in &mut self.panes {
                if p.eager == Eager::Full {
                    p.eager = Eager::Offsets;
                }
            }
            self.load_cache_exhausted = true;
            self.status.set_load(t!("status.cache_full"));
        }

        // Evict the globally least-recently-used resident frame (never a pane's
        // currently shown one) until back under budget. Each pane keeps its
        // resident frames in a recency-ordered set, so picking the oldest is a
        // per-pane O(log n) peek + a merge across the (few) panes — no full scan
        // or sort of the thousands of known-but-non-resident slots.
        while total > budget {
            let mut victim: Option<(u64, usize, usize, usize)> = None; // (tick, pane, frame, bytes)
            for i in 0..self.panes.len() {
                let shown = self.frame_disp(i);
                if let Some((tick, frame, bytes)) = self.panes[i].media.lru_evictable(shown) {
                    if victim.is_none_or(|(t, ..)| tick < t) {
                        victim = Some((tick, i, frame, bytes));
                    }
                }
            }
            let Some((_, i, frame, bytes)) = victim else {
                break; // nothing evictable (everything left is a shown frame)
            };
            let old = self.panes[i].media.resident(frame);
            let same = |m: &Media| {
                m.resident(frame)
                    .zip(old.as_ref())
                    .is_some_and(|(a, b)| std::sync::Arc::ptr_eq(&a, b))
            };
            // A replica's copy of its media pane's frame frees nothing.
            let shared = self
                .decode_owner(i)
                .is_some_and(|s| same(&self.panes[s].media));
            self.panes[i].media.evict(frame);
            if !shared {
                total = total.saturating_sub(bytes);
            }
            // The replicas let the same frame go, but one showing it — which
            // then holds it alone, counted.
            for r in self.replicas_of(i) {
                if same(&self.panes[r].media) {
                    if self.frame_disp(r) == frame {
                        total += bytes;
                    } else {
                        self.panes[r].media.evict(frame);
                    }
                }
            }
        }
    }

    /// Clear the "decoding…" status once the whole batch has landed, and — if an
    /// **export**-initiated "Load all" couldn't fully load because the cache was
    /// too small — warn the user with a modal.
    pub(super) fn poll_decoding_all(&mut self) {
        let active = self.panes.iter().any(|p| p.eager != Eager::Off);
        if self.decoding_all && !active && self.work.inflight.is_empty() {
            self.decoding_all = false;
            // Clear only our own transient load notes (don't clobber a newer one).
            if self.status.is_load_note() {
                self.status.clear();
            }
            if std::mem::take(&mut self.export_load_pending) && self.load_cache_exhausted {
                self.warn_popup = Some(t!("warn.cache_too_small").into_owned());
            }
        }
    }

    // ---- textures --------------------------------------------------------

    /// Take finished tone renders off the pool and stage them. A landed render
    /// goes into the pane's **`pending`** slot (not `tex`), so it isn't shown until
    /// `refresh_textures` commits every on-screen pane together; `stage`
    /// re-requests when the result is stale.
    pub(super) fn pump_render(&mut self, ctx: &egui::Context) {
        let debug = crate::debug::enabled();
        for d in self.work.renderer.drain() {
            if debug {
                self.metrics.lut.record(d.lut_time);
                if !d.ops_time.is_zero() {
                    self.metrics.operators.record(d.ops_time);
                }
                if !d.expand_time.is_zero() {
                    self.metrics.expand.record(d.expand_time);
                }
            }
            // Always on, like the decode EMA: how deep `render_ahead` queues.
            let s = (d.lut_time + d.ops_time + d.expand_time).as_secs_f32();
            let ema = self.render_ema.entry(d.id).or_insert(0.0);
            *ema = if *ema <= 0.0 {
                s
            } else {
                *ema + (s - *ema) / 8.0
            };
            // A viewport-region render lands in the region cache (it decorates
            // the base, never replacing it); a whole-image render is one of the
            // pane's staged textures. A result whose job is no longer filed
            // belongs to a pane closed or reloaded mid-flight.
            // A frame rendered ahead waits its turn to upload (`drain_uploads`).
            match self.work.land(&d) {
                Some((what, true)) => self.work.uploads.push_back((what, d)),
                Some((what, false)) => self.upload_landed(ctx, what, d),
                None => {}
            }
        }
        self.drain_uploads(ctx);
    }

    /// Upload a landed render: a base texture is staged on its pane, a region
    /// goes into the region cache.
    fn upload_landed(&mut self, ctx: &egui::Context, what: Flown, d: crate::renderer::RenderDone) {
        match what {
            Flown::Region(key) => self.land_region(ctx, key, d),
            Flown::Base(_) => {
                if let Some(idx) = self.panes.iter().position(|p| p.id == d.id) {
                    self.upload_tex(ctx, idx, d);
                }
            }
        }
    }

    /// Upload frames rendered ahead from the queue, nearest first, up to this
    /// update's budget (`upload_budget`, counting what was already uploaded).
    ///
    /// egui copies every texture handed to it during an update in the paint
    /// right after, on the main thread. Rendered ahead, those copies happen
    /// while the screen still shows earlier frames — but a burst of them (the
    /// queue refilling after a seek, or at the start) would all land in one
    /// paint and stall it, so the rest wait as CPU images for the next
    /// updates. At least one is uploaded per update whatever its size, so a
    /// frame larger than the budget still gets through. One that nothing
    /// wants any more (a tone or zoom since changed, or no longer upcoming)
    /// is dropped rather than uploaded. A frame that is needed **now** never
    /// waits for its turn: `stage` / `stage_region` take it out of the queue.
    pub(super) fn drain_uploads(&mut self, ctx: &egui::Context) {
        let budget = self.upload_budget();
        while let Some((what, d)) = self.work.uploads.front() {
            let Some(idx) = self.panes.iter().position(|p| p.id == d.id) else {
                self.work.uploads.pop_front();
                continue;
            };
            let p = &self.panes[idx];
            let wanted = match what {
                Flown::Base(k) => p.tex.want.contains(k) || p.tex.wanting.contains(k),
                Flown::Region(k) => p.region_ahead.contains(k) || p.region_want == Some(*k),
            };
            if !wanted {
                self.work.uploads.pop_front();
                continue;
            }
            let bytes = d.image.resolution()[0] * d.image.resolution()[1] * 4;
            if self.uploaded_now > 0 && self.uploaded_now + bytes > budget {
                break;
            }
            let (what, d) = self.work.uploads.pop_front().expect("peeked above");
            self.upload_landed(ctx, what, d);
        }
    }

    /// The texture data one update may upload before frames rendered ahead
    /// wait for the next. **While playing, one playback step's worth** — what
    /// the panes show per commit (`step_bytes`) — so every update uploads
    /// about the same amount. The paint copies whatever was uploaded, on the
    /// main thread, so uploading frames as fast as they land (several in one
    /// update, none in the next) made the paint, and with it the frame rate,
    /// swing with the render queue's bursts. Frames rendered ahead have slack
    /// to spare for that; a frame needed *now* never waits for the budget
    /// (`stage` takes it out of the queue). Otherwise — paused, or before the
    /// first step is measured — `upload_floor` (32 MiB), which spreads only a
    /// real burst.
    fn upload_budget(&self) -> usize {
        if self.playback.playing && self.step_bytes > 0 {
            self.step_bytes
        } else {
            self.upload_floor
        }
    }

    /// Store a finished viewport-region render in the region cache under the key
    /// `render_region` filed when it queued the job. The pane may be gone or the
    /// view moved on — the cache keeps it regardless; a stale region simply stops
    /// being painted and ages out by LRU.
    fn land_region(
        &mut self,
        ctx: &egui::Context,
        key: roi::RegionKey,
        d: crate::renderer::RenderDone,
    ) {
        // `roi_plan` refuses a region larger than the backend accepts, so this
        // can only differ if the limit shrank mid-flight; drop it rather than
        // assert inside the upload, and the next update re-plans.
        let side = max_side(ctx);
        if d.image.resolution()[0] > side || d.image.resolution()[1] > side {
            return;
        }
        self.upload_region(ctx, key, d.image);
    }

    /// Bring every on-screen pane's texture up to date and, once they are **all**
    /// ready, flip them to their new frame together. During playback the shared
    /// timeline advances only when this commit lands (`playback.prefetch`), so the
    /// frame counter never leads the image and all panes update in step — a slow
    /// proprietary operator paces playback instead of the counter racing ahead.
    ///
    /// No spinner: a pane keeps showing its last committed frame while the next
    /// one decodes / renders, then swaps in atomically.
    ///
    /// **A playback commit starts the next step in the same update.** Without
    /// that, the frame after it was only picked by `advance_playback` in the
    /// *following* update — which runs before this one — so an off-thread
    /// render cost two updates per frame: one to start it, one to commit it.
    /// Each update waits for the display's refresh, so that capped playback at
    /// half the refresh rate (30 Hz on a 60 Hz screen) however fast the
    /// renders were. Now the update that shows frame N also starts N+1, and the
    /// render has a whole refresh interval to land.
    pub(super) fn refresh_textures(&mut self, ctx: &egui::Context) {
        // What each pane wants is restated from scratch every update (into
        // `wanting`; `trim` makes it the new `want`).
        self.stage_textures(ctx);
        self.render_ahead(ctx);
        for p in &mut self.panes {
            p.tex.trim();
        }
        self.trim_plugin_layers();
    }

    /// The staging and commit half of `refresh_textures`.
    fn stage_textures(&mut self, ctx: &egui::Context) {
        if self.stage_and_commit(ctx, true) == Staged::Stepped && self.playback.playing {
            // Pick the next frame if it is already due (the gate's latency
            // counts toward the interval, so usually it is) and stage it — but
            // never commit it here: this update paints the frame just
            // committed, and a second commit would skip it unseen.
            self.advance_playback(ctx);
            if self.playback.prefetch.is_some()
                && self.stage_and_commit(ctx, false) == Staged::Ready
            {
                // Staged synchronously: nothing will wake us to commit it, and
                // the paced fallback for an in-flight step is far slower than
                // a frame. The next update is still held to the display's
                // refresh, so this can't run ahead of what the screen shows.
                ctx.request_repaint();
            }
        }
    }

    /// Stage every on-screen pane toward its target and, when `commit` and all
    /// of them are ready, flip them together (see `refresh_textures`).
    fn stage_and_commit(&mut self, ctx: &egui::Context, commit: bool) -> Staged {
        // While a length-discovery seek rides the frontier, freeze the display
        // (keep the last committed textures) rather than rendering every frame the
        // probe passes through; `drive_seek` snaps to the target when it's found.
        if self.pending_seek.is_some() {
            return Staged::NotReady;
        }
        // A deferred Single-view switch (`focus_media`) is staged beside the
        // shown pane and takes over at the commit below. One that can't stage
        // yet — never drawn, so never fitted, or discovering toward its frame —
        // would hold the switch indefinitely, so it switches now as before.
        if let Some(p) = self.pending_current {
            if self.mode != Mode::Single || p >= self.panes.len() || p == self.current {
                self.pending_current = None;
            } else if self.view_ref(p).needs_fit || self.catching_up(p) {
                self.current = p;
                self.pending_current = None;
            }
        }
        let mut panes = self.displayed_indices();
        if panes.is_empty() {
            return Staged::NotReady;
        }
        panes.extend(self.pending_current);
        // Physical pixels per point (OS DPI × UI-scale zoom factor), so decimation
        // is judged against real screen resolution, not view-space points.
        let ppp = ctx.pixels_per_point();
        let now = ctx.input(|i| i.time);
        let max_side = max_side(ctx);
        let mut all_ready = true;
        // `(pane, texture)` — what each pane was staged toward. The commit
        // flips a pane only to exactly that, so `stage`, the region and the
        // commit can't disagree about the texture's identity.
        let mut staged: Vec<(usize, TexKey)> = Vec::with_capacity(panes.len());
        for &idx in &panes {
            // A pane discovering toward a far target holds its last committed
            // frame (keeps `tex`) instead of flipping through the pages in
            // between — `ensure_lookahead` probes it forward, and it stages
            // normally once the target itself is discovered.
            if self.catching_up(idx) {
                continue;
            }
            // A pane whose view hasn't been fitted yet is still at the default
            // zoom of 1, which stages the frame at **full resolution** — for a
            // very large image, gigabytes of texture that the fit is about to
            // make unnecessary. The fit happens in `draw_pane`, i.e. after this,
            // so wait the one frame (and ask for it, since an idle app requests
            // no repaint). Every pane in `displayed_indices` is drawn — and
            // therefore fitted — so this can't spin.
            if self.view_ref(idx).needs_fit {
                ctx.request_repaint();
                continue;
            }
            let target = self.stage_target(idx);
            // Planned **once** per pane per update and handed to everything that
            // needs it: the base's `want_step` (which caps and decimates only for
            // an adaptive pane), the region staging, and the commit below. They
            // would each reach the same answer on their own, but only by
            // recomputing the same geometry three times and staying in step by
            // discipline.
            let plan = self.roi_plan(idx, target, ppp, max_side);
            // The texture's identity besides its frame, likewise derived once:
            // the tone signature (a hash over the whole tone state) and the
            // nearest-decimation step (1 for a heavy operator pane, which never
            // decimates) — part of the identity, so a zoom that changes it
            // re-renders.
            let key = TexKey {
                frame: target,
                sig: self.tone_sig(idx),
                step: self.want_step(idx, target, ppp, max_side, plan.is_some()),
            };
            if !self.stage(ctx, idx, key) {
                all_ready = false;
            }
            // The adaptive viewport region is staged with the base and gates the
            // same commit, so the two layers a pane draws always come from one
            // frame (§7.1). A non-adaptive pane reports ready immediately.
            if !self.stage_region(ctx, idx, target, key.sig, plan, now) {
                all_ready = false;
            }
            // As is a plugin's layer that playback waits for (§20.4).
            if !self.stage_plugin_layers(idx, target, false) {
                all_ready = false;
            }
            staged.push((idx, key));
        }
        if !all_ready {
            // A playback step that wasn't ready when it was due: the debug
            // window's measure of whether rendering ahead keeps up.
            self.playback.waited |= self.playback.prefetch.is_some();
            return Staged::NotReady;
        }
        if !commit {
            return Staged::Ready;
        }
        // Commit: flip each pane to the staged texture of exactly the identity it
        // was staged toward. Only that one — the staged set also holds spent
        // textures kept for reuse and frames rendered ahead, and flipping to any
        // of those would make the image jump. The spent front goes back among
        // the staged, stamped with this update, to be written into once it has
        // been off screen long enough (`PaneTex::spare`).
        let mut step_bytes = 0;
        for &(idx, key) in &staged {
            self.panes[idx].tex.commit(key, self.clock);
            if let Some(t) = &self.panes[idx].tex.front {
                let [w, h] = decimated_size(t.size, t.step);
                step_bytes += w * h * 4;
            }
            if let Some(r) = self.panes[idx].region_want {
                step_bytes += r.region().texels() * 4;
            }
            // Promote the staged region alongside its base, so drawing never
            // pairs a freshly committed base with the previous frame's region.
            self.panes[idx].region_show = self.panes[idx].region_want;
        }
        if let Some(p) = self.pending_current.take() {
            self.current = p;
        }
        // The panes flip together, to one position of the timeline: a media may
        // hold a frame over several.
        if !staged.is_empty() {
            // A playback commit counts the steps it took (several when frames
            // were skipped to keep the rate); any other new frame counts one.
            let steps = if self.playback.prefetch.is_some() {
                self.playback.prefetch_steps
            } else {
                1
            };
            let at = self.playback.prefetch.unwrap_or(self.transport_frame());
            self.playback.shown.note(at, steps, now);
        }
        // A committed playback step advances the transport's playhead to the frame
        // we just showed — so the counter and the image stay on the same frame.
        // That is the shared timeline, or the driven pane's own frame when an
        // unsynced pane owns the transport (§8).
        match self.playback.prefetch.take() {
            Some(f) => {
                self.set_transport_frame(f);
                self.steps_committed += 1;
                self.step_bytes = step_bytes;
                if std::mem::take(&mut self.playback.waited) {
                    self.steps_waited += 1;
                }
                Staged::Stepped
            }
            None => Staged::Ready,
        }
    }

    /// While playing, render the frames playback is about to show **before**
    /// they are due, so a step finds its textures already staged and commits
    /// the update it is due — rendering's speed, not its latency, then sets
    /// the frame rate. Each displayed, advancing pane queues the next
    /// [`render_ahead_depth`](Self::render_ahead_depth) frames on its own
    /// worker (base and, when adaptive, region), dispatched round-robin by
    /// distance like the decode prefetch so no pane's burst starves the pane
    /// that gates the commit; the pane's texture budget ([`AHEAD_BYTES`],
    /// shared out between them) stops it earlier for big frames. Only decoded
    /// frames are rendered — `prefetch_playback` keeps decoding a frame ahead
    /// of this.
    ///
    /// Nothing rendered ahead can be shown wrong: a texture is filed under its
    /// whole identity ([`TexKey`] — frame, tone signature, step) and a region
    /// under its [`RegionKey`](roi::RegionKey), so one rendered for a tone or
    /// zoom that has since changed simply never matches, and is dropped by
    /// `PaneTex::trim` / retired from the region cache. That is also why a
    /// **Share clip** pane is left out: its tone follows the Control's *current*
    /// frame, so a frame rendered ahead would never match the tone it is shown
    /// with.
    fn render_ahead(&mut self, ctx: &egui::Context) {
        for p in &mut self.panes {
            p.region_ahead.clear();
        }
        // Not while seeking (nothing is staged), nor on the GPU display path,
        // which tones the shown frame itself.
        if !self.playback.playing || self.pending_seek.is_some() || self.gpu.is_some() {
            return;
        }
        let depth = self.render_ahead_depth();
        let shown: Vec<usize> = self.displayed_indices();
        let panes: Vec<usize> = self
            .advancing_panes()
            .into_iter()
            .filter(|i| shown.contains(i))
            .collect();
        if panes.is_empty() {
            return;
        }
        let budget = AHEAD_BYTES / panes.len();
        let mut used = vec![0usize; self.panes.len()];
        let ppp = ctx.pixels_per_point();
        let max_side = max_side(ctx);
        let plans = self.upcoming(panes, depth, self.ahead_stride());
        for (idx, f) in interleave_prefetch(&plans) {
            // A pane past its share of the budget renders no further ahead.
            if used[idx] < budget {
                if let Some(bytes) = self.render_one_ahead(ctx, idx, f, depth, ppp, max_side) {
                    used[idx] += bytes;
                }
                self.stage_plugin_layers(idx, f, true);
            }
        }
    }

    /// Render pane `idx`'s frame `f` ahead (see `render_ahead`), unless it is
    /// staged or queued already or the pane has `depth` frames' worth queued.
    /// Returns the texture bytes the frame takes once rendered, or `None` when
    /// it is skipped.
    fn render_one_ahead(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        f: usize,
        depth: usize,
        ppp: f32,
        max_side: usize,
    ) -> Option<usize> {
        let p = &self.panes[idx];
        if p.error.is_some()
            || p.tex_error.is_some()
            || self.catching_up(idx)
            || self.view_ref(idx).needs_fit
            || self.shares_control_tone(idx)
            || p.compute.is_some()
        {
            return None;
        }
        let frame = p.media.resident(f)?;
        let plan = self.roi_plan(idx, f, ppp, max_side);
        let key = TexKey {
            frame: f,
            sig: self.tone_sig(idx),
            step: self.want_step(idx, f, ppp, max_side, plan.is_some()),
        };
        let out = decimated_size(frame.size, key.step);
        if out[0] > max_side || out[1] > max_side {
            return None;
        }
        let id = self.panes[idx].id;
        // Two jobs per frame at most (base, region).
        let room = |w: &super::workers::Workers| w.ahead(id) < 2 * depth;
        self.panes[idx].tex.wanting.push(key);
        let mut bytes = out[0] * out[1] * 4;
        let what = Flown::Base(key);
        let done = self.panes[idx].tex.has(key) || self.work.queued(id, &what);
        if !done && !self.work.in_flight(id, &what) && room(&self.work) {
            let job = self.base_job(idx, &frame, key);
            self.work.render(job, what, true);
        }
        if let Some(plan) = plan {
            let rkey = self.region_key(idx, &frame, plan, key.sig);
            self.panes[idx].region_ahead.push(rkey);
            bytes += rkey.region().texels() * 4;
            let queued = self.work.queued(id, &Flown::Region(rkey));
            if self.work.regions.get(&rkey).is_none() && !queued && room(&self.work) {
                self.render_region(ctx, idx, f, &frame, rkey, true);
            }
        }
        Some(bytes)
    }

    /// How many frames per pane `render_ahead` keeps rendered or queued: enough
    /// to cover a render's latency at the playback rate (two jobs a frame — base
    /// and region — on the pane's one worker), plus one of slack, between
    /// [`RENDER_AHEAD_MIN`] and [`RENDER_AHEAD_CAP`]. `prefetch_playback`
    /// decodes at least one frame further.
    pub(super) fn render_ahead_depth(&self) -> usize {
        // The slowest shown pane's latency: each pane renders on its own worker.
        let ema = self
            .displayed_indices()
            .into_iter()
            .filter_map(|i| self.render_ema.get(&self.panes[i].id))
            .fold(0.0_f32, |a, &b| a.max(b));
        if !self.playback.playing || ema <= 0.0 {
            return RENDER_AHEAD_MIN;
        }
        let skip = self.ahead_stride();
        let interval = skip as f32 / self.playback.fps.max(0.1);
        let mut need = (2.0 * ema / interval).ceil() as usize + 1;
        if skip == 1 {
            // Every step rendered: also cover the steps one commit takes, and
            // the one past them `advance_playback` may hold for.
            need += self.playback.steps_per_commit.ceil() as usize + 1;
        }
        need.clamp(RENDER_AHEAD_MIN, RENDER_AHEAD_CAP)
    }

    /// The steps one commit takes on average (`steps_per_commit`, rounded):
    /// more than one when the display presents slower than `fps`.
    fn commit_stride(&self) -> usize {
        (self.playback.steps_per_commit.round() as usize).max(1)
    }

    /// The stride `render_ahead` renders at. The commits' own when renders are
    /// dear. But they take a varying number of steps (2, 3, 3, 2… for 2.6 on
    /// average), and a stride rendered at 3 leaves the frame a 2-step commit
    /// lands on unrendered: the step then waited, and gave up the time it was
    /// owed — 160 fps asked on a 60 Hz display played at ~118. So while the
    /// shown panes' renders take at most [`RENDER_EVERY_STEP_LOAD`] of the
    /// time at every step, every step is rendered and any count lands on one.
    ///
    /// The load is **summed over the shown panes**: each renders on a worker
    /// of its own, outside the CPU budget, but the renders share the budgeted
    /// rayon pool (and the cores), so rendering every step of four panes costs
    /// four panes' worth — a gate on one pane's average let a grid render at
    /// several times the rate any commit shows.
    pub(super) fn ahead_stride(&self) -> usize {
        let stride = self.commit_stride();
        // Two jobs a frame at most (base, region).
        let secs: f32 = self
            .displayed_indices()
            .into_iter()
            .filter_map(|i| self.render_ema.get(&self.panes[i].id))
            .sum();
        let load = 2.0 * secs * self.playback.fps;
        if stride > 1 && load <= RENDER_EVERY_STEP_LOAD {
            1
        } else {
            stride
        }
    }

    /// Whether the frame the transport would show at `next` is ready to commit
    /// on every displayed pane — its base texture staged (or on screen) and,
    /// for an adaptive pane, its region cached. What `advance_playback` asks
    /// when several steps are due, to land on one already rendered.
    pub(super) fn step_ready(&self, ctx: &egui::Context, next: usize) -> bool {
        let ppp = ctx.pixels_per_point();
        let max_side = max_side(ctx);
        self.displayed_indices().into_iter().all(|idx| {
            // A pane the commit doesn't wait for doesn't hold this up either
            // (the same stand-aside rules as `stage_and_commit` / `stage`).
            let p = &self.panes[idx];
            if p.error.is_some()
                || p.tex_error.is_some()
                || self.catching_up(idx)
                || self.view_ref(idx).needs_fit
            {
                return true;
            }
            let target = self.stage_target_at(idx, next);
            if !self.plugin_layers_ready(idx, target) {
                return false;
            }
            let Some(frame) = self.panes[idx].media.resident(target) else {
                return false;
            };
            let plan = self.roi_plan(idx, target, ppp, max_side);
            let key = TexKey {
                frame: target,
                sig: self.tone_sig(idx),
                step: self.want_step(idx, target, ppp, max_side, plan.is_some()),
            };
            // Landed but waiting to upload counts: staging takes it at once. So
            // does what staging renders inline — a plain render of a small
            // output (`stage` / `render_region`'s own rule): it is ready the
            // update it is asked for.
            let id = self.panes[idx].id;
            let cmap = crate::tone::uses_colormap(self.visual(idx).contrast, &frame);
            let heavy = !cmap && crate::imageproc::ops_active(&frame, self.ops_of(idx));
            let out = decimated_size(frame.size, key.step);
            let inline = |texels: usize| !heavy && texels < ASYNC_RENDER_PIXELS;
            (self.panes[idx].tex.has(key)
                || self.work.queued(id, &Flown::Base(key))
                || (inline(out[0] * out[1]) && self.gpu.is_none()))
                && plan.is_none_or(|plan| {
                    let rkey = self.region_key(idx, &frame, plan, key.sig);
                    self.work.regions.get(&rkey).is_some()
                        || self.work.queued(id, &Flown::Region(rkey))
                        || inline(rkey.region().texels())
                })
        })
    }

    /// The render job for pane `idx`'s whole-image base texture `key` of
    /// `frame` — one definition for `stage` and `render_ahead`.
    fn base_job(
        &self,
        idx: usize,
        frame: &std::sync::Arc<media::FrameData>,
        key: TexKey,
    ) -> crate::renderer::RenderJob {
        crate::renderer::RenderJob {
            id: self.panes[idx].id,
            tag: 0, // filed by `Workers::render`
            frame: key.frame,
            sig: key.sig,
            data: frame.clone(),
            tone: self.display_of(idx, frame),
            // The whole image; `step` is 1 except for an adaptive pane's capped
            // base (`want_step` — an operator pane then runs on the reduced
            // input, by design).
            region: media::Region::whole(frame.size, key.step),
        }
    }

    /// The texture to draw for pane `idx`: the committed one, or — only until the
    /// first commit lands — a freshly staged frame, so a pane isn't blank while its
    /// siblings are still rendering. After that `tex` is always present and holds
    /// until the group flips, so on-screen panes stay in step.
    ///
    /// `None` for a Compute pane that hasn't computed yet: its media is only the
    /// placeholder frame, and the pane shows just its config form until then.
    pub(super) fn pane_texture(&self, idx: usize) -> Option<TextureId> {
        let p = &self.panes[idx];
        // (A Surface pane draws its surface instead, never an image.)
        if p.compute
            .as_ref()
            .is_some_and(|c| !c.computed || c.kind.is_surface())
        {
            return None;
        }
        p.tex.id()
    }

    /// The frame `refresh_textures` should stage for pane `idx`: the frame it will
    /// show at the transport's next playhead position — the playback prefetch (the
    /// candidate next frame) if one is in flight, else the committed playhead.
    ///
    /// Only the transport's own timeline moves, so the prefetch applies to the
    /// pane(s) it drives: the synced panes when it is the shared timeline, or the
    /// single unsynced pane that owns it. Every other pane holds where it is
    /// (`frame_at_timeline`, which is `frame_disp`'s rule).
    pub(super) fn stage_target(&self, idx: usize) -> usize {
        self.stage_target_at(
            idx,
            self.playback.prefetch.unwrap_or(self.transport_frame()),
        )
    }

    /// [`stage_target`](Self::stage_target) with the transport's next playhead
    /// position given: the frame pane `idx` shows when the transport is at
    /// `next`.
    fn stage_target_at(&self, idx: usize, next: usize) -> usize {
        if self.transport_own() {
            if idx == self.transport() {
                return next.min(self.panes[idx].media.frame_count().max(1) - 1);
            }
            return self.frame_at_timeline(idx, self.shared_frame);
        }
        self.frame_at_timeline(idx, next)
    }

    /// Source pixels per screen pixel for pane `idx` at its current zoom — the
    /// nearest-decimation factor for the synchronous render. `ppp` is the
    /// physical pixels per point (OS DPI × UI-scale zoom), so decimation is judged
    /// against real screen resolution: a pane is only decimated once it is truly
    /// minified below one screen pixel per source pixel.
    ///
    /// Returns `1` (full resolution) for any physical scale ≥ 1, so the entire
    /// ≥1× range **and its whole neighbourhood** render full-resolution — crossing
    /// 1× never changes what's on screen. It rises to 2, 3, … only as the pane is
    /// minified further, where full-resolution pixels the screen can't show would
    /// be pure waste.
    pub(super) fn stage_step(&self, idx: usize, ppp: f32) -> usize {
        let phys = self.view_ref(idx).zoom * ppp.max(1e-3);
        if phys >= 1.0 {
            1
        } else {
            (1.0 / phys).floor().max(1.0) as usize
        }
    }

    /// The decimation factor pane `idx`'s texture is (re)rendered at: `stage_step`
    /// for a plain LUT pane, forced to `1` for a heavy proprietary-operator pane
    /// (decimating an operator's input would change its output and thrash the
    /// size-keyed instances, so those always render full-resolution). Read by both
    /// `stage` and the lock-step commit so a texture's `step` is compared against
    /// the one the pane wants right now.
    ///
    /// Zoom is not the only floor: a texture also has to **fit the backend's
    /// limit** (`GL_MAX_TEXTURE_SIZE`, 16384 on software GL; egui asserts on a
    /// larger upload), so an image wider than that is decimated however far in
    /// it is zoomed — `texture_fit_step`. A heavy pane keeps `step 1`
    /// regardless; `stage` refuses that upload instead.
    ///
    /// **Adaptive rendering** changes both rules for the pane's *base* texture,
    /// since the sharp pixels then come from the viewport region
    /// (`roi::stage_region`). [`roi::base_step`] is the single definition of the
    /// result, and `roi_plan` weighs the mode's cost with that very same
    /// function, so the step this renders at and the step the plan was costed
    /// against cannot disagree.
    ///
    /// Two different triggers, deliberately:
    ///
    /// - A **plain** pane is capped at [`roi::BASE_MAX`] only while `adaptive`
    ///   says the region path is actually carrying it. Its role shrinks to the
    ///   blurry pan fallback, so a 12000² image stops costing a 12000² upload.
    /// - An **operator** pane takes the reduced base while `adaptive` carries it
    ///   *or* when the full-resolution texture would not fit the backend at all
    ///   — the latter is what lets it show a huge image (at `step 1` `stage`
    ///   refuses the upload outright and the pane shows `tex_error`), and a
    ///   `BASE_MAX` base with nothing over it still beats an undisplayable pane.
    ///   Where full resolution *does* fit, an operator pane whose plan declined
    ///   renders at `step 1`, as with the setting off: capping it on the setting
    ///   alone would leave it permanently blurry below `roi_plan`'s engagement
    ///   zoom.
    fn want_step(
        &self,
        idx: usize,
        target: usize,
        ppp: f32,
        max_side: usize,
        adaptive: bool,
    ) -> usize {
        base_texture_step(
            self.staged_size(idx, target),
            self.stage_step(idx, ppp),
            max_side,
            self.pane_ops_active(idx),
            self.config.adaptive_render,
            adaptive,
        )
    }

    /// The pixel size of the frame `stage` is about to render for pane `idx` —
    /// the frame itself when it is resident, else the pane's displayed size.
    /// `want_step` reads it, so `stage` and the commit must agree on it: both
    /// are called with the same `(idx, target)` within one `refresh_textures`,
    /// where residency doesn't change.
    pub(super) fn staged_size(&self, idx: usize, target: usize) -> [usize; 2] {
        match self.panes[idx].media.resident(target) {
            Some(f) => f.size,
            None => self.disp_size(idx),
        }
    }

    /// Render pane `idx`'s texture of identity `key` **without disturbing what's
    /// currently shown** (`tex.front`): the result is staged, to be committed by
    /// `refresh_textures`. Returns whether it is ready — on screen already, or
    /// staged (rendered just now, or earlier by `render_ahead`).
    ///
    /// The plain LUT render (Linear / Linear+Clip, and masks) of a small or
    /// decimated frame is cheap and stays **synchronous**. The heavy proprietary
    /// operators (LUT_ALPHA / details) — and a plain LUT of a **large**
    /// full-resolution frame (`ASYNC_RENDER_PIXELS`), which is itself tens of
    /// milliseconds — render on the [`RenderPool`] and land in `pending` via
    /// `pump_render`, so neither a slow operator nor a big frame blocks the UI
    /// thread. An errored pane reports ready so it can't stall a lockstep commit.
    ///
    /// `key` is derived once by the caller: its tone signature and step tell a
    /// still-current texture from a stale one without recomputing the
    /// (possibly O(N)) bounds.
    fn stage(&mut self, ctx: &egui::Context, idx: usize, key: TexKey) -> bool {
        let TexKey {
            frame: target,
            sig,
            step,
        } = key;
        if self.panes[idx].error.is_some() {
            return true; // can't produce a frame; keep the last texture
        }
        let max_side = max_side(ctx);
        // Last line of defence before the upload. `want_step` already decimates a
        // large frame into the backend's limit, so this only fires where it
        // *can't*: a heavy proprietary-operator pane, which must render at full
        // resolution (decimating changes what the operator computes). Say so on
        // the pane rather than handing egui a texture whose upload asserts and
        // takes the process down. Recomputed before the early-outs below, so it
        // clears itself as soon as the pane can be drawn again.
        let size = self.staged_size(idx, target);
        let out = decimated_size(size, step);
        self.panes[idx].tex_error =
            (out[0] > max_side || out[1] > max_side).then(|| too_large_msg(size, max_side));
        if self.panes[idx].tex_error.is_some() {
            return true; // like an errored pane: never stall the lock-step commit
        }
        // Wanted first, so nothing written below can take its texture.
        if !self.panes[idx].tex.wanting.contains(&key) {
            self.panes[idx].tex.wanting.insert(0, key);
        }
        // Rendered ahead and waiting its turn to upload: needed now, so it
        // jumps the queue (`drain_uploads`).
        let id = self.panes[idx].id;
        if let Some(d) = self.work.take_queued(id, &Flown::Base(key)) {
            self.upload_tex(ctx, idx, d);
        }
        // On screen, or already staged (awaiting the group commit).
        if self.panes[idx].tex.has(key) {
            return true;
        }
        let Some(frame) = self.panes[idx].media.resident(target) else {
            // A generated (add/sub/FFT) frame is never decoded: it's queued on
            // the Compute worker once its inputs are in memory. Hold the commit
            // for it only while it or those are still on their way, so a result
            // that can't arrive (an errored input, a size mismatch) never stalls
            // the other panes.
            if self.panes[idx].media.is_computed() {
                return !self.binary_frame_expected(idx, target, 0);
            }
            self.request(idx, target); // not decoded yet: queue it, keep showing tex
            return false;
        };
        self.panes[idx].media.touch(target, self.clock); // staging keeps it hot

        let contrast = self.visual(idx).contrast;
        // Colormap is a plain (mono-only) palette render, done synchronously; it
        // takes precedence over the proprietary operators (details is ignored).
        let cmap = crate::tone::uses_colormap(contrast, &frame);
        // The proprietary operators only run on single-channel 16-bit frames with
        // the library loaded; otherwise LUT_ALPHA / Details fall back to a plain
        // render, so there's nothing heavy to push off-thread.
        let ops = self.ops_of(idx);
        let heavy = !cmap && crate::imageproc::ops_active(&frame, ops);
        if heavy {
            // A GPU build's one-time start-up, on its own thread the first
            // time any pane needs it (a no-op after that).
            for op in crate::imageproc::Op::ALL
                .into_iter()
                .filter(|&op| ops.on_gpu(op))
            {
                let ctx = ctx.clone();
                crate::imageproc::warm_gpu(op, move || ctx.request_repaint());
            }
        }
        // A plain LUT render of a *large* output is tens of milliseconds, a
        // hitch if done here while the user pans; it goes to the render pool
        // (pixel-identical by test), leaving only the upload on the UI thread.
        // Judged on the output texel count, at any `step`: the worker renders
        // the job's region and `upload_tex` tags the result with its step.
        let bulk = !heavy && out[0] * out[1] >= ASYNC_RENDER_PIXELS;

        // GPU mode takes those renders itself (queued, not awaited). Heavy panes
        // are excluded: the operators are CPU code owned by the pane's render
        // thread. `step == 1` is required because `tone_into` always renders at
        // full resolution; a decimated pane would never match the commit. A
        // float frame is mapped arithmetically by the shader from `[lo, hi]`
        // alone, so one on a bent (manual) curve stays on the CPU.
        if bulk
            && step == 1
            && self.gpu.is_some()
            && (!frame.is_float() || self.tone_curve(idx, &frame).is_linear())
            // The GPU tone map has no Invert pass. Bits need nothing of it: an
            // integer frame indexes the CPU-built table, which carries them.
            && !self.visual(idx).tone.invert
        {
            let tone = crate::gpu::Tone {
                curve: self.render_curve(idx, &frame),
                palette: cmap.then(|| self.visual(idx).tone.palette),
            };
            let pane_id = self.panes[idx].id;
            let t = crate::debug::enabled().then(std::time::Instant::now);
            let mut slot = self.panes[idx].tex.spare(self.clock);
            let done = self
                .gpu
                .as_mut()
                .expect("checked above")
                .tone_into(pane_id, &frame, tone, &mut slot, target, sig);
            // Staged even on failure when the slot survived (it is spare).
            if let Some(t) = slot {
                self.panes[idx].tex.put(t);
            }
            match done {
                Ok(()) => {
                    if let Some(t) = t {
                        self.metrics.lut.record(t.elapsed());
                    }
                    return true;
                }
                // The card refused the work (too large for its limits, or the
                // device went away). Hand this session back to the CPU for good
                // and render the frame below — the user sees a correct image,
                // just built the other way, and `CIM_DEBUG` says why.
                Err(e) => {
                    crate::debug::log(&format!("gpu: falling back to the CPU ({e})"));
                    self.gpu = None;
                }
            }
        }

        if heavy || bulk {
            // Render off-thread — unless it already is (queued ahead, or for an
            // earlier update). One render per pane for what it shows next, so
            // rapid tone / frame changes coalesce instead of piling up jobs.
            let id = self.panes[idx].id;
            let what = Flown::Base(key);
            if !self.work.in_flight(id, &what) && !self.work.next_busy(id, false) {
                let job = self.base_job(idx, &frame, key);
                self.work.render(job, what, false);
            }
            false // staged when the render lands
        } else {
            // Synchronous LUT render (no proprietary operators). Always nearest,
            // at any zoom: the value under the cursor must be a true source
            // sample, never a blend of neighbours. When the pane is minified past
            // the full-resolution band, decimate to ~display resolution so a grid
            // of panes doesn't render/copy/upload far more pixels than the screen
            // can show (each dropped sample is still a true source value).
            let tone = self.display_of(idx, &frame);
            let debug = crate::debug::enabled();
            let t = debug.then(std::time::Instant::now);
            // Rendered straight into egui's pixel type (see `media::RgbaSink`):
            // the buffer *becomes* the texture's `ColorImage`, so there's no
            // conversion pass between the tone map and the upload, and nothing
            // to reuse: the buffer leaves with the texture. The render reserves
            // exactly once and writes every pixel once.
            let mut pixels = Vec::new();
            // On the budgeted pool: an undecimated render of this size splits
            // across cores (`media::render`), and this is the *synchronous* path
            // on the UI thread, so it must draw from the instance's share rather
            // than rayon's machine-sized global pool (`crate::cpu`).
            let region = media::Region::whole(frame.size, step);
            let lut = &mut self.panes[idx].tex.lut;
            crate::cpu::install(|| match tone.palette {
                // Colormap: false-colour the mono frame through the palette.
                Some(pal) => frame.render_cmap(tone.curve, region, pal, lut, &mut pixels),
                None => frame.render_lut(tone.curve, region, lut, &mut pixels),
            });
            if tone.invert {
                crate::cpu::install(|| media::RgbaSink::invert(&mut pixels));
            }
            if let Some(t) = t {
                self.metrics.lut.record(t.elapsed());
            }
            let t = debug.then(std::time::Instant::now);
            let img = ColorImage::new(region.out, pixels);
            self.uploaded_now += region.texels() * 4;
            let name = format!("m{}", self.panes[idx].id);
            let native = frame.size; // `region.out` above is the decimated texel count
            let clock = self.clock;
            let tex = &mut self.panes[idx].tex;
            let mut slot = tex.spare(clock);
            set_cached_tex(&mut slot, ctx, name, img, target, native, sig, step);
            tex.put(slot.expect("set_cached_tex fills the slot"));
            if let Some(t) = t {
                self.metrics.upload.record(t.elapsed());
            }
            true
        }
    }

    /// Stage a worker-rendered image as pane `idx`'s **pending** texture, tagged
    /// with the result's `(frame, sig, step)` identity (committed to the front by
    /// `refresh_textures`). The worker already did the `ColorImage` conversion
    /// copy, so the UI thread only queues the texture delta here (the recorded
    /// upload time reflects that).
    fn upload_tex(&mut self, ctx: &egui::Context, idx: usize, d: crate::renderer::RenderDone) {
        // A frame that outgrew the backend between the request and its landing
        // is dropped here rather than uploaded (see `stage`).
        let max_side = max_side(ctx);
        if d.image.resolution()[0] > max_side || d.image.resolution()[1] > max_side {
            self.panes[idx].tex_error = Some(too_large_msg(d.image.resolution(), max_side));
            return;
        }
        let t = crate::debug::enabled().then(std::time::Instant::now);
        self.uploaded_now += d.image.resolution()[0] * d.image.resolution()[1] * 4;
        let name = format!("m{}", self.panes[idx].id);
        let clock = self.clock;
        let tex = &mut self.panes[idx].tex;
        let mut slot = tex.spare(clock);
        set_cached_tex(
            &mut slot,
            ctx,
            name,
            d.image,
            d.frame,
            d.native,
            d.sig,
            d.region.step,
        );
        tex.put(slot.expect("set_cached_tex fills the slot"));
        if let Some(t) = t {
            self.metrics.upload.record(t.elapsed());
        }
    }

    /// Parameter-only hash of a pane's effective tone: everything that changes the
    /// rendered RGBA for a given frame. Deliberately excludes the frame index (the
    /// texture's `shown` covers that) and never touches the pixels, so it's cheap
    /// to compute every frame.
    ///
    /// A tone edit therefore needs no texture invalidation: the changed signature
    /// makes `stage` re-render while the pane keeps its last committed frame.
    /// Clearing `tex` instead would blank the pane until an off-thread render
    /// lands.
    pub(super) fn tone_sig(&self, idx: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let c = match self.visual(idx).contrast {
            ContrastMode::Linear => 0u8,
            ContrastMode::LutAlpha => 1,
            ContrastMode::Colormap => 2,
            ContrastMode::Boost => 3,
            ContrastMode::Raw => 4,
        };
        let tone = self.visual(idx).tone;
        c.hash(&mut h);
        // The clip toggle and its percentile both change the Linear mapping.
        tone.clip.enabled.hash(&mut h);
        tone.clip.percent.to_bits().hash(&mut h);
        // "Share clip" locks the bounds to the Control media's; the effective
        // bounds then move with the Control pane's frame and clip settings, so
        // fold that pane's identity in (cheap — its frame Arc pointer, clip and
        // region inputs, not the computed percentile) so this pane re-renders
        // whenever the Control's bounds would change.
        tone.share_clip.hash(&mut h);
        if tone.share_clip {
            if let Some((ci, ptr)) = self.control_frame_key() {
                ci.hash(&mut h);
                ptr.hash(&mut h);
                let ct = self.visual(ci).tone;
                self.visual(ci).contrast.label().hash(&mut h);
                ct.clip.enabled.hash(&mut h);
                ct.clip.percent.to_bits().hash(&mut h);
                self.manual_curve(ci).hash(&mut h);
                // The Control's global bounds move as its frames load / evict.
                ct.global.hash(&mut h);
                hash_bounds(self.global_bounds(ci), &mut h);
                let creg = self.panes[ci].region_tone;
                creg.hash(&mut h);
                if creg {
                    self.stats_gen.hash(&mut h);
                }
            }
        }
        // Global statistics: the bounds widen as more of the media is decoded
        // (and may narrow on eviction), so hash the bounds themselves.
        tone.global.hash(&mut h);
        hash_bounds(self.global_bounds(idx), &mut h);
        // A manual curve replaces the computed window outright.
        tone.curve.hash(&mut h);
        // The Colormap palette changes the rendered colour.
        tone.palette.id().hash(&mut h);
        tone.invert.hash(&mut h);
        tone.bits_off.hash(&mut h);
        self.visual(idx).details.hash(&mut h);
        // The operators' construction parameters (only those of the operators
        // that run — the mapping `ops_of` hands the render).
        let ops = self.ops_of(idx);
        (ops.lut_alpha_params, ops.boost_params, ops.details_params).hash(&mut h);
        // Which build each operator runs: the two differ slightly in output.
        ops.gpu.hash(&mut h);
        let region = self.panes[idx].region_tone;
        region.hash(&mut h);
        if region {
            // Region-tone bounds move with the shared stats region.
            self.stats_gen.hash(&mut h);
        }
        // An export crop (Export panel open) restricts every non-operator pane's
        // LUT to that region (`own_window`), so fold it in to re-render when
        // the crop changes or clears — and, transitively, for Share-clip panes
        // whose Control adopts it.
        if self.export.show && self.export.local && !self.visual(idx).contrast.full_range() {
            if let Some(reg) = self.export.region {
                for v in [reg.min.x, reg.min.y, reg.max.x, reg.max.y] {
                    v.to_bits().hash(&mut h);
                }
            }
        }
        // The region's pixels turn with the pane (`zone_at`).
        self.tone_region(idx).map(|z| z.key()).hash(&mut h);
        // A Compute recompute swaps in new frame data at the same index/tone; the
        // generation makes `stage` re-render it (into `pending`, keeping the last
        // `tex`) instead of treating the texture as still current.
        self.panes[idx].render_gen.hash(&mut h);
        h.finish()
    }

    /// The tone curve pane `idx` renders through. With "Share clip" on, the
    /// Control media's own curve, so panes lock to an identical tone; otherwise
    /// this pane's own ([`own_tone_curve`](Self::own_tone_curve)).
    /// The curve pane `idx` renders `frame` with: [`tone_curve`](Self::tone_curve)
    /// keeping only the bits the pane's Bits section leaves on (an integer
    /// frame; a float one has none to drop).
    /// The whole tone pane `idx` renders `frame` with — its curve with the
    /// Bits kept (`render_curve`), its palette under Colormap, its operators
    /// and its Invert. One definition for every render of a pane: the base
    /// texture (inline or off-thread), the adaptive regions, a Surface's
    /// colours; the export snapshots the same pieces into its `ExportPane`.
    pub(super) fn display_of(
        &self,
        idx: usize,
        frame: &media::FrameData,
    ) -> crate::imageproc::Display {
        let v = self.visual(idx);
        crate::imageproc::Display {
            curve: self.render_curve(idx, frame),
            palette: crate::tone::uses_colormap(v.contrast, frame).then_some(v.tone.palette),
            ops: self.ops_of(idx),
            invert: v.tone.invert,
        }
    }

    pub(super) fn render_curve(&self, idx: usize, frame: &media::FrameData) -> Curve {
        self.tone_curve(idx, frame)
            .for_frame(!self.visual(idx).tone.bits_off, frame.is_float())
    }

    pub(super) fn tone_curve(&self, idx: usize, frame: &media::FrameData) -> Curve {
        // "Share clip" locks the tone to the Control media's own. Falls through
        // to this pane's own tone when the Control frame isn't resident yet.
        if self.shares_control_tone(idx) {
            if let Some(c) = self.control_curve() {
                return c;
            }
        }
        self.own_tone_curve(idx, frame)
    }

    /// A pane's *own* tone curve, ignoring "Share clip" (so it can be read for
    /// the Control media itself without recursing), on `frame`.
    fn own_tone_curve(&self, idx: usize, frame: &media::FrameData) -> Curve {
        match self.own_window(idx) {
            ToneWindow::Fixed(curve) => curve,
            ToneWindow::Frame { clip, region } => {
                // On the budgeted pool: an unmemoized bound runs a whole-image
                // percentile scan, which splits across cores, and this is called
                // from the UI thread (`crate::cpu`). Memoized hits never reach
                // the scan, so this is cheap.
                let (lo, hi) =
                    crate::cpu::install(|| crate::tone::frame_bounds(frame, clip, region));
                Curve::linear(lo, hi)
            }
        }
    }

    /// **How** pane `idx`'s own tone window is found, ignoring "Share clip" —
    /// the precedence every consumer (the live render, the hover preview, the
    /// export) reads, so none restates it: a manual curve, else global
    /// statistics, else the frame's own bounds under its clip and region.
    pub(super) fn own_window(&self, idx: usize) -> ToneWindow {
        if let Some(curve) = self.manual_curve(idx) {
            return ToneWindow::Fixed(curve);
        }
        // Bits turned off: the kept bits' range, over global statistics, the
        // clip and a region alike.
        let v = self.visual(idx);
        if v.tone.bits_off != 0 && !v.contrast.full_range() && self.media_is_integer(idx) {
            return ToneWindow::Frame {
                clip: crate::tone::Stretch::Bits(!v.tone.bits_off),
                region: None,
            };
        }
        if let Some((lo, hi)) = self.global_bounds(idx) {
            return ToneWindow::Fixed(Curve::linear(lo, hi));
        }
        ToneWindow::Frame {
            clip: crate::tone::stretch(self.visual(idx).contrast, &self.visual(idx).tone),
            region: self.tone_region(idx),
        }
    }

    /// Whether pane `idx` takes its tone from the Control media ("Share clip",
    /// which an operator tone — doing its own contrast — ignores).
    pub(super) fn shares_control_tone(&self, idx: usize) -> bool {
        let v = self.visual(idx);
        !v.contrast.full_range() && v.tone.share_clip
    }

    /// Pane `idx`'s manual tone curve, when it has one and its tone uses it (not
    /// an operator tone, which does its own contrast).
    pub(super) fn manual_curve(&self, idx: usize) -> Option<Curve> {
        let v = self.visual(idx);
        v.tone.curve.filter(|_| !v.contrast.full_range())
    }

    /// Pane `idx`'s **global statistics** bounds — `[min, max]` over every frame
    /// of its media in memory — when its tone uses them: a non-operator tone
    /// with "Global statistics" on and no region to restrict it (a region is the
    /// more specific request, as it is over the clip). `None` otherwise, or while
    /// nothing is resident. A fold over memoized per-frame extents, so cheap
    /// enough for `tone_sig` to call every frame.
    ///
    /// With the clip on, an integer media clips the **summed** level counts of
    /// those frames (`drive_global_clips`) at the clip's percentile instead;
    /// until all are counted (`CountsSum::ready`) it answers `None`, so the
    /// pane keeps its own clip. A float media keeps min/max.
    pub(super) fn global_bounds(&self, idx: usize) -> Option<(f32, f32)> {
        let v = self.visual(idx);
        if v.contrast.full_range() || !v.tone.global || self.tone_region(idx).is_some() {
            return None;
        }
        if self.wants_global_clip(idx) {
            // Until every frame in memory is counted the pane keeps its own
            // clip — what it showed before — rather than passing through the
            // min/max on its way to the global clip.
            let sum = &self.panes[idx].global_counts;
            return sum
                .ready()
                .then(|| sum.clip_bounds(v.tone.clip.percent))
                .flatten();
        }
        self.panes[idx].media.resident_extent()
    }

    /// Pane `idx`'s **global statistics extent** — `[min, max]` over every
    /// frame of its media in memory — whenever its tone uses global statistics
    /// (clip or not): what the histogram's axis spans, so it holds still while
    /// a sequence plays.
    pub(super) fn global_extent(&self, idx: usize) -> Option<(f32, f32)> {
        let v = self.visual(idx);
        if v.contrast.full_range() || !v.tone.global || self.tone_region(idx).is_some() {
            return None;
        }
        self.panes[idx].media.resident_extent()
    }

    /// Whether pane `idx`'s Global statistics clip: on, with the clip on, over
    /// integer samples (`media_is_integer`).
    pub(super) fn wants_global_clip(&self, idx: usize) -> bool {
        let v = self.visual(idx);
        !v.contrast.full_range()
            && v.tone.global
            && v.tone.clip.enabled
            && self.tone_region(idx).is_none()
            && self.media_is_integer(idx)
    }

    /// Whether pane `idx`'s media holds integer samples, judged by the frame it
    /// shows (the first in memory before that is decoded).
    pub(super) fn media_is_integer(&self, idx: usize) -> bool {
        let m = &self.panes[idx].media;
        m.resident(self.frame_disp(idx))
            .or_else(|| m.resident_frames_all().into_iter().next())
            .is_some_and(|f| !f.is_float())
    }

    /// Keep each Global statistics clip's summed counts in step with the frames
    /// in memory: add frames whose counts landed, drop evicted ones, and ask the
    /// counts worker for those still missing. A pane that stops clipping
    /// globally frees its sum.
    pub(super) fn drive_global_clips(&mut self) {
        let landed: HashSet<u64> = self
            .work
            .counts
            .drain()
            .into_iter()
            .map(|(id, ())| id)
            .collect();
        for i in 0..self.panes.len() {
            let id = self.panes[i].id;
            if !self.wants_global_clip(i) {
                if !self.panes[i].global_counts.is_empty() || self.panes[i].global_seen.is_some() {
                    self.panes[i].global_counts = Default::default();
                    self.panes[i].global_seen = None;
                    self.work.counts.cancel(id);
                }
                continue;
            }
            let residency = self.panes[i].media.residency();
            if self.panes[i].global_seen == Some(residency) && !landed.contains(&id) {
                continue;
            }
            let frames = self.panes[i].media.resident_frames_all();
            self.panes[i].global_counts.sync(&frames);
            self.panes[i].global_seen = Some(residency);
            if self.work.counts.in_flight(id) {
                continue;
            }
            // A batch at a time, so the clip follows as the counts land.
            let missing: Vec<_> = frames
                .into_iter()
                .filter(|f| f.level_counts_pending())
                .take(COUNTS_BATCH)
                .collect();
            // The next batch is asked for when this one lands (`landed`).
            if !missing.is_empty() {
                self.work.counts.request(id, missing);
            }
        }
    }

    /// The region pane `idx`'s display bounds are computed over, or `None` for
    /// the whole frame. **Policy, not maths** — the maths is `tone::frame_bounds`
    /// — and the export snapshots the result of this same method
    /// (`export_ui::export_pane`) rather than restating the precedence:
    ///
    /// 1. an **export crop** switched to Local, while the Export panel is open,
    ///    so the live view previews the region-restricted tone the export
    ///    composites;
    /// 2. else the pinned **stats region**, when this pane has region-tone on;
    /// 3. else nothing.
    ///
    /// The full-range tones are excluded throughout: the operators (LUT_ALPHA /
    /// Boost) run over the whole image with their own contrast, and Raw shows
    /// the samples untouched.
    pub(super) fn tone_region(&self, idx: usize) -> Option<media::Zone> {
        if self.visual(idx).contrast.full_range() {
            return None;
        }
        let rect = match self.export.region {
            Some(reg) if self.export.show && self.export.local => reg,
            _ if self.panes[idx].region_tone => self.stats_region?,
            _ => return None,
        };
        // Both are drawn square to the screen: the pixels they cover are the
        // ones under the outline on this pane as oriented for the frame it is
        // about to show (`zone_at`).
        Some(self.zone_at(idx, rect, self.stage_target(idx)))
    }

    /// The Control media's currently shown frame (its pane index + `Arc`), if
    /// resident. The source of the shared bounds for any "Share clip" pane.
    fn control_frame(&self) -> Option<(usize, std::sync::Arc<media::FrameData>)> {
        if self.panes.is_empty() {
            return None;
        }
        let c = self.control.min(self.panes.len() - 1);
        let f = self.frame_disp(c);
        self.panes[c].media.resident(f).map(|fr| (c, fr))
    }

    /// A cheap identity key for the Control media's shown frame (pane index +
    /// frame `Arc` pointer), used by `tone_sig` so a "Share clip" pane re-renders
    /// when the Control navigates or reloads.
    pub(super) fn control_frame_key(&self) -> Option<(usize, usize)> {
        self.control_frame()
            .map(|(c, fr)| (c, std::sync::Arc::as_ptr(&fr) as usize))
    }

    /// The Control media's own tone curve for its current frame, applied to any
    /// pane with "Share clip" on. `None` when the Control frame isn't resident
    /// yet (the pane then falls back to its own tone).
    pub(super) fn control_curve(&self) -> Option<Curve> {
        let (c, fr) = self.control_frame()?;
        Some(self.own_tone_curve(c, &fr))
    }

    /// Ensure the tinted overlay texture for pane `idx` is current, returning it
    /// to draw over the pane's image. The overlay config is the pane's
    /// *effective* one (`visual(idx).overlay` — shared when tone-synced); the mask is
    /// taken from the referenced pane at its currently shown frame, and the
    /// tinted texture is cached in `Pane.overlay_tex`. Returns `None` when
    /// there's no overlay (or it's hidden), the mask pane is gone, or this is itself
    /// a mask pane — or the overlay's own source: a tone-synced overlay reaches every
    /// synced pane, its source included, and a mask tinted over itself is noise.
    ///
    /// The mask is decoded on demand here, so the overlay works even when the
    /// mask pane itself isn't drawn (hidden in the manager, or just reloaded).
    /// While the frame decodes, the last overlay texture keeps showing.
    pub(super) fn prepare_overlay(&mut self, ctx: &egui::Context, idx: usize) -> Option<TextureId> {
        if self.panes[idx].media.is_mask() {
            return None; // don't tint an overlay onto a mask pane itself
        }
        let ov = self
            .visual(idx)
            .overlay
            .filter(|o| o.shown && o.src_id != self.panes[idx].id)?;
        let (src_id, color, opacity) = (ov.src_id, ov.color, ov.opacity);
        let src = self.panes.iter().position(|p| p.id == src_id)?;
        let f = self.frame_disp(src);
        let Some(frame) = self.panes[src].media.resident(f) else {
            // Not decoded yet: request it and keep the previous overlay texture.
            self.request(src, f);
            return self.panes[idx].overlay_tex.as_ref().map(|t| t.image.id());
        };
        // Never stretch a mismatched overlay onto the base: if the source frame's
        // size differs from this pane's current frame, skip drawing it. (A newly
        // selected mismatched source is rejected up front with an error popup, so
        // this only guards later per-frame size drift in a sequence.)
        if frame.size != self.disp_size(idx) {
            return None;
        }
        // An overlay is never decimated (it must line up 1:1 with the base
        // image), so one too large for the backend simply isn't drawn — the
        // same silent skip as the size mismatch above, rather than an assert
        // inside the upload.
        let side = max_side(ctx);
        if frame.size[0] > side || frame.size[1] > side {
            return None;
        }
        self.panes[src].media.touch(f, self.clock); // keep it hot so it isn't evicted

        let rgb = [color.r(), color.g(), color.b()];
        let alpha = (opacity.clamp(0.0, 1.0) * 255.0) as u8;

        let need = match &self.panes[idx].overlay_tex {
            Some(t) => t.shown != f,
            None => true,
        };
        if need {
            let mut buf = Vec::new();
            // A boolean mask tints where true; any other single-channel image
            // tints by normalised intensity; a colour image draws its own colours
            // with pure black keyed out (§9).
            if frame.color_channels() == 3 {
                frame.render_color_rgba(alpha, &mut buf);
            } else if frame.is_mask() {
                frame.render_mask_rgba(rgb, alpha, &mut buf);
            } else {
                frame.render_intensity_rgba(rgb, alpha, &mut buf);
            }
            let img = ColorImage::from_rgba_unmultiplied(frame.size, &buf);
            // Overlay textures don't tone-map (sig 0) and aren't decimated (step 1);
            // `disp_size` never reads the overlay slot, so its size is unused.
            let name = format!("ov{}_{}", idx, src_id);
            set_cached_tex(
                &mut self.panes[idx].overlay_tex,
                ctx,
                name,
                img,
                f,
                frame.size,
                0,
                1,
            );
        }
        Some(self.panes[idx].overlay_tex.as_ref().unwrap().image.id())
    }
}

/// The largest texture side the render backend accepts — `GL_MAX_TEXTURE_SIZE`
/// on the glow path (16384 on the software GL a VNC session runs on), as egui
/// reports it. eframe refreshes it every frame from the painter; until it has,
/// egui's own conservative default stands, which only ever over-decimates.
pub(super) fn max_side(ctx: &egui::Context) -> usize {
    match ctx.input(|i| i.max_texture_side) {
        0 => FALLBACK_MAX_TEXTURE_SIDE,
        n => n,
    }
}

/// Assumed texture limit should the backend report none at all. Every GL 3+ /
/// WebGL2 implementation guarantees at least this.
const FALLBACK_MAX_TEXTURE_SIDE: usize = 2048;

/// The texel count a `step`-decimated render of `size` produces — the app-side
/// name for [`media::Region::whole`]'s sizing, which is where the rule lives
/// (every `step`-th sample on each axis, so a partial last step still lands).
pub(super) fn decimated_size(size: [usize; 2], step: usize) -> [usize; 2] {
    media::Region::whole(size, step).out
}

/// The decimation step for a pane's whole-image texture — `want_step`'s decision
/// as a pure function, so it can be pinned headlessly (see the doc comment there
/// for why the two operator arms differ).
///
/// `ops` is whether the proprietary operators run on this pane, `setting` the
/// **Adaptive rendering** config flag, and `adaptive` whether `roi_plan` actually
/// engaged for this pane this update — i.e. whether a viewport region is being
/// staged over the base.
pub(super) fn base_texture_step(
    size: [usize; 2],
    stage_step: usize,
    max_side: usize,
    ops: bool,
    setting: bool,
    adaptive: bool,
) -> usize {
    match (ops, setting) {
        // Decimating an operator's input changes its output, so outside adaptive
        // mode a heavy pane stays at full resolution and `stage` refuses an
        // oversized upload rather than decimating it.
        (true, false) => 1,
        // A region is carrying the sharp pixels: take the cheap base.
        (true, true) if adaptive => roi::base_step(stage_step, size, max_side, true),
        // No region over it. Only accept a reduced base where full resolution
        // could not be uploaded at all; otherwise this pane renders classically.
        (true, true) if texture_fit_step(size, max_side) > 1 => {
            roi::base_step(stage_step, size, max_side, true)
        }
        (true, true) => 1,
        (false, _) if adaptive => roi::base_step(stage_step, size, max_side, false),
        (false, _) => stage_step.max(texture_fit_step(size, max_side)),
    }
}

/// The smallest decimation step that brings `size` within `max_side` on both
/// axes — 1 when it already fits.
pub(super) fn texture_fit_step(size: [usize; 2], max_side: usize) -> usize {
    if max_side == 0 {
        return 1;
    }
    size[0].max(size[1]).div_ceil(max_side).max(1)
}

/// Fold optional display bounds into a `tone_sig` hash, by bit pattern.
fn hash_bounds(b: Option<(f32, f32)>, h: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    b.map(|(lo, hi)| (lo.to_bits(), hi.to_bits())).hash(h);
}

/// The message a pane shows when its image can't be made into a texture at all.
fn too_large_msg(size: [usize; 2], max_side: usize) -> String {
    t!(
        "error.image_too_large",
        w = size[0],
        h = size[1],
        limit = max_side
    )
    .into_owned()
}

/// Set (or create) a cached texture slot from a freshly rendered image, tagging
/// it with the frame it shows and its tone signature. Shared by the pane image,
/// the tinted overlay, and the off-thread render upload, so the set-or-create
/// dance (and the `NEAREST` filtering the tool depends on) lives in one place.
#[allow(clippy::too_many_arguments)]
fn set_cached_tex(
    slot: &mut Option<CachedTex>,
    ctx: &egui::Context,
    name: String,
    img: ColorImage,
    shown: usize,
    size: [usize; 2],
    sig: u64,
    step: usize,
) {
    let opts = TextureOptions::NEAREST;
    // Reuse the egui-managed handle when there is one, so a playback run doesn't
    // allocate a texture per frame. A slot left holding a *GPU* texture (the
    // backend gave up mid-session, or this pane shrank below the GPU threshold)
    // is replaced wholesale — it has no handle to write into, and dropping it
    // releases its registration.
    match slot {
        Some(CachedTex {
            image: TexImage::Managed(handle),
            ..
        }) => write_texture(handle, img, opts),
        _ => {
            *slot = Some(CachedTex {
                image: TexImage::Managed(ctx.load_texture(name, img, opts)),
                shown,
                size,
                sig,
                step,
                retired: 0,
            });
            return;
        }
    }
    let t = slot.as_mut().expect("just matched a populated slot");
    t.shown = shown;
    t.size = size;
    t.sig = sig;
    t.step = step;
    t.retired = 0; // new contents, not yet on screen
}

/// The share of a pane's render worker rendering every playback step may
/// take for `render_ahead` to do so rather than render the commits' stride.
const RENDER_EVERY_STEP_LOAD: f32 = 0.6;

/// The fewest frames per pane `render_ahead` keeps ahead of playback.
const RENDER_AHEAD_MIN: usize = 2;
/// The most — each is a texture per pane (two with a region), so this bounds
/// the memory as much as [`AHEAD_BYTES`] does.
const RENDER_AHEAD_CAP: usize = 8;
/// Texture memory all panes' frames rendered ahead may take together.
const AHEAD_BYTES: usize = 256 << 20;

/// What one staging pass of `refresh_textures` came to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Staged {
    /// Some on-screen pane is still decoding or rendering its target.
    NotReady,
    /// Every pane holds its target (committed, unless the pass was told not to).
    Ready,
    /// Committed, and the commit was a playback step.
    Stepped,
}

/// Write `img` into an existing texture. Into its existing storage when the
/// size matches — a *partial* update covering the whole texture, which egui_glow
/// turns into `glTexSubImage2D` — rather than `set`, which it turns into
/// `glTexImage2D`: that discards the storage and allocates it anew on every
/// write, and the paint after an update that uploaded a mere 2.3 MiB took ~10 ms
/// against ~4 ms after none. A size change still re-specifies it.
pub(super) fn write_texture(handle: &mut TextureHandle, img: ColorImage, opts: TextureOptions) {
    if handle.resolution() == img.resolution() {
        handle.set_partial([0, 0], img, opts);
    } else {
        handle.set(img, opts);
    }
}

/// How many frames per pane to prefetch, adapting to how slow decoding actually
/// is. `PLAY_PREFETCH` is the floor; above it the depth is the **lead** a frame
/// needs: asked for `latency` before it is due, i.e. `latency ÷ interval`
/// frames ahead, + 1 slack — stretched by `panes ÷ workers` when the panes
/// outnumber the workers and so queue behind each other. Not divided by the
/// workers otherwise: they shorten no single decode (pages of one file now
/// decode side by side, so a deeper queue is what keeps them all busy).
/// `latency <= 0` (no measurement yet) → the floor.
fn prefetch_depth(latency_secs: f32, fps: f32, workers: usize, panes: usize) -> usize {
    if latency_secs <= 0.0 || panes == 0 {
        return PLAY_PREFETCH;
    }
    let interval = 1.0 / fps.max(0.1);
    let queueing = (panes as f32 / workers.max(1) as f32).max(1.0);
    let need = (latency_secs / interval * queueing).ceil() as usize + 1;
    need.clamp(PLAY_PREFETCH, PREFETCH_CAP)
}

/// The deepest playback prefetch per pane.
const PREFETCH_CAP: usize = 12;

/// Flatten per-pane prefetch frame lists into dispatch order, round-robin **by
/// distance**: every pane's nearest frame first, then every pane's next, and so
/// on. On the single shared decode queue this stops one pane's whole burst from
/// starving the pane that gates the lock-step commit (`prefetch_playback`).
fn interleave_prefetch(plans: &[(usize, Vec<usize>)]) -> Vec<(usize, usize)> {
    let max_len = plans.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    let mut out = Vec::with_capacity(plans.iter().map(|(_, v)| v.len()).sum());
    for k in 0..max_len {
        for (i, frames) in plans {
            if let Some(&f) = frames.get(k) {
                out.push((*i, f));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        base_texture_step, decimated_size, interleave_prefetch, prefetch_depth, texture_fit_step,
        write_texture, PLAY_PREFETCH,
    };
    use eframe::egui;

    /// Writing a frame into a texture of its size updates the storage in place
    /// — a partial delta at the origin, which egui_glow uploads with
    /// `glTexSubImage2D` — instead of re-specifying it (a whole delta, i.e.
    /// `glTexImage2D`, which reallocates and measured several ms a paint); a
    /// write of another size still re-specifies it.
    #[test]
    fn a_same_size_write_updates_the_texture_in_place() {
        let ctx = egui::Context::default();
        let img = |w, h| egui::ColorImage::filled([w, h], egui::Color32::WHITE);
        let opts = egui::TextureOptions::NEAREST;
        let mut h = ctx.load_texture("t", img(4, 3), opts);
        let deltas = |ctx: &egui::Context| {
            let mut d = ctx.tex_manager().write().take_delta();
            d.free.clear();
            std::mem::take(&mut d.set)
        };
        deltas(&ctx);
        write_texture(&mut h, img(4, 3), opts);
        let d = deltas(&ctx);
        assert_eq!(d.len(), 1);
        assert_eq!(
            d.values().next().unwrap()[0].pos,
            Some([0, 0]),
            "re-specified instead of updated"
        );
        write_texture(&mut h, img(5, 3), opts);
        let d = deltas(&ctx);
        assert_eq!(d.values().next().unwrap()[0].pos, None);
        assert_eq!(h.resolution(), [5, 3]);
    }

    /// An operator pane whose `roi_plan` declined must fall back to the classic
    /// full-resolution render, not sit on the `BASE_MAX`-capped base with nothing
    /// over it. Taking the cap on the *setting* alone left a 3000x4096 LUT_ALPHA /
    /// details pane showing a 188x256 base magnified over the whole cell for every
    /// zoom below the engagement point, while the same pane on Linear was perfect.
    #[test]
    fn an_operator_pane_without_a_region_renders_full_resolution() {
        let fits = [3000, 4096]; // well inside a 16384 backend
        let huge = [25000, 25000]; // cannot be uploaded at step 1

        // Setting on, plan declined, image fits: the classic full-resolution
        // render, exactly as with the setting off.
        assert_eq!(base_texture_step(fits, 1, 16384, true, true, false), 1);
        assert_eq!(base_texture_step(fits, 1, 16384, true, false, false), 1);

        // The one case the reduced base exists for: full resolution could not be
        // uploaded at all, so a blurry pane beats an undisplayable one.
        assert!(texture_fit_step(huge, 16384) > 1);
        assert!(base_texture_step(huge, 1, 16384, true, true, false) > 1);

        // With a region carrying the sharp pixels, the cheap base is taken.
        assert!(base_texture_step(fits, 1, 16384, true, true, true) > 1);

        // A plain pane is unaffected either way, and was never blurry here.
        assert_eq!(base_texture_step(fits, 1, 16384, false, true, false), 1);
        assert_eq!(base_texture_step(fits, 1, 16384, false, false, false), 1);
    }

    /// Depth is the floor until a latency is known, grows with slow decode / more
    /// panes, shrinks with more workers, and never leaves the `[floor, 8]` band.
    #[test]
    fn prefetch_depth_adapts_and_clamps() {
        // No measurement yet → floor, regardless of panes.
        assert_eq!(prefetch_depth(0.0, 30.0, 4, 6), PLAY_PREFETCH);
        // Fast decode (2 ms) at 30 fps stays at the floor.
        assert_eq!(prefetch_depth(0.002, 30.0, 4, 2), PLAY_PREFETCH);
        // Slow decode (40 ms) at 30 fps with 4 panes / 2 workers pushes above it.
        assert!(prefetch_depth(0.040, 30.0, 2, 4) > PLAY_PREFETCH);
        // Never exceeds the cap even when pathologically slow.
        assert_eq!(prefetch_depth(5.0, 30.0, 1, 8), super::PREFETCH_CAP);
        // More workers reduce (or hold) the depth for the same work.
        assert!(prefetch_depth(0.040, 30.0, 6, 4) <= prefetch_depth(0.040, 30.0, 2, 4));
        // One pane, 30 ms pages at 120 fps: a page is asked for 3.6 frames
        // before it is due, so 5 ahead — however many workers share them.
        assert_eq!(prefetch_depth(0.030, 120.0, 4, 1), 5);
        assert_eq!(prefetch_depth(0.030, 120.0, 8, 1), 5);
    }

    /// Dispatch is round-robin by prefetch distance, and panes whose lists run
    /// short simply drop out of later rounds (no padding, no reordering).
    #[test]
    fn prefetch_interleaves_by_distance() {
        // Pane 0 wants 3 frames, pane 1 wants 2, pane 2 wants 3.
        let plans = vec![
            (0, vec![10, 11, 12]),
            (1, vec![20, 21]),
            (2, vec![30, 31, 32]),
        ];
        assert_eq!(
            interleave_prefetch(&plans),
            vec![
                (0, 10),
                (1, 20),
                (2, 30), // distance 1: all panes
                (0, 11),
                (1, 21),
                (2, 31), // distance 2: all panes
                (0, 12),
                (2, 32), // distance 3: pane 1 has dropped out
            ]
        );
    }

    /// An empty plan set (or all-empty lists) yields nothing.
    #[test]
    fn prefetch_interleave_handles_empty() {
        assert!(interleave_prefetch(&[]).is_empty());
        assert!(interleave_prefetch(&[(0, vec![]), (1, vec![])]).is_empty());
    }

    /// The whole point of the clamp: whatever the step, the texture the backend
    /// is handed fits inside its limit. Checked across a spread of sizes rather
    /// than the one that prompted it, since the arithmetic is the risk (a
    /// `floor` here silently leaves the texture one texel too wide).
    #[test]
    fn the_fit_step_always_brings_a_frame_within_the_limit() {
        for &limit in &[2048usize, 4096, 8192, 16384] {
            for &side in &[
                1usize, 100, 2047, 2048, 2049, 5000, 16384, 16385, 25000, 100_000,
            ] {
                let size = [side, side / 2 + 1];
                let step = texture_fit_step(size, limit);
                let out = decimated_size(size, step);
                assert!(
                    out[0] <= limit && out[1] <= limit,
                    "{side} at limit {limit}: step {step} -> {out:?}"
                );
                // …and no more decimation than that needs.
                if step > 1 {
                    let looser = decimated_size(size, step - 1);
                    assert!(
                        looser[0] > limit || looser[1] > limit,
                        "{side} at limit {limit}: step {step} is one more than needed"
                    );
                }
            }
        }
    }

    /// An image that already fits is left alone — crossing into the clamp must
    /// not disturb the full-resolution band the display staging depends on.
    #[test]
    fn a_frame_within_the_limit_is_not_decimated() {
        assert_eq!(texture_fit_step([16384, 16384], 16384), 1);
        assert_eq!(texture_fit_step([5000, 5000], 16384), 1);
        assert_eq!(texture_fit_step([1, 1], 16384), 1);
        // 25000² over a 16384 limit: every other sample, ~12500² of texture.
        assert_eq!(texture_fit_step([25000, 25000], 16384), 2);
        assert_eq!(decimated_size([25000, 25000], 2), [12500, 12500]);
        // A degenerate limit can't divide by zero.
        assert_eq!(texture_fit_step([100, 100], 0), 1);
    }
}
