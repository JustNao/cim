//! The windowless export: `cim … --export OUT` (the export panel's **Command**
//! button writes such a line). No window and no GPU — the app is built on a bare
//! `egui::Context` (`CimApp::with_context`) and driven pass by pass through the
//! very same `CimApp::frame` the window runs, so opening, length discovery,
//! seeking, tone, Compute panes and finally `start_export` are all the live
//! code, not a re-implementation of it (§10's parity rule).
//!
//! The view is relative to the image area it was captured in (zoom/centre map
//! through its centre, and an export without a crop takes the image content
//! on screen), so the command carries that area as `--canvas W,H,PPP`; here it
//! is the whole (virtual) screen, with the chrome hidden.

use std::time::{Duration, Instant};

use super::*;

/// Quiet passes in a row before the state counts as settled — one pass can
/// look idle between a decode landing and the next one being queued.
const QUIET_PASSES: u32 = 3;
/// Give up waiting for the state to settle after this long and export anyway.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(120);
/// The image area assumed when a command carries no `--canvas`.
const DEFAULT_CANVAS: (f32, f32, f32) = (1920.0, 1080.0, 1.0);

/// Run the export the command line describes and return the process exit code:
/// 0 when the file was written, 1 when the export failed, 2 for a bad command.
pub fn run(config: Config, inputs: Vec<cli::Input>, view: cli::ViewState) -> i32 {
    let Some(out) = view.export.output.clone() else {
        return 2;
    };
    if inputs.is_empty() {
        eprintln!("cim: {}", t!("headless.no_inputs"));
        return 2;
    }
    let screen = Screen::new(
        view.export.canvas.unwrap_or(DEFAULT_CANVAS),
        config.ui_scale,
    );
    let mut app = CimApp::with_context(&screen.ctx, config, Preload::start(inputs), view);
    app.headless = true;
    // The image area is then the whole screen, as `--canvas` describes it.
    app.show_chrome = false;
    if !screen.prepare(&mut app, true) {
        return 1;
    }

    app.export.name = out;
    screen.pass(&mut app, |app, ctx| app.start_export(ctx));
    if app.export.run.is_none() {
        // A still is written synchronously; a failure also lands here, with
        // its reason in the status.
        return report(&app);
    }
    eprintln!("cim: {}", app.export.status);
    let mut last_report = Instant::now();
    loop {
        // The work is on the export thread; a pass only polls it.
        std::thread::sleep(Duration::from_millis(50));
        screen.pass(&mut app, |_, _| {});
        if app.export.run.is_none() {
            return report(&app);
        }
        if last_report.elapsed() >= Duration::from_secs(1) {
            last_report = Instant::now();
            if let Some((done, total)) = app.export_progress() {
                eprintln!("cim: {done}/{total}");
            }
        }
    }
}

/// Print the export's outcome and turn it into the exit code.
fn report(app: &CimApp) -> i32 {
    if !app.export.status.is_empty() {
        eprintln!("cim: {}", app.export.status);
    }
    if app.export.ok {
        0
    } else {
        1
    }
}

/// The virtual screen a windowless app runs on: a bare context and the size /
/// pixel density of the image area the command was captured in.
struct Screen {
    ctx: egui::Context,
    t0: Instant,
    size: Vec2,
    native_ppp: f32,
    /// The window's client rect on the desktop, in points, when a test sets
    /// one: reported as the viewport's `inner_rect`, its size as the screen's.
    inner: std::cell::Cell<Option<Rect>>,
    /// The time the app sees, in seconds, when a test sets one (real time goes
    /// on from `t0` otherwise): playback then doesn't depend on how fast the
    /// machine runs the test.
    clock: std::cell::Cell<Option<f64>>,
    /// The modifier keys held, when a test holds some.
    mods: std::cell::Cell<egui::Modifiers>,
}

impl Screen {
    /// `canvas` is `--canvas`'s `(W, H, PPP)`. `frame` applies the UI scale as
    /// egui's zoom factor on top of the native pixels per point, so it is
    /// divided back out here to land on the captured `PPP`.
    fn new((w, h, ppp): (f32, f32, f32), ui_scale: f32) -> Self {
        Self {
            ctx: egui::Context::default(),
            t0: Instant::now(),
            size: Vec2::new(w, h),
            native_ppp: ppp / ui_scale.clamp(0.5, 3.0),
            inner: Default::default(),
            clock: Default::default(),
            mods: Default::default(),
        }
    }

