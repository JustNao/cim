//! Media lifecycle: opening (dialog / paths / CLI inputs), adding & removing
//! panes, reloading from disk, and the view-state replay / "View cmd" round
//! trip (`apply_view_state` / `view_command`).

use super::*;

use std::sync::{Arc, OnceLock};

/// An open whose media load on a background thread, one input per rayon job,
/// with each first frame decoded before it lands. Started from `main` before
/// the window exists, so the startup decode overlaps creating it; a drop or a
/// dialog open starts one the same way and never blocks the UI thread.
pub struct Preload {
    thread: std::thread::JoinHandle<Loaded>,
    /// Woken when the load finishes. Filled once the UI exists, which may be
    /// after the thread finished — `CimApp::new` checks for that.
    waker: Arc<OnceLock<egui::Context>>,
    /// How many inputs this open was given — a startup open of a non-empty
    /// command line that ends with no pane quits the app (`poll_opening`).
    pub(super) inputs: usize,
    /// An agent's `open` (§19.4): answered once its panes exist, its errors
    /// told to the agent rather than in a popup.
    pub(super) reply: Option<crate::channel::Reply>,
    /// The agent said to open past `SEQ_WARN_LIMIT` sequences: no one is
    /// there to answer the confirmation an open asks for beyond it.
    pub(super) confirm: bool,
    /// The agent asked for the new sequences' lengths to be found at once
    /// ("Load offsets"), not as the frames are reached.
    pub(super) discover: bool,
}

/// Loaded items in input order, and each failed input's error.
struct Loaded {
    items: Vec<OpenItem>,
    errors: Vec<String>,
}

impl Preload {
    pub fn start(inputs: Vec<cli::Input>) -> Self {
        let n_inputs = inputs.len();
        let waker: Arc<OnceLock<egui::Context>> = Arc::default();
        let wake = Arc::clone(&waker);
        let thread = std::thread::spawn(move || {
            let loaded = load_inputs(inputs);
            if let Some(ctx) = wake.get() {
                ctx.request_repaint();
            }
            loaded
        });
        Self {
            thread,
            waker,
            inputs: n_inputs,
            reply: None,
            confirm: false,
            discover: false,
        }
    }

    pub(super) fn set_waker(&self, ctx: &egui::Context) {
        let _ = self.waker.set(ctx.clone());
        if self.thread.is_finished() {
            ctx.request_repaint();
        }
    }

    fn join(self) -> Loaded {
        self.thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }
}

fn load_inputs(inputs: Vec<cli::Input>) -> Loaded {
    use rayon::prelude::*;
    // A replica opens its media's input again (its own media: a header and a
    // first frame; it decodes nothing more of its own, §19.5).
    let jobs: Vec<(cli::Input, Option<usize>)> = inputs
        .iter()
        .map(|input| {
            let mut at = None;
            let mut input = input.clone();
            // A replica of a replica is one of the media it shows.
            for _ in 0..inputs.len() {
                let cli::Input::Mirror(k) = input else { break };
                at = Some(k);
                input = inputs.get(k).cloned().unwrap_or(cli::Input::Mirror(k));
            }
            (input, at)
        })
        .collect();
    let results: Vec<Result<OpenItem, String>> = crate::cpu::install(|| {
        jobs.into_par_iter()
            .map(|(input, of)| match (load_input(input), of) {
                (Ok(OpenItem::Media(m, source)), Some(k)) => Ok(OpenItem::Mirror(m, source, k)),
                (Ok(OpenItem::Compute { .. }), Some(_)) => {
                    Err(t!("error.mirror_of_compute").into_owned())
                }
                (r, _) => r,
            })
            .collect()
    });
    let mut loaded = Loaded {
        items: Vec::new(),
        errors: Vec::new(),
    };
    for r in results {
        match r {
            Ok(item) => loaded.items.push(item),
            Err(e) => loaded.errors.push(e),
        }
    }
    loaded
}

fn load_input(input: cli::Input) -> Result<OpenItem, String> {
    let (res, source) = match input {
        // A folder or a list reaches here only when it named nothing loadable
        // (`cli::group_inputs`): say so, rather than trying to decode it.
        cli::Input::Single(p) if cli::names_nothing(&p) => {
            return Err(t!(
                "error.open_failed",
                err = t!(
                    "error.nothing_to_open",
                    path = p.display(),
                    exts = [media::image_exts(), media::video_exts()]
                        .concat()
                        .join(", ")
                )
            )
            .into_owned())
        }
        cli::Input::Single(p) => (media::load_ready(&p), Source::File(p, Default::default())),
        cli::Input::Entry { path, entry } => {
            (media::load_entry(&path, entry), Source::File(path, entry))
        }
        cli::Input::Sequence { token, files } => (
            media::load_sequence_ready(&files, token.clone()),
            Source::Sequence { token, files },
        ),
        cli::Input::Invalid(why) => return Err(why),
        // Resolved to its media's input by `load_inputs`: a loop of replicas.
        cli::Input::Mirror(_) => return Err(t!("error.mirror_of_compute").into_owned()),
        // No media to load: its sources are wired by `commit_open` once every
        // pane exists.
        cli::Input::Compute {
            kind,
            a,
            b,
            surface,
            fft,
            div,
        } => {
            return Ok(OpenItem::Compute {
                kind,
                a,
                b,
                surface,
                fft,
                div,
            })
        }
    };
    res.map(|m| OpenItem::Media(m, source))
        .map_err(|e| t!("error.open_failed", err = e).into_owned())
}

