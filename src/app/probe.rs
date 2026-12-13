//! The **Probe** panel: one window for what the image is probed by — a
//! **pixel** (the Pipette's probe), a **zone** (the stats zone) or a **line**
//! (the intensity-profile line) — and one graph, on one of two tabs:
//!
//! - **Frame**: the shown frame's distribution: a pixel's value per media on
//!   one value axis, a zone's histogram, a line's profile.
//! - **Over time**: a metric of the probe per frame, along the timeline.
//!
//! Under the graph, the media table: one row per media, so any number of
//! sequences add rows, never columns. Only one probe is shown at a time; the
//! kind follows the tool (picking Pixel picks the Pipette, Zone the Zone tool,
//! Line the Line tool, and back).

use super::*;

/// What the panel probes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ProbeKind {
    /// The Pipette's probe: a pixel, or a square round it.
    Pixel,
    /// The stats zone.
    #[default]
    Zone,
    /// The intensity-profile line.
    Line,
}

impl ProbeKind {
    /// The rail tool that draws this kind.
    fn tool(self) -> Tool {
        match self {
            ProbeKind::Pixel => Tool::Pipette,
            ProbeKind::Zone => Tool::Zone,
            ProbeKind::Line => Tool::Line,
        }
    }

    /// The kind a tool draws (`None` for Pan, which draws none).
    fn of_tool(tool: Tool) -> Option<Self> {
        match tool {
            Tool::Pan => None,
            Tool::Pipette => Some(ProbeKind::Pixel),
            Tool::Zone => Some(ProbeKind::Zone),
            Tool::Line => Some(ProbeKind::Line),
        }
    }
}

/// The graph's tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ProbeTab {
    /// The shown frame's distribution.
    #[default]
    Frame,
    /// A metric per frame, along the timeline.
    Time,
}

/// The panel's state (`CimApp::probe`).
#[derive(Default)]
pub(super) struct Probe {
    /// The window is open. Not persisted.
    pub show: bool,
    pub kind: ProbeKind,
    pub tab: ProbeTab,
    /// The tool last pass, to follow a change of tool.
    last_tool: Tool,
    /// A fresh line was being drawn last pass: its release opens the panel.
    drawing_line: bool,
    /// The panel opened by itself on a new line: removing the line closes it
    /// again. Opening it any other way, or leaving the line, forgets that.
    auto_line: bool,
    /// Its OS window (`native_window`), where real windows exist.
    window: native_window::NativeWindow,
}

impl Probe {
    /// The panel was opened (or closed) by hand: a line's removal no longer
    /// closes it.
    pub(super) fn forget_auto(&mut self) {
        self.auto_line = false;
    }
}

/// The window's first width, and the least it can be narrowed to.
const PROBE_W: f32 = 460.0;
const PROBE_MIN_W: f32 = 340.0;

impl CimApp {
    /// Show the panel on `kind` and `tab`.
    pub(super) fn open_probe(&mut self, kind: ProbeKind, tab: ProbeTab) {
        self.probe.auto_line = false;
        self.probe.show = true;
        self.probe.kind = kind;
        self.probe.tab = tab;
    }

    /// Follow what happened since last pass: a new tool shows its kind (the
    /// Pipette opens the panel, as its readout lives there), and a fresh
    /// line's release opens the panel on it.
    pub(super) fn track_probe(&mut self) {
        if self.tool != self.probe.last_tool {
            self.probe.last_tool = self.tool;
            if let Some(kind) = ProbeKind::of_tool(self.tool) {
                self.probe.kind = kind;
            }
            if self.tool == Tool::Pipette {
                self.probe.show = true;
                self.probe.auto_line = false;
            }
        }
        let drawing = matches!(self.line_sel.grab, Some(LineGrab::New(_)));
        if self.probe.drawing_line && !drawing && self.line_profile.is_some() && !self.probe.show {
            self.open_probe(ProbeKind::Line, self.probe.tab);
            self.probe.auto_line = true;
        } else if self.probe.drawing_line && !drawing && self.line_profile.is_some() {
            // Already open: show the new line, and leave it open after.
            self.probe.kind = ProbeKind::Line;
        }
        self.probe.drawing_line = drawing;
        if !self.probe.show || self.probe.kind != ProbeKind::Line {
            self.probe.auto_line = false;
        }
        // The line it opened for is gone: so is the panel.
        if self.probe.auto_line && !drawing && self.line_profile.is_none() {
            self.probe.show = false;
            self.probe.auto_line = false;
        }
        // A plot zoom is for the probe it was made on.
        if !self.probe.show || self.probe.kind != ProbeKind::Line || drawing {
            self.line_zoom = Default::default();
        }
        if !self.probe.show || self.probe.tab != ProbeTab::Frame {
            self.zone_zoom = Default::default();
        }
    }

