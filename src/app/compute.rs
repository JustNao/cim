//! Compute panes: generated media derived from other panes (mean / median / std of a
//! stack, per-pixel add / subtract of two, the FFT spectrum of one). Holds the recompute engine and the
//! auto-refresh signature check; the in-pane form is canvas/compute_ui.rs.
//!
//! A reduction is a still. A binary op or an FFT is a **generated sequence**
//! (`Media::Computed`): one `A ± B` (or spectrum-of-A) frame per timeline
//! position, computed from
//! whatever input frames are in memory — the shown frame first, queued urgent,
//! then the rest a few jobs at a time (`drive_binary_compute`). Its frames sit in
//! the shared frame cache like any decoded frame, so they count against the
//! cache budget and are evicted by the same LRU.
//!
//! **Nothing is computed on the UI thread** (§17): every result — a
//! reduction, one frame of a generated sequence, a Surface build — is a job on
//! the one Compute worker (`Workers::compute`, a `KeyedWorker` keyed by pane
//! and [`JobKey`]). The UI thread gathers the input frames (`Arc`s), queues the
//! job and installs what lands (`drain_compute`, at the top of
//! `refresh_auto_compute`); the last result stays up meanwhile. The shown
//! frame's job jumps the queue, so the fill never delays what is on screen.
//!
//! A **Surface** pane is the odd one out: it derives no image, but shows one
//! source's current frame as a 3D height field — its state and refresh live in
//! `app/surface.rs`, its drawing in canvas/surface_ui.rs.
//!
//! A Compute result is itself a valid source, so panes chain: reduce a sequence
//! to its mean, subtract that mean from the sequence, then take the std of the
//! difference. Chains recompute in dependency order (`refresh_auto_compute`)
//! and can't be wired into a cycle (`compute_sources` / `compute_source_id`,
//! both gated on `depends_on`).

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::*;

/// How many fill frames one generated sequence may have queued on the Compute
/// worker at a time. Small, so a pane closing or rebuilt leaves little queued
/// work behind and other panes' jobs interleave; the shown frame never waits on
/// them (it is queued urgent).
const FILL_QUEUE: usize = 4;

/// Which of a pane's Compute jobs a result answers (the worker's key is
/// `(pane id, JobKey)`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum JobKey {
    /// A Mean / Median / Std of the source's resident frames.
    Reduce,
    /// Frame `k` of a generated sequence (Add / Sub / FFT).
    Frame(usize),
    /// A Surface pane's grid and cells.
    Surface,
}

/// One job of the Compute worker. It owns its inputs (`Arc`ed frames), so the
/// UI thread can go on while it runs.
pub(super) enum ComputeJob {
    Reduce {
        kind: Reduce,
        frames: Vec<Arc<media::FrameData>>,
        /// The result's media name and status line, set when it was asked for.
        name: String,
        status: String,
    },
    Frame {
        kind: Reduce,
        opts: media::GenOpts,
        a: Arc<media::FrameData>,
        b: Option<Arc<media::FrameData>>,
    },
    Surface(super::surface::SurfaceJob),
}

pub(super) enum ComputeDone {
    Reduce {
        frame: Option<media::FrameData>,
        name: String,
        status: String,
    },
    Frame(Option<media::FrameData>),
    Surface(super::surface::SurfaceBuilt),
}

/// Run one [`ComputeJob`] (on the Compute worker's thread, its parallel parts
/// on the CPU pool).
pub(super) fn run_compute(job: ComputeJob) -> ComputeDone {
    crate::cpu::install(|| match job {
        ComputeJob::Reduce {
            kind,
            frames,
            name,
            status,
        } => ComputeDone::Reduce {
            frame: media::reduce_frames(&frames, kind),
            name,
            status,
        },
        ComputeJob::Frame { kind, opts, a, b } => {
            ComputeDone::Frame(media::generate_frame(kind, opts, &a, b.as_deref()))
        }
        ComputeJob::Surface(j) => ComputeDone::Surface(super::surface::build_surface(j)),
    })
}

/// Whether a generated frame of `kind` can be made from `a` (and `b`): the
/// binary ops need two frames of one shape. Checked before queuing, so a
/// mismatch is reported at once instead of queuing jobs that fail.
fn combines(kind: Reduce, a: &media::FrameData, b: Option<&media::FrameData>) -> bool {
    match b {
        Some(b) if kind.is_binary() => a.size == b.size && a.channels == b.channels,
        None => !kind.is_binary(),
        Some(_) => true,
    }
}

