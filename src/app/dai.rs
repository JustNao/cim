//! A pane's DAI (auxiliary per-image information, [`crate::dai`]): requesting it
//! off the UI thread when the media opens or reloads, applying what lands, and
//! the one use of it so far — the camera rotation added to the display rotation
//! (a Compute pane's taken from its sources).

use super::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl CimApp {
    /// Look for pane `i`'s DAI files in the background (`crate::dai::DaiLoader`)
    /// — or read the ones the user named for it (`Pane.dai_files`, `--dai`).
    /// A Compute pane has no files and so none. The file holding the frame on
    /// screen is read first, and while the pane has no DAI yet what is read so
    /// far is shown as it comes (`pump_dai`) — a folder may hold thousands of
    /// DAI files. A pane that already has DAI (a reload) keeps it until the
    /// new lookup lands, so the rotation doesn't flick off meanwhile.
    pub(super) fn request_dai(&mut self, i: usize) {
        let frame = self.frame_disp(i);
        let Some(p) = self.panes.get_mut(i) else {
            return;
        };
        let paths = match &p.source {
            Source::File(path, _) => vec![path.clone()],
            Source::Sequence { files, .. } => files.clone(),
            Source::Computed => return,
        };
        let start = p
            .media
            .local_file(frame)
            .and_then(|(path, _)| paths.iter().position(|q| q == path))
            .unwrap_or(0);
        let (id, sequence, named) = (p.id, p.media.is_sequence(), p.dai_files.clone());
        // The same files and named DAI as a pane whose lookup is running (a
        // replica, `-r`): take that one's, rather than read them all again
        // after it.
        let leader = self.panes.iter().find(|q| {
            q.id != id
                && self.work.dai.in_flight(q.id)
                && q.dai_files == named
                && q.media.is_sequence() == sequence
                && match &q.source {
                    Source::File(path, _) => paths.len() == 1 && paths[0] == *path,
                    Source::Sequence { files, .. } => *files == paths,
                    Source::Computed => false,
                }
        });
        if let Some(leader) = leader.map(|q| q.id) {
            self.work.dai.cancel(id);
            self.work.dai_progress.remove(&id);
            self.work.dai_follow.insert(id, leader);
            return;
        }
        self.work.dai_follow.remove(&id);
        let progress = Arc::new(crate::dai::Progress::default());
        let job = crate::dai::LoadJob {
            paths,
            sequence,
            named,
            start,
            progress: Arc::clone(&progress),
        };
        // Replacing the previous lookup's progress abandons it.
        let p = &self.panes[i];
        self.work
            .dai_progress
            .insert(p.id, (progress, p.dai.is_none()));
        self.work.dai.request(p.id, job);
    }

    /// The toolbar's note while a DAI lookup is in flight — naming the media when
    /// there is one, else how many — once it has run [`DAI_NOTE_DELAY`]; `None`
    /// otherwise. The worker repaints when a lookup lands, which clears it; the
    /// delay itself asks for a repaint so a resting app still shows the note.
    pub(super) fn dai_loading_note(&mut self, ctx: &egui::Context) -> Option<String> {
        let pending: Vec<usize> = (0..self.panes.len())
            .filter(|&i| self.work.dai.in_flight(self.panes[i].id))
            .collect();
        if pending.is_empty() {
            self.dai_wait_since = None;
            return None;
        }
        let now = ctx.input(|i| i.time);
        let since = *self.dai_wait_since.get_or_insert(now);
        if now - since < DAI_NOTE_DELAY {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                DAI_NOTE_DELAY - (now - since),
            ));
            return None;
        }
        Some(match pending[..] {
            [i] => match self.work.dai_progress.get(&self.panes[i].id) {
                Some((p, _)) if p.done.load(Ordering::Relaxed) > 0 => t!(
                    "status.dai_loading_progress",
                    name = self.pane_name(i),
                    done = p.done.load(Ordering::Relaxed),
                    total = p.total.load(Ordering::Relaxed)
                )
                .into_owned(),
                _ => t!("status.dai_loading_one", name = self.pane_name(i)).into_owned(),
            },
            _ => t!("status.dai_loading", n = pending.len()).into_owned(),
        })
    }

    /// Apply DAI lookups to their still-matching pane: what a lookup in
    /// progress has read so far (when its pane shows it), then the finished
    /// ones. A file that was found but couldn't be read is worth a status note;
    /// a media with no DAI at all is the ordinary case and says nothing.
    ///
    /// A pane following another's lookup (`Workers::dai_follow`) takes the
    /// same: the partial reads while it has no DAI yet, then the result.
    pub(super) fn pump_dai(&mut self) {
        let follow = &self.work.dai_follow;
        let lead_of = |id: u64| follow.get(&id).copied().unwrap_or(id);
        let mut partial = HashMap::new();
        for p in &self.panes {
            if let Some((progress, true)) = self.work.dai_progress.get(&p.id) {
                if let Some(dai) = progress.take() {
                    partial.insert(p.id, dai);
                }
            }
        }
        for p in &mut self.panes {
            let own = !follow.contains_key(&p.id);
            if let Some(dai) = partial.get(&lead_of(p.id)) {
                if own || p.dai.is_none() {
                    p.dai = Some(Arc::clone(dai));
                }
            }
        }
        for (id, done) in self.work.dai.drain() {
            self.work.dai_progress.remove(&id);
            for p in &mut self.panes {
                if p.id == id || self.work.dai_follow.get(&p.id) == Some(&id) {
                    p.dai = done.dai.clone();
                }
            }
            self.work.dai_follow.retain(|_, lead| *lead != id);
            if done.ignored > 0 {
                self.status.set(t!("status.dai_ignored", n = done.ignored));
            }
            if let Some(err) = done.errors.first() {
                self.status.set(t!("status.dai_read_failed", err = err));
            }
        }
        // A lookup followed that ended without an answer (its pane closed,
        // or asked anew for other files): the followers look for themselves.
        let orphans: Vec<u64> = self
            .work
            .dai_follow
            .iter()
            .filter(|(_, lead)| !self.work.dai.in_flight(**lead))
            .map(|(f, _)| *f)
            .collect();
        for f in orphans {
            self.work.dai_follow.remove(&f);
            if let Some(i) = self.pane_idx(f) {
                self.request_dai(i);
            }
        }
    }

    /// Where pane `i`'s DAI camera rotation at its frame `frame` comes from:
    /// `(pane, frame)` of the DAI read. A media pane's is its own. A Compute
    /// pane has no DAI of its own and takes its sources': the first of its
    /// inputs (A before B) whose DAI has a rotation, at the frame that input
    /// shows there — a generated sequence's frame `frame` reads each input at
    /// timeline position `frame`, a reduction its source's shown frame, and
    /// chains are followed. A Surface reads its source at the frame it was
    /// built from (its angle turns the azimuth, `surface_dai_deg`, not the
    /// pane). Never an FFT: a spectrum's pixels are frequencies, not the
    /// source's pixel positions. `None` when nothing it is drawn from has a
    /// rotation.
    pub(super) fn dai_origin(&self, i: usize, frame: usize) -> Option<(usize, usize)> {
        self.dai_origin_at(i, frame, 0)
    }

    fn dai_origin_at(&self, i: usize, frame: usize, depth: usize) -> Option<(usize, usize)> {
        let p = &self.panes[i];
        let Some(c) = p.compute.as_ref() else {
            return p
                .dai
                .as_ref()
                .is_some_and(|d| d.has_rotation(dai_column(p)))
                .then_some((i, frame));
        };
        if depth > self.panes.len() || !c.computed || matches!(c.kind, Reduce::Fft) {
            return None;
        }
        let b = c.source_b.filter(|_| c.kind.is_binary());
        [c.source_id, b]
            .into_iter()
            .flatten()
            .filter_map(|id| self.pane_idx(id))
            .find_map(|j| {
                let f = if c.kind.is_generated() {
                    self.binary_input_frame(j, frame)
                } else if c.kind.is_surface() {
                    c.surface.shown.unwrap_or_else(|| self.frame_disp(j))
                } else {
                    self.frame_disp(j)
                };
                self.dai_origin_at(j, f, depth + 1)
            })
    }

    /// Whether pane `i` has DAI carrying a camera rotation — its own, or for
    /// a Compute pane its sources' (`dai_origin`) — which is what shows the
    /// Transformations panel's **with DAI** toggle.
    pub(super) fn has_dai_rotation(&self, i: usize) -> bool {
        self.dai_origin(i, self.frame_disp(i)).is_some()
    }

    /// The DAI camera rotation of pane `i`'s frame `frame`, in degrees (0 when
    /// it has none), read where `dai_origin` says.
    pub(super) fn dai_rotation_at(&self, i: usize, frame: usize) -> f32 {
        self.dai_origin(i, frame)
            .and_then(|(j, f)| {
                let p = &self.panes[j];
                p.dai.as_ref()?.rotation_deg(&p.media, f, dai_column(p))
            })
            .unwrap_or(0.0)
    }

    /// The DAI rotation pane `i` is drawn with right now, in degrees: 0 when
    /// the **with DAI** toggle is off, and for a Surface (whose image is not
    /// turned — `surface_dai_deg`). Read for the frame the committed texture
    /// shows (as `disp_size` is), so the angle turns with the image rather
    /// than ahead of it while the next frame is still rendering.
    pub(super) fn dai_rotation(&self, i: usize) -> f32 {
        let p = &self.panes[i];
        if !p.dai_rotate || self.is_surface(i) {
            return 0.0;
        }
        let frame = p
            .tex
            .front
            .as_ref()
            .map_or_else(|| self.frame_disp(i), |t| t.shown);
        self.dai_rotation_at(i, frame)
    }

    /// The DAI rotation Surface pane `i` turns its footprint by, in degrees,
    /// added to the camera's azimuth: its source's at the frame the surface
    /// was built from, while **with DAI** is on. The x / y axes turn as the
    /// 2D pane does, so the two show the same orientation.
    pub(super) fn surface_dai_deg(&self, i: usize) -> f32 {
        if !self.panes[i].dai_rotate {
            return 0.0;
        }
        self.dai_rotation_at(i, 0)
    }

    /// Pane `i`'s DAI rotation per source frame, in **radians**, for the export
    /// (`ExportPane::dai_rotation`) — empty when it adds none, so the export
    /// keeps its fixed-rotation path.
    pub(super) fn dai_rotation_track(&self, i: usize) -> Vec<f32> {
        let p = &self.panes[i];
        if !p.dai_rotate || self.is_surface(i) || !self.has_dai_rotation(i) {
            return Vec::new();
        }
        // Indexed as the export reads the pane's source: a generated Compute
        // pane by timeline position, over the span `export_timeline` gives it.
        (0..self.export_timeline(i).0.count)
            .map(|f| self.dai_rotation_at(i, f).to_radians())
            .collect()
    }
}

/// The column pane `p`'s camera rotation is read from: the one the user
/// picked, while its DAI has it — else the default (`None`).
pub(super) fn dai_column(p: &Pane) -> Option<&str> {
    let c = p.dai_column.as_deref()?;
    p.dai.as_ref()?.has_rotation(Some(c)).then_some(c)
}
