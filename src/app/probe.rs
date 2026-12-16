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
/// From this width (and wider than tall), the list sits beside the graph.
const WIDE_AT: f32 = 760.0;
/// The list's width beside the graph.
const LIST_W: f32 = 290.0;
/// A row of the list.
const ROW_H: f32 = 20.0;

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
                // The list's selection follows: the active probe of that kind
                // (the cursor's readout for the Pipette's cursor).
                self.probes.selected = match kind {
                    ProbeKind::Pixel if self.pipette.follow == pipette::Follow::Cursor => None,
                    ProbeKind::Line => self.probes.line,
                    _ => self.probes.zone,
                };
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

    /// The panel: the probe list, then the probe it shows — side by side
    /// when the panel is wide (docked at the bottom), the list on top when it
    /// is tall (on a side, or floating).
    fn probe_body(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 8.0;
        let size = ui.available_size();
        if size.x >= WIDE_AT && size.x > size.y * 1.4 {
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(LIST_W, size.y),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(LIST_W);
                        self.probe_list(ui);
                    },
                );
                ui.separator();
                ui.vertical(|ui| self.probe_view(ui));
            });
        } else {
            self.probe_list(ui);
            ui.separator();
            self.probe_view(ui);
        }
    }

    /// The probe the panel shows: its own rows, the tabs and the tab.
    fn probe_view(&mut self, ui: &mut egui::Ui) {
        let kind = self.probe.kind;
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
            // The graph of every probe has its options over it.
            ProbeTab::Time if !self.kept_sources().is_empty() => {}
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

    /// The probe list: the Pipette's cursor (with that tool), then every
    /// probe kept — a click makes one the active probe, a right-click offers
    /// Rename, Hide, Remove — and **Clear all**.
    fn probe_list(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let ids: Vec<u32> = self.probes.items.iter().map(|k| k.n).collect();
        let cursor = self.tool == Tool::Pipette;
        if ids.is_empty() && !cursor {
            ui.label(egui::RichText::new(t!("probe.empty")).color(MUTED));
            return;
        }
        egui::Frame::new()
            .fill(PLOT_BG)
            .stroke(Stroke::new(1.0_f32, CHROME_BORDER))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let w = w - 2.0;
                if cursor {
                    let on = self.pipette.follow == pipette::Follow::Cursor;
                    let place = self
                        .pipette
                        .last
                        .map(|[x, y]| format!("({x}, {y})"))
                        .unwrap_or_default();
                    let resp = self.probe_row(ui, w, None, &t!("probe.cursor"), &place, on);
                    if resp.clicked() {
                        self.pipette.follow = pipette::Follow::Cursor;
                        self.probes.selected = None;
                        self.probe.kind = ProbeKind::Pixel;
                    }
                }
                let max_h = ROW_H * 8.0;
                egui::ScrollArea::vertical()
                    .max_height(max_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for n in ids {
                            self.probe_list_row(ui, w, n);
                        }
                    });
            });
        if !self.probes.items.is_empty() && ui.button(t!("probe.clear_all")).clicked() {
            self.clear_probes();
        }
    }

    /// Probe `n`'s row, or its name being edited.
    fn probe_list_row(&mut self, ui: &mut egui::Ui, w: f32, n: u32) {
        if let Some((m, mut text)) = self.probes.renaming.take() {
            if m == n {
                let id = Id::unique(("probe_rename", n));
                let resp = ui.add_sized([w, ROW_H], egui::TextEdit::singleline(&mut text).id(id));
                if !resp.has_focus() && !resp.lost_focus() {
                    resp.request_focus();
                }
                let escaped = ui.input(|i| i.key_pressed(Key::Escape));
                if resp.lost_focus() {
                    if !escaped {
                        let text = text.trim().to_owned();
                        let default = self.probes.default_label(n);
                        let name = (!text.is_empty() && text != default).then_some(text);
                        self.probes.set_name(n, name);
                    }
                } else {
                    self.probes.renaming = Some((m, text));
                }
                return;
            }
            self.probes.renaming = Some((m, text));
        }
        let Some(k) = self.probes.get(n).cloned() else {
            return;
        };
        let place = self.probe_place(&k.shape);
        let label = self.probes.label(n);
        let selected = self.probes.selected == Some(n);
        let resp = self.probe_row(ui, w, Some(&k), &label, &place, selected);
        if resp.hovered() {
            self.probes.hover_now = Some(n);
        }
        if resp.clicked() {
            self.activate_probe(n);
        }
        resp.context_menu(|ui| {
            if self.probe_menu_items(ui, n) {
                ui.close();
            }
        });
    }

    /// Where a probe is, for its row: a pixel's centre, a zone's size, a
    /// line's length.
    fn probe_place(&self, shape: &probes::Shape) -> String {
        match *shape {
            probes::Shape::Pixel(r) => match self.probe_pane() {
                Some(idx) => {
                    let [x, y] = self.probe_centre(idx, r);
                    format!("({x}, {y})")
                }
                None => String::new(),
            },
            probes::Shape::Zone(r) => format!(
                "{} \u{d7} {}",
                (r.max.x.ceil() - r.min.x.floor()) as i64,
                (r.max.y.ceil() - r.min.y.floor()) as i64
            ),
            probes::Shape::Line(l) => format!("{:.0} px", (l.b - l.a).length()),
        }
    }

    /// One row of the list: the probe's tag and line sample (none for the
    /// cursor), its label and its place, filled while `selected`.
    fn probe_row(
        &self,
        ui: &mut egui::Ui,
        w: f32,
        k: Option<&probes::Kept>,
        label: &str,
        place: &str,
        selected: bool,
    ) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click());
        let painter = ui.painter_at(rect);
        if selected {
            painter.rect_filled(rect, 0.0, ROW_SELECTED_FILL);
        } else if resp.hovered() {
            painter.rect_filled(rect, 0.0, Color32::from_gray(0x2e));
        }
        let dim = k.is_some_and(|k| k.hidden);
        let ink = if dim { MUTED } else { TEXT_DEFAULT };
        let mut x = rect.left() + 6.0;
        let cy = rect.center().y;
        if let Some(k) = k {
            let lit = selected || self.probes.hovered == Some(k.n);
            let text_col = if lit {
                Color32::from_gray(17)
            } else {
                PROBE_COL
            };
            let galley = painter.layout_no_wrap(k.n.to_string(), FontId::monospace(11.0), text_col);
            let tag = Rect::from_min_size(
                Pos2::new(x, cy - 7.0),
                Vec2::new(galley.size().x.max(8.0) + 8.0, 14.0),
            );
            if lit {
                painter.rect_filled(tag, 0.0, PROBE_COL);
            } else {
                painter.rect_stroke(
                    tag,
                    0.0,
                    Stroke::new(1.0_f32, PROBE_COL),
                    egui::StrokeKind::Inside,
                );
            }
            painter.galley(
                Pos2::new(tag.center().x - galley.size().x / 2.0, tag.top()),
                galley,
                text_col,
            );
            x = tag.right() + 6.0;
            // Its line on the graph: the probe's colour, or its dash in grey.
            let (col, dash) = match self.probes.colour_by {
                probes::ColourBy::Probe => (probes::probe_color(k.n), probes::Dash::Solid),
                probes::ColourBy::Media => {
                    (TEXT_DEFAULT, probes::Dash::nth(k.n.max(1) as usize - 1))
                }
            };
            let col = if dim { col.gamma_multiply(0.4) } else { col };
            probes::add_dashed(
                &painter,
                vec![Pos2::new(x, cy), Pos2::new(x + 26.0, cy)],
                false,
                Stroke::new(if lit { 2.5 } else { 1.5 }, col),
                dash,
            );
            x += 32.0;
        } else {
            x += 22.0 + 32.0;
        }
        let font = FontId::proportional(13.0);
        let name = painter.layout(label.to_owned(), font, ink, rect.right() - x);
        let name_w = name.size().x;
        painter.galley(Pos2::new(x, cy - name.size().y / 2.0), name, ink);
        let place = painter.layout_no_wrap(place.to_owned(), FontId::monospace(11.0), MUTED);
        let px = (rect.right() - 6.0 - place.size().x).max(x + name_w + 8.0);
        painter.galley(Pos2::new(px, cy - place.size().y / 2.0), place, MUTED);
        resp
    }
}