impl CimApp {
    /// Panes usable as a Compute source for pane `idx` under `kind`: any pane
    /// except the pane itself and anything that (transitively) already depends
    /// on it, since that would close a recompute cycle. The binary ops accept
    /// stills — a mean/median/std result among them — while the reductions need a
    /// real stack, so they also require ≥2 frames; an add/sub result is a
    /// sequence, so it feeds either. A Surface or an FFT takes any single frame
    /// that isn't a mask; a Surface pane (no image of its own) is never a source.
    pub(super) fn compute_sources(&self, idx: usize, kind: Reduce) -> Vec<(u64, String)> {
        let me = self.panes[idx].id;
        self.panes
            .iter()
            .enumerate()
            .filter(|(_, p)| p.id != me && !self.depends_on(p.id, me))
            .filter(|(_, p)| !p.compute.as_ref().is_some_and(|c| c.kind.is_surface()))
            .filter(|(_, p)| match kind {
                Reduce::Surface | Reduce::Fft | Reduce::Divide => !p.media.is_mask(),
                k if k.is_binary() => true,
                _ => p.media.frame_count() > 1,
            })
            .map(|(i, p)| (p.id, self.pane_name(i)))
            .collect()
    }

    // ---- compute panes ---------------------------------------------------
    pub(super) fn pane_idx(&self, id: u64) -> Option<usize> {
        self.panes.iter().position(|p| p.id == id)
    }

    /// The Compute sources of pane `id`, if it is a Compute pane.
    fn compute_inputs(&self, id: u64) -> [Option<u64>; 2] {
        match self
            .pane_idx(id)
            .and_then(|i| self.panes[i].compute.as_ref())
        {
            Some(c) => [c.source_id, c.source_b],
            None => [None, None],
        }
    }

