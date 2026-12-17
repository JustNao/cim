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
    captures: Vec<(Option<u32>, Reply)>,
}

/// A capture's height when none is asked: the view's, in pixels, within these.
const CAPTURE_MIN: u32 = 64;
const CAPTURE_MAX: u32 = 4096;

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

impl CimApp {
    /// Answer the requests the channel brought since last frame, and the
    /// captures whose view has settled.
    pub(super) fn drain_channel(&mut self, ctx: &egui::Context) {
        let requests: Vec<Request> = match &self.channel {
            Some(server) => server.requests().collect(),
            None => return,
        };
        for Request { op, body, reply } in requests {
            match op.as_str() {
                "state" => reply.ok(self.agent_state()),
                "open" => self.agent_open(&body, reply, ctx),
                "goto_frame" => match body.get("frame").and_then(Json::as_u64) {
                    Some(f) => {
                        self.apply_view_state(cli::ViewState {
                            frame: Some(f as usize),
                            ..Default::default()
                        });
                        reply.ok(json!({"frame": f}));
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
                    self.apply_view_state(view);
                    reply.ok(json!({}));
                }
                "set_layer" => self.agent_set_layer(&body, reply),
                "capture" => {
                    let height = body.get("height").and_then(Json::as_u64);
                    self.agent.captures.push((height.map(|h| h as u32), reply));
                }
                _ => reply.fail(format!("unknown op {op:?}")),
            }
        }
        self.drive_captures(ctx);
    }

    /// What is open: the panes (index, name, frames, size, layers), the
    /// layout, the selected pane and the frame shown.
    fn agent_state(&self) -> Json {
        let panes: Vec<Json> = (0..self.panes.len())
            .map(|i| {
                let p = &self.panes[i];
                let layers: Vec<String> = p
                    .layer_files
                    .iter()
                    .map(|f| f.display().to_string())
                    .collect();
                json!({
                    "index": i,
                    "name": self.pane_name(i),
                    "frames": p.media.frame_count(),
                    "size": self.disp_size(i),
                    "layers": layers,
                })
            })
            .collect();
        json!({
            "panes": panes,
            "mode": mode_name(self.mode),
            "current": self.current,
            "frame": self.shared_frame,
            "opening": !self.opening.is_empty(),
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
        if body.get("replace").and_then(Json::as_bool) == Some(true) {
            while !self.panes.is_empty() {
                self.remove_media(self.panes.len() - 1);
            }
        }
        // Its view flags apply once its panes exist (`commit_open`).
        self.pending_view = Some(view);
        let mut preload = lifecycle::Preload::start(inputs);
        preload.reply = Some(reply);
        preload.set_waker(ctx);
        self.opening.push_back(preload);
    }

    /// `set_layer`: hold the agent's JSON document (`text`, checked by the
    /// channel) as layer `agent:<name>` of pane `pane`, or of every media
    /// without one — in place of the layer of that name, keeping its place
    /// and whether it is hidden; no document removes it.
    fn agent_set_layer(&mut self, body: &Json, reply: Reply) {
        let name = body.get("name").and_then(Json::as_str).unwrap_or_default();
        let text = body.get("text").and_then(Json::as_str);
        let base = PathBuf::from(format!("{}{name}", crate::layers::INLINE));
        let targets: Vec<usize> = match body.get("pane").and_then(Json::as_u64) {
            Some(i) if (i as usize) < self.panes.len() => vec![i as usize],
            Some(i) => return reply.fail(format!("no pane {i}")),
            None => (0..self.panes.len())
                .filter(|&i| !matches!(self.panes[i].source, Source::Computed))
                .collect(),
        };
        if targets.is_empty() {
            return reply.fail("no media open");
        }
        for &i in &targets {
            let p = &mut self.panes[i];
            // The layer of that name, and its groups once split.
            let ours = |f: &PathBuf| crate::layers::split_group(f).0 == base;
            let at = p.layer_files.iter().position(ours);
            let hidden = p
                .layer_files
                .iter()
                .any(|f| ours(f) && p.layer_hidden.contains(f));
            p.layer_files.retain(|f| !ours(f));
            p.layer_hidden.retain(|f| !ours(f));
            p.layer_inline.remove(&base);
            if let Some(text) = text {
                p.layer_inline
                    .insert(base.clone(), std::sync::Arc::from(text));
                p.layer_files
                    .insert(at.unwrap_or(p.layer_files.len()), base.clone());
                if hidden {
                    p.layer_hidden.insert(base.clone());
                }
            }
            self.request_layers(i);
        }
        reply.ok(json!({"layer": base.display().to_string(), "panes": targets}));
    }

    /// Run the captures waiting, once nothing they should show is still on
    /// its way: an open, a layer read, a seek.
    fn drive_captures(&mut self, ctx: &egui::Context) {
        if self.agent.captures.is_empty() {
            return;
        }
        let settling = !self.opening.is_empty()
            || self.pending_seek.is_some()
            || self.panes.iter().any(|p| self.work.layers.in_flight(p.id));
        if settling {
            ctx.request_repaint();
            return;
        }
        for (height, reply) in std::mem::take(&mut self.agent.captures) {
            self.capture(ctx, height, reply);
        }
    }

    /// `capture`: the view — its layout, the frame shown, the layers — as the
    /// export composes it (§10's parity rule), `height` pixels high (the
    /// view's own by default), answered as a base64 PNG. The plan is built
    /// here; the decode, render and encode run on a thread of their own.
    fn capture(&mut self, ctx: &egui::Context, height: Option<u32>, reply: Reply) {
        let view_h = (self.last_area.height() * self.ppp).round() as u32;
        let height = height.unwrap_or(view_h).clamp(CAPTURE_MIN, CAPTURE_MAX);
        // The export panel's own settings stay as the user left them.
        let saved = (self.export.mode, self.export.region, self.export.out_height);
        self.export.mode = self.mode;
        self.export.region = None;
        self.export.out_height = height;
        let plan = self.build_export_plan(ctx);
        (self.export.mode, self.export.region, self.export.out_height) = saved;
        let mut plan = match plan {
            Ok(plan) => plan,
            Err(e) => return reply.fail(e),
        };
        plan.start = self.shared_frame;
        plan.total = 1;
        let frame = self.shared_frame;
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
                    })),
                    Err(e) => reply.fail(e),
                }
            });
    }
}
