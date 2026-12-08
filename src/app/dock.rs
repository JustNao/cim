//! Panels moved into the view. Every tool panel (the floating windows, and the
//! side panels docked beside them — the LUT editor, the operator parameters, the
//! export preview) has a **move** button: pressed on a floating panel, it takes a
//! cell of the view after the panes' (the grid's next slots; in Single and A/B
//! the view shares the area with them the same way), and pressed again on the
//! panel in its cell it floats back. In its cell a panel's content is centred,
//! and scrolls both ways when it is bigger than the cell.
//!
//! Which panels are in the view is `CimApp::docked` (in the order they were
//! moved there). A docked panel that is closed gives its cell back, and takes
//! one again when it reopens. The layout is a pure function of `last_area`, so a
//! panel drawn after the central area (they all are) finds the cell the panes
//! left for it this frame.

use super::*;

/// The panels that can be moved into the view.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum PanelKind {
    Manager,
    Transform,
    OpParams,
    LutEditor,
    Profile,
    Export,
    ExportPreview,
    Settings,
    ViewCmd,
    Help,
    Dai,
    Zone,
    Measure,
    Debug,
}

/// A floating window's place, read before it is drawn (`CimApp::dock`) and
/// written back after (`CimApp::apply_dock`) — the window's content borrows the
/// app in between.
pub(super) struct Dock {
    kind: PanelKind,
    /// The cell it is drawn in, when it is in the view.
    cell: Option<Rect>,
    title: String,
    /// The move button was pressed.
    toggle: bool,
}

impl CimApp {
    /// Whether panel `kind` is open — what keeps its cell in the view.
    pub(super) fn panel_open(&self, kind: PanelKind) -> bool {
        let tone_pane = || (!self.panes.is_empty()).then(|| self.current.min(self.panes.len() - 1));
        match kind {
            PanelKind::Manager => self.show_manager,
            PanelKind::Transform => self.show_transform,
            PanelKind::OpParams => {
                self.show_transform && tone_pane().is_some_and(|i| self.op_panel_shown(i))
            }
            PanelKind::LutEditor => {
                self.show_transform && tone_pane().is_some() && self.config.lut_editor
            }
            PanelKind::Profile => self.line_window && self.line_profile.is_some(),
            PanelKind::Export | PanelKind::ExportPreview => {
                self.export.show && !self.export.selecting
            }
            PanelKind::Settings => self.show_settings,
            PanelKind::ViewCmd => self.show_viewcmd,
            PanelKind::Help => self.show_help,
            PanelKind::Dai => self.dai_panel.show,
            PanelKind::Zone => self.zone_panel,
            PanelKind::Measure => self.measure.show,
            PanelKind::Debug => self.show_debug,
        }
    }

    /// The panels in the view that are open, in their cells' order.
    fn docked_open(&self) -> Vec<PanelKind> {
        self.docked
            .iter()
            .copied()
            .filter(|&k| self.panel_open(k))
            .collect()
    }

    /// `n` cells tiling `area`: `max_columns` across, rows as needed, filled
    /// row by row — the grid's layout.
    pub(super) fn layout_slots(&self, n: usize, area: Rect) -> Vec<Rect> {
        let n = n.max(1);
        let cols = self.config.max_columns.max(1).min(n);
        let rows = n.div_ceil(cols);
        // Column/row edges snapped to the physical pixel grid, so cells tile with
        // no gap and every shared boundary is exact. A fractional edge would make
        // two adjacent cells' fills anti-alias against each other, leaving a
        // faint seam right under a pane's footer (visible only where a bright
        // image sits in the next row — hence never on the bottom row).
        let ppp = self.ppp.max(0.01);
        let snap = |v: f32| (v * ppp).round() / ppp;
        let x_edge = |c: usize| snap(area.min.x + area.width() * c as f32 / cols as f32);
        let y_edge = |r: usize| snap(area.min.y + area.height() * r as f32 / rows as f32);
        (0..n)
            .map(|k| {
                let (r, c) = (k / cols, k % cols);
                Rect::from_min_max(
                    Pos2::new(x_edge(c), y_edge(r)),
                    Pos2::new(x_edge(c + 1), y_edge(r + 1)),
                )
            })
            .collect()
    }

    /// How many cells the view's own content takes before the panels': every
    /// shown pane in the grid (one, for the hint, when none is), else one.
    fn main_slots(&self, mode: Mode, shown: usize) -> usize {
        match mode {
            Mode::Grid => shown.max(1),
            Mode::Single | Mode::Ab => 1,
        }
    }