impl CimApp {
    /// Apply a viewpoint parsed from the command line (see `cli::ViewState`).
    /// Called once after the startup files are opened. Only the fields that were
    /// present on the command line change anything; the rest keep their defaults.
    pub(super) fn apply_view_state(&mut self, vs: cli::ViewState) {
        if let Some(c) = vs.cols {
            self.config.max_columns = c.clamp(1, 8);
        }
        if let Some(m) = vs.mode {
            self.mode = match m {
                cli::ViewMode::Grid => Mode::Grid,
                cli::ViewMode::Single => Mode::Single,
                cli::ViewMode::Ab => Mode::Ab,
            };
        }
        let n = self.panes.len();
        if let Some(p) = vs.pane {
            if n > 0 {
                self.current = p.min(n - 1);
            }
        }
        if let Some((a, b, split)) = vs.ab {
            if n > 0 {
                self.slot_a = a.min(n - 1);
                self.slot_b = b.min(n - 1);
            }
            self.ab_split = split.clamp(0.02, 0.98);
        }
        // Names the user gave panes (renamed from their header).
        for (i, name) in &vs.names {
            if let Some(p) = self.panes.get_mut(*i) {
                let name = name.trim();
                p.custom_name = (!name.is_empty()).then(|| name.to_owned());
            }
        }
        // DAI files named on the command line: read now in place of the lookup
        // by name that opening the pane started (a newer request supersedes it).
        // `--dai PATH` (no pane) names a file for every media; a pane's own
        // `--dai N=PATH` replace those for it.
        for i in 0..self.panes.len() {
            let own = vs.dai_files.iter().filter(|(n, _)| *n == i);
            let mut named: Vec<PathBuf> = own.map(|(_, path)| path.clone()).collect();
            if named.is_empty() && !matches!(self.panes[i].source, Source::Computed) {
                named.clone_from(&vs.dai_all);
            }
            if !named.is_empty() {
                self.panes[i].dai_files = named;
                self.request_dai(i);
            }
        }
        // The ontology and mapping the classes are read through, before any
        // layer is asked for (a change re-reads those already there).
        if vs.layer_ontology.is_some() || vs.layer_mapping.is_some() {
            let mut files = self.layer_classes.clone();
            files.ontology = vs.layer_ontology.clone().or(files.ontology);
            files.mapping = vs.layer_mapping.clone().or(files.mapping);
            self.set_layer_classes(files);
        }
        // Layer files: `--layer PATH` adds a layer to every media,
        // `--layer N=PATH` to pane N, in the order given.
        if !vs.layer_files.is_empty() {
            for (pane, path) in &vs.layer_files {
                for i in 0..self.panes.len() {
                    let media = !matches!(self.panes[i].source, Source::Computed);
                    if *pane == Some(i) || (pane.is_none() && media) {
                        self.panes[i].layer_files.push(path.clone());
                    }
                }
            }
            for i in 0..self.panes.len() {
                self.request_layers(i);
            }
        }
        // A layer by its place among the pane's layer *files*, as the view
        // command numbers them: an agent's layers aren't in a command (a
        // replay has nothing to read), so counting them would shift the rest.
        for &(i, k) in &vs.layer_off {
            if let Some(path) = self.panes.get(i).and_then(|p| layer_file(p, k)) {
                self.panes[i].layer_hidden.insert(path);
            }
        }
        for &(i, k, v) in &vs.layer_opacity {
            if let Some(path) = self.panes.get(i).and_then(|p| layer_file(p, k)) {
                self.panes[i].layer_alpha.insert(path, v);
            }
        }
        for (plugin, key, v) in &vs.layer_options {
            let set = self.layer_opts.entry(plugin.clone()).or_default();
            set.insert(key.clone(), *v);
        }
        let d = &mut self.layer_view;
        d.hidden.extend(vs.layer_hidden_classes.iter().cloned());
        for &(k, v) in &vs.layer_sizes {
            d.sizes[k as usize] = v;
        }
        if let Some(v) = vs.layer_min_score {
            d.min_score = v;
        }
        if let Some(v) = vs.layer_vector_scale {
            d.vector_scale = v;
        }
        if let Some(v) = vs.layer_colour {
            d.colour = v;
        }
        if let Some(v) = vs.layer_classes {
            d.classes = v;
        }
        // The DAI window's pinned columns, and the filter's conditions on
        // them (which switch the filter on).
        self.apply_docks(&vs.docks);
        if !vs.dai_columns.is_empty() {
            self.dai_panel.columns = vs.dai_columns.clone();
            self.dai_panel.preview = None;
        }
        for (k, piece) in &vs.dai_filters {
            let Some(name) = vs.dai_columns.get(*k) else {
                continue;
            };
            let cond = self.dai_filter.conds.entry(name.clone()).or_default();
            match piece.clone() {
                cli::DaiCond::Range { outside, lo, hi } => {
                    cond.mode = if outside {
                        super::dai_filter::Mode::Outside
                    } else {
                        super::dai_filter::Mode::Inside
                    };
                    (cond.lo, cond.hi) = (lo, hi);
                }
                cli::DaiCond::Value(v) => {
                    cond.values.insert(v);
                }
                cli::DaiCond::Text(t) => cond.text = t,
            }
            self.dai_filter.off = false;
        }
        for (pane, column) in &vs.time_columns {
            for (_, p) in
                (self.panes.iter_mut().enumerate()).filter(|(i, _)| pane.is_none_or(|n| n == *i))
            {
                p.time_column = column.name.clone();
                p.time_unit = column.unit;
            }
        }
        for (pane, secs) in &vs.time_offsets {
            for (_, p) in
                (self.panes.iter_mut().enumerate()).filter(|(i, _)| pane.is_none_or(|n| n == *i))
            {
                p.time_offset = *secs;
            }
        }
        if let Some(on) = vs.sync_time {
            self.times.on = on;
        }
        if let Some(i) = vs.time_ref {
            self.times.reference = self.panes.get(i).map(|p| p.id);
        }
        if let Some(on) = vs.recorded_timing {
            self.times.recorded = on;
        }
        // On a timeline by time still to come, `--frame` is a position of it.
        let to_come = vs.sync_time.is_some_and(|on| on != Some(false)) && !self.times.active();
        self.times.restored = vs.frame.filter(|_| to_come);
        if let Some(f) = vs.frame {
            // The sequence length isn't discovered yet, so we can't land on `f`
            // now — record it and let `drive_seek` walk discovery up to it.
            self.shared_frame = f;
            self.pending_seek = Some(f);
        }
        // Per-pane tone / detail (each list positional over the panes). These
        // are per-pane, so unsync those panes' Transformations (which default to
        // synced) — otherwise the restored per-pane tone wouldn't take effect.
        if let Some(tones) = &vs.tones {
            for (p, t) in self.panes.iter_mut().zip(tones) {
                p.visual.contrast = match t {
                    cli::Tone::Linear => ContrastMode::Linear,
                    cli::Tone::LutAlpha => ContrastMode::LutAlpha,
                    cli::Tone::Boost => ContrastMode::Boost,
                    cli::Tone::Raw => ContrastMode::Raw,
                    cli::Tone::Colormap(pal) => {
                        p.visual.tone.palette = *pal;
                        ContrastMode::Colormap
                    }
                };
                p.sync_tone = false;
            }
        }
        // Per-pane Linear clip (`--clip`): a toggle + percentile. Like --tone this
        // is per-pane, so unsync the panes it sets.
        if let Some(clips) = &vs.clips {
            for (p, c) in self.panes.iter_mut().zip(clips) {
                match c {
                    cli::ClipSpec::Off => p.visual.tone.clip.enabled = false,
                    cli::ClipSpec::On(pct) => {
                        p.visual.tone.clip.enabled = true;
                        p.visual.tone.clip.percent = *pct;
                    }
                }
                p.sync_tone = false;
            }
        }
        // The per-pane on/off flags (`PANE_FLAGS`). A Visualization one unsyncs
        // the panes it sets, like --tone/--clip (the --tsync below re-syncs).
        for flag in PANE_FLAGS {
            if let Some(on) = vs.pane_flag(flag.name) {
                for (p, &v) in self.panes.iter_mut().zip(on) {
                    (flag.set)(p, v);
                    if flag.tone {
                        p.sync_tone = false;
                    }
                }
            }
        }
        // Per-pane manual tone curves (`--curve`), likewise per-pane.
        if let Some(curves) = &vs.curves {
            for (p, c) in self.panes.iter_mut().zip(curves) {
                p.visual.tone.curve = *c;
                p.sync_tone = false;
            }
        }
        // Operator construction parameters (`--op-params`), per pane like
        // --tone. Named, the preset's values (the library's, else the user's
        // own of that name) with the parameters given over them; unnamed, the
        // library default's. The origin shown is the named preset — else a
        // preset holding exactly these values when there is one, else the
        // library default (marked modified).
        for (i, spec) in &vs.op_params {
            let Some(op) = crate::imageproc::Op::from_id(&spec.op) else {
                continue;
            };
            let Some(schema) = crate::imageproc::schema(op) else {
                continue;
            };
            if *i >= self.panes.len() {
                continue;
            }
            let named = spec.preset.as_deref().and_then(|name| {
                let lib = schema.presets.iter().position(|p| p.name == name);
                lib.map(|k| {
                    (
                        crate::op_params::Origin::Library(k),
                        schema.presets[k].values.clone(),
                    )
                })
                .or_else(|| {
                    let p = self
                        .op_presets
                        .of(op.id())
                        .iter()
                        .find(|p| p.name == name)?;
                    Some((
                        crate::op_params::Origin::User(p.id),
                        crate::op_params::from_keys(&schema, &p.params),
                    ))
                })
            });
            if let (Some(name), None) = (&spec.preset, &named) {
                self.status
                    .set(t!("status.op_preset_unknown", name = name, op = op.name()));
            }
            let (values, origin) = match named {
                Some((origin, base)) => (
                    crate::op_params::from_keys_over(&schema, base, &spec.params),
                    origin,
                ),
                None => {
                    let values = crate::op_params::from_keys(&schema, &spec.params);
                    let origin = schema
                        .presets
                        .iter()
                        .position(|p| p.values == values)
                        .map(crate::op_params::Origin::Library)
                        .or_else(|| {
                            self.op_presets
                                .of(op.id())
                                .iter()
                                .find(|p| crate::op_params::from_keys(&schema, &p.params) == values)
                                .map(|p| crate::op_params::Origin::User(p.id))
                        })
                        .unwrap_or(crate::op_params::Origin::Library(schema.default));
                    (values, origin)
                }
            };
            let sel = crate::op_params::Sel {
                values: crate::op_params::intern(&values),
                origin,
            };
            let p = &mut self.panes[*i];
            p.visual.tone.op_params.set(op, Some(sel));
            p.sync_tone = false;
        }
        // Per-pane bits turned off, a Visualization setting like --curve.
        if let Some(masks) = &vs.bits_off {
            for (p, &m) in self.panes.iter_mut().zip(masks) {
                p.visual.tone.bits_off = m;
                p.sync_tone = false;
            }
        }
        // Per-pane rotation. Rotation rides the *Geometry* sync, so unsync the
        // panes it sets (otherwise a synced pane would ignore its own angle and
        // follow the shared one); the following --gsync re-syncs and re-seeds.
        if let Some(rots) = &vs.rotations {
            for (p, &r) in self.panes.iter_mut().zip(rots) {
                p.rotation = wrap180(r);
                p.sync_geometry = false;
            }
        }
        // Per-pane flip, likewise unsyncing the panes it sets.
        if let Some(flips) = &vs.flips {
            for (p, &f) in self.panes.iter_mut().zip(flips) {
                p.flip = f;
                p.sync_geometry = false;
            }
        }
        // Visualization sync flags (`--tsync`), applied *after* the per-pane
        // tone/detail flags (which unsync the panes they set). Re-seed the shared
        // set from the first synced pane so panes that follow it show the look.
        if let Some(sync) = &vs.tsync {
            if let Some(k) = sync.iter().position(|&s| s) {
                if let Some(p) = self.panes.get(k) {
                    // The overlay isn't part of the view command, so it stays.
                    let overlay = self.shared_visual.overlay;
                    self.shared_visual = Visual {
                        overlay,
                        ..p.visual
                    };
                }
            }
            for (p, &s) in self.panes.iter_mut().zip(sync) {
                p.sync_tone = s;
            }
        }
        // Geometry sync flags (`--gsync`), applied *after* --rotate (which unsyncs
        // the panes it sets). Re-seed the shared rotation from the first synced
        // pane so panes that follow it show the captured angle.
        if let Some(sync) = &vs.gsync {
            if let Some(k) = sync.iter().position(|&s| s) {
                if let Some(p) = self.panes.get(k) {
                    self.shared_rotation = p.rotation;
                    self.shared_flip = p.flip;
                }
            }
            for (p, &s) in self.panes.iter_mut().zip(sync) {
                p.sync_geometry = s;
            }
        }
        if let Some(c) = vs.control {
            if n > 0 {
                self.control = c.min(n - 1);
            }
        }
        if let Some((lo, hi)) = vs.loop_range {
            self.playback.loop_range = Some((lo, hi));
        }
        // A restored zoom/centre is an explicit view, so suppress the auto-fit
        // that would otherwise run on first draw.
        if vs.zoom.is_some() || vs.center.is_some() {
            if let Some(z) = vs.zoom {
                self.shared_view.zoom = z.clamp(1e-4, 512.0);
            }
            if let Some((x, y)) = vs.center {
                self.shared_view.center = Vec2::new(x, y);
            }
            self.shared_view.needs_fit = false;
        }
        if let Some([x, y, w, h]) = vs.stats_region {
            self.set_stats_region(Some(Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))));
        }
        if let Some(on) = vs.region_tone {
            self.apply_region_tone(on && self.stats_region.is_some());
        }
        self.apply_export_args(&vs.export);
    }

    /// Build a `cim …` command line that reopens the current files at the
    /// current shared view. Captures the layout, columns, shared zoom/pan, the
    /// timeline frame, per-pane tone/detail/visibility/Transformations-sync, the
    /// focused and control panes, the loop range and (in A/B) the operands +
    /// split. Anything left at its default is omitted to keep the line short.
    ///
    /// Only the *shared* view is captured — panes with their own view (sync off)
    /// fall back to it.
    ///
    /// While the View command window is open, its *Start at 0* / *Add offsets*
    /// rewrites apply (`viewcmd_start`) — to the command only, not the view.
    pub(super) fn view_command(&self) -> String {
        let mut parts = self.view_command_parts(false, &self.viewcmd_start());
        // Where the windows are docked: not in the export command's
        // `view_command_parts`, whose `--canvas` is the panes' area already.
        parts.extend(
            self.dock_specs()
                .iter()
                .map(|d| format!("--dock {}", d.token())),
        );
        parts.join(" ")
    }

    /// The arguments of [`Self::view_command`]. `exact` (the export command)
    /// writes the view at full precision and keeps the flags whose default is
    /// a *setting* (`--cols`), which the replaying machine may have changed.
    /// `start` rewrites where the command starts (see [`CmdStart`]).
    pub(super) fn view_command_parts(&self, exact: bool, start: &CmdStart) -> Vec<String> {
        let mut parts: Vec<String> = vec!["cim".into()];
        for p in &self.panes {
            // Pinned to the page it shows by its IFD offset (*Add offsets*):
            // from frame 0 that page becomes the pane's page 0, else it keeps
            // its number and is read from the offset without walking to it.
            if let (Some(&(page, offset)), Source::File(path, entry)) =
                (start.pinned.get(&p.id), &p.source)
            {
                let entry = match start.from_zero {
                    true => media::TiffEntry {
                        origin: Some(offset),
                        known: None,
                    },
                    false => media::TiffEntry {
                        origin: entry.origin,
                        known: Some((page, offset)),
                    },
                };
                parts.push(quote_arg(&cli::offset_token(&absolute_path(path), entry)));
                continue;
            }
            // A replica: its media pane's index, so a replay shares the
            // decoding again.
            if let Some(k) = self.mirror_index(p) {
                parts.push(format!("mirror:{k}"));
                continue;
            }
            // A numbered sequence goes back out as its compact token, so a replay
            // reopens it as one pane. Paths are made absolute: the command may
            // be run from a launcher whose working directory is elsewhere.
            // `absolute_path` is lexical, so a token's `%0Xu…,START,END` tail
            // survives it.
            match &p.source {
                Source::File(path, entry) if *entry != media::TiffEntry::default() => {
                    parts.push(quote_arg(&cli::offset_token(&absolute_path(path), *entry)))
                }
                Source::File(path, _) => parts.push(quote_path(&absolute_path(path))),
                Source::Sequence { token, .. } => parts.push(quote_arg(
                    &absolute_path(Path::new(token)).display().to_string(),
                )),
                // A Compute pane: re-emit it as a `@compute` token referencing
                // its sources by pane index, so a replay recreates it in place
                // (keeping the positional per-pane flags below aligned). A pane
                // whose source no longer exists is skipped rather than emitting a
                // dangling index.
                Source::Computed => {
                    if let Some(tok) = self.compute_token(p) {
                        parts.push(tok);
                    }
                }
            }
        }
        // Only emit a flag when it differs from the app's default, so the line
        // stays short. Layout:
        if self.mode != Mode::Grid {
            let mode = match self.mode {
                Mode::Grid => "grid",
                Mode::Single => "single",
                Mode::Ab => "ab",
            };
            parts.push(format!("--mode {mode}"));
        }
        if exact || self.config.max_columns != crate::settings::DEFAULT_MAX_COLUMNS {
            parts.push(format!("--cols {}", self.config.max_columns));
        }
        // Zoom / centre are the point of the command (they capture where you are
        // in the image), so they're always emitted.
        let v = self.shared_view;
        if exact {
            parts.push(format!("--zoom {}", v.zoom));
            parts.push(format!("--center {},{}", v.center.x, v.center.y));
        } else {
            parts.push(format!("--zoom {:.4}", v.zoom));
            parts.push(format!("--center {:.2},{:.2}", v.center.x, v.center.y));
        }
        if self.timeline_len() > 1 && self.shared_frame != 0 && !start.from_zero {
            parts.push(format!("--frame {}", self.shared_frame));
        }
        let n = self.panes.len();
        // Renamed panes, one `--name N=TEXT` each (a name may hold commas, so
        // not a positional list).
        for (i, p) in self.panes.iter().enumerate() {
            if let Some(name) = &p.custom_name {
                // Always quoted: a name is free text, and one that splits
                // into several arguments breaks the replay.
                let arg = format!("{i}={name}").replace('"', "\\\"");
                parts.push(format!("--name \"{arg}\""));
            }
        }
        // DAI files given by hand: `--dai PATH` when every media has the same,
        // else `--dai N=PATH` per pane that has some.
        let mut files = self
            .panes
            .iter()
            .filter(|p| !matches!(p.source, Source::Computed))
            .map(|p| &p.dai_files);
        match files.next() {
            Some(first) if files.all(|f| f == first) => {
                parts.extend(first.iter().map(|f| format!("--dai {}", quote_path(f))));
            }
            _ => {
                for (i, p) in self.panes.iter().enumerate() {
                    for path in &p.dai_files {
                        let arg = format!("{i}={}", path.display());
                        parts.push(format!("--dai {}", quote_arg(&arg)));
                    }
                }
            }
        }
        parts.extend(self.time_args());
        // Layer files, per pane in layer order: one `--layer PATH`
        // per file every media has (in the same place), then per pane the rest.
        // An agent's layers live in memory: nothing a replay could read.
        let all: Vec<Vec<&PathBuf>> = self
            .panes
            .iter()
            .map(|p| {
                p.layer_files
                    .iter()
                    .filter(|f| !crate::layers::is_inline(f))
                    .collect()
            })
            .collect();
        let shared = self
            .panes
            .iter()
            .zip(&all)
            .filter(|(p, _)| !matches!(p.source, Source::Computed))
            .map(|(_, files)| files.as_slice())
            .reduce(|a, b| &a[..a.iter().zip(b).take_while(|(x, y)| x == y).count()])
            .unwrap_or_default();
        for path in shared {
            parts.push(format!("--layer {}", quote_path(path)));
        }
        for (i, p) in self.panes.iter().enumerate() {
            let skip = if matches!(p.source, Source::Computed) {
                0
            } else {
                shared.len()
            };
            for path in all[i].iter().skip(skip) {
                let arg = format!("{i}={}", path.display());
                parts.push(format!("--layer {}", quote_arg(&arg)));
            }
        }
        // Hidden layers, by their place in the pane's list, then how the
        // layers are shown — only what differs from the default.
        for (i, p) in self.panes.iter().enumerate() {
            for (k, path) in all[i].iter().enumerate() {
                if p.layer_hidden.contains(*path) {
                    parts.push(format!("--layer-off {i}={k}"));
                }
                if let Some(a) = p.layer_alpha.get(*path).filter(|a| **a < 1.0) {
                    parts.push(format!("--layer-opacity {i}={k}={a}"));
                }
            }
        }
        if self.panes.iter().any(|p| !p.layer_files.is_empty()) {
            let d = &self.layer_view;
            let def = crate::layers::Display::default();
            for name in &d.hidden {
                parts.push(format!(
                    "--layer-hide-class \"{}\"",
                    name.replace('"', "\\\"")
                ));
            }
            // A run starts at the threshold last chosen, not the default: said
            // whenever either isn't the default, so a replay lands on it.
            if d.min_score != def.min_score || self.config.layer_min_score != def.min_score {
                parts.push(format!("--layer-min-score {}", d.min_score));
            }
            if d.vector_scale != def.vector_scale {
                parts.push(format!("--layer-vector-scale {}", d.vector_scale));
            }
            for k in crate::layers::Kind::ALL {
                if d.size(k) != def.size(k) {
                    parts.push(format!("--layer-size {}={}", k.token(), d.size(k)));
                }
            }
            if d.colour != def.colour {
                parts.push(format!("--layer-colour {}", d.colour.token()));
            }
            for (plugin, set) in &self.layer_opts {
                for (key, v) in set {
                    parts.push(format!("--layer-option {plugin}:{key}={v}"));
                }
            }
            let files = &self.layer_classes;
            if let Some(path) = &files.ontology {
                parts.push(format!("--layer-ontology {}", quote_path(path)));
            }
            if let Some(path) = &files.mapping {
                parts.push(format!("--layer-mapping {}", quote_path(path)));
            }
            // After the files: setting them moves the class set.
            if d.classes != def.classes || files.mapping.is_some() {
                parts.push(format!("--layer-classes {}", d.classes.token()));
            }
        }
        // The DAI window's pinned columns in lane order (one flag each: a
        // name is free text), then — while the filter is on — their
        // conditions, keyed by that order.
        for (k, name) in self.dai_panel.columns.iter().enumerate() {
            parts.push(format!("--dai-column \"{}\"", name.replace('"', "\\\"")));
            let Some(cond) = self
                .dai_filter
                .conds
                .get(name)
                .filter(|_| !self.dai_filter.off)
            else {
                continue;
            };
            for piece in dai_cond_pieces(cond) {
                let arg = format!("{k}={}", piece.token()).replace('"', "\\\"");
                parts.push(format!("--dai-filter \"{arg}\""));
            }
        }
        if n > 0 {
            // Per-pane tone mode (effective — shared when tone-synced). The mode
            // is Linear for every pane unless another tone is chosen, so omit
            // `--tone` when every pane is Linear.
            let tones: Vec<String> = (0..n)
                .map(|i| match self.visual(i).contrast {
                    ContrastMode::Linear => "linear".to_string(),
                    ContrastMode::LutAlpha => "lutalpha".to_string(),
                    ContrastMode::Boost => "boost".to_string(),
                    ContrastMode::Raw => "raw".to_string(),
                    ContrastMode::Colormap => {
                        format!("colormap:{}", self.visual(i).tone.palette.token())
                    }
                })
                .collect();
            // Replaying a per-pane transformation flag unsyncs the panes it
            // sets, so emitting one forces `--tsync` below.
            let mut per_pane_transform = false;
            if (0..n).any(|i| tones[i] != "linear") {
                parts.push(format!("--tone {}", tones.join(",")));
                per_pane_transform = true;
            }
            // Per-pane Linear clip (effective): `off` or the per-tail percentile.
            // Omit when every pane is at its depth-appropriate default (on at
            // 0.01% for >8-bit, off for 8-bit).
            let clips: Vec<String> = (0..n)
                .map(|i| {
                    let clip = self.visual(i).tone.clip;
                    if clip.enabled {
                        format!("{}", (clip.percent * 1000.0).round() / 1000.0)
                    } else {
                        "off".into()
                    }
                })
                .collect();
            let clip_default = |i: usize| -> &str {
                if self.panes[i].media.hi_depth() {
                    "0.01"
                } else {
                    "off"
                }
            };
            if (0..n).any(|i| clips[i].as_str() != clip_default(i)) {
                parts.push(format!("--clip {}", clips.join(",")));
                per_pane_transform = true;
            }
            // Per-pane 0/1 flags, each omitted while at its default.
            let flags = |f: &dyn Fn(usize) -> bool| -> String {
                (0..n)
                    .map(|i| if f(i) { "1" } else { "0" })
                    .collect::<Vec<_>>()
                    .join(",")
            };
            for flag in PANE_FLAGS {
                if (0..n).any(|i| (flag.get)(self, i) != flag.default) {
                    parts.push(format!(
                        "--{} {}",
                        flag.name,
                        flags(&|i| (flag.get)(self, i))
                    ));
                    per_pane_transform |= flag.tone;
                }
            }
            if (0..n).any(|i| self.visual(i).tone.curve.is_some()) {
                let curves: Vec<String> = (0..n)
                    .map(|i| cli::curve_arg(self.visual(i).tone.curve.as_ref()))
                    .collect();
                parts.push(format!("--curve {}", curves.join(",")));
                per_pane_transform = true;
            }
            if (0..n).any(|i| self.visual(i).tone.bits_off != 0) {
                let masks: Vec<String> = (0..n)
                    .map(|i| format!("0x{:04x}", self.visual(i).tone.bits_off))
                    .collect();
                parts.push(format!("--bits-off {}", masks.join(",")));
                per_pane_transform = true;
            }
            // Operator construction parameters: the values of each operator the
            // pane runs (its operator tone, Details) that differ from the
            // library default, per pane.
            for i in 0..n {
                use crate::imageproc::Op;
                let ops = self.ops_of(i);
                let running = [
                    (Op::LutAlpha, ops.lut_alpha),
                    (Op::Boost, ops.boost),
                    (Op::Details, ops.details),
                ];
                for op in running.into_iter().filter_map(|(op, on)| on.then_some(op)) {
                    let (Some(schema), Some(sel)) = (
                        crate::imageproc::schema(op),
                        self.visual(i).tone.op_params.get(op),
                    ) else {
                        continue;
                    };
                    let Some(values) = crate::op_params::get(sel.values) else {
                        continue;
                    };
                    if !schema.fits(&values) {
                        continue;
                    }
                    // From a named preset: its name, and only what was changed
                    // from it. From the library default: what differs from it.
                    let named = self.op_preset_base(op, &schema, sel.origin);
                    let (preset, tok) = match &named {
                        Some((name, base)) => (
                            Some(name.as_str()),
                            crate::op_params::to_token_from(&schema, &values, base),
                        ),
                        None => (None, crate::op_params::to_token(&schema, &values)),
                    };
                    if preset.is_some() || !tok.is_empty() {
                        let spec = crate::op_params::Spec::text(op.id(), preset, &tok);
                        parts.push(format!("--op-params {}", quote_arg(&format!("{i}={spec}"))));
                        per_pane_transform = true;
                    }
                }
            }
            // Rotation rides the *Geometry* sync, so it forces `--gsync`, not
            // `--tsync`.
            let per_pane_geometry = (0..n).any(|i| self.rotation_of(i) != 0.0);
            if per_pane_geometry {
                let rots: Vec<String> = (0..n)
                    .map(|i| match exact {
                        true => format!("{}", self.rotation_of(i)),
                        false => format!("{}", (self.rotation_of(i) * 100.0).round() / 100.0),
                    })
                    .collect();
                parts.push(format!("--rotate {}", rots.join(",")));
            }
            let flipped = (0..n).any(|i| self.flip_of(i) != [false; 2]);
            if flipped {
                let flips: Vec<&str> = (0..n)
                    .map(|i| crate::cli::flip_token(self.flip_of(i)))
                    .collect();
                parts.push(format!("--flip {}", flips.join(",")));
            }
            let per_pane_geometry = per_pane_geometry || flipped;
            // Replaying a per-pane flag unsyncs the panes it sets, so an
            // all-synced session that emitted one needs the sync flags to re-sync.
            if self.panes.iter().any(|p| !p.sync_geometry) || per_pane_geometry {
                parts.push(format!(
                    "--gsync {}",
                    flags(&|i| self.panes[i].sync_geometry)
                ));
            }
            if self.panes.iter().any(|p| !p.sync_tone) || per_pane_transform {
                parts.push(format!("--tsync {}", flags(&|i| self.panes[i].sync_tone)));
            }
        }
        // Media pinned to their shown page from frame 0 start there, so the
        // loop window moves back with them (and goes if it is all behind).
        let shift = match start.from_zero && !start.pinned.is_empty() {
            true => self.shared_frame,
            false => 0,
        };
        if let Some((lo, hi)) = self.playback.loop_range.filter(|&(_, hi)| hi >= shift) {
            let lo = lo.saturating_sub(shift);
            parts.push(match hi {
                usize::MAX => format!("--loop {lo},"), // open: to the end
                hi => format!("--loop {lo},{}", hi - shift),
            });
        }
        // The stats region, and whether the tone follows it.
        if let Some(r) = self.stats_region {
            parts.push(format!(
                "--stats-region {},{},{},{}",
                r.min.x,
                r.min.y,
                r.width(),
                r.height()
            ));
            if self.panes.iter().any(|p| p.region_tone) {
                parts.push("--region-tone 1".into());
            }
        }
        if n > 0 {
            if self.current != 0 {
                parts.push(format!("--pane {}", self.current.min(n - 1)));
            }
            if self.control != 0 {
                parts.push(format!("--control {}", self.control.min(n - 1)));
            }
            if self.mode == Mode::Ab || exact {
                parts.push(match exact {
                    true => format!("--ab {},{},{}", self.slot_a, self.slot_b, self.ab_split),
                    false => format!("--ab {},{},{:.3}", self.slot_a, self.slot_b, self.ab_split),
                });
            }
        }
        parts
    }

    pub(super) fn open_dialog(&mut self, ctx: &egui::Context) {
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter("Images & sequences", &media::image_exts())
            .add_filter("Videos", &media::video_exts())
            .add_filter("All files", &["*"])
            .pick_files()
        {
            self.open_paths(paths, ctx);
        }
    }

    // ---- loading ---------------------------------------------------------
    /// Open plain paths (from the file dialog or a drag-and-drop) — each file
    /// becomes its own pane, while a **dropped directory** opens as one
    /// concatenated sequence of its image files plus one pane per video
    /// (like `cim folder`).
    pub(super) fn open_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        self.open_inputs(
            paths.into_iter().flat_map(cli::inputs_for_path).collect(),
            ctx,
        );
    }

    /// Open a list of CLI inputs in the background (see [`Preload`]).
    pub(super) fn open_inputs(&mut self, inputs: Vec<cli::Input>, ctx: &egui::Context) {
        let preload = Preload::start(inputs);
        preload.set_waker(ctx);
        self.opening.push_back(preload);
    }

    /// Add the panes of finished background opens, in the order they started.
    pub(super) fn poll_opening(&mut self) {
        while self.opening.front().is_some_and(|p| p.thread.is_finished()) {
            let mut preload = self.opening.pop_front().expect("checked above");
            let reply = preload.reply.take();
            let (confirm, discover) = (preload.confirm, preload.discover);
            let loaded = preload.join();
            // The startup open is the first to land (opens are drained oldest
            // first); it is the only one that can end the app.
            let startup = std::mem::take(&mut self.startup_open);
            if let Some(reply) = reply {
                // An agent's open never waits on the confirmation: no one is
                // there to answer it. Past the limit it is refused, unless the
                // agent said to open anyway.
                let total = self.sequences_after(&loaded.items);
                if total > SEQ_WARN_LIMIT && !confirm {
                    self.pending_view = None;
                    let room = SEQ_WARN_LIMIT.saturating_sub(self.sequences_after(&[]));
                    reply.fail(format!(
                        "that would leave {total} sequences open, more than {SEQ_WARN_LIMIT} \
                         ({room} more would fit now): heavy on CPU and memory, much slower over \
                         a network mount. Pass confirm: true to open them anyway{}",
                        match loaded.errors.is_empty() {
                            true => String::new(),
                            false => format!(" (and: {})", loaded.errors.join("; ")),
                        }
                    ));
                    continue;
                }
                let base = self.panes.len();
                // Its view flags are checked once its panes exist: what
                // doesn't apply is refused, all of it, and said in the answer.
                let view = self.pending_view.take();
                if !loaded.items.is_empty() {
                    self.commit_open(loaded.items);
                }
                let mut reads = false;
                let rejected = view
                    .as_ref()
                    .map(|v| self.check_view(v))
                    .unwrap_or_default();
                if let Some(view) = view.filter(|_| rejected.is_empty() && self.panes.len() > base)
                {
                    reads = view.reads_layers();
                    self.apply_view_state(view);
                }
                let added: Vec<usize> = (base..self.panes.len()).collect();
                if added.is_empty() {
                    reply.fail(match loaded.errors.is_empty() {
                        true => "nothing opened".to_string(),
                        false => loaded.errors.join("; "),
                    });
                } else {
                    if discover {
                        self.load_offsets();
                    }
                    let mut answer = serde_json::json!({"panes": added, "errors": loaded.errors});
                    if !rejected.is_empty() {
                        answer["rejected"] = agent::rejected_json(&rejected);
                        answer["warning"] = serde_json::json!(agent::refusal(&rejected));
                    }
                    self.answer_read(answer, reads, reply);
                }
                continue;
            }
            if let Some(e) = loaded.errors.into_iter().last() {
                self.error_popup = Some(e);
            }
            self.gate_open(loaded.items);
            // A command line naming media of which none opened leaves nothing
            // to look at: quit once its error has been read (`draw_modals`).
            // Every failed input reports an error, so the popup is up.
            if startup && self.panes.is_empty() && self.pending_open.is_none() {
                self.quit_on_dismiss = self.error_popup.is_some();
            }
        }
    }

    /// Add loaded items as panes — unless the result would leave more than
    /// `SEQ_WARN_LIMIT` sequences open, in which case they wait in
    /// `pending_open` behind a confirmation.
    fn gate_open(&mut self, loaded: Vec<OpenItem>) {
        if self.sequences_after(&loaded) > SEQ_WARN_LIMIT {
            match &mut self.pending_open {
                Some(pend) => pend.extend(loaded),
                None => self.pending_open = Some(loaded),
            }
            return;
        }
        self.commit_open(loaded);
    }

    /// How many sequences would be open once `loaded` is added: those open,
    /// those waiting on the confirmation, and its own.
    fn sequences_after(&self, loaded: &[OpenItem]) -> usize {
        let open_seqs = self.panes.iter().filter(|p| p.media.is_sequence()).count();
        let waiting_seqs = self
            .pending_open
            .as_ref()
            .map(|b| b.iter().filter(|it| it.is_sequence()).count())
            .unwrap_or(0);
        open_seqs + waiting_seqs + loaded.iter().filter(|it| it.is_sequence()).count()
    }

    /// Add a batch of already-loaded media as panes and re-settle the view
    /// selectors. Shared by the immediate path and the confirmed ">8 sequences"
    /// path (`update`), so both run the same post-open fixups.
    pub(super) fn commit_open(&mut self, loaded: Vec<OpenItem>) {
        // A replica's index is 0-based over these inputs (`-r` appends them
        // after the media they show), so record the offset of where they land.
        // A Compute pane's sources are over the whole pane list instead: the
        // same on a fresh launch, and an agent's open names the panes open by
        // the indices `state` gives them (a drop never carries Compute items).
        let base = self.panes.len();
        // Pass 1: create every pane in order, so a Compute pane lands at its
        // original index. Its sources (given as indices) are resolved in pass 2,
        // once the panes they point at exist (they may appear *after* it).
        let mut computes: Vec<(usize, usize, Option<usize>)> = Vec::new();
        let mut mirrors: Vec<(usize, usize)> = Vec::new();
        for item in loaded {
            match item {
                OpenItem::Media(m, source) => self.add_pane(m, source),
                OpenItem::Mirror(m, source, k) => {
                    self.add_pane(m, source);
                    mirrors.push((self.panes.len() - 1, k));
                }
                OpenItem::Compute {
                    kind,
                    a,
                    b,
                    surface,
                    fft,
                    div,
                } => {
                    let i = self.add_configured_compute_pane(kind);
                    if let Some(c) = self.panes[i].compute.as_mut() {
                        if let Some(opts) = surface {
                            c.surface.opts = opts;
                        }
                        c.fft = fft;
                        c.div = div;
                    }
                    computes.push((i, a, b));
                }
            }
        }
        // Pass 2: wire each Compute pane's sources (pane index → stable id) and
        // compute it best-effort (a source frame not yet resident just leaves a
        // status; the auto-refresh recomputes once frames land). Sources may be
        // other Compute panes, so wire them in list order and drop any that
        // would close a cycle — a hand-edited view command can name one, and a
        // cycle would recompute forever.
        for &(i, a, b) in &computes {
            let a_id = self.compute_source_id(i, a);
            let b_id = b.and_then(|b| self.compute_source_id(i, b));
            if let Some(c) = self.panes[i].compute.as_mut() {
                c.source_id = a_id;
                c.source_b = b_id;
            }
        }
        // A replica's media pane (index → id), when it is one: a pane with media
        // of its own, not a replica itself.
        for &(i, k) in &mirrors {
            let of = self
                .panes
                .get(base + k)
                .filter(|p| p.mirror_of.is_none() && !matches!(p.source, Source::Computed))
                .map(|p| p.id);
            self.panes[i].mirror_of = of;
        }
        // Compute only once every source is wired, so a pane reading another
        // Compute pane doesn't run against its placeholder. Order within the
        // batch still isn't dependency order — `refresh_auto_compute` settles
        // the chain on the next update, since a replayed pane is `armed`.
        for &(i, ..) in &computes {
            self.recompute_pane(i);
        }
        let n = self.panes.len();
        self.current = self.current.min(n.saturating_sub(1));
        self.slot_a = self.slot_a.min(n.saturating_sub(1));
        self.slot_b = self.slot_b.min(n.saturating_sub(1));
        if n >= 2 && self.slot_a == self.slot_b {
            self.slot_b = self.slot_a + 1;
        }
        self.shared_view.needs_fit = true;
        // A view state deferred at startup (behind the warning) applies now that
        // the panes exist.
        if let Some(v) = self.pending_view.take() {
            self.apply_view_state(v);
        }
    }

    /// Push a freshly loaded media as a new pane with default per-pane state.
    pub(super) fn add_pane(&mut self, media: Media, source: Source) {
        let id = self.next_id;
        self.next_id += 1;
        // Basic (Linear, the clip on above 8 bits) with the default profile's
        // changes.
        let visual = self.opening_visual(&media);
        // Transformations sync is on by default; the first opened media seeds the
        // shared set (so its depth-appropriate tone becomes the group default).
        if self.panes.is_empty() {
            self.shared_visual = visual;
            self.shared_rotation = 0.0;
        }
        self.panes.push(Pane {
            id,
            source,
            media,
            custom_name: None,
            tex: PaneTex::default(),
            transform: ViewTransform::default(),
            frame: 0,
            sync_spatial: true,
            sync_temporal: true,
            sync_tone: true,
            sync_geometry: true,
            visible: true,
            visual,
            scale: false,
            rotation: 0.0,
            flip: [false; 2],
            dai: None,
            dai_files: Vec::new(),
            layer_files: Vec::new(),
            layers: Vec::new(),
            layer_hidden: Default::default(),
            layer_alpha: Default::default(),
            layer_inline: HashMap::new(),
            layer_watch: Watch::default(),
            mirror_of: None,
            dai_rotate: true,
            dai_column: None,
            time_column: None,
            time_unit: None,
            time_offset: 0.0,
            overlay_tex: None,
            region_tone: false,
            probe_stats: HashMap::new(),
            probe_hist: HashMap::new(),
            hist: None,
            bits_used: None,
            stats_asked: HashMap::new(),
            hist_log: None,
            compute: None,
            render_gen: 0,
            error: None,
            tex_error: None,
            pan_vel: Default::default(),
            cell: Rect::ZERO,
            region_want: None,
            region_show: None,
            region_ahead: Vec::new(),
            lens_key: None,
            eager: Eager::Off,
            watch: Watch::default(),
            fast_jump: None,
            page_anchor: None,
            global_counts: Default::default(),
            global_seen: None,
        });
        // Complete a fast-scannable sequence's length in the background as soon as
        // it opens, so the scrubber shows the true length and any index is
        // instantly seekable without the user pressing "Load offsets".
        let i = self.panes.len() - 1;
        // Opened at a known page (`FILE,PAGE@OFFSET`): land on it. `load_entry`
        // left it resident and the known length running through it, so this
        // is an ordinary in-range position, not a seek to discover. The shared
        // timeline follows unless something already moved it (an earlier
        // pane's landing); `--frame`, applied after the panes open, still wins.
        let landing = match &self.panes[i].source {
            Source::File(_, entry) => entry.known.map(|(page, _)| page),
            _ => None,
        };
        if let Some(page) = landing {
            self.panes[i].frame = page;
            if self.shared_frame == 0 && self.pending_seek.is_none() {
                self.shared_frame = page;
            }
        }
        self.request_offset_scan(i);
        self.request_dai(i);
    }

    pub(super) fn remove_media(&mut self, i: usize) {
        if i >= self.panes.len() {
            return;
        }
        let removed_id = self.panes[i].id;
        self.forget_pane_work(removed_id);
        self.work.forget_closed(removed_id);
        self.panes.remove(i);
        // Index-keyed interaction state: its index may now name another media,
        // and a gesture on the removed pane has nothing left to act on.
        self.pending_current = None;
        self.cursor_pane = None;
        self.drag_src = None;
        self.manager_drag = None;
        self.rotate_drag = None;
        self.region_sel = RegionSel::default();
        self.line_sel = LineSel::default();
        // Drop the textures tinted from it, then any overlay (own or shared)
        // that pointed at it.
        self.drop_overlays_from(removed_id);
        for v in std::iter::once(&mut self.shared_visual)
            .chain(self.panes.iter_mut().map(|p| &mut p.visual))
        {
            if v.overlay.is_some_and(|o| o.src_id == removed_id) {
                v.overlay = None;
            }
        }
        let n = self.panes.len();
        let fix = |v: &mut usize| {
            if *v > i {
                *v -= 1;
            }
            *v = (*v).min(n.saturating_sub(1));
        };
        fix(&mut self.current);
        fix(&mut self.control);
        fix(&mut self.slot_a);
        fix(&mut self.slot_b);
    }

    /// Pane `i`'s media now holds different frames (a reload, a JPEG 2000
    /// re-level, a Scale change, a Compute recompute): everything derived from
    /// the old ones is dropped, in one place so no path forgets a piece.
    ///
    /// Bumping `render_gen` is what rejects work still in flight for the old
    /// data — it is folded into `tone_sig`, so a late render can't be committed,
    /// and decode results carry it, so a late frame isn't inserted — and it is
    /// how a Compute pane reading this one notices and recomputes.
    ///
    /// `keep_tex` keeps the shown texture up until the fresh render commits (a
    /// recompute, which must not flash black) and keeps the pane's workers,
    /// whose operator instances are still the right size. Otherwise the frames
    /// may have changed size, so the texture and every worker's state go.
    pub(super) fn frames_changed(&mut self, i: usize, keep_tex: bool) {
        let id = self.panes[i].id;
        if keep_tex {
            self.work.thumb_cache.forget_pane(id);
            // Measured over the old contents (`forget_pane_work` does it otherwise).
            self.measure.forget_pane(&mut self.work.measure, id);
        } else {
            self.forget_pane_work(id);
            self.panes[i].tex.clear();
        }
        let p = &mut self.panes[i];
        p.render_gen = p.render_gen.wrapping_add(1);
        p.probe_stats.clear();
        p.probe_hist.clear();
        p.hist = None;
        p.overlay_tex = None;
        p.error = None;
        // Overlays tinted from the old contents.
        self.drop_overlays_from(id);
    }

    /// Re-decode every open JPEG 2000 pane at the level `config.jp2_max_mp` now
    /// implies, from its **kept codestream** — no file is re-read (see
    /// `media::jp2`). The image's pixel size changes with the level, so the
    /// pane is re-fitted and its texture dropped, exactly as a reload would.
    pub(super) fn relevel_jp2_panes(&mut self) {
        crate::media::jp2::set_budget_px(self.config.jp2_max_mp.saturating_mul(1_000_000));
        let budget = crate::media::jp2::budget_px();
        for i in 0..self.panes.len() {
            match self.panes[i].media.jp2_relevel(budget) {
                Ok(false) => {}
                Ok(true) => {
                    // The frame *data* changed, not just its tone, and it
                    // changed size — so unlike a Compute recompute this drops
                    // the texture and re-fits rather than keeping the old view.
                    self.frames_changed(i, false);
                    self.view_mut(i).needs_fit = true;
                }
                Err(e) => self.panes[i].error = Some(e.to_string()),
            }
        }
    }

    /// Re-open a pane's file from disk, picking up external changes while
    /// keeping its current frame (via a fastscan offset jump, else riding the
    /// frontier). Files are opened read-only with shared access, so a persistent
    /// reader never blocks another program from writing them.
    /// Reload pane `i`'s media — with the panes sharing its decoding (its
    /// replicas, or the media pane and the other replicas of a replica, §19.5),
    /// so they all show the new contents.
    pub(super) fn reload(&mut self, i: usize) {
        if i >= self.panes.len() {
            return;
        }
        let root = self.mirror_index(&self.panes[i]).unwrap_or(i);
        let root_id = self.panes[root].id;
        let group: Vec<u64> = self
            .panes
            .iter()
            .filter(|p| p.id == root_id || p.mirror_of == Some(root_id))
            .map(|p| p.id)
            .collect();
        for id in group {
            if let Some(k) = self.panes.iter().position(|p| p.id == id) {
                self.reload_one(k);
            }
        }
    }

    fn reload_one(&mut self, i: usize) {
        // A Compute pane has no file to reload; refresh it from current memory.
        if matches!(self.panes[i].source, Source::Computed) {
            self.recompute_pane(i);
            return;
        }
        // The frame the user is viewing, captured before the media is swapped so
        // we can land back on it below (the fresh media starts length 1).
        let mut target = self.frame_disp(i);
        // For a media built from several files, capture *which file* (and which
        // page within it) that frame is — the durable identity of what the user
        // is watching. The global index isn't: a re-listed folder or a file that
        // changed length shifts every index after it.
        let anchor_file = self.panes[i]
            .media
            .local_file(target)
            .map(|(p, page)| (p.to_path_buf(), page));
        // A pane opened from a **folder** re-lists it, so files added or removed
        // since it was opened join or leave the timeline — the point of reloading
        // a folder. A numbered token states its own range, so it reopens as given.
        if let Source::Sequence { token, files } = &mut self.panes[i].source {
            if let Some(fresh) = cli::folder_files(token) {
                *files = fresh;
            }
        }
        let loaded = match &self.panes[i].source {
            Source::File(p, entry) if *entry != media::TiffEntry::default() => {
                media::load_entry(p, *entry)
            }
            Source::File(p, _) => media::load(p),
            Source::Sequence { token, files } => media::load_sequence(files, token.clone()),
            Source::Computed => unreachable!(),
        };
        match loaded {
            Ok(m) => {
                self.panes[i].media = m;
                self.frames_changed(i, false);
                self.panes[i].fast_jump = None; // re-measure the (possibly new) layout
                                                // Land back on what the user was viewing. For a media spanning
                                                // several files (a folder, a concatenated run) that is a *file*
                                                // and a page within it, not a global index — the re-listing above
                                                // may have shifted every index, so the old one no longer names the
                                                // same frame. Ask for the file: `locate_file` answers from what
                                                // the fresh media already knows (a still run knows its whole file
                                                // list up front, so it's free), and beyond that `fast_jump_to_file`
                                                // page-counts the files before it by binary search and decodes the
                                                // page from its own file — headers, not a decode sweep. The index
                                                // it lands on becomes the new `target`, which the seek below uses.
                let clock = self.clock;
                let mut landed = None;
                if let Some((path, page)) = &anchor_file {
                    landed = self.panes[i].media.locate_file(path, *page);
                    if landed.is_none() {
                        // Carry the anchor this pane left last time: for a run
                        // rewritten in place it pins the page in two header reads
                        // instead of a walk. It is only reused for the same page
                        // of the same file (`PageAnchor::pins`).
                        let last = self.panes[i].page_anchor.take();
                        match media::fast_jump_to_file(
                            &mut self.panes[i].media,
                            path,
                            *page,
                            last.as_ref(),
                        ) {
                            Ok((f, anchor)) => {
                                landed = Some(f);
                                self.panes[i].page_anchor = anchor;
                            }
                            Err(_) => self.panes[i].page_anchor = None,
                        }
                    }
                }
                // Single-file media (one multi-page TIFF), or a file-anchored jump
                // that couldn't be made: land on the same global index instead.
                // The fresh media only knows its first page, so try a stride-
                // predicted fast jump, then a byte-offset jump: the page's old
                // offset re-checked against the fresh file (two header reads for
                // a file overwritten in place), or a one-off chain walk to build
                // that anchor. Failing both, `seek_to` below rides the frontier.
                if let Some(f) = landed {
                    target = f;
                    self.panes[i].media.touch(target, clock);
                } else if target > 0 {
                    if media::fast_jump(&mut self.panes[i].media, target).is_ok() {
                        self.panes[i].media.touch(target, clock);
                    } else {
                        let last = self.panes[i].page_anchor.take();
                        match media::offset_jump(&mut self.panes[i].media, target, last.as_ref()) {
                            Ok(anchor) => {
                                self.panes[i].page_anchor = Some(anchor);
                                self.panes[i].media.touch(target, clock);
                            }
                            Err(_) => self.panes[i].page_anchor = None,
                        }
                    }
                }
                if self.panes[i].sync_temporal {
                    // This pane follows the shared timeline. When it drives the
                    // loop, re-seek it to `target`: instant if the fast jump (or an
                    // already-known length) covers it, else `seek_to` arms
                    // `pending_seek` so `drive_seek` walks offsets back to it. A
                    // synced pane that doesn't drive the loop follows `shared_frame`
                    // anyway; `catching_up` grows its length to it if needed.
                    if self.loop_control() == i {
                        self.seek_to(target);
                    }
                } else {
                    // Unsynced: this pane shows its own frame index directly.
                    self.panes[i].frame = target;
                }
                // Re-baseline any file watch to the freshly-loaded contents so it
                // doesn't immediately fire again on the change we just picked up.
                // The new baseline is whatever the *next* background signature
                // reports; this also supersedes one still in flight against the
                // contents we just replaced.
                self.rebaseline_watch(i);
                // Re-complete the (fresh, length-1) media's offsets in the
                // background under a new generation — this also supersedes any
                // scan still in flight against the old contents.
                self.request_offset_scan(i);
                // The DAI may have changed with the files (or the folder's
                // listing); look again. The layers too.
                self.request_dai(i);
                self.request_layers(i);
            }
            Err(e) => self.panes[i].error = Some(t!("error.reload_failed", err = e).into_owned()),
        }
    }

    pub(super) fn reload_all(&mut self) {
        // Each once: `reload` would reload a replica's whole group per member.
        for i in 0..self.panes.len() {
            self.reload_one(i);
        }
    }
}

