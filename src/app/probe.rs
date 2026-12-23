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
    /// A fresh line was being drawn last pass: its release shows it.
    drawing_line: bool,
    /// Its OS window (`native_window`), where real windows exist.
    window: native_window::NativeWindow,
    /// The media whose lines the graphs leave out (pane ids), hidden from
    /// the legend.
    pub hidden: std::collections::HashSet<u64>,
    /// The media whose legend row is under the pointer, last pass: the
    /// graph fades the others' lines.
    pub legend_hover: Option<usize>,
}

/// The window's first width, and the least it can be narrowed to.
const PROBE_W: f32 = 460.0;
const PROBE_MIN_W: f32 = 340.0;
/// From this width (and wider than tall), the list sits beside the graph.
const WIDE_AT: f32 = 760.0;
/// The list's width beside the graph.
const LIST_W: f32 = 290.0;
/// A row of the list, and the space between two (the legend's).
const ROW_H: f32 = 22.0;
const ROW_GAP: f32 = 2.0;
/// The most rows the list shows before it scrolls, above the graph.
const LIST_ROWS: f32 = 8.0;
/// The room between the two columns of the wide layout.
const COLUMN_GAP: f32 = 12.0;

impl CimApp {
    /// Show the panel on `kind` and `tab`.
    #[cfg(test)]
    pub(super) fn open_probe(&mut self, kind: ProbeKind, tab: ProbeTab) {
        self.probe.show = true;
        self.probe.kind = kind;
        self.probe.tab = tab;
    }

    /// Follow what happened since last pass: a new tool shows its kind (the
    /// Pipette opens the panel, as its readout lives there), and a fresh
    /// line's release shows it in the panel, if open (it doesn't open it).
    pub(super) fn track_probe(&mut self) {
        if self.tool != self.probe.last_tool {
            self.probe.last_tool = self.tool;
            if let Some(kind) = ProbeKind::of_tool(self.tool) {
                self.probe.kind = kind;
                // The list's selection follows: the active probe of that kind
                // (the cursor's readout for the Pipette's cursor).
                self.probes.selected = match kind {
                    ProbeKind::Pixel => self.probes.zone.filter(|&n| {
                        self.probes
                            .get(n)
                            .is_some_and(|k| k.shape.kind() == ProbeKind::Pixel)
                    }),
                    ProbeKind::Line => self.probes.line,
                    _ => self.probes.zone,
                };
            }
            if self.tool == Tool::Pipette {
                self.probe.show = true;
            }
        }
        let drawing = matches!(self.line_sel.grab, Some(LineGrab::New(_)));
        if self.probe.drawing_line && !drawing && self.line_profile.is_some() {
            self.probe.kind = ProbeKind::Line;
        }
        self.probe.drawing_line = drawing;
        // A plot zoom is for the probe it was made on.
        if !self.probe.show || self.probe.kind != ProbeKind::Line || drawing {
            self.line_zoom = Default::default();
        }
        if !self.probe.show || self.probe.tab != ProbeTab::Frame {
            self.zone_zoom = Default::default();
            self.measures.zoom = Default::default();
        }
    }