    /// The grid's cells for the shown panes `vis`, in `area`, leaving the
    /// slots after them to the panels in the view.
    pub(super) fn grid_cells(&self, vis: &[usize], area: Rect) -> Vec<(usize, Rect)> {
        let n = self.main_slots(Mode::Grid, vis.len()) + self.docked_open().len();
        vis.iter()
            .copied()
            .zip(self.layout_slots(n, area))
            .collect()
    }

    /// Where the view's own content goes: in a grid showing panes, the whole
    /// area (`grid_cells` divides it); else the single view's
    /// (`single_area`), which also holds the grid's hint when no pane shows.
    pub(super) fn main_area(&self) -> Rect {
        if self.mode == Mode::Grid && self.panes.iter().any(|p| p.visible) {
            return self.last_area;
        }
        self.single_area()
    }

    /// The area a Single or A/B view takes: the whole area, or with panels
    /// in the view the first cell, before theirs. (The export's, too, for
    /// those layouts, whatever the view's own mode.)
    pub(super) fn single_area(&self) -> Rect {
        let k = self.docked_open().len();
        if k == 0 {
            return self.last_area;
        }
        self.layout_slots(1 + k, self.last_area)[0]
    }

    /// The cell of each panel in the view, after the view's own.
    pub(super) fn panel_cells(&self) -> Vec<(PanelKind, Rect)> {
        let docked = self.docked_open();
        if docked.is_empty() {
            return Vec::new();
        }
        let shown = self.panes.iter().filter(|p| p.visible).count();
        let main = self.main_slots(self.mode, shown);
        let slots = self.layout_slots(main + docked.len(), self.last_area);
        docked
            .into_iter()
            .zip(slots.into_iter().skip(main))
            .collect()
    }

    /// The part of panel `kind`'s cell it draws in — clear of the global bars
    /// covering the window's edges — when it is in the view.
    pub(super) fn panel_cell(&self, kind: PanelKind) -> Option<Rect> {
        if !self.docked.contains(&kind) {
            return None;
        }
        let cell = self.panel_cells().into_iter().find(|&(k, _)| k == kind)?.1;
        let (top, bot) = self.chrome_insets(cell);
        Some(Rect::from_min_max(
            Pos2::new(cell.min.x, cell.min.y + top),
            Pos2::new(cell.max.x, cell.max.y - bot),
        ))
    }

    /// Move panel `kind` into the view, or out of it back to its window.
    pub(super) fn toggle_dock(&mut self, kind: PanelKind) {
        if let Some(i) = self.docked.iter().position(|&k| k == kind) {
            self.docked.remove(i);
        } else {
            self.docked.push(kind);
        }
    }

    /// A side panel's move button, for its own header (laid out right to
    /// left, after its close button): into the view, or back out.
    pub(super) fn dock_toggle_button(&mut self, ui: &mut egui::Ui, kind: PanelKind) {
        let docked = self.docked.contains(&kind);
        let hover = if docked {
            t!("window.undock")
        } else {
            t!("window.dock")
        };
        if canvas::dock_button(ui, docked)
            .on_hover_text(hover)
            .clicked()
        {
            self.toggle_dock(kind);
        }
    }

    /// Window `kind`'s place this frame, titled `title` when in the view.
    pub(super) fn dock(&self, kind: PanelKind, title: impl Into<String>) -> Dock {
        Dock {
            kind,
            cell: self.panel_cell(kind),
            title: title.into(),
            toggle: false,
        }
    }

    /// Apply what the window's move button asked for.
    pub(super) fn apply_dock(&mut self, dock: Dock) {
        if dock.toggle {
            self.toggle_dock(dock.kind);
        }
    }
}