/// Render a path for a shell command line, double-quoting it when it contains
/// whitespace so the generated `cim …` command pastes back correctly.
/// A DAI filter condition as `--dai-filter` pieces: its limits (unless
/// `Any`), each value kept and its text, those set.
fn dai_cond_pieces(cond: &super::dai_filter::Cond) -> Vec<cli::DaiCond> {
    use super::dai_filter::Mode;
    let mut pieces = Vec::new();
    if cond.mode != Mode::Any && !(cond.lo.trim().is_empty() && cond.hi.trim().is_empty()) {
        pieces.push(cli::DaiCond::Range {
            outside: cond.mode == Mode::Outside,
            lo: cond.lo.trim().to_owned(),
            hi: cond.hi.trim().to_owned(),
        });
    }
    pieces.extend(cond.values.iter().cloned().map(cli::DaiCond::Value));
    if !cond.text.is_empty() {
        pieces.push(cli::DaiCond::Text(cond.text.clone()));
    }
    pieces
}

fn quote_path(p: &Path) -> String {
    quote_arg(&p.display().to_string())
}

/// Double-quote a command-line argument when it would not survive as one bare
/// word: it holds whitespace, or a quote that `cli::split_command` (and a
/// shell) would take as grouping. Inside the quotes only `"` needs escaping.
pub(super) fn quote_arg(s: &str) -> String {
    if s.is_empty()
        || s.chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'')
    {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

/// A per-pane on/off view flag (`--NAME 1,0,…`, [`cli::PANE_FLAGS`]): what it
/// reads and sets, and how it replays. One row per flag drives the parse, the
/// apply and the view command alike — including the rule that replaying a
/// Visualization flag unsyncs the panes it sets, so emitting one must also
/// emit `--tsync` to re-sync them.
pub(super) struct PaneFlag {
    pub name: &'static str,
    /// Part of the Visualization set (the tone sync group).
    tone: bool,
    /// The pane's effective value (the shared one when it is synced).
    pub get: fn(&CimApp, usize) -> bool,
    /// Replay: set the pane's own value.
    pub set: fn(&mut Pane, bool),
    /// The flag is written into the view command only when some pane differs
    /// from this.
    default: bool,
}

/// Pane `p`'s `k`-th layer file (`--layer-off N=K`), an agent's in-memory
/// layers not counted.
pub(super) fn layer_file(p: &Pane, k: usize) -> Option<PathBuf> {
    p.layer_files
        .iter()
        .filter(|f| !crate::layers::is_inline(f))
        .nth(k)
        .cloned()
}

/// The table, for what walks it: tests, and `state`'s readback.
pub(super) fn pane_flag_table() -> &'static [PaneFlag] {
    PANE_FLAGS
}