    /// Whether pane `id` reads pane `target`, directly or through a chain of
    /// Compute panes. `id == target` counts (a pane trivially depends on
    /// itself), so this doubles as the self-source check. The walk is bounded by
    /// the pane count, so even a cycle wired in from a stale view command can't
    /// spin here.
    fn depends_on(&self, id: u64, target: u64) -> bool {
        let mut seen: Vec<u64> = Vec::new();
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            if cur == target {
                return true;
            }
            if seen.contains(&cur) {
                continue;
            }
            seen.push(cur);
            stack.extend(self.compute_inputs(cur).into_iter().flatten());
        }
        false
    }

    /// Build the `compute:<kind>:<srcs>` view-command token for Compute pane
    /// `p`, or `None` if a source is no longer open (a dangling index would
    /// replay wrong). Sources are emitted as **pane indices** (0-based over the
    /// whole pane list), matching the positional per-pane flags. (No `@` prefix:
    /// a leading `@` is PowerShell's splatting operator and would mangle the arg.)
    pub(super) fn compute_token(&self, p: &Pane) -> Option<String> {
        let c = p.compute.as_ref()?;
        let a = self.pane_idx(c.source_id?)?;
        let srcs = if c.kind.is_binary() {
            let b = self.pane_idx(c.source_b?)?;
            format!("{a},{b}")
        } else {
            a.to_string()
        };
        if c.kind.is_surface() {
            let opts = c.surface.opts.token();
            if !opts.is_empty() {
                return Some(format!("compute:surface:{srcs}:{opts}"));
            }
        }
        if c.kind == Reduce::Fft && c.fft != crate::fft::FftView::default() {
            return Some(format!("compute:fft:{srcs}:{}", c.fft.token()));
        }
        if c.kind == Reduce::Divide {
            return Some(format!("compute:div:{srcs}:{}", c.div.token()));
        }
        Some(format!("compute:{}:{}", c.kind.token(), srcs))
    }

    /// Whether pane `idx` is a Compute pane still showing its form (not yet
    /// computed): its image is only a placeholder, so no region or line is
    /// drawn or edited on it.
    pub(super) fn shows_compute_form(&self, idx: usize) -> bool {
        self.panes
            .get(idx)
            .and_then(|p| p.compute.as_ref())
            .is_some_and(|c| !c.computed)
    }

    /// Send Compute pane `idx` back to its form (the header's **Modify**), its
    /// mode and sources as they were, to change them: nothing refreshes it
    /// until **Compute** is pressed again, and a job on its way is dropped so it
    /// can't land a result over the form.
    pub(super) fn modify_compute(&mut self, idx: usize) {
        let id = self.panes[idx].id;
        self.work.compute.cancel_where(|&(p, _)| p == id);
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.computed = false;
            c.armed = false;
            c.filling = false;
            c.status.clear();
        }
    }

    /// Add a new, *unconfigured* Compute pane (from the toolbar "Compute"
    /// button). It shows the in-pane config form (mode + source pickers + a
    /// Compute button); the result appears once that button computes it.
    pub(super) fn add_compute_pane(&mut self) {
        let was_empty = self.panes.is_empty();
        self.add_pane(
            media::Media::still("Compute".into(), media::placeholder_frame()),
            Source::Computed,
        );
        let i = self.panes.len() - 1;
        // Default source A to the previously focused pane when it can be one.
        let prev = self.current.min(i.saturating_sub(1));
        // The default mode is Mean, so only a real stack makes a usable default.
        let default_src = self
            .panes
            .get(prev)
            .filter(|p| prev != i && p.media.frame_count() > 1)
            .map(|p| p.id);
        self.panes[i].compute = Some(Compute {
            kind: Reduce::Mean,
            source_id: default_src,
            source_b: None,
            computed: false,
            armed: false, // the form's Compute button arms it
            last_sig: 0,
            filling: false,
            fill_seen: None,
            status: String::new(),
            surface: Box::default(),
            fft: Default::default(),
            div: Default::default(),
        });
        self.set_compute_tone_defaults(i);
        self.current = i;
        if was_empty {
            self.shared_view.needs_fit = true;
        }
    }

    /// Recreate a Compute pane from a view command: a fresh Compute pane with the
    /// given `kind`, its sources left unset (the caller wires them once every
    /// pane exists). Returns the new pane's index.
    pub(super) fn add_configured_compute_pane(&mut self, kind: Reduce) -> usize {
        self.add_pane(
            media::Media::still("Compute".into(), media::placeholder_frame()),
            Source::Computed,
        );
        let i = self.panes.len() - 1;
        self.panes[i].compute = Some(Compute {
            kind,
            source_id: None,
            source_b: None,
            computed: false,
            // Replayed from a view command: already configured, so it retries
            // until its sources (and any upstream Compute pane) are ready.
            armed: true,
            last_sig: 0,
            filling: false,
            fill_seen: None,
            status: String::new(),
            surface: Box::default(),
            fft: Default::default(),
            div: Default::default(),
        });
        self.set_compute_tone_defaults(i);
        i
    }

    /// Resolve a replayed source **pane index** to a stable id for Compute pane
    /// `idx`: `None` when the index is out of range, names the pane itself, or
    /// names a pane that already reads it (which would close a recompute cycle).
    pub(super) fn compute_source_id(&self, idx: usize, src: usize) -> Option<u64> {
        let me = self.panes[idx].id;
        let id = self.panes.get(src)?.id;
        (!self.depends_on(id, me)).then_some(id)
    }

    /// A Compute result is its own thing (a derived still), so it doesn't follow
    /// the shared Transformations by default — it carries its own tone: a plain
    /// Linear LUT with no clip and no share clip. The user can still opt it into
    /// the synced group or dial in a clip afterward.
    fn set_compute_tone_defaults(&mut self, i: usize) {
        self.panes[i].sync_tone = false;
        let v = &mut self.panes[i].visual;
        v.contrast = ContrastMode::Linear;
        v.tone.clip.enabled = false;
        v.tone.share_clip = false;
    }

    /// The Compute job for a mean/median/std of a source's resident frames.
    fn reduce_job(&self, source_id: Option<u64>, kind: Reduce) -> Result<ComputeJob, String> {
        let src_id = source_id.ok_or_else(|| "Pick a source sequence".to_string())?;
        let src = self
            .panes
            .iter()
            .find(|p| p.id == src_id)
            .ok_or_else(|| t!("compute.err_source_gone").into_owned())?;
        let base = src.media.name().to_string();
        let cnt = src.media.frame_count();
        let frames: Vec<std::sync::Arc<media::FrameData>> =
            (0..cnt).filter_map(|f| src.media.resident(f)).collect();
        let used = frames.len();
        if used == 0 {
            return Err(t!("compute.err_no_frames").into_owned());
        }
        let name = format!("{} · {}", kind.label(), base);
        let status = t!("compute.status_reduce", kind = kind.label(), n = used).into_owned();
        Ok(ComputeJob::Reduce {
            kind,
            frames,
            name,
            status,
        })
    }

    /// A fresh, empty generated sequence for an add / subtract of two sources
    /// or the FFT of one → (media, status). Its frames are filled in afterwards
    /// by `drive_binary_compute`, the shown one first.
    ///
    /// Result frame `k` combines the frame each input shows at timeline
    /// position `k` (`binary_input_frame`), so a **still** (one frame — a loaded
    /// image, or a mean/median/std result) pairs with every frame of a sequence.
    fn compute_binary(
        &self,
        kind: Reduce,
        opts: media::GenOpts,
        a_id: Option<u64>,
        b_id: Option<u64>,
    ) -> Result<(media::Media, String), String> {
        let slot = |id: Option<u64>, slot: &str| -> Result<usize, String> {
            let id = id.ok_or_else(|| t!("compute.err_pick", slot = slot).into_owned())?;
            self.pane_idx(id)
                .ok_or_else(|| t!("compute.err_slot_gone", slot = slot).into_owned())
        };
        let ia = slot(a_id, "A")?;
        let (name, ib) = if kind.is_binary() {
            let ib = slot(b_id, "B")?;
            let name = format!(
                "{} · {} {} {}",
                kind.label(),
                self.panes[ia].media.name(),
                kind.sign(),
                self.panes[ib].media.name()
            );
            (name, Some(ib))
        } else {
            // An FFT names its view: "FFT Phase · a.tif".
            let label = match kind {
                Reduce::Fft => format!("{} {}", kind.label(), opts.fft.label()),
                // "Divide 2^3 · a.tif".
                Reduce::Divide => format!("{} {}", kind.label(), opts.div.label()),
                _ => kind.label(),
            };
            (format!("{} · {}", label, self.panes[ia].media.name()), None)
        };
        let len = self.binary_span(ia, ib);
        let media = media::Media::computed(name, self.panes[ia].media.size(), len);
        Ok((media, String::new()))
    }

    /// How many timeline positions a generated sequence over panes `a` (and
    /// `b`) spans: the longer input's length, where a temporally unsynced input
    /// (pinned to its own frame) counts as one — the live mirror of the
    /// export's timeline.
    fn binary_span(&self, a: usize, b: Option<usize>) -> usize {
        let span = |j: usize| {
            let p = &self.panes[j];
            let count = p.media.frame_count();
            match self.time_map(j) {
                _ if !p.sync_temporal => 1,
                Some(m) => m.reach(count).min(m.len()),
                None => count,
            }
        };
        span(a).max(b.map_or(1, span)).max(1)
    }

    /// The frame input pane `j` contributes to result frame `k`: what it shows
    /// at timeline position `k` (`frame_disp`'s rule, and the export's).
    pub(super) fn binary_input_frame(&self, j: usize, k: usize) -> usize {
        let p = &self.panes[j];
        crate::tone::synced_index(
            k,
            p.media.frame_count(),
            p.sync_temporal,
            p.frame,
            self.time_map(j).map(|m| &**m),
        )
    }

    /// Whether input pane `j` has discovered far enough for result frame `k`.
    /// A synced input still discovering its length short of `k` would clamp to
    /// its last known frame (`binary_input_frame`), which is a *different*
    /// frame from the one it will show at `k` — so frame `k` must wait rather
    /// than be computed (and marked done) against the wrong input. This is what
    /// a view command's `--frame` hits: the seek discovers only the Control, so
    /// the other input is far behind the timeline when the result is built. An
    /// upstream generated sequence has reached `k` when its own inputs have.
    fn binary_input_reaches(&self, j: usize, k: usize, depth: usize) -> bool {
        let p = &self.panes[j];
        if !p.sync_temporal || self.timeline_frame(j, k) < p.media.frame_count() {
            return true;
        }
        match self.binary_inputs(j) {
            Some((_, a, b)) => {
                depth <= self.panes.len()
                    && self.binary_input_reaches(a, k, depth + 1)
                    && b.is_none_or(|b| self.binary_input_reaches(b, k, depth + 1))
            }
            None => p.media.at_end(),
        }
    }

    /// Push input pane `j`'s length discovery toward result frame `k` — the
    /// input may not be on screen, so nothing else would (`ensure_lookahead`
    /// only discovers displayed panes). Probes are header-only.
    fn discover_binary_input(&mut self, j: usize, k: usize, depth: usize) {
        if depth > self.panes.len() || self.binary_input_reaches(j, k, depth) {
            return;
        }
        match self.binary_inputs(j) {
            Some((_, a, b)) => {
                for j in std::iter::once(a).chain(b) {
                    self.discover_binary_input(j, k, depth + 1);
                }
            }
            None => self.walk_ahead(j, self.timeline_frame(j, k) + 1),
        }
    }

    /// `(kind, A pane, B pane)` of pane `i` when it is a generated-sequence
    /// Compute pane (add / subtract / FFT) whose sequence exists and whose
    /// sources are open. `B` is `None` for FFT, which reads only `A`.
    fn binary_inputs(&self, i: usize) -> Option<(Reduce, usize, Option<usize>)> {
        let c = self.panes[i].compute.as_ref()?;
        if !c.kind.is_generated() || !c.armed || !self.panes[i].media.is_computed() {
            return None;
        }
        let b = if c.kind.is_binary() {
            Some(self.pane_idx(c.source_b?)?)
        } else {
            None
        };
        Some((c.kind, self.pane_idx(c.source_id?)?, b))
    }

    /// Queue frame `k` of generated pane `i` on the Compute worker from its
    /// inputs' resident frames (`urgent`: ahead of the fill — it is on screen,
    /// or about to be). Already queued, it is only moved up when urgent.
    /// `false` when an input frame isn't resident or the two don't combine
    /// (size / channel mismatch — reported on the pane).
    fn request_binary_frame(
        &mut self,
        i: usize,
        k: usize,
        (kind, a, b): (Reduce, usize, Option<usize>),
        urgent: bool,
    ) -> bool {
        let key = (self.panes[i].id, JobKey::Frame(k));
        if self.work.compute.in_flight(key) {
            if urgent {
                self.work.compute.promote(key);
            }
            return true;
        }
        let Some(x) = self.panes[a].media.resident(self.binary_input_frame(a, k)) else {
            return false;
        };
        let y = match b {
            Some(b) => match self.panes[b].media.resident(self.binary_input_frame(b, k)) {
                Some(y) => Some(y),
                None => return false,
            },
            None => None,
        };
        if !combines(kind, &x, y.as_deref()) {
            self.set_compute_status(i, t!("compute.err_shape_mismatch").into_owned());
            return false;
        }
        let opts = self.panes[i]
            .compute
            .as_ref()
            .map_or_else(Default::default, |c| c.gen_opts());
        let job = ComputeJob::Frame {
            kind,
            opts,
            a: x,
            b: y,
        };
        if urgent {
            self.work.compute.request_urgent(key, job);
        } else {
            self.work.compute.request(key, job);
        }
        true
    }

    /// Make frame `k` of generated pane `i` resident if it can be: queue it
    /// (urgent) when its inputs are in memory, else ask for what's missing — a
    /// decode for a file-backed input, the same treatment (recursively) for an
    /// upstream generated sequence. Returns whether the frame is resident now
    /// (a queued one lands on a later update).
    fn ensure_binary_frame(&mut self, i: usize, k: usize, depth: usize) -> bool {
        if self.panes[i].media.resident(k).is_some() {
            return true;
        }
        let Some(inputs @ (_, a, b)) = self.binary_inputs(i) else {
            return false;
        };
        // A chain is at most `panes.len()` deep (no cycles), which bounds this.
        if depth > self.panes.len() || k >= self.panes[i].media.frame_count() {
            return false;
        }
        let mut ready = true;
        for j in std::iter::once(a).chain(b) {
            if !self.binary_input_reaches(j, k, 0) {
                self.discover_binary_input(j, k, 0);
                ready = false;
                continue;
            }
            let f = self.binary_input_frame(j, k);
            let have = self.panes[j].media.resident(f).is_some()
                || if self.panes[j].media.is_computed() {
                    self.ensure_binary_frame(j, f, depth + 1)
                } else {
                    self.request(j, f); // no-op for a still, deduped when in flight
                    false
                };
            ready &= have;
        }
        if ready {
            self.request_binary_frame(i, k, inputs, true);
        }
        false
    }

    /// Whether frame `k` of generated pane `i` is still on its way — queued on
    /// the Compute worker, or every missing input frame being decoded (or,
    /// upstream, generated) — so the lock-step commit should wait for it.
    /// `false` once it can't arrive: an input errored or is gone, or both
    /// inputs are resident yet don't combine (so nothing was queued).
    pub(super) fn binary_frame_expected(&self, i: usize, k: usize, depth: usize) -> bool {
        let Some((_, a, b)) = self.binary_inputs(i) else {
            return false;
        };
        if depth > self.panes.len() {
            return false;
        }
        let mut missing = false;
        for j in std::iter::once(a).chain(b) {
            if !self.binary_input_reaches(j, k, 0) {
                // Still discovering toward `k` (unless that stopped on an error).
                if self.panes[j].error.is_some() {
                    return false;
                }
                missing = true;
                continue;
            }
            let f = self.binary_input_frame(j, k);
            if self.panes[j].media.resident(f).is_some() {
                continue;
            }
            missing = true;
            let p = &self.panes[j];
            let coming = p.error.is_none()
                && if p.media.is_computed() {
                    self.binary_frame_expected(j, f, depth + 1)
                } else {
                    p.media.decode_job(f).is_some()
                };
            if !coming {
                return false;
            }
        }
        missing
            || self
                .work
                .compute
                .in_flight((self.panes[i].id, JobKey::Frame(k)))
    }

    /// Advance every generated Compute pane's sequence, in two passes, both
    /// queuing jobs on the Compute worker:
    ///
    /// 1. **The shown frame** (and the one playback is about to show) is queued
    ///    urgent — or its inputs' decode requested if they aren't in memory —
    ///    so the pane catches up wherever the timeline is, without working
    ///    through the frames before it.
    /// 2. **The fill**: every other frame whose inputs are already in memory,
    ///    walking forward from the shown frame (the way playback goes), then
    ///    back, at most [`FILL_QUEUE`] queued per pane (each landing wakes the
    ///    UI for the next). Only frames not yet computed since the sequence was
    ///    built — one the cache evicted comes back when shown, not by the
    ///    fill, or the two would chase each other.
    fn drive_binary_compute(&mut self) {
        let panes: Vec<usize> = (0..self.panes.len())
            .filter(|&i| self.binary_inputs(i).is_some())
            .collect();
        if panes.is_empty() {
            return;
        }
        // Keep each sequence as long as its inputs' (lazily discovered) timeline.
        for &i in &panes {
            if let Some((_, a, b)) = self.binary_inputs(i) {
                let span = self.binary_span(a, b);
                self.panes[i].media.grow_computed(span);
            }
        }
        // While a seek rides the frontier the shown frame is only a waypoint:
        // asking for it would full-decode every input page the seek passes
        // (which it walks by header alone), so wait for it to land.
        let seeking = self.pending_seek.is_some();
        for &i in panes.iter().filter(|_| !seeking) {
            let (shown, next) = (self.frame_disp(i), self.stage_target(i));
            self.ensure_binary_frame(i, shown, 0);
            if next != shown {
                self.ensure_binary_frame(i, next, 0);
            }
        }

        for &i in &panes {
            let Some(gen @ (_, a, b)) = self.binary_inputs(i) else {
                continue;
            };
            let id = self.panes[i].id;
            let len = self.panes[i].media.frame_count();
            let mut full = false;
            if self.panes[i].compute.as_ref().and_then(|c| c.fill_seen)
                != Some(self.fill_state(i, a, b))
            {
                let start = self.frame_disp(i).min(len - 1);
                let mut n = self.frames_queued(id);
                let inputs = || std::iter::once(a).chain(b);
                for k in (start..len).chain((0..start).rev()) {
                    if self.panes[i].media.computed_done(k)
                        || self.blank_at(i, k)
                        || self.work.compute.in_flight((id, JobKey::Frame(k)))
                        || !inputs().all(|j| self.binary_input_reaches(j, k, 0))
                    {
                        continue;
                    }
                    if !inputs().all(|j| {
                        let f = self.binary_input_frame(j, k);
                        self.panes[j].media.resident(f).is_some()
                    }) {
                        continue; // only what's already in memory
                    }
                    if n >= FILL_QUEUE {
                        full = true;
                        break;
                    }
                    if !self.request_binary_frame(i, k, gen, false) {
                        break; // a mismatch fails every frame alike; it's on the pane
                    }
                    n += 1;
                }
            } else if self.panes[i].compute.as_ref().is_some_and(|c| !c.filling) {
                continue; // nothing in memory moved since a complete pass
            }
            let seen = self.fill_state(i, a, b);
            let n = self.panes[i].media.resident_count();
            let pending = self.frames_queued(id) > 0;
            if let Some(c) = self.panes[i].compute.as_mut() {
                // A pass that queued everything is complete: the next is due
                // only once something in memory moves (a landing does).
                if !full {
                    c.fill_seen = Some(seen);
                } else {
                    c.fill_seen = None;
                }
                c.filling = full || pending;
                // Keep a mismatch report up; otherwise say how much is in memory.
                if c.status != t!("compute.err_shape_mismatch") {
                    c.status = t!("compute.status_binary", n = n).into_owned();
                }
            }
        }
    }

    /// How many frames of generated pane `id` are queued on the Compute worker.
    fn frames_queued(&self, id: u64) -> usize {
        self.work
            .compute
            .in_flight_where(|&(p, k)| p == id && matches!(k, JobKey::Frame(_)))
    }

    /// What a binary pane's fill depends on (see `Compute::fill_seen`): the
    /// data generation and residency of both inputs and of the pane, and its
    /// length. Equal snapshots mean the same frames in memory on every side.
    /// (FFT's missing `B` reads as `A` again.)
    fn fill_state(&self, i: usize, a: usize, b: Option<usize>) -> [u64; 7] {
        let part = |p: usize| [self.panes[p].render_gen, self.panes[p].media.residency()];
        let ([ga, ra], [gb, rb], [gi, ri]) = (part(a), part(b.unwrap_or(a)), part(i));
        let len = self.panes[i].media.frame_count() as u64;
        [ga, ra, gb, rb, gi, ri, len]
    }

    /// Recompute a Compute pane from current memory. A reduction queues its
    /// job (one at a time: while one runs this does nothing, and the next is
    /// asked for once it lands, from the inputs then — `refresh_auto_compute`);
    /// a generated sequence is rebuilt empty at once (cheap) and its frames
    /// queued by `drive_binary_compute`. The pane keeps its own (un-synced)
    /// tone — Linear LUT, no clip, no share clip by default (see
    /// `add_compute_pane`) — so a recompute never clobbers a look the user has
    /// since dialled in. The input signature is recorded when the work is
    /// asked for, or on failure, so auto-refresh doesn't spin.
    pub(super) fn recompute_pane(&mut self, idx: usize) {
        let Some(c) = self.panes[idx].compute.as_mut() else {
            return;
        };
        // A `B` picked earlier in the form under Add / Sub means nothing to a
        // one-source mode: drop it, so no export span, signature or dependency
        // walk counts it.
        if !c.kind.is_binary() {
            c.source_b = None;
        }
        let (kind, opts, a, b) = (c.kind, c.gen_opts(), c.source_id, c.source_b);
        if kind.is_surface() {
            self.recompute_surface(idx);
            let sig = self.compute_sig(idx);
            if let Some(c) = self.panes[idx].compute.as_mut() {
                c.last_sig = sig;
            }
            return;
        }
        // An upstream result still on its way: computing now would read its
        // placeholder. The signature is left stale, so the refresh comes back.
        if self.waits_on_source(idx) {
            return;
        }
        let id = self.panes[idx].id;
        if kind.is_generated() {
            // The old sequence's frames still queued would land in the new one.
            self.work
                .compute
                .cancel_where(|&(p, k)| p == id && matches!(k, JobKey::Frame(_)));
            match self.compute_binary(kind, opts, a, b) {
                Ok((m, status)) => self.install_result(idx, m, status, true),
                Err(msg) => self.set_compute_status(idx, msg),
            }
        } else {
            if self.work.compute.in_flight((id, JobKey::Reduce)) {
                return; // asked again once this one lands
            }
            match self.reduce_job(a, kind) {
                Ok(job) => {
                    self.work.compute.request((id, JobKey::Reduce), job);
                    if !self.panes[idx].compute.as_ref().is_some_and(|c| c.computed) {
                        self.set_compute_status(idx, t!("compute.computing").into_owned());
                    }
                }
                Err(msg) => self.set_compute_status(idx, msg),
            }
        }
        let sig = self.compute_sig(idx);
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.last_sig = sig;
        }
    }

    /// Show Compute pane `idx`'s new result `m` (a reduction's still that
    /// landed, or a fresh, empty generated sequence).
    fn install_result(&mut self, idx: usize, mut m: media::Media, status: String, generated: bool) {
        // Carry the Scale target over, so a scaled Compute pane's fresh
        // result isn't treated as a Scale change (which drops `tex`).
        let fit = self.panes[idx].media.scale_to();
        m.set_scale_to(fit);
        self.panes[idx].media = m;
        // Keep `tex`: `stage` re-renders the new result into `pending`
        // while the last frame keeps showing, so an auto-refreshing pane
        // never flashes black (nulling `tex` would blank a
        // large/off-thread render until it lands). The commit swaps in
        // the fresh frame once it's ready.
        self.frames_changed(idx, true);
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.computed = true; // switch from the config form to the result
                               // A new generated sequence is empty: hold a downstream reduction
                               // until the fill has had its go at it.
            c.filling = generated;
            c.fill_seen = None;
        }
        self.set_compute_status(idx, status);
    }

    /// Install every Compute job that landed, by pane id — a pane closed or
    /// rebuilt since had its jobs cancelled, so what is drained is current.
    fn drain_compute(&mut self) {
        for ((id, key), done) in self.work.compute.drain() {
            let Some(i) = self.pane_idx(id) else {
                continue;
            };
            match (key, done) {
                (
                    JobKey::Reduce,
                    ComputeDone::Reduce {
                        frame,
                        name,
                        status,
                    },
                ) => match frame {
                    Some(fr) => {
                        self.install_result(i, media::Media::still(name, fr), status, false)
                    }
                    None => self.set_compute_status(i, t!("compute.err_no_frames").into_owned()),
                },
                (JobKey::Frame(k), ComputeDone::Frame(fr)) => {
                    if !self.panes[i].media.is_computed() {
                        continue;
                    }
                    match fr {
                        Some(fr) => {
                            let clock = self.clock;
                            self.panes[i].media.insert(k, Arc::new(fr));
                            self.panes[i].media.touch(k, clock);
                        }
                        None => self
                            .set_compute_status(i, t!("compute.err_shape_mismatch").into_owned()),
                    }
                }
                (JobKey::Surface, ComputeDone::Surface(built)) => self.install_surface(i, built),
                _ => {}
            }
        }
    }

    /// A cheap signature of a Compute pane's inputs, so a recompute happens only
    /// when they change. Every source contributes its data generation
    /// (`render_gen`: bumped when a Compute result is rebuilt or a file
    /// reloaded — that's what propagates a recompute along a chain) and its
    /// Scale target. On top of that:
    /// - a **reduction** folds in the source's resident count, which grows as
    ///   playback decodes (or a generated sequence fills) more frames;
    /// - a **binary op** folds in how each input maps the timeline (synced, or
    ///   pinned to which frame) — but *not* the shown frame: its result is a
    ///   whole sequence, rebuilt only when what any of its frames would be
    ///   changes. Moving along the timeline just computes more of it.
    fn compute_sig(&self, idx: usize) -> u64 {
        let Some(c) = self.panes[idx].compute.as_ref() else {
            return 0;
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        c.kind.token().hash(&mut h);
        if c.kind == Reduce::Fft {
            // A new view is a new sequence (`recompute_pane` rebuilds it).
            c.fft.hash(&mut h);
        }
        if c.kind == Reduce::Divide {
            // Likewise a new divisor.
            c.div.hash(&mut h);
        }
        for id in [c.source_id, c.source_b] {
            id.hash(&mut h);
            let Some(p) = id.and_then(|id| self.pane_idx(id)).map(|i| &self.panes[i]) else {
                continue;
            };
            p.render_gen.hash(&mut h);
            p.media.scale_to().hash(&mut h);
            if c.kind.is_generated() {
                p.sync_temporal.hash(&mut h);
                self.times.rev.hash(&mut h);
                if !p.sync_temporal {
                    p.frame.hash(&mut h);
                }
            } else if !c.kind.is_surface() {
                // (A Surface follows its source's frames itself, keyed on the
                // frame shown — `drive_surfaces` — so residency is no input.)
                p.media.resident_count().hash(&mut h);
            }
        }
        h.finish()
    }

    /// Whether Compute pane `idx` should hold its recompute for an upstream
    /// Compute pane: one whose result hasn't landed yet (not computed, or a
    /// reduction on its way) — computing now would read its placeholder or the
    /// result about to be replaced — or, for a reduction, a generated sequence
    /// still filling, rather than re-reducing an ever-growing stack every
    /// update (it runs once the fill settles; the resident count then says so).
    fn waits_on_source(&self, idx: usize) -> bool {
        let Some(c) = self.panes[idx].compute.as_ref() else {
            return false;
        };
        let reduction = !c.kind.is_generated() && !c.kind.is_surface();
        [c.source_id, c.source_b]
            .into_iter()
            .flatten()
            .filter_map(|id| self.pane_idx(id))
            .any(|i| {
                let Some(src) = self.panes[i].compute.as_ref() else {
                    return false;
                };
                (src.armed && !src.computed)
                    || self
                        .work
                        .compute
                        .in_flight((self.panes[i].id, JobKey::Reduce))
                    || (reduction && src.filling)
            })
    }

    /// Whether a Compute job is still to land for pane `idx` — the Compute
    /// form keeps its button disabled meanwhile.
    pub(super) fn computing(&self, idx: usize) -> bool {
        let id = self.panes[idx].id;
        self.work.compute.in_flight_where(|&(p, _)| p == id) > 0
    }

    /// Install the Compute jobs that landed, recompute every Compute pane whose
    /// inputs changed this frame (they all refresh automatically — there is no
    /// per-pane toggle), then advance the Surfaces and the generated sequences
    /// (`drive_binary_compute`). Everything heavy is queued on the Compute
    /// worker, whose landings wake the UI for the next step.
    ///
    /// Chains are handled by iterating to a fixed point rather than by sorting:
    /// a downstream pane's signature folds in its upstream's data generation, so
    /// once the upstream recomputes the downstream is seen as stale on the next
    /// pass. A chain is at most `panes.len()` deep, which bounds the passes.
    pub(super) fn refresh_auto_compute(&mut self) {
        self.drain_compute();
        for _ in 0..self.panes.len() {
            let mut again = false;
            for i in 0..self.panes.len() {
                let Some(c) = self.panes[i].compute.as_ref() else {
                    continue;
                };
                // Only a pane the user (or a view command) has actually asked
                // to compute — an unconfigured one keeps showing its form.
                let reducing = self
                    .work
                    .compute
                    .in_flight((self.panes[i].id, JobKey::Reduce));
                if c.armed
                    && !reducing
                    && !self.waits_on_source(i)
                    && self.compute_sig(i) != c.last_sig
                {
                    self.recompute_pane(i);
                    again = true;
                }
            }
            if !again {
                break;
            }
        }
        self.drive_surfaces();
        self.drive_binary_compute();
    }

    fn set_compute_status(&mut self, idx: usize, msg: String) {
        if let Some(c) = self.panes[idx].compute.as_mut() {
            c.status = msg;
        }
    }
}