/// A tool window: floating with the app's close and move buttons in its title
/// bar, or in its cell of the view (`dock`).
pub(super) trait ShowPanel {
    /// `Window::open(open).show(ctx, add)`, with the app's close and move
    /// buttons — or the same content in the panel's cell when it is in the view.
    fn show_panel<R>(
        self,
        ctx: &egui::Context,
        open: &mut bool,
        dock: &mut Dock,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> Option<egui::InnerResponse<Option<R>>>;
}

impl ShowPanel for egui::Window<'_> {
    fn show_panel<R>(
        self,
        ctx: &egui::Context,
        open: &mut bool,
        dock: &mut Dock,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> Option<egui::InnerResponse<Option<R>>> {
        if !*open {
            return None;
        }
        if let Some(cell) = dock.cell {
            let mut header = Header {
                title: &dock.title,
                open,
                toggle: &mut dock.toggle,
            };
            let shown = show_docked(ctx, dock.kind, cell, Some(&mut header), add);
            return Some(egui::InnerResponse::new(Some(shown.inner), shown.response));
        }
        // No collapse: the move button replaces it.
        let shown = self.collapsible(false).show(ctx, add)?;
        let win = &shown.response;
        // egui's title bar: one row inside the window margin, as tall as the
        // (Heading) title or an interactive widget; its close button sits at
        // the row's right end, inset so the icon is on the diagonal. Ours go
        // there, the move button just left of the close one, on the window's
        // own layer so they sit on top of the title bar and nothing else.
        let style = ctx.global_style();
        let margin = style.spacing.window_margin;
        let font = egui::TextStyle::Heading.resolve(&style);
        let row_h = ctx
            .fonts_mut(|f| f.row_height(&font))
            .max(style.spacing.interact_size.y);
        let icon = style.spacing.icon_width;
        let pad = (row_h - icon) / 2.0;
        let center = Pos2::new(
            win.rect.right() - f32::from(margin.right) - pad - icon / 2.0,
            win.rect.top() + f32::from(margin.top) + row_h / 2.0,
        );
        let button = |ui_id: &str, at: Pos2| {
            egui::Ui::new(
                ctx.clone(),
                win.id.with(ui_id),
                egui::UiBuilder::new()
                    .layer_id(win.layer_id)
                    .max_rect(Rect::from_center_size(at, Vec2::splat(20.0))),
            )
        };
        if canvas::close_button(&mut button("cim_close", center))
            .on_hover_text(t!("window.close"))
            .clicked()
        {
            *open = false;
        }
        if canvas::dock_button(
            &mut button("cim_dock", center - Vec2::new(22.0, 0.0)),
            false,
        )
        .on_hover_text(t!("window.dock"))
        .clicked()
        {
            dock.toggle = true;
        }
        Some(shown)
    }
}

/// A docked panel's header strip: its title, and the move and close buttons.
pub(super) struct Header<'a> {
    pub title: &'a str,
    pub open: &'a mut bool,
    pub toggle: &'a mut bool,
}

/// Panel `kind` drawn in `cell` of the view: on a pane-coloured ground, under
/// `header` when given (a side panel draws its own, with the same buttons), its
/// content centred in what is left of the cell and scrolled both ways when
/// bigger than it. On the background order, so the floating windows stay over
/// it, as they stay over the panes.
pub(super) fn show_docked<R>(
    ctx: &egui::Context,
    kind: PanelKind,
    cell: Rect,
    header: Option<&mut Header<'_>>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let id = Id::unique(("docked_panel", kind));
    egui::Area::new(id)
        .fade_in(false)
        .order(egui::Order::Background)
        .fixed_pos(cell.min)
        .movable(false)
        .constrain(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(cell);
            ui.set_min_size(cell.size());
            ui.set_max_size(cell.size());
            let painter = ui.painter();
            painter.rect_filled(cell, 0.0, PANE_BG);
            let mut body = cell;
            if let Some(h) = header {
                let strip = Rect::from_min_size(cell.min, Vec2::new(cell.width(), HEADER_H));
                painter.rect_filled(strip, 0.0, BAR_FILL);
                let mut hui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(strip.shrink2(Vec2::new(8.0, 0.0)))
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                if canvas::close_button(&mut hui)
                    .on_hover_text(t!("window.close"))
                    .clicked()
                {
                    *h.open = false;
                }
                if canvas::dock_button(&mut hui, true)
                    .on_hover_text(t!("window.undock"))
                    .clicked()
                {
                    *h.toggle = true;
                }
                hui.add_space(6.0);
                hui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(h.title).strong()).truncate());
                });
                body.min.y = strip.max.y;
            }
            ui.painter().rect_stroke(
                cell,
                0.0,
                Stroke::new(1.0_f32, CHROME_BORDER),
                egui::StrokeKind::Inside,
            );
            let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body));
            bui.set_clip_rect(body);
            egui::ScrollArea::both()
                .id_salt(id.with("scroll"))
                .auto_shrink([false, false])
                .show(&mut bui, |ui| centered(ui, id.with("size"), add))
                .inner
        })
}

/// `add`'s content centred in the room `ui` has (a scroll area's viewport), by
/// the size it had last frame; it starts at the top-left when bigger. Its room
/// is the whole viewport either way, so content that fills it measures the same
/// wherever it starts, and the centring settles in a frame.
fn centered<R>(ui: &mut egui::Ui, id: Id, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let room = ui.available_size();
    let last: Vec2 = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(room);
    let offset = ((room - last) / 2.0).max(Vec2::ZERO).round();
    let rect = Rect::from_min_size(ui.cursor().min + offset, room);
    let shown = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(8))
            .show(ui, add)
            .inner
    });
    let size = shown.response.rect.size();
    if (size - last).length() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(id, size));
        ui.ctx().request_repaint();
    }
    shown.inner
}