const PANE_FLAGS: &[PaneFlag] = &[
    // Lock the bounds to the Control media's.
    PaneFlag {
        name: "share-clip",
        tone: true,
        get: |a, i| a.visual(i).tone.share_clip,
        set: |p, v| p.visual.tone.share_clip = v,
        default: false,
    },
    PaneFlag {
        name: "global-stats",
        tone: true,
        get: |a, i| a.visual(i).tone.global,
        set: |p, v| p.visual.tone.global = v,
        default: false,
    },
    // Invert the displayed image, after the whole tone.
    PaneFlag {
        name: "invert",
        tone: true,
        get: |a, i| a.visual(i).tone.invert,
        set: |p, v| p.visual.tone.invert = v,
        default: false,
    },
    PaneFlag {
        name: "detail",
        tone: true,
        get: |a, i| a.visual(i).details,
        set: |p, v| p.visual.details = v,
        default: false,
    },
    PaneFlag {
        name: "show",
        tone: false,
        get: |a, i| a.panes[i].visible,
        set: |p, v| p.visible = v,
        default: true,
    },
    PaneFlag {
        name: "scale",
        tone: false,
        get: |a, i| a.panes[i].scale,
        set: |p, v| p.scale = v,
        default: false,
    },
    // Not part of the Geometry sync (the DAI is the media's own). On by
    // default, and the DAI is found afresh by the replay.
    PaneFlag {
        name: "dai-rotate",
        tone: false,
        get: |a, i| a.panes[i].dai_rotate,
        set: |p, v| p.dai_rotate = v,
        default: true,
    },
];

#[cfg(test)]
mod tests {
    use super::{quote_arg, PANE_FLAGS};

    /// The CLI parses exactly the flags the app gives a meaning to.
    #[test]
    fn every_pane_flag_has_a_meaning() {
        let app: Vec<&str> = PANE_FLAGS.iter().map(|f| f.name).collect();
        assert_eq!(app, crate::cli::PANE_FLAGS);
    }

    /// Whatever a path holds, the quoted argument splits back to exactly it —
    /// the view / export command's Import settings and shell replay rely on it.
    #[test]
    fn quoted_args_split_back_whole() {
        for arg in [
            "plain.tif",
            "with space.tif",
            "O'Brien/x.tif",
            "say \"hi\".tif",
            "mixed 'a' \"b\"",
            "",
        ] {
            let line = format!("cim {}", quote_arg(arg));
            assert_eq!(crate::cli::split_command(&line), ["cim", arg], "{line}");
        }
    }
}