    /// The **Probe** window.
    ///
    /// Like the DAI window, in an OS window of its own (movable off the
    /// app's window, to another monitor) unless it is docked in the view or
    /// real windows don't exist.
    pub(super) fn draw_probe_panel(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let title = t!("probe.title").into_owned();
        let mut dock = self.dock(ctx, PanelKind::Probe, title.clone());
        let pos = window_pos(ctx, PROBE_W);
        let window = egui::Window::new(title.clone())
            .fade_in(false)
            .fade_out(false)
            .id(Id::unique("probe"))
            .scroll(false)
            .resizable(true);
        if ctx.embed_viewports() || self.is_docked(PanelKind::Probe) {
            window
                .default_pos(pos)
                .default_width(PROBE_W)
                .default_height(460.0)
                .min_width(PROBE_MIN_W)
                .show_panel(ctx, &mut open, &mut dock, |ui| self.probe_body(ui));
        } else {
            let mut window = Some(window);
            open = self.show_native_window(
                ctx,
                |app| &mut app.probe.window,
                "cim probe",
                &title,
                (pos.to_vec2(), Vec2::new(PROBE_W, 460.0)),
                |app, ctx, open| {
                    let window = native_window::fill_window(ctx, window.take()?);
                    let shown = window.show_panel(ctx, open, &mut dock, |ui| {
                        ui.set_min_size(ui.available_size());
                        app.probe_body(ui)
                    })?;
                    Some(shown.response)
                },
            );
        }
        // Moved with Ctrl: it may dock on a side of the view.
        if let Some((at, down, ctrl, size)) = self.probe.window.moved.take() {
            self.own_side_drag(PanelKind::Probe, at, down, ctrl, size);
        }
        self.apply_dock(dock);
        // Its own shortcut, pressed in its OS window, may have closed it.
        if !open || !self.probe.show {
            self.probe.show = false;
            // The Pipette's readout lives here: closing it puts Pan back.
            if self.tool == Tool::Pipette {
                self.tool = Tool::Pan;
                self.probe.last_tool = Tool::Pan;
            }
            // Nothing waits on the queued frames any more.
            self.work.measure.cancel_where(|_| true);
        }
    }

    fn probe_body(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 8.0;
        let mut kind = self.probe.kind;
        ui.horizontal(|ui| {
            let opts = [
                (ProbeKind::Pixel, t!("probe.pixel").into_owned()),
                (ProbeKind::Zone, t!("probe.zone").into_owned()),
                (ProbeKind::Line, t!("probe.line").into_owned()),
            ];
            segmented(ui, &mut kind, &opts);
        });
        if kind != self.probe.kind {
            self.probe.kind = kind;
            self.tool = kind.tool();
            self.probe.last_tool = self.tool;
        }

        // The kind's own rows: where it is.
        match kind {
            ProbeKind::Pixel => self.pipette_controls(ui),
            ProbeKind::Zone => self.zone_extent_row(ui),
            ProbeKind::Line => self.line_extent_row(ui),
        }

        // The tabs, the tab's options on their right.
        let mut tab = self.probe.tab;
        ui.horizontal(|ui| {
            let opts = [
                (ProbeTab::Frame, t!("probe.frame").into_owned()),
                (ProbeTab::Time, t!("probe.time").into_owned()),
            ];
            segmented(ui, &mut tab, &opts);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.tab_options(ui, tab, kind)
            });
        });
        self.probe.tab = tab;
        ui.separator();

        match (tab, kind) {
            (ProbeTab::Frame, ProbeKind::Pixel) if self.pixel_histogram() => {
                self.zone_frame_body(ui)
            }
            (ProbeTab::Frame, ProbeKind::Pixel) => self.pixel_frame_body(ui),
            (ProbeTab::Frame, ProbeKind::Zone) => self.zone_frame_body(ui),
            (ProbeTab::Frame, ProbeKind::Line) => self.line_frame_body(ui),
            (ProbeTab::Time, kind) => self.time_body(ui, kind),
        }
    }

    /// A pinned probe of more than one pixel is a zone: its Frame tab shows
    /// the zone's histogram.
    fn pixel_histogram(&self) -> bool {
        self.pipette.follow == pipette::Follow::Pinned
            && self.stats_region.is_some()
            && !self.probe_is_single()
    }

    /// The tab's options, laid right to left at the tab row's end.
    fn tab_options(&mut self, ui: &mut egui::Ui, tab: ProbeTab, kind: ProbeKind) {
        match tab {
            ProbeTab::Frame => match kind {
                ProbeKind::Line => self.line_zoom.whole_button(ui),
                ProbeKind::Pixel if !self.pixel_histogram() => {}
                _ => {
                    self.zone_zoom.whole_button(ui);
                    lin_log(ui, &mut self.zone_log);
                }
            },
            ProbeTab::Time => {
                let kymo = kind == ProbeKind::Line
                    && self.measure.line_view == measure::LineView::Kymograph;
                if !kymo {
                    self.measure.whole_button(ui);
                    if !(kind == ProbeKind::Pixel && self.probe_is_single()) {
                        self.measure.metric_buttons(ui);
                    }
                }
                if kind == ProbeKind::Line {
                    self.measure.line_view_buttons(ui);
                }
            }
        }
    }

    /// The line's ends and length, and the button that clears it.
    fn line_extent_row(&mut self, ui: &mut egui::Ui) {
        let Some(lp) = self.line_profile else {
            ui.label(egui::RichText::new(t!("probe.no_line")).color(MUTED));
            return;
        };
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(t!(
                    "probe.line_extent",
                    x0 = lp.a.x.floor() as i64,
                    y0 = lp.a.y.floor() as i64,
                    x1 = lp.b.x.floor() as i64,
                    y1 = lp.b.y.floor() as i64,
                    len = (lp.b - lp.a).length().round() as i64
                ))
                .monospace()
                .size(11.0)
                .color(MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clear = ui.button(t!("profile.clear_line")).clicked();
            });
        });
        if clear {
            self.line_profile = None;
        }
    }
}