    /// Run one whole app update, then `then` inside the same pass (where the
    /// context has its fonts — the export's labels are rasterized from them).
    /// The pass's output (shapes, texture uploads) has nowhere to go: dropped.
    fn pass(&self, app: &mut CimApp, then: impl FnOnce(&mut CimApp, &egui::Context)) {
        self.pass_with(app, Vec::new(), then);
    }

    /// [`Screen::pass`], with input `events` (pointer moves, presses…).
    fn pass_with(
        &self,
        app: &mut CimApp,
        events: Vec<egui::Event>,
        then: impl FnOnce(&mut CimApp, &egui::Context),
    ) {
        self.pass_shapes(app, events, then);
    }

    /// [`Screen::pass_with`], handing back what the pass painted.
    fn pass_shapes(
        &self,
        app: &mut CimApp,
        events: Vec<egui::Event>,
        then: impl FnOnce(&mut CimApp, &egui::Context),
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut events = events;
        events.insert(0, egui::Event::ModifiersChanged(self.mods.get()));
        let mut raw = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                self.inner.get().map_or(self.size, |r| r.size()),
            )),
            time: Some(
                self.clock
                    .get()
                    .unwrap_or_else(|| self.t0.elapsed().as_secs_f64()),
            ),
            ..Default::default()
        };
        let vp = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
        vp.native_pixels_per_point = Some(self.native_ppp);
        vp.inner_rect = self.inner.get();
        // egui may rerun the closure within one pass (a discarded pass);
        // `then` runs once, on the first.
        let mut then = Some(then);
        // Nothing is painted, so the pass's texture uploads are dropped on
        // purpose: egui debug-asserts that a `TexturesDelta` is never dropped
        // unapplied unless it was cleared.
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.frame(ui);
            if let Some(then) = then.take() {
                then(app, ui.ctx());
            }
        });
        out.textures_delta.clear();
        out.shapes
    }

    /// Drive `app` until it is ready to export: its inputs open (the command's
    /// view and export settings apply as they land), the export range's frames
    /// discovered, and the live state the export snapshots settled. `false`
    /// when nothing opened. `verbose` reports the steps on stderr.
    fn prepare(&self, app: &mut CimApp, verbose: bool) -> bool {
        let pause = || std::thread::sleep(Duration::from_millis(2));
        // Open.
        loop {
            self.pass(app, |_, _| {});
            // With the times: on a timeline by time, the range is another.
            if app.opening.is_empty() && app.pending_open.is_none() && app.times_settled() {
                break;
            }
            pause();
        }
        if let Some(e) = app.error_popup.take() {
            if verbose {
                eprintln!("cim: {e}");
            }
        }
        if app.panes.is_empty() {
            return false;
        }
        // The export reads `export.show`: the crop's Local LUT applies while
        // the panel is open.
        app.export.show = true;

        // Discover the lengths the range needs.
        let mut requested = false;
        loop {
            self.pass(app, |_, _| {});
            if !app.export_range_incomplete() {
                break;
            }
            if !app.decoding_all {
                if requested {
                    // Discovery ran to its end and the range still isn't all
                    // there: export what exists.
                    break;
                }
                if verbose {
                    eprintln!("cim: {}", t!("headless.discovering"));
                }
                app.load_offsets();
                requested = true;
            }
            pause();
        }

        // Settle.
        let from = Instant::now();
        let mut quiet = 0;
        while quiet < QUIET_PASSES {
            self.pass(app, |_, _| {});
            quiet = if app.headless_settled() { quiet + 1 } else { 0 };
            if from.elapsed() > SETTLE_TIMEOUT {
                if verbose {
                    eprintln!("cim: {}", t!("headless.settle_timeout"));
                }
                break;
            }
            pause();
        }
        true
    }
}

impl CimApp {
    /// Whether everything the export snapshots from live state is in place: no
    /// seek still walking discovery, no background work in flight, and every
    /// exported pane's shown frame resident (a Compute reduction, global
    /// statistics and the 16-bit TIFF check all read it).
    fn headless_settled(&self) -> bool {
        self.pending_seek.is_none()
            && !self.work.busy()
            && self.pending_recompute.is_none()
            && self.work.compute.idle()
            && self.surfaces_settled()
            // The DAI rotation is part of the view being exported.
            && self.times_settled()
            // As are the layers (§19).
            && self.panes.iter().all(|p| !self.work.layers.in_flight(p.id))
            && (0..self.panes.len()).all(|i| !self.catching_up(i))
            && self
                .export_participants()
                .into_iter()
                .all(|i| self.panes[i].media.resident(self.frame_disp(i)).is_some())
    }
}

#[cfg(test)]
mod tests;
