//! An agent's requests over the control channel (§19.4, `crate::channel`),
//! answered on the UI thread through the app's own paths: `open` is a
//! background open (answered once its panes exist), `set_view` and
//! `goto_frame` the command line's view replay, `set_layer` an in-memory
//! layer (`agent:<name>`), `capture` the export's composition of the view —
//! run off the UI thread, once what the agent asked for has landed.

use super::*;
use crate::channel::{Reply, Request};
use serde_json::{json, Value as Json};

/// The captures waiting for the view to settle (an open, a layer read, a
/// seek still going).
#[derive(Default)]
pub(super) struct Agent {
    /// Each with its height asked and its image region, if any.
    captures: Vec<(Option<u32>, Option<Rect>, Reply)>,
    /// The `goto_frame`s waiting for their seek to land (the frame asked).
    seeks: Vec<(usize, Reply)>,
    /// The answers of what named layer files, waiting for those to be read.
    reads: Vec<(Json, Reply)>,
    /// The `playback` steps waiting for theirs.
    steps: Vec<Reply>,
    /// The `export` writing its file, answered once it is written.
    export: Option<(String, Reply)>,
}

/// The flags an `export` takes: the export panel's settings.
fn export_flag(flag: &str) -> bool {
    flag.starts_with("--export-")
        || flag.starts_with("--label")
        || ["--fps", "--crf", "--jpeg-quality", "--png-bg", "--parents"].contains(&flag)
}

/// `v` rounded to a tenth: a place in image pixels, as an agent reads it.
fn tenth(v: f32) -> f64 {
    (v as f64 * 10.0).round() / 10.0
}

/// `v` rounded to a thousandth: a scale.
fn thousandth(v: f32) -> f64 {
    (v as f64 * 1000.0).round() / 1000.0
}

/// The image area of probe `shape` a capture shows: a zone's rect, a line's
/// bounds with a margin (a tenth of its length, 16 px at least), a pinned
/// pixel's square grown to 64 px round it.
fn probe_area(shape: super::probes::Shape) -> Rect {
    use super::probes::Shape;
    match shape {
        Shape::Zone(r) => r,
        Shape::Line(l) => {
            let m = (l.a.distance(l.b) * 0.1).max(16.0);
            Rect::from_two_pos(l.a, l.b).expand(m)
        }
        Shape::Pixel(r, [x, y]) => {
            let c = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
            r.union(Rect::from_center_size(c, Vec2::splat(64.0)))
        }
    }
}

/// A capture's height, in pixels: within these.
const CAPTURE_MIN: u32 = 64;
const CAPTURE_MAX: u32 = 4096;
/// The longest side of a capture when no height is asked: an image an
/// agent reads whole, its finer detail asked for with a larger `height`.
const CAPTURE_SIDE: f32 = 1568.0;

/// How many marks a `set_layer`'s answer gives the extent of.
const EXTENTS_LISTED: usize = 20;

/// Whether layer path `f` is `base`, or a group of it (`base#group`).
fn of_layer(f: &Path, base: &Path) -> bool {
    let group = || {
        let rest = f.to_str()?.strip_prefix(base.to_str()?)?;
        Some(rest.starts_with('#'))
    };
    f == base || group() == Some(true)
}

/// The view's layout as the protocol names it.
fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Grid => "grid",
        Mode::Single => "single",
        Mode::Ab => "ab",
    }
}