    /// The **Probe** window.
    ///
    /// Like the DAI window, in an OS window of its own (movable off the
    /// app's window, to another monitor) unless it is docked in the view or
    /// real windows don't exist.
    pub(super) fn draw_probe_panel(&mut self, ctx: &egui::Context) {
        self.pump_plugin_measures();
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
            self.measure.stop(&mut self.work);
        }
    }

    /// The panel: the probe list, then the probe it shows — side by side
    /// when the panel is wide (docked at the bottom), the list on top when it
    /// is tall (on a side, or floating).
    fn probe_body(&mut self, ui: &mut egui::Ui) {
        let size = ui.available_size();
        if size.x >= WIDE_AT && size.x > size.y * 1.4 {
            self.probe_body_wide(ui);
        } else {
            // In a scroll area filling the window: the graph sizes itself to
            // the height it shows, and past its least height the rest scrolls
            // into view rather than being cut off at the window's bottom.
            egui::ScrollArea::vertical()
                .id_salt("probe_body")
                .auto_shrink([false, false])
                .show(ui, |ui| self.probe_body_tall(ui));
        }
    }

    /// Wide: the list on the left with the legend at its bottom (each
    /// scrolling past half the height), the probe's rows, its tabs and their
    /// options in one row, and the graph on the right.
    fn probe_body_wide(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_rect_before_wrap();
        let left = Rect::from_min_size(full.min, Vec2::new(LIST_W, full.height()));
        let right = Rect::from_min_max(Pos2::new(left.right() + COLUMN_GAP, full.top()), full.max);
        let column = |ui: &mut egui::Ui, r: Rect| {
            let mut c = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(r)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            c.spacing_mut().item_spacing.y = 8.0;
            c.set_clip_rect(r.intersect(ui.clip_rect()));
            c
        };
        let (mut lui, mut rui) = (column(ui, left), column(ui, right));
        ui.painter().vline(
            left.right() + COLUMN_GAP / 2.0,
            full.y_range(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        ui.advance_cursor_after_rect(full);
        let half = full.height() / 2.0;
        self.probe_list(&mut lui, half);

        self.probe_kind_rows(&mut rui);
        let tab = self.probe_tabs_row(&mut rui, true);
        rui.separator();
        let size = rui.available_size();
        if let Some(legend) = self.probe_graph(&mut rui, tab, size) {
            let room = lui.available_height();
            let h = canvas::legend_height(legend.rows.len()).min(half).min(room);
            lui.add_space((room - h).max(0.0));
            self.draw_legend(&mut lui, legend, h);
        }
    }

    /// Tall: the list, the probe's rows, its tabs, their options, then the
    /// graph over its legend (which scrolls past half the height).
    fn probe_body_tall(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 8.0;
        self.probe_list(ui, ROW_H * LIST_ROWS + 30.0);
        ui.separator();
        self.probe_kind_rows(ui);
        let tab = self.probe_tabs_row(ui, false);
        ui.separator();
        let avail = ui.available_height();
        let legend_h = canvas::legend_height(self.measured_panes().len()).min(avail / 2.0);
        let size = Vec2::new(ui.available_width(), (avail - legend_h - 8.0).max(160.0));
        if let Some(legend) = self.probe_graph(ui, tab, size) {
            self.draw_legend(ui, legend, legend_h.max(canvas::legend_height(1)));
        }
    }

    /// The selected probe's own rows: where it is.
    fn probe_kind_rows(&mut self, ui: &mut egui::Ui) {
        match self.probe.kind {
            ProbeKind::Pixel => self.pipette_controls(ui),
            ProbeKind::Zone => self.zone_extent_row(ui),
            ProbeKind::Line => self.line_extent_row(ui),
        }
    }

    /// The tabs, **Reset graph** at the row's end and the graph's options:
    /// on the tabs' row when `wide`, on a row of their own under it
    /// otherwise. Returns the tab picked.
    fn probe_tabs_row(&mut self, ui: &mut egui::Ui, wide: bool) -> ProbeTab {
        let mut tab = self.probe.tab;
        let graph = self.frame_graph();
        ui.horizontal(|ui| {
            let opts = [
                (ProbeTab::Frame, t!("probe.frame").into_owned()),
                (ProbeTab::Time, t!("probe.time").into_owned()),
            ];
            segmented(ui, &mut tab, &opts);
            if wide {
                ui.add_space(6.0);
                ui.separator();
                self.graph_options(ui, tab, graph);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.reset_graph_button(ui, tab, graph)
            });
        });
        if !wide {
            ui.horizontal_wrapped(|ui| self.graph_options(ui, tab, graph));
        }
        self.probe.tab = tab;
        tab
    }

    /// The graph's options, each a caption over its buttons, split by a
    /// vertical rule: what the lines are **Coloured** by, then on the Over
    /// time graph the **Statistic**, on the histograms their **Scale**.
    fn graph_options(
        &mut self,
        ui: &mut egui::Ui,
        tab: ProbeTab,
        graph: Option<canvas::FrameGraph>,
    ) {
        let group = |ui: &mut egui::Ui, caption: String, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.label(egui::RichText::new(caption).size(11.0).color(MUTED));
                ui.horizontal(|ui| add(ui));
            });
        };
        let mut by = self.probes.colour_by;
        group(ui, t!("probe.opt_colour").into_owned(), &mut |ui| {
            let opts = [
                (probes::ColourBy::Media, t!("probe.by_media").into_owned()),
                (probes::ColourBy::Probe, t!("probe.by_probe").into_owned()),
            ];
            segmented(ui, &mut by, &opts);
        });
        self.probes.colour_by = by;
        if tab == ProbeTab::Frame && graph.is_some() && self.measures.any() {
            ui.separator();
            let measures = &mut self.measures;
            group(ui, t!("probe.opt_measure").into_owned(), &mut |ui| {
                measures.frame_picker(ui)
            });
        }
        let curves = self.shows_curves();
        match (tab, graph) {
            (ProbeTab::Time, _) => {
                ui.separator();
                let (measure, plugins, work) = (&mut self.measure, &self.measures, &mut self.work);
                group(ui, t!("probe.opt_statistic").into_owned(), &mut |ui| {
                    measure.metric_buttons(ui, plugins, work);
                });
            }
            (ProbeTab::Frame, Some(canvas::FrameGraph::Histograms)) if !curves => {
                ui.separator();
                let log = &mut self.zone_log;
                group(ui, t!("probe.opt_scale").into_owned(), &mut |ui| {
                    lin_log(ui, log)
                });
            }
            _ => {}
        }
    }

    /// **Reset graph**: the whole axis again (greyed while it shows it, and
    /// on the value axis, which doesn't zoom).
    fn reset_graph_button(
        &mut self,
        ui: &mut egui::Ui,
        tab: ProbeTab,
        graph: Option<canvas::FrameGraph>,
    ) {
        match (tab, graph) {
            (ProbeTab::Time, _) => self.measure.whole_button(ui),
            _ if self.shows_curves() => self.measures.zoom.whole_button(ui),
            (ProbeTab::Frame, Some(canvas::FrameGraph::Profiles)) => {
                self.line_zoom.whole_button(ui)
            }
            (ProbeTab::Frame, Some(canvas::FrameGraph::Histograms)) => {
                self.zone_zoom.whole_button(ui)
            }
            _ => {
                plot_zoom::whole_button(ui, false);
            }
        }
    }

    /// Whether the Frame tab's graph is a plugin's curves.
    fn shows_curves(&self) -> bool {
        matches!(self.frame_measure(), Some(Ok(m)) if m.curve.is_some())
    }

    /// The tab's graph, `size` at most, and its legend.
    fn probe_graph(
        &mut self,
        ui: &mut egui::Ui,
        tab: ProbeTab,
        size: Vec2,
    ) -> Option<canvas::Legend> {
        match tab {
            ProbeTab::Frame => self.probe_frame_graph(ui, size),
            ProbeTab::Time => self.probe_time_graph(ui, size),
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

    /// The probe list, at most `max_h` tall (it scrolls past that): every
    /// probe kept — a click makes one the active probe, a double-click
    /// renames it, its eye hides or shows it, its cross removes it, a
    /// right-click offers Rename, Hide, Remove — and **Clear all**.
    fn probe_list(&mut self, ui: &mut egui::Ui, max_h: f32) {
        let w = ui.available_width();
        let ids: Vec<u32> = self.probes.items.iter().map(|k| k.n).collect();
        if ids.is_empty() {
            ui.label(egui::RichText::new(t!("probe.empty")).color(MUTED));
            return;
        }
        // Laid out like the legend's media list: rows on the panel itself.
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP;
            // Clear all and the spacing under the list.
            let max_h = (max_h - 34.0).max(ROW_H * 2.0);
            egui::ScrollArea::vertical()
                .id_salt("probe_list")
                .max_height(max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for n in ids {
                        self.probe_list_row(ui, w, n);
                    }
                });
        });
        if ui.button(t!("probe.clear_all")).clicked() {
            self.clear_probes();
        }
    }

    /// Probe `n`'s row, or its name being edited (the old name selected
    /// whole, so typing replaces it).
    fn probe_list_row(&mut self, ui: &mut egui::Ui, w: f32, n: u32) {
        if let Some((m, mut text)) = self.probes.renaming.take() {
            if m == n {
                let id = Id::unique(("probe_rename", n));
                let mut out = egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .desired_width(w - 8.0)
                    .show(ui);
                let resp = out.response.response.clone();
                let escaped = ui.input(|i| i.key_pressed(Key::Escape));
                if !resp.has_focus() && !self.probes.rename_held {
                    // Until it has the keyboard, ask for it — and for its
                    // window's, when Rename was picked in another one (a
                    // tag's menu on the images, this panel being an OS
                    // window).
                    resp.request_focus();
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                if resp.has_focus() && !self.probes.rename_held {
                    self.probes.rename_held = true;
                    // The old name selected whole, so typing replaces it.
                    let end = text.chars().count();
                    out.state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(end),
                        )));
                    out.state.store(ui.ctx(), id);
                }
                if self.probes.rename_held && !resp.has_focus() {
                    if !escaped {
                        let text = text.trim().to_owned();
                        let default = self.probes.default_label(n);
                        let name = (!text.is_empty() && text != default).then_some(text);
                        self.probes.set_name(n, name);
                    }
                } else if !escaped {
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
        let row = self.probe_row(ui, w, &k, &label, &place, selected);
        if row.resp.hovered() || row.eye.hovered() || row.cross.hovered() {
            self.probes.hover_now = Some(n);
        }
        if row.eye.clicked() {
            self.set_probe_hidden(n, !k.hidden);
        } else if row.cross.clicked() {
            self.remove_probe(n);
            return;
        } else if row.resp.double_clicked() {
            self.rename_probe(n);
        } else if row.resp.clicked() {
            self.activate_probe(n);
        }
        row.resp.context_menu(|ui| {
            ui.set_min_width(probes::MENU_W);
            self.probe_menu_items(ui, n);
        });
    }

    /// Where a probe is, for its row: a pixel's centre, a zone's size, a
    /// line's length.
    fn probe_place(&self, shape: &probes::Shape) -> String {
        match *shape {
            probes::Shape::Pixel(_, [x, y]) => format!("({x}, {y})"),
            probes::Shape::Zone(r) => format!(
                "{} \u{d7} {}",
                (r.max.x.ceil() - r.min.x.floor()) as i64,
                (r.max.y.ceil() - r.min.y.floor()) as i64
            ),
            probes::Shape::Line(l) => format!("{:.0} px", (l.b - l.a).length()),
        }
    }

    /// One row of the list: the probe's tag and line sample, its label and
    /// its place, then its eye and its cross; filled while `selected`.
    fn probe_row(
        &self,
        ui: &mut egui::Ui,
        w: f32,
        k: &probes::Kept,
        label: &str,
        place: &str,
        selected: bool,
    ) -> ListRow {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click());
        // The fill first, under the buttons.
        let painter = ui.painter_at(rect);
        if selected {
            painter.rect_filled(rect, 0.0, ROW_SELECTED_FILL);
        } else if resp.hovered() {
            painter.rect_filled(rect, 0.0, Color32::from_gray(0x2e));
        }
        // The buttons at its right end, over the row.
        let button = |ui: &mut egui::Ui, right: f32, icon: Icon, hover: String| {
            let r = Rect::from_min_size(
                Pos2::new(right - ICON_SMALL.x, rect.center().y - ICON_SMALL.y / 2.0),
                ICON_SMALL,
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                icon_button(ui, icon, false, true, ICON_SMALL)
            })
            .inner
            .on_hover_text(hover)
        };
        let cross = button(
            ui,
            rect.right() - 2.0,
            Icon::Close,
            t!("probe.remove").into_owned(),
        );
        let (eye_icon, eye_hover) = if k.hidden {
            (Icon::EyeOff, t!("probe.show"))
        } else {
            (Icon::Eye, t!("probe.hide"))
        };
        let eye = button(ui, cross.rect.left(), eye_icon, eye_hover.into_owned());
        let dim = k.hidden;
        let ink = if dim { MUTED } else { TEXT_DEFAULT };
        let mut x = rect.left() + 6.0;
        let cy = rect.center().y;
        // The tag: filled while the probe is the selected one (the row's own
        // fill says so) or under the pointer.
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
            probes::ColourBy::Media => (TEXT_DEFAULT, probes::Dash::nth(k.n.max(1) as usize - 1)),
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
        let end = eye.rect.left() - 6.0;
        let place = painter.layout_no_wrap(place.to_owned(), FontId::monospace(11.0), MUTED);
        let px = end - place.size().x;
        let font = FontId::proportional(13.0);
        let mut job = egui::text::LayoutJob::single_section(
            label.to_owned(),
            egui::TextFormat::simple(font, ink),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width((px - 8.0 - x).max(8.0));
        let name = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(Pos2::new(x, cy - name.size().y / 2.0), name, ink);
        painter.galley(Pos2::new(px, cy - place.size().y / 2.0), place, MUTED);
        ListRow { resp, eye, cross }
    }
}

/// A row of the probe list: the row itself, its eye and its cross.
struct ListRow {
    resp: egui::Response,
    eye: egui::Response,
    cross: egui::Response,
}