/// The strings of `body[key]`, an array of them.
fn strings(body: &Json, key: &str) -> Option<Vec<String>> {
    body.get(key)?
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// A refused `set_view`'s error: each flag rejected, its value and why.
pub(super) fn refusal(rejected: &[cli::Rejected]) -> String {
    let each: Vec<String> = rejected.iter().map(rejected_text).collect();
    format!(
        "{} flag(s) refused, nothing applied: {}",
        rejected.len(),
        each.join("; ")
    )
}

/// One rejected flag as text: `--pane 9: no pane 9 (2 open)`.
fn rejected_text(r: &cli::Rejected) -> String {
    match &r.value {
        Some(v) => format!("{} {v}: {}", r.flag, r.why),
        None => format!("{}: {}", r.flag, r.why),
    }
}

/// The rejected flags as the answer's `rejected` list.
pub(super) fn rejected_json(rejected: &[cli::Rejected]) -> Json {
    json!(rejected
        .iter()
        .map(|r| json!({"flag": r.flag, "value": r.value, "why": r.why}))
        .collect::<Vec<_>>())
}

impl CimApp {
    /// What of `view` can't apply to what is open, besides the values that
    /// didn't read (`view.rejected`): a pane, layer or column index past the
    /// end, a list naming more panes than are open, a frame past the known
    /// end, an operator or preset this build doesn't have.
    /// `apply_view_state` would clamp or skip each silently — fine for a
    /// replayed command, not for an agent acting on what it believes it set.
    pub(super) fn check_view(&self, view: &cli::ViewState) -> Vec<cli::Rejected> {
        let n = self.panes.len();
        let mut out = view.rejected.clone();
        let mut no_pane = |flag: &str, value: String, i: usize| {
            if i >= n {
                out.push(cli::Rejected::new(
                    flag,
                    Some(&value),
                    format!("no pane {i} ({n} open)"),
                ));
            }
        };
        if let Some(p) = view.pane {
            no_pane("--pane", p.to_string(), p);
        }
        if let Some(c) = view.control {
            no_pane("--control", c.to_string(), c);
        }
        if let Some((a, b, split)) = view.ab {
            let value = format!("{a},{b},{split}");
            no_pane("--ab", value.clone(), a);
            no_pane("--ab", value, b);
        }
        for (i, name) in &view.names {
            no_pane("--name", format!("{i}={name}"), *i);
        }
        for (i, path) in &view.dai_files {
            no_pane("--dai", format!("{i}={}", path.display()), *i);
        }
        if let Some(i) = view.time_ref {
            no_pane("--time-ref", i.to_string(), i);
        }
        for (i, column) in &view.time_columns {
            if let Some(i) = i {
                no_pane("--time-column", format!("{i}={}", column.token()), *i);
            }
        }
        for &(i, secs) in &view.time_offsets {
            if let Some(i) = i {
                no_pane("--time-offset", format!("{i}={secs}"), i);
            }
        }
        for (i, path) in &view.layer_files {
            if let Some(i) = i {
                no_pane("--layer", format!("{i}={}", path.display()), *i);
            }
        }
        for (i, spec) in &view.op_params {
            no_pane("--op-params", format!("{i}={}", spec.op), *i);
        }
        for &(i, k) in &view.layer_off {
            no_pane("--layer-off", format!("{i}={k}"), i);
        }
        for &(i, k, a) in &view.layer_opacity {
            no_pane("--layer-opacity", format!("{i}={k}={a}"), i);
        }
        // The per-pane lists: more values than panes is a list meant for
        // another set of media.
        let mut lists: Vec<(String, usize)> = vec![
            ("--tone".into(), view.tones.as_ref().map_or(0, Vec::len)),
            ("--clip".into(), view.clips.as_ref().map_or(0, Vec::len)),
            ("--curve".into(), view.curves.as_ref().map_or(0, Vec::len)),
            (
                "--bits-off".into(),
                view.bits_off.as_ref().map_or(0, Vec::len),
            ),
            ("--tsync".into(), view.tsync.as_ref().map_or(0, Vec::len)),
            ("--gsync".into(), view.gsync.as_ref().map_or(0, Vec::len)),
            (
                "--rotate".into(),
                view.rotations.as_ref().map_or(0, Vec::len),
            ),
            ("--flip".into(), view.flips.as_ref().map_or(0, Vec::len)),
        ];
        lists.extend(
            view.pane_flags
                .iter()
                .map(|(f, v)| (format!("--{f}"), v.len())),
        );
        for (flag, len) in lists {
            if len > n {
                out.push(cli::Rejected::new(
                    &flag,
                    None,
                    format!("{len} values for {n} pane(s) open"),
                ));
            }
        }
        // Layers by their place in the pane's list.
        let layers = |i: usize| {
            self.panes.get(i).map_or(0, |p| {
                p.layer_files
                    .iter()
                    .filter(|f| !crate::layers::is_inline(f))
                    .count()
            })
        };
        for &(i, k) in &view.layer_off {
            if i < n && k >= layers(i) {
                out.push(cli::Rejected::new(
                    "--layer-off",
                    Some(&format!("{i}={k}")),
                    format!(
                        "pane {i} has {} layer file(s); an agent's layers: set_layer's hidden and opacity",
                        layers(i)
                    ),
                ));
            }
        }
        for &(i, k, a) in &view.layer_opacity {
            if i < n && k >= layers(i) {
                out.push(cli::Rejected::new(
                    "--layer-opacity",
                    Some(&format!("{i}={k}={a}")),
                    format!(
                        "pane {i} has {} layer file(s); an agent's layers: set_layer's hidden and opacity",
                        layers(i)
                    ),
                ));
            }
        }
        for (k, cond) in &view.dai_filters {
            if *k >= view.dai_columns.len() {
                out.push(cli::Rejected::new(
                    "--dai-filter",
                    Some(&format!("{k}={}", cond.token())),
                    format!(
                        "no column {k}: {} --dai-column given",
                        view.dai_columns.len()
                    ),
                ));
            }
        }
        // A frame past a known end (one still discovered may yet exist).
        if let Some(f) = view.frame {
            let len = self.timeline_len();
            let known = self
                .panes
                .get(self.loop_control())
                .is_none_or(|p| p.media.at_end());
            if known && f >= len {
                out.push(cli::Rejected::new(
                    "--frame",
                    Some(&f.to_string()),
                    format!("the timeline has {len} frame(s)"),
                ));
            }
        }
        // A tone whose operator isn't loaded would show as Linear. (One a
        // pane already has goes through: `state`'s command restores it.)
        for (i, tone) in view.tones.iter().flatten().enumerate().take(n) {
            let (mode, id) = match tone {
                cli::Tone::LutAlpha => (ContrastMode::LutAlpha, "lutalpha"),
                cli::Tone::Boost => (ContrastMode::Boost, "boost"),
                _ => continue,
            };
            if !mode.library_loaded() && self.visual(i).contrast != mode {
                out.push(cli::Rejected::new(
                    "--tone",
                    Some(id),
                    format!("pane {i}: operator {id} isn't loaded in this cim"),
                ));
            }
        }
        // Operators and their presets, as this build has them.
        for (i, spec) in &view.op_params {
            let text = format!("{i}={}", spec.op);
            let Some(op) = crate::imageproc::Op::from_id(&spec.op) else {
                let ids: Vec<&str> = crate::imageproc::Op::ALL.iter().map(|o| o.id()).collect();
                out.push(cli::Rejected::new(
                    "--op-params",
                    Some(&text),
                    format!("no operator {:?}: {}", spec.op, ids.join(", ")),
                ));
                continue;
            };
            let Some(schema) = crate::imageproc::schema(op) else {
                out.push(cli::Rejected::new(
                    "--op-params",
                    Some(&text),
                    format!("operator {} isn't loaded", op.id()),
                ));
                continue;
            };
            let user = self.op_presets.of(op.id());
            if let Some(name) = &spec.preset {
                let known = schema.presets.iter().any(|p| &p.name == name)
                    || user.iter().any(|p| &p.name == name);
                if !known {
                    let names: Vec<&str> = schema
                        .presets
                        .iter()
                        .map(|p| p.name.as_str())
                        .chain(user.iter().map(|p| p.name.as_str()))
                        .collect();
                    out.push(cli::Rejected::new(
                        "--op-params",
                        Some(&text),
                        format!("no preset {name:?}: {}", names.join(", ")),
                    ));
                }
            }
            for key in spec.params.keys() {
                if !schema.params.iter().any(|p| &p.key == key) {
                    let keys: Vec<&str> = schema.params.iter().map(|p| p.key.as_str()).collect();
                    out.push(cli::Rejected::new(
                        "--op-params",
                        Some(&text),
                        format!("no parameter {key:?}: {}", keys.join(", ")),
                    ));
                }
            }
        }
        out
    }

    /// `capabilities`: what this cim can do, for an agent to ask rather than
    /// guess — its version, the tools video needs (`body["tools"]`, found by
    /// the channel's thread), what it opens, the operators with their
    /// presets and parameters, the tones, Compute kinds and view flags.
    fn capabilities(&self, body: &Json) -> Json {
        use crate::imageproc::Op;
        let operators: Vec<Json> = Op::ALL
            .iter()
            .map(|&op| {
                let schema = crate::imageproc::schema(op);
                let presets: Vec<&str> = schema
                    .iter()
                    .flat_map(|s| s.presets.iter().map(|p| p.name.as_str()))
                    .collect();
                let params: Vec<&str> = schema
                    .iter()
                    .flat_map(|s| s.params.iter().map(|p| p.key.as_str()))
                    .collect();
                let user: Vec<&str> = self
                    .op_presets
                    .of(op.id())
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect();
                json!({
                    "id": op.id(),
                    "name": op.name(),
                    "available": op.available(),
                    "presets": presets,
                    "user_presets": user,
                    "params": params,
                })
            })
            .collect();
        let compute: Vec<Json> = crate::media::Reduce::ALL
            .iter()
            .map(|k| json!({"kind": k.token(), "sources": if k.is_binary() { 2 } else { 1 }}))
            .collect();
        let flags: serde_json::Map<String, Json> = cli::VIEW_FLAGS
            .iter()
            .map(|(f, takes)| (f.to_string(), json!(takes)))
            .collect();
        // The tones that would show: an operator's only with its library.
        let tones: Vec<&str> = [
            ("linear", ContrastMode::Linear),
            ("lutalpha", ContrastMode::LutAlpha),
            ("boost", ContrastMode::Boost),
            ("raw", ContrastMode::Raw),
            ("colormap", ContrastMode::Colormap),
        ]
        .into_iter()
        .filter(|(_, m)| m.library_loaded())
        .map(|(t, _)| t)
        .collect();
        let types: serde_json::Map<String, Json> = crate::layers::TYPES
            .iter()
            .map(|(t, takes)| (t.to_string(), json!(takes)))
            .collect();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "tools": body.get("tools").cloned().unwrap_or(Json::Null),
            "opens": {
                "images": crate::media::image_exts(),
                "videos": crate::media::video_exts(),
            },
            "layouts": ["grid", "single", "ab"],
            "tones": tones,
            "palettes": [
                crate::palette::Palette::Viridis.token(),
                crate::palette::Palette::Turbo.token(),
                crate::palette::Palette::Diverging.token(),
            ],
            "operators": operators,
            "compute": compute,
            "max_sequences": SEQ_WARN_LIMIT,
            "capture_height": [CAPTURE_MIN, CAPTURE_MAX],
            "capture_side": CAPTURE_SIDE,
            "view_flags": flags,
            "layer_doc": {
                "document": crate::layers::PER_FRAME,
                "annotation": crate::layers::ANNOTATION,
                "types": types,
            },
        })
    }

    /// Answer the requests the channel brought since last frame, and the
    /// captures whose view has settled.
    pub(super) fn drain_channel(&mut self, ctx: &egui::Context) {
        let requests: Vec<Request> = match &self.channel {
            Some(server) => server.requests().collect(),
            None => return,
        };
        for Request { op, body, reply } in requests {
            // While the agent works on an answer, its requests show in that chat.
            if let Some(line) = chat::tool_line(&op, &body) {
                self.chats.log_tool(line);
            }
            match op.as_str() {
                "state" => reply.ok(self.agent_state()),
                "open" => self.agent_open(&body, reply, ctx),
                "goto_frame" => match body.get("frame").and_then(Json::as_u64) {
                    Some(f) => {
                        let f = usize::try_from(f).unwrap_or(usize::MAX);
                        self.apply_view_state(cli::ViewState {
                            frame: Some(f),
                            ..Default::default()
                        });
                        // Answered once the seek lands, with the frame it
                        // reached: past the end, the last.
                        self.agent.seeks.push((f, reply));
                    }
                    None => reply.fail("goto_frame needs a frame"),
                },
                "set_view" => {
                    let Some(args) = strings(&body, "args") else {
                        reply.fail("set_view needs args, a list of strings");
                        continue;
                    };
                    let (inputs, view) = cli::parse_args(&args);
                    if !inputs.is_empty() {
                        reply.fail("set_view takes view flags only: media go through open");
                        continue;
                    }
                    let mut rejected = self.check_view(&view);
                    for f in ["--export", "--open"] {
                        if view.given.iter().any(|g| g == f) {
                            rejected.push(cli::Rejected::new(f, None, "set_view doesn't export"));
                        }
                    }
                    if !rejected.is_empty() {
                        reply.fail(refusal(&rejected));
                        continue;
                    }
                    let applied = view.given.clone();
                    if body.get("dry_run").and_then(Json::as_bool) == Some(true) {
                        reply.ok(json!({"dry_run": true, "would_apply": applied}));
                        continue;
                    }
                    let reads = view.reads_layers();
                    self.apply_view_state(view);
                    self.answer_read(json!({"applied": applied}), reads, reply);
                }
                "set_layer" => self.agent_set_layer(&body, reply),
                "get_layer" => self.agent_get_layer(&body, reply),
                "close" => match body.get("pane").and_then(Json::as_u64) {
                    Some(i) if (i as usize) < self.panes.len() => {
                        self.remove_media(i as usize);
                        reply.ok(json!({"closed": i, "panes": self.panes.len()}));
                    }
                    Some(i) => reply.fail(format!("no pane {i}")),
                    None => reply.fail("close needs a pane"),
                },
                "capabilities" => reply.ok(self.capabilities(&body)),
                "playback" => self.agent_playback(&body, reply, ctx),
                "export" => self.agent_export(&body, reply, ctx),
                "capture" => {
                    let height = body.get("height").and_then(Json::as_u64);
                    match self.capture_region(&body) {
                        Ok(region) => {
                            self.agent
                                .captures
                                .push((height.map(|h| h as u32), region, reply))
                        }
                        Err(e) => reply.fail(e),
                    }
                }
                "measure" => self.agent_measure(&body, reply),
                "chat_wait" => self.chat_wait(reply, ctx),
                "chat_reply" => self.chat_reply(&body, reply),
                "chat_status" => match body.get("busy").and_then(Json::as_bool) {
                    Some(busy) => {
                        self.chats.status(busy);
                        reply.ok(json!({}));
                    }
                    None => reply.fail("chat_status needs busy, true or false"),
                },
                _ => reply.fail(format!("unknown op {op:?}")),
            }
        }
        self.pump_chats(ctx);
        self.drive_reads();
        self.drive_seeks(ctx);
        self.drive_captures(ctx);
        self.drive_export(ctx);
    }

    /// Answer `answer`, once the layer files it named (`reads`) are read, with
    /// what they gave: an agent hears here of a file that doesn't read whole.
    pub(super) fn answer_read(&mut self, answer: Json, reads: bool, reply: Reply) {
        match reads {
            true => self.agent.reads.push((answer, reply)),
            false => reply.ok(answer),
        }
    }

    /// Answer the requests whose layer files have been read. (A layer landing
    /// wakes the app, so nothing is asked of it here.)
    fn drive_reads(&mut self) {
        if self.agent.reads.is_empty()
            || self.panes.iter().any(|p| self.work.layers.in_flight(p.id))
        {
            return;
        }
        let layers: Vec<Json> = (0..self.panes.len())
            .filter(|&i| !self.panes[i].layer_files.is_empty())
            .map(|i| json!({"pane": i, "layers": self.layers_state(i)}))
            .collect();
        let faulty = self
            .panes
            .iter()
            .flat_map(|p| &p.layers)
            .any(|l| !l.errors.is_empty() || !l.notes.is_empty());
        for (mut answer, reply) in std::mem::take(&mut self.agent.reads) {
            answer["layers"] = json!(layers);
            if faulty {
                answer["layers_warning"] = json!(
                    "a layer file wasn't read whole: see its errors, skipped (marks not drawn) \
                     and notes (why)"
                );
            }
            reply.ok(answer);
        }
    }

    /// `export`: write the view to `path` as the export panel would — a
    /// still (`.png`, `.jpg`: the frame shown), a TIFF stack or an MP4 (the
    /// `frames` range, else the whole timeline) — in the view's layout, with
    /// the export flags given (`--export-region`, `--labels`, `--fps`…). The
    /// panel's own settings, and the saved ones, are put back once it has
    /// started. Answered once the file is written.
    fn agent_export(&mut self, body: &Json, reply: Reply, ctx: &egui::Context) {
        if self.export.run.is_some() || self.agent.export.is_some() {
            return reply.fail("an export is already running");
        }
        if self.panes.is_empty() {
            return reply.fail("no media open");
        }
        let Some(path) = body
            .get("path")
            .and_then(Json::as_str)
            .filter(|p| !p.trim().is_empty())
        else {
            return reply.fail("export needs a path (.png, .jpg, .tif or .mp4)");
        };
        let flags = strings(body, "flags").unwrap_or_default();
        let (inputs, view) = cli::parse_args(&flags);
        let mut rejected = view.rejected.clone();
        rejected.extend(
            view.given
                .iter()
                .filter(|f| !export_flag(f))
                .map(|f| cli::Rejected::new(f, None, "not an export flag: set_view sets the view")),
        );
        if !inputs.is_empty() {
            return reply.fail("export takes export flags only: media go through open");
        }
        if !rejected.is_empty() {
            return reply.fail(refusal(&rejected));
        }
        let range = match body.get("frames") {
            None => None,
            Some(v) if v == "all" => Some(None),
            Some(v) => match (
                v.get(0).and_then(Json::as_u64),
                v.get(1).and_then(Json::as_u64),
            ) {
                (Some(a), Some(b)) if a <= b => Some(Some((a as usize, b as usize))),
                _ => {
                    return reply.fail(format!(
                        "frames {v} isn't [FROM, TO] with FROM <= TO, or \"all\""
                    ))
                }
            },
        };
        // The panel's settings, and the saved ones the flags may change, to
        // put back once the export has its plan.
        let saved = (
            self.export.mode,
            self.export.region,
            self.export.range,
            self.export.out_height,
            self.export.name.clone(),
            self.export.local,
            self.export.primed,
        );
        let saved_config = (self.config.export, self.config.header_parents);
        self.export.mode = self.mode;
        self.export.region = None;
        self.export.range = None;
        if let Some(h) = body.get("height").and_then(Json::as_u64) {
            self.export.out_height = h as u32;
        }
        self.apply_export_args(&view.export);
        if let Some(r) = range {
            self.export.range = r;
        }
        self.export.name = path.to_string();
        // A still is the frame shown; a stack or a video needs its range known.
        let still = self.export_format() == export_ui::ExportFormat::Image;
        let incomplete = !still && self.export_range_incomplete();
        let started = match incomplete {
            true => Err(
                "the frames asked for aren't all known yet: open with discover \
                 (or wait for state's frames_known) before exporting them"
                    .to_string(),
            ),
            false => self.export_path().inspect(|_| self.start_export(ctx)),
        };
        (
            self.export.mode,
            self.export.region,
            self.export.range,
            self.export.out_height,
            self.export.name,
            self.export.local,
            self.export.primed,
        ) = saved;
        (self.config.export, self.config.header_parents) = saved_config;
        let out = match started {
            Ok(out) => out.display().to_string(),
            Err(e) => return reply.fail(e),
        };
        // A still is written already; a stack or a video on its thread.
        match self.export.run.is_some() {
            true => self.agent.export = Some((out, reply)),
            false if self.export.ok => reply.ok(json!({"path": out, "status": self.export.status})),
            false => reply.fail(self.export.status.clone()),
        }
    }

    /// Answer the `export` once its file is written (`export_tick` ended the
    /// run), or failed.
    fn drive_export(&mut self, ctx: &egui::Context) {
        if self.agent.export.is_none() {
            return;
        }
        if self.export.run.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        let (out, reply) = self.agent.export.take().expect("checked above");
        match self.export.ok {
            true => reply.ok(json!({"path": out, "status": self.export.status})),
            false => reply.fail(self.export.status.clone()),
        }
    }

    /// `playback`: play, pause or step the timeline (`by` frames, back when
    /// negative, through the loop window as the Step buttons do), and set
    /// the rate and the loop window. Answered with the playback's state — a
    /// step once it has landed.
    fn agent_playback(&mut self, body: &Json, reply: Reply, ctx: &egui::Context) {
        let action = body.get("action").and_then(Json::as_str);
        let fps = match body.get("fps") {
            None | Some(Json::Null) => None,
            Some(v) => match v
                .as_f64()
                .filter(|f| (1.0..=MAX_PLAY_FPS as f64).contains(f))
            {
                Some(f) => Some(f as f32),
                None => return reply.fail(format!("fps {v} isn't between 1 and {MAX_PLAY_FPS}")),
            },
        };
        // `loop`: [lo, hi], [lo, null] (to the end), or null to clear it.
        let window = match body.get("loop") {
            None => None,
            Some(Json::Null) => Some(None),
            Some(v) => {
                let lo = v.get(0).and_then(Json::as_u64);
                let hi = v.get(1).map(|h| h.as_u64());
                match (lo, hi) {
                    (Some(lo), Some(None)) if v.get(1) == Some(&Json::Null) => {
                        Some(Some((lo as usize, usize::MAX)))
                    }
                    (Some(lo), Some(Some(hi))) if lo <= hi => {
                        Some(Some((lo as usize, hi as usize)))
                    }
                    _ => {
                        return reply.fail(format!(
                            "loop {v} isn't [LO, HI] with LO <= HI, [LO, null] or null"
                        ))
                    }
                }
            }
        };
        let by = body.get("by").and_then(Json::as_i64).unwrap_or(1);
        match action {
            None | Some("play" | "pause" | "step") => {}
            Some(a) => return reply.fail(format!("no action {a:?}: play, pause or step")),
        }
        if action == Some("step") && by == 0 {
            return reply.fail("a step of 0 frames");
        }
        if let Some(f) = fps {
            self.playback.fps = f;
        }
        if let Some(w) = window {
            self.playback.loop_range = w;
        }
        match action {
            Some("play") => self.playback.playing = !self.panes.is_empty(),
            Some("pause") => self.playback.playing = false,
            Some("step") => {
                self.playback.playing = false;
                self.step_frames(by.unsigned_abs() as usize, by > 0);
                self.agent.steps.push(reply);
                ctx.request_repaint();
                return;
            }
            _ => {}
        }
        ctx.request_repaint();
        reply.ok(self.playback_state());
    }

    /// The playback as `playback` answers it.
    fn playback_state(&self) -> Json {
        let loop_range = self.playback.loop_range.map(|(lo, hi)| match hi {
            usize::MAX => json!([lo, null]),
            hi => json!([lo, hi]),
        });
        json!({
            "playing": self.playback.playing,
            "frame": self.shared_frame,
            "frames": self.timeline_len(),
            "fps": self.playback.fps,
            "loop": loop_range,
        })
    }

    /// Answer the `goto_frame`s whose seek has landed: the frame shown, and
    /// whether it isn't the one asked (the timeline ends before it); and the
    /// `playback` steps likewise.
    fn drive_seeks(&mut self, ctx: &egui::Context) {
        if self.agent.seeks.is_empty() && self.agent.steps.is_empty() {
            return;
        }
        if self.pending_seek.is_some() {
            ctx.request_repaint();
            return;
        }
        for reply in std::mem::take(&mut self.agent.steps) {
            reply.ok(self.playback_state());
        }
        let frame = self.shared_frame;
        let control = (!self.panes.is_empty()).then(|| &self.panes[self.loop_control()].media);
        let frames = control.map(|m| m.frame_count());
        let known = control.is_none_or(|m| m.at_end());
        for (asked, reply) in std::mem::take(&mut self.agent.seeks) {
            let mut answer = json!({
                "frame": frame,
                "asked": asked,
                "frames": frames,
                "frames_known": known,
            });
            if frame != asked {
                answer["clamped"] = json!(true);
            }
            reply.ok(answer);
        }
    }

    /// The part of pane `i`'s image (image pixels) seen through the screen
    /// rect `seen`, mapped through `area` shifted by `off`, as
    /// `[x0, y0, x1, y1]` — `None` when none of it is.
    pub(super) fn image_seen(&self, i: usize, seen: Rect, area: Rect, off: Vec2) -> Option<Rect> {
        let corners = [
            seen.left_top(),
            seen.right_top(),
            seen.right_bottom(),
            seen.left_bottom(),
        ];
        let mut r = Rect::NOTHING;
        for c in corners {
            r.extend_with(self.rot_screen_to_img(i, c - off, area).to_pos2());
        }
        let [w, h] = self.disp_size(i);
        let r = r.intersect(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(w as f32, h as f32),
        ));
        (r.width() > 0.0 && r.height() > 0.0).then_some(r)
    }

    /// What is open: the panes (index, name, where its files are, frames and
    /// whether that is all of them, size, sample type, tone, layers), the
    /// layout, the selected pane and the frame shown.
    fn agent_state(&self) -> Json {
        let panes: Vec<Json> = (0..self.panes.len()).map(|i| self.pane_state(i)).collect();
        json!({
            "panes": panes,
            "mode": mode_name(self.mode),
            "current": self.current,
            "frame": self.shared_frame,
            "opening": !self.opening.is_empty(),
            "probes": self.probes_state(),
            "view": self.view_json(),
        })
    }

    /// The probes the user keeps, as `state` lists them: each its number
    /// (what `measure` and `capture` take), name and place — a zone's in the
    /// view's frame, the image's own pixels on an unturned pane.
    fn probes_state(&self) -> Vec<Json> {
        use super::probes::Shape;
        self.probes
            .items
            .iter()
            .map(|k| {
                let mut out = json!({
                    "probe": k.n,
                    "name": self.probes.label(k.n),
                    "hidden": k.hidden,
                    "selected": self.probes.selected == Some(k.n),
                });
                let rect = |r: Rect| json!([r.min.x, r.min.y, r.width(), r.height()]);
                match self.live_shape(k) {
                    Shape::Zone(r) => {
                        out["kind"] = json!("zone");
                        out["region"] = rect(r);
                    }
                    Shape::Pixel(r, px) => {
                        out["kind"] = json!("pixel");
                        out["region"] = rect(r);
                        out["pixel"] = json!(px);
                    }
                    Shape::Line(l) => {
                        out["kind"] = json!("line");
                        out["line"] = json!([l.a.x, l.a.y, l.b.x, l.b.y]);
                    }
                }
                out
            })
            .collect()
    }

    /// The shared view as `state` reads it back — everything `set_view` sets
    /// that isn't a pane's own — and `command`: the view as flags, the
    /// snapshot that `set_view` re-applies (the media and the files a layer
    /// or a DAI is read from left out, so a restore reads nothing again).
    fn view_json(&self) -> Json {
        let v = self.shared_view;
        let d = &self.layer_view;
        let def = crate::layers::Display::default();
        let sizes: serde_json::Map<String, Json> = crate::layers::Kind::ALL
            .into_iter()
            .filter(|&k| d.size(k) != def.size(k))
            .map(|k| (k.token().to_string(), json!(d.size(k))))
            .collect();
        let loop_range = self.playback_state()["loop"].take();
        let tool = match self.tool {
            Tool::Pan => "pan",
            Tool::Zone => "zone",
            Tool::Line => "line",
            Tool::Pipette => "pipette",
        };
        json!({
            "zoom": v.zoom,
            "center": [v.center.x, v.center.y],
            "fit": v.needs_fit,
            "cols": self.config.max_columns,
            "control": self.control,
            "timeline": self.timeline_len(),
            "ab": [self.slot_a, self.slot_b, self.ab_split],
            "playing": self.playback.playing,
            "fps": self.playback.fps,
            "loop": loop_range,
            "stats_region": self.stats_region.map(|r| [r.min.x, r.min.y, r.width(), r.height()]),
            "tool": tool,
            "layers": {
                "hidden_classes": d.hidden,
                "min_score": d.min_score,
                "vector_scale": d.vector_scale,
                "sizes": sizes,
                "colour": d.colour.token(),
                "classes": d.classes.token(),
            },
            "dai": {
                "columns": self.dai_panel.columns,
                "filter_on": !self.dai_filter.off && !self.dai_filter.conds.is_empty(),
            },
            "by_time": self.times.driver().and_then(|id| self.pane_idx(id)).map(|i| json!({
                "reference": i,
                "time": self.time_at(self.shared_frame).map(|t| t as f64 / 1e9),
            })),
            "docks": self.dock_specs().iter().map(|d| d.token()).collect::<Vec<_>>(),
            "command": self.view_snapshot(),
        })
    }

    /// The view as `set_view` flags (`view_command_parts`, exact, with the
    /// docks), without the media and the flags that read a file (`--layer`,
    /// `--dai`, the classes' ontology and mapping): re-applied, it puts the
    /// view back as it was.
    fn view_snapshot(&self) -> Vec<String> {
        let mut parts = self.view_command_parts(true, &CmdStart::default());
        parts.extend(
            self.dock_specs()
                .iter()
                .map(|d| format!("--dock {}", d.token())),
        );
        let args: Vec<String> = parts
            .iter()
            .skip_while(|p| !p.starts_with("--"))
            .flat_map(|p| cli::split_command(p))
            .collect();
        let reads = ["--layer", "--dai", "--layer-ontology", "--layer-mapping"];
        let mut out = Vec::new();
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            if reads.contains(&a.as_str()) {
                it.next();
            } else {
                out.push(a);
            }
        }
        out
    }

    /// Pane `i` as `state` tells it. The sample type and tone are those of the
    /// frame it shows, once decoded.
    fn pane_state(&self, i: usize) -> Json {
        let p = &self.panes[i];
        let abs = |f: &PathBuf| {
            std::path::absolute(f)
                .unwrap_or_else(|_| f.clone())
                .display()
                .to_string()
        };
        let mut out = json!({
            "index": i,
            "name": self.pane_name(i),
            "kind": p.media.kind_name(),
            "frames": p.media.frame_count(),
            "frames_known": p.media.at_end(),
            // Its length still being found: a bulk load (`discover`) or a
            // header scan on its way.
            "discovering": !p.media.at_end()
                && (p.eager != Eager::Off || self.work.scanner.in_flight(p.id)),
            "size": self.disp_size(i),
            "layers": self.layers_state(i),
        });
        match &p.source {
            Source::File(f, _) => out["path"] = json!(abs(f)),
            Source::Sequence { token, files } => {
                out["token"] = json!(token);
                out["files"] = json!(files.len());
                if let Some(pages) = p.media.pages_known() {
                    out["pages"] = json!(pages);
                }
                if let (Some(a), Some(b)) = (files.first(), files.last()) {
                    out["first_file"] = json!(abs(a));
                    out["last_file"] = json!(abs(b));
                }
            }
            Source::Computed => out["computed"] = json!(true),
        }
        // A Compute pane: what it computes, from which panes, and whether its
        // result is there — until it is, the pane shows the form over a
        // placeholder whose size and samples are nobody's.
        let pending = match &p.compute {
            Some(c) => {
                let src = |id: Option<u64>| id.and_then(|id| self.pane_idx(id));
                let sources: Vec<Option<usize>> = match c.kind.is_binary() {
                    true => vec![src(c.source_id), src(c.source_b)],
                    false => vec![src(c.source_id)],
                };
                out["compute"] = json!({
                    "kind": c.kind.token(),
                    "token": self.compute_token(p),
                    "sources": sources,
                    "computed": c.computed,
                    "working": self.computing(i) || c.filling,
                    "status": c.status,
                });
                !c.computed
            }
            None => false,
        };
        if pending {
            out.as_object_mut().map(|o| o.remove("size"));
            out["decoded"] = json!(false);
            return out;
        }
        // The pane's own settings: the per-pane flags (their effective
        // value, the shared one where synced), orientation, syncs.
        for flag in super::lifecycle::pane_flag_table() {
            out[flag.name.replace('-', "_")] = json!((flag.get)(self, i));
        }
        out["rotate"] = json!(self.rotation_of(i));
        out["flip"] = json!(cli::flip_token(self.flip_of(i)));
        out["tsync"] = json!(p.sync_tone);
        out["gsync"] = json!(p.sync_geometry);
        out["region_tone"] = json!(p.region_tone);
        let frame = p.media.resident(self.frame_disp(i));
        // Whether the frame shown is decoded: until it is, its sample type
        // and tone window aren't known (and aren't given).
        out["decoded"] = json!(frame.is_some());
        if self.blank(i) {
            // On a timeline by time, outside this media's own times.
            out["shows_nothing"] = json!(true);
        }
        if let Some(frame) = &frame {
            out["dtype"] = json!(frame.kind_label());
            out["channels"] = json!(frame.channels);
        }
        out["tone"] = self.tone_state(i);
        out
    }

    /// Pane `i`'s tone as `state` and `capture` tell it: its mode, clip,
    /// curve and bits, and once the frame shown is decoded the window — the
    /// sample values shown black and white (a bent curve's ends), in the
    /// frame's own units.
    fn tone_state(&self, i: usize) -> Json {
        let vis = self.visual(i);
        let tone = &vis.tone;
        let mut t = json!({
            "mode": match vis.contrast {
                ContrastMode::Linear => "linear",
                ContrastMode::LutAlpha => "lutalpha",
                ContrastMode::Boost => "boost",
                ContrastMode::Raw => "raw",
                ContrastMode::Colormap => "colormap",
            },
            "invert": tone.invert,
            "clip": match tone.clip.enabled {
                true => json!(tone.clip.percent),
                false => json!("off"),
            },
            "curve": cli::curve_arg(tone.curve.as_ref()),
            "bits_off": format!("0x{:04x}", tone.bits_off),
        });
        if vis.contrast == ContrastMode::Colormap {
            t["palette"] = json!(tone.palette.token());
        }
        if let Some(frame) = self.shown_frame(i) {
            let curve = self.tone_curve(i, &frame);
            t["window"] = json!([curve.lo(), curve.hi()]);
            t["linear"] = json!(curve.is_linear());
        }
        t
    }

    /// Pane `i`'s layers, each its handle (a file's path, an agent's
    /// `agent:NAME`), whether hidden, its opacity, and once read
    /// ([`layer_read`](Self::layer_read)) what it holds.
    fn layers_state(&self, i: usize) -> Vec<Json> {
        let p = &self.panes[i];
        let reading = self.work.layers.in_flight(p.id);
        p.layer_files
            .iter()
            .enumerate()
            .map(|(k, f)| {
                let hidden = p.layer_hidden.contains(f);
                let alpha = p.layer_alpha.get(f).copied().unwrap_or(1.0);
                let mut out = json!({
                    "handle": f.display().to_string(),
                    "hidden": hidden,
                    "opacity": alpha,
                });
                match p.layers.get(k).filter(|_| !reading) {
                    // Drawn by a plugin: no items to tell of.
                    Some(l) if l.plugin.is_some() => {
                        let p = l.plugin.as_ref().unwrap();
                        out["plugin"] = json!(p.plugin_name());
                        if let Some(why) = self.plugin_layer_error(i, p) {
                            out["errors"] = json!([why]);
                        }
                    }
                    Some(l) => self.layer_read(i, &[l], hidden || alpha <= 0.0, &mut out),
                    None => out["reading"] = json!(true),
                }
                out
            })
            .collect()
    }

    /// Put into `out` what pane `i`'s `layers` (one, or a document's groups)
    /// hold: their items, those on the frame shown and those drawn (the
    /// layers' display — hidden classes, min score — applied; none when
    /// `unseen`), and what of the files didn't read.
    fn layer_read(
        &self,
        i: usize,
        layers: &[&std::sync::Arc<crate::layers::Layer>],
        unseen: bool,
        out: &mut Json,
    ) {
        let frame = self.frame_disp(i);
        let stem = self.layer_stem(i, frame);
        let on_frame: Vec<&crate::layers::Item> = layers
            .iter()
            .flat_map(|l| l.items(frame, stem.as_deref(), self.layer_entry(i, frame, l)))
            .collect();
        let shown = match unseen {
            true => 0,
            false => on_frame
                .iter()
                .filter(|it| self.layer_view.keeps(it))
                .count(),
        };
        out["items"] = json!(layers.iter().map(|l| l.len()).sum::<usize>());
        out["on_frame"] = json!(on_frame.len());
        out["shown"] = json!(shown);
        let skipped: usize = layers.iter().map(|l| l.skipped).sum();
        if skipped > 0 {
            out["skipped"] = json!(skipped);
        }
        let told = |of: fn(&crate::layers::Layer) -> &Vec<String>| -> Vec<&String> {
            layers.iter().flat_map(|l| of(l)).collect()
        };
        for (key, told) in [
            ("errors", told(|l| &l.errors)),
            ("notes", told(|l| &l.notes)),
        ] {
            if !told.is_empty() {
                out[key] = json!(told);
            }
        }
    }

    /// The layer a `set_layer` or `get_layer` names: the agent's `name`, else
    /// a layer file by the `handle` `state` gives it (`file`: only that).
    fn named_layer(&self, body: &Json) -> Option<PathBuf> {
        let text = |key: &str| body.get(key).and_then(Json::as_str).unwrap_or_default();
        let has = |base: &Path| {
            let mut files = self.panes.iter().flat_map(|p| &p.layer_files);
            files.any(|f| of_layer(f, base))
        };
        let inline = PathBuf::from(format!("{}{}", crate::layers::INLINE, text("name")));
        if body.get("file").and_then(Json::as_bool) != Some(true) && has(&inline) {
            return Some(inline);
        }
        let file = PathBuf::from(text("handle"));
        (!crate::layers::is_inline(&file) && has(&file)).then_some(file)
    }

    /// What a capture's picture shows, for a caller that can't see it: its
    /// size, and each pane drawn — where in the picture (pixels), which
    /// media, the frame, the zoom (picture pixels per image pixel), the
    /// image rect seen when unturned, the rotation, tone and layers.
    fn describe(&self, plan: &crate::export::ExportPlan) -> Json {
        use crate::export::ExportLayout;
        let region = plan.region;
        let k = plan.out_w as f32 / region.width().max(1e-6);
        let out = |r: Rect| {
            let [x0, y0] = [(r.min.x - region.min.x) * k, (r.min.y - region.min.y) * k];
            [
                x0.round(),
                y0.round(),
                (r.width() * k).round(),
                (r.height() * k).round(),
            ]
        };
        // Each plan pane: where it lands, and the screen area its view maps.
        let placed: Vec<(usize, Rect, Rect, Rect)> = match &plan.layout {
            ExportLayout::Grid(cells) => cells
                .iter()
                .map(|c| (c.pane, c.place, c.area, c.content))
                .collect(),
            ExportLayout::Single(p, r) => vec![(*p, *r, *r, *r)],
            ExportLayout::Ab { a, b, img, split_x } => {
                let left = Rect::from_min_max(img.min, Pos2::new(*split_x, img.max.y));
                let right = Rect::from_min_max(Pos2::new(*split_x, img.min.y), img.max);
                vec![(*a, left, *img, left), (*b, right, *img, right)]
            }
        };
        let panes: Vec<Json> = placed
            .into_iter()
            .filter_map(|(k_pane, place, area, content)| {
                let i = *plan.media.get(k_pane)?;
                let ep = plan.panes.get(k_pane)?;
                let mut d = json!({
                    "pane": i,
                    "name": self.pane_name(i),
                    "rect": out(place),
                    "frame": self.frame_disp(i),
                    "zoom": thousandth(ep.view.zoom * k),
                    "rotate": self.rotation_of(i),
                    "flip": cli::flip_token(self.flip_of(i)),
                    "tone": self.tone_state(i),
                    "layers": self.layers_state(i),
                });
                if ep.rotation == 0.0 && self.flip_of(i) == [false; 2] {
                    let a = ep.view.screen_to_img(content.min, area);
                    let b = ep.view.screen_to_img(content.max, area);
                    d["image_rect"] =
                        json!([tenth(a.x), tenth(a.y), tenth(b.x - a.x), tenth(b.y - a.y)]);
                }
                Some(d)
            })
            .collect();
        json!({
            "width": plan.out_w,
            "height": plan.out_h,
            "mode": mode_name(self.mode),
            "labels": self.config.export.labels_on,
            "panes": panes,
        })
    }

    /// `open`: the media of `args` (paths, sequence tokens, folders, and any
    /// view flags, as on a command line) added as panes — or, with
    /// `replace`, in place of those open. Answered once they land.
    fn agent_open(&mut self, body: &Json, reply: Reply, ctx: &egui::Context) {
        let Some(args) = strings(body, "args") else {
            return reply.fail("open needs args, a list of strings");
        };
        let (inputs, view) = cli::parse_args(&args);
        if inputs.is_empty() {
            return reply.fail("open names no media");
        }
        let flag = |key: &str| body.get(key).and_then(Json::as_bool) == Some(true);
        if flag("replace") {
            while !self.panes.is_empty() {
                self.remove_media(self.panes.len() - 1);
            }
        }
        // Its view flags apply once its panes exist (`commit_open`).
        self.pending_view = Some(view);
        let mut preload = lifecycle::Preload::start(inputs);
        preload.reply = Some(reply);
        preload.confirm = flag("confirm");
        preload.discover = flag("discover");
        preload.set_waker(ctx);
        self.opening.push_back(preload);
    }

    /// `set_layer`: hold the agent's JSON document (`text`, checked by the
    /// channel) as layer `agent:<name>` of pane `pane`, or of every media
    /// without one — in place of the layer of that name, keeping its place,
    /// whether it is hidden and its opacity; `doc` null removes it, and no
    /// `doc` at all keeps the document, to change only `hidden` / `opacity`.
    /// A layer *file*, by its handle, is hidden, faded or removed likewise.
    fn agent_set_layer(&mut self, body: &Json, reply: Reply) {
        let name = body.get("name").and_then(Json::as_str).unwrap_or_default();
        let text = body.get("text").and_then(Json::as_str);
        let keep = body.get("doc").is_none();
        let inline = PathBuf::from(format!("{}{name}", crate::layers::INLINE));
        let base = match text {
            Some(_) => inline,
            None => self.named_layer(body).unwrap_or(inline),
        };
        let hide = body.get("hidden").and_then(Json::as_bool);
        let opacity = match body.get("opacity") {
            None | Some(Json::Null) => None,
            Some(v) => match v.as_f64().filter(|a| (0.0..=1.0).contains(a)) {
                Some(a) => Some(a as f32),
                None => return reply.fail(format!("opacity {v} isn't between 0 and 1")),
            },
        };
        let ours = |f: &PathBuf| of_layer(f, &base);
        let targets: Vec<usize> = match body.get("pane").and_then(Json::as_u64) {
            Some(i) if (i as usize) < self.panes.len() => vec![i as usize],
            Some(i) => return reply.fail(format!("no pane {i}")),
            None if keep => (0..self.panes.len())
                .filter(|&i| self.panes[i].layer_files.iter().any(ours))
                .collect(),
            None => (0..self.panes.len())
                .filter(|&i| !matches!(self.panes[i].source, Source::Computed))
                .collect(),
        };
        if keep {
            if hide.is_none() && opacity.is_none() {
                return reply.fail("set_layer needs a doc (null removes the layer), or hidden or opacity to change");
            }
            if !targets
                .iter()
                .any(|&i| self.panes[i].layer_files.iter().any(ours))
            {
                return reply.fail(format!("no layer {name:?}"));
            }
        } else if targets.is_empty() {
            return reply.fail("no media open");
        }
        let mut removed = Vec::new();
        for &i in &targets {
            let p = &mut self.panes[i];
            // The layer of that name, and its groups once split.
            let at = p.layer_files.iter().position(ours);
            let hidden = p
                .layer_files
                .iter()
                .any(|f| ours(f) && p.layer_hidden.contains(f));
            let alpha = p
                .layer_files
                .iter()
                .find(|f| ours(f))
                .and_then(|f| p.layer_alpha.get(f).copied());
            if !keep {
                if text.is_none() && at.is_some() {
                    removed.push(i);
                }
                p.layer_files.retain(|f| !ours(f));
                p.layer_hidden.retain(|f| !ours(f));
                p.layer_alpha.retain(|f, _| !ours(f));
                p.layer_inline.remove(&base);
                if let Some(text) = text {
                    p.layer_inline
                        .insert(base.clone(), std::sync::Arc::from(text));
                    p.layer_files
                        .insert(at.unwrap_or(p.layer_files.len()), base.clone());
                    if hidden {
                        p.layer_hidden.insert(base.clone());
                    }
                    if let Some(a) = alpha {
                        p.layer_alpha.insert(base.clone(), a);
                    }
                }
            }
            // Shown or not, and how opaque: on each of its groups.
            let files: Vec<PathBuf> = p.layer_files.iter().filter(|f| ours(f)).cloned().collect();
            for f in files {
                match hide {
                    Some(true) => {
                        p.layer_hidden.insert(f.clone());
                    }
                    Some(false) => {
                        p.layer_hidden.remove(&f);
                    }
                    None => {}
                }
                if let Some(a) = opacity {
                    p.layer_alpha.insert(f, a);
                }
            }
            if !keep {
                self.request_layers(i);
            }
        }
        let mut answer = json!({"layer": base.display().to_string(), "panes": targets});
        if !keep && text.is_none() {
            answer["panes"] = json!(removed);
            answer["removed"] = json!(!removed.is_empty());
        }
        if text.is_some() {
            answer["items"] = body.get("items").cloned().unwrap_or(Json::Null);
            // Where each mark lies, for an agent that can't see it: a box
            // given by its corner shows here as shifted.
            let marks = body.get("marks").and_then(Json::as_array);
            let extents: Vec<Json> = marks
                .into_iter()
                .flatten()
                .take(EXTENTS_LISTED)
                .map(|m| json!({"mark": m[0], "extent": [m[1], m[2], m[3], m[4]]}))
                .collect();
            answer["extents"] = json!(extents);
            if let Some(i) = body.get("ignored").filter(|i| *i != &json!({})) {
                answer["ignored"] = i.clone();
            }
            let outside = self.marks_outside(body, &targets);
            if !outside.is_empty() {
                answer["outside"] = json!(outside);
                answer["warning"] = json!(
                    "nothing of these marks shows on any pane named: they lie wholly outside \
                     the image, or are boxes whose outline runs all round outside it"
                );
            }
        }
        if let Some(h) = hide {
            answer["hidden"] = json!(h);
        }
        if let Some(a) = opacity {
            answer["opacity"] = json!(a);
        }
        reply.ok(answer);
    }

    /// The marks of a `set_layer` (`body["marks"]`: each its place in the
    /// document, extent and whether an upright box, as the channel read them)
    /// of which nothing shows on any pane in `panes`: wholly outside the
    /// image, or a box whose outline runs all round outside it.
    fn marks_outside(&self, body: &Json, panes: &[usize]) -> Vec<String> {
        let sizes: Vec<[usize; 2]> = panes.iter().map(|&i| self.disp_size(i)).collect();
        let marks = body.get("marks").and_then(Json::as_array);
        marks
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let m = m.as_array()?;
                let at = m.first()?.as_str()?;
                let e: Vec<f64> = m.get(1..5)?.iter().filter_map(Json::as_f64).collect();
                let &[x0, y0, x1, y1] = e.as_slice() else {
                    return None;
                };
                let upright = m.get(5).and_then(Json::as_bool) == Some(true);
                let off = |[w, h]: [usize; 2]| {
                    let (w, h) = (w as f64, h as f64);
                    let outside = x1 < 0.0 || y1 < 0.0 || x0 > w || y0 > h;
                    let around = upright && x0 < 0.0 && y0 < 0.0 && x1 > w && y1 > h;
                    outside || around
                };
                sizes.iter().all(|&s| off(s)).then(|| at.to_string())
            })
            .collect()
    }

    /// `get_layer`: layer `agent:<name>` as cim holds it, or a layer file by
    /// its handle, on each pane that has it (or pane `pane`): an agent's
    /// document, and what was read of either — its items, its errors — once
    /// read.
    fn agent_get_layer(&self, body: &Json, reply: Reply) {
        let name = body.get("name").and_then(Json::as_str).unwrap_or_default();
        let only = body.get("pane").and_then(Json::as_u64).map(|i| i as usize);
        if let Some(i) = only.filter(|&i| i >= self.panes.len()) {
            return reply.fail(format!("no pane {i}"));
        }
        let none = || {
            let mut has: Vec<String> = self
                .panes
                .iter()
                .flat_map(|p| &p.layer_files)
                .map(|f| f.display().to_string())
                .collect();
            has.sort();
            has.dedup();
            match has.is_empty() {
                true => format!("no layer {name:?}: none is open"),
                false => format!("no layer {name:?}: the layers are {}", has.join(", ")),
            }
        };
        let Some(base) = self.named_layer(body) else {
            return reply.fail(none());
        };
        let mut found = Vec::new();
        for (i, p) in self.panes.iter().enumerate() {
            let ours = |f: &&PathBuf| of_layer(f, &base);
            if only.is_some_and(|o| o != i) || !p.layer_files.iter().any(|f| ours(&f)) {
                continue;
            }
            let reading = self.work.layers.in_flight(p.id);
            let hidden = p
                .layer_files
                .iter()
                .any(|f| ours(&f) && p.layer_hidden.contains(f));
            let opacity = p
                .layer_files
                .iter()
                .find(ours)
                .and_then(|f| p.layer_alpha.get(f).copied())
                .unwrap_or(1.0);
            let mut out = json!({
                "pane": i,
                "hidden": hidden,
                "opacity": opacity,
                "reading": reading,
            });
            if let Some(text) = p.layer_inline.get(&base) {
                out["doc"] = serde_json::from_str(text).unwrap_or(Json::Null);
            }
            if !reading {
                let read: Vec<&std::sync::Arc<crate::layers::Layer>> = p
                    .layer_files
                    .iter()
                    .zip(&p.layers)
                    .filter(|(f, _)| ours(f))
                    .map(|(_, l)| l)
                    .collect();
                out["errors"] = json!([]);
                out["frame"] = json!(self.frame_disp(i));
                self.layer_read(i, &read, hidden || opacity <= 0.0, &mut out);
            }
            found.push(out);
        }
        if found.is_empty() {
            return reply.fail(none());
        }
        reply.ok(json!({"layer": base.display().to_string(), "panes": found}));
    }

    /// Run the captures waiting, once nothing they should show is still on
    /// its way: an open, a layer read, a seek.
    fn drive_captures(&mut self, ctx: &egui::Context) {
        if self.agent.captures.is_empty() {
            return;
        }
        let settling = !self.opening.is_empty()
            || self.pending_seek.is_some()
            || (0..self.panes.len()).any(|i| {
                let p = &self.panes[i];
                let filling = p.compute.as_ref().is_some_and(|c| c.filling);
                self.work.layers.in_flight(p.id) || self.computing(i) || filling
            });
        if settling {
            ctx.request_repaint();
            return;
        }
        for (height, region, reply) in std::mem::take(&mut self.agent.captures) {
            self.capture(ctx, height, region, reply);
        }
    }

    /// The shape of the probe an agent names by its number, `n`.
    pub(super) fn probe_named(&self, n: &Json) -> Result<super::probes::Shape, String> {
        let Some(n) = n.as_u64() else {
            return Err("probe is a probe's number".into());
        };
        let kept: Vec<String> = self.probes.items.iter().map(|k| k.n.to_string()).collect();
        match self.probes.get(n as u32) {
            Some(k) => Ok(self.live_shape(k)),
            None if kept.is_empty() => Err(format!("no probe {n}: none drawn")),
            None => Err(format!("no probe {n}: the probes are {}", kept.join(", "))),
        }
    }

    /// The image region a capture asks for, in image pixels: `region`
    /// (`[x, y, w, h]`), or probe `probe`'s area — a zone's rect, a line's
    /// with a margin round it, a pinned pixel with its neighbourhood. `None`
    /// for the whole view; refused when it is no region of what is open.
    fn capture_region(&self, body: &Json) -> Result<Option<Rect>, String> {
        let asked = match (body.get("region"), body.get("probe")) {
            (Some(_), Some(_)) => return Err("give region or probe, not both".into()),
            (Some(r), None) => {
                let v: Vec<f32> = r
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_f64().map(|v| v as f32))
                    .collect();
                let &[x, y, w, h] = v.as_slice() else {
                    return Err("region is [x, y, w, h], in image pixels".into());
                };
                if w <= 0.0 || h <= 0.0 {
                    return Err(format!("region {x},{y},{w},{h} has no area"));
                }
                Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
            }
            (None, Some(n)) => probe_area(self.probe_named(n)?),
            (None, None) => return Ok(None),
        };
        // Within the largest image open: the crop applies to every pane.
        let (w, h) = (0..self.panes.len())
            .filter(|&i| !self.is_surface(i))
            .map(|i| self.disp_size(i))
            .fold((0usize, 0usize), |(w, h), [a, b]| (w.max(a), h.max(b)));
        let inside = asked.intersect(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(w as f32, h as f32),
        ));
        if inside.width() < 1.0 || inside.height() < 1.0 {
            return Err(format!(
                "the region x {} to {}, y {} to {} is outside the images ({w} x {h})",
                asked.min.x, asked.max.x, asked.min.y, asked.max.y
            ));
        }
        Ok(Some(inside))
    }

    /// `capture`: the view — its layout, the frame shown, the layers — as the
    /// export composes it (§10's parity rule), `height` pixels high (the
    /// view's own by default, its longest side at most [`CAPTURE_SIDE`]),
    /// its marks and tags no smaller than on screen, answered as a base64
    /// PNG. The plan is built
    /// here; the decode, render and encode run on a thread of their own.
    fn capture(
        &mut self,
        ctx: &egui::Context,
        height: Option<u32>,
        region: Option<Rect>,
        reply: Reply,
    ) {
        // The export panel's own settings stay as the user left them.
        let saved = (
            self.export.mode,
            self.export.region,
            self.export.out_height,
            self.export.mark_scale,
        );
        self.export.mode = self.mode;
        self.export.region = region;
        let canvas = self.export_canvas();
        // The canvas's pixels: the screen's for the view, the image's for a
        // region (each pane's crop at 1:1).
        let px = if region.is_some() { 1.0 } else { self.ppp };
        let height = height
            .unwrap_or_else(|| {
                let view_h = canvas.height() * px;
                let side = canvas.width().max(canvas.height()) * px;
                (view_h * (CAPTURE_SIDE / side.max(1.0)).min(1.0)).round() as u32
            })
            .clamp(CAPTURE_MIN, CAPTURE_MAX);
        self.export.out_height = height;
        // Marks and tags no smaller than the screen shows them, in pixels,
        // so a capture smaller than the view still reads.
        let k = height as f32 / canvas.height().max(1.0);
        self.export.mark_scale = (px / k).max(1.0);
        let plan = self.build_export_plan(ctx);
        (
            self.export.mode,
            self.export.region,
            self.export.out_height,
            self.export.mark_scale,
        ) = saved;
        let mut plan = match plan {
            Ok(plan) => plan,
            Err(e) => return reply.fail(e),
        };
        plan.start = self.shared_frame;
        plan.total = 1;
        let frame = self.shared_frame;
        let shows = self.describe(&plan);
        // Without a thread, the reply goes with the closure: the connection
        // hears that cim did not answer.
        let _ = std::thread::Builder::new()
            .name("cim-capture".into())
            .spawn(move || {
                let (w, h) = (plan.out_w, plan.out_h);
                let px = plan.compose(0);
                let mut png = Vec::new();
                let encoded = image::RgbaImage::from_raw(w as u32, h as u32, px)
                    .ok_or_else(|| "a composed frame of the wrong size".to_string())
                    .and_then(|img| {
                        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                            .map_err(|e| e.to_string())
                    });
                match encoded {
                    Ok(()) => reply.ok(json!({
                        "png": crate::channel::base64(&png),
                        "width": w,
                        "height": h,
                        "frame": frame,
                        "shows": shows,
                    })),
                    Err(e) => reply.fail(e),
                }
            });
    }
}
