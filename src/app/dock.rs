//! Panels moved into the view. Every tool panel (the floating windows, and the
//! side panels docked beside them — the LUT editor, the operator parameters, the
//! export preview, the keyboard shortcuts) has a **move** button: pressed on a floating panel, it takes a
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
    Export,
    ExportPreview,
    Settings,
    Shortcuts,
    /// The profiles, beside Settings (one of its two side panels).
    Profiles,
    ViewCmd,
    Help,
    Dai,
    /// The Probe panel: pixel, zone or line, Frame or Over time.
    Probe,
    /// The Layers window (§19): annotations, algorithm outputs, agent marks.
    Layers,
    /// The Agent panel (§19.4): the user's chats with the agent.
    Agent,
    Debug,
}

impl PanelKind {
    pub(super) const ALL: [PanelKind; 16] = [
        PanelKind::Manager,
        PanelKind::Transform,
        PanelKind::OpParams,
        PanelKind::LutEditor,
        PanelKind::Export,
        PanelKind::ExportPreview,
        PanelKind::Settings,
        PanelKind::Shortcuts,
        PanelKind::Profiles,
        PanelKind::ViewCmd,
        PanelKind::Help,
        PanelKind::Dai,
        PanelKind::Probe,
        PanelKind::Layers,
        PanelKind::Agent,
        PanelKind::Debug,
    ];

    /// The panel whose `key` is `key`.
    pub(super) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }

    /// The side panels that open beside this panel.
    pub(super) fn side_panels(self) -> &'static [PanelKind] {
        match self {
            PanelKind::Transform => &[PanelKind::OpParams, PanelKind::LutEditor],
            PanelKind::Export => &[PanelKind::ExportPreview],
            PanelKind::Settings => &[PanelKind::Shortcuts, PanelKind::Profiles],
            // A parent added here joins `CimApp::side_parent` too.
            _ => &[],
        }
    }
}

/// An item of the view's layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Slot {
    /// A shown pane of the grid.
    Pane(usize),
    /// The single view (Single, A/B), or a grid's hint when no pane shows.
    Main,
    Panel(PanelKind),
}

/// Where a panel in the view draws this frame (`CimApp::panel_place`).
#[derive(Clone, Copy, Debug)]
pub(super) struct Placed {
    pub rect: Rect,
    /// The top-left of the cell it is shown in (`rect` before the bars'
    /// insets): what a grab is measured from, as the layout's cells are.
    pub origin: Pos2,
    /// Being dragged: drawn over everything else.
    pub held: bool,
    /// The panes' backdrop (Settings > Background), which the cell is filled with.
    pub bg: Color32,
    /// Docked on a side: only a drag with Ctrl held moves it (`side_dock`).
    pub ctrl_lift: bool,
}

/// The temp-memory key `show_docked` leaves a drag start under, for
/// `CimApp::drive_panel_drag` to take up: the panel, and where in its cell it
/// was grabbed.
fn drag_start_id() -> Id {
    Id::unique("panel_drag_start")
}

/// The drag `show_docked` started last frame, if any, left for its taker.
pub(super) fn peek_drag_start(ctx: &egui::Context) -> Option<(PanelKind, Vec2)> {
    ctx.data(|d| d.get_temp::<(PanelKind, Vec2)>(drag_start_id()))
}

/// Take that drag start: no one else sees it.
pub(super) fn take_drag_start(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<(PanelKind, Vec2)>(drag_start_id()));
}

/// A floating window's place, read before it is drawn (`CimApp::dock`) and
/// written back after (`CimApp::apply_dock`) — the window's content borrows the
/// app in between.
pub(super) struct Dock {
    kind: PanelKind,
    /// Where it is drawn, when it is in the view.
    cell: Option<Placed>,
    title: String,
    /// The move button was pressed.
    toggle: bool,
    /// Where the window was left last time (`Config::windows`), even in an
    /// earlier run.
    saved: Option<Rect>,
    /// Whether the saved size applies too: not to a window that sizes itself
    /// to its content.
    sized: bool,
    /// Where it is now, floating in the app's window: saved by `apply_dock`.
    shown: Option<Rect>,
    /// Floating again after it was docked on a side: put back at `saved`.
    refloat: bool,
    /// Held in docking mode (Ctrl): not drawn, its title following the
    /// cursor instead (`side_dock`).
    hide: bool,
    /// Placed under the pointer by the app, which moves it once docking
    /// mode has hidden it (egui's own move of it ended then).
    pin: Option<Pos2>,
    /// Being dragged by egui (floating in the app's window), and the
    /// pointer less its top-left meanwhile.
    dragging: bool,
    grab: Vec2,
}

impl Dock {
    /// The window sizes itself to its content: only its place is kept.
    pub(super) fn auto_sized(mut self) -> Self {
        self.sized = false;
        self
    }
}

impl PanelKind {
    /// Its key in `Config::windows`. Never changed: it is in the saved config.
    pub(super) fn key(self) -> &'static str {
        match self {
            PanelKind::Manager => "manager",
            PanelKind::Transform => "transform",
            PanelKind::OpParams => "op_params",
            PanelKind::LutEditor => "lut_editor",
            PanelKind::Export => "export",
            PanelKind::ExportPreview => "export_preview",
            PanelKind::Settings => "settings",
            PanelKind::Shortcuts => "shortcuts",
            PanelKind::Profiles => "profiles",
            PanelKind::ViewCmd => "view_cmd",
            PanelKind::Help => "help",
            PanelKind::Dai => "dai",
            PanelKind::Probe => "probe",
            PanelKind::Layers => "layers",
            PanelKind::Agent => "agent",
            PanelKind::Debug => "debug",
        }
    }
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
            PanelKind::Export | PanelKind::ExportPreview => {
                self.export.show && !self.export.selecting
            }
            PanelKind::Settings => self.show_settings,
            PanelKind::Shortcuts | PanelKind::Profiles => {
                self.show_settings && self.settings_side == Some(kind)
            }
            PanelKind::ViewCmd => self.show_viewcmd,
            PanelKind::Help => self.show_help,
            PanelKind::Dai => self.dai_panel.show,
            PanelKind::Probe => self.probe.show,
            PanelKind::Layers => self.show_layers,
            PanelKind::Agent => self.chats.show,
            PanelKind::Debug => self.show_debug,
        }
    }

    /// The panels in the view that are open, in their cells' order.
    pub(super) fn docked_open(&self) -> Vec<(PanelKind, usize)> {
        let mut v: Vec<_> = self
            .docked
            .iter()
            .copied()
            .filter(|&(k, _)| self.panel_open(k))
            .collect();
        v.sort_by_key(|&(_, at)| at);
        v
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

    /// The view's items in slot order: the shown panes `vis` (a grid) or the
    /// single view (`None`, also a grid showing no pane), with the open panels
    /// in the view inserted at their places.
    fn slot_order(&self, vis: Option<&[usize]>) -> Vec<Slot> {
        let mut order: Vec<Slot> = match vis {
            Some(v) if !v.is_empty() => v.iter().map(|&i| Slot::Pane(i)).collect(),
            _ => vec![Slot::Main],
        };
        for (k, at) in self.docked_open() {
            order.insert(at.min(order.len()), Slot::Panel(k));
        }
        order
    }

    /// The view's items laid out in the layout area, as `slot_order`.
    fn slots(&self, vis: Option<&[usize]>) -> Vec<(Slot, Rect)> {
        let order = self.slot_order(vis);
        let rects = self.layout_slots(order.len(), self.last_area);
        order.into_iter().zip(rects).collect()
    }

    /// What the current mode lays out: the shown panes in a grid, else the
    /// single view — with the panels in the view among them.
    pub(super) fn view_slots(&self) -> Vec<(Slot, Rect)> {
        match self.mode {
            Mode::Grid => self.slots(Some(&self.visible_indices())),
            Mode::Single | Mode::Ab => self.slots(None),
        }
    }

    /// The grid's cells for the shown panes `vis`, in `area`, around the
    /// cells of the panels in the view.
    pub(super) fn grid_cells(&self, vis: &[usize], area: Rect) -> Vec<(usize, Rect)> {
        let order = self.slot_order(Some(vis));
        let rects = self.layout_slots(order.len(), area);
        order
            .into_iter()
            .zip(rects)
            .filter_map(|(s, r)| match s {
                Slot::Pane(i) => Some((i, r)),
                _ => None,
            })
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
    /// in the view its own cell among theirs. (The export's, too, for those
    /// layouts, whatever the view's own mode.)
    pub(super) fn single_area(&self) -> Rect {
        self.slots(None)
            .into_iter()
            .find(|(s, _)| *s == Slot::Main)
            .map_or(self.last_area, |(_, r)| r)
    }

    /// Panel `kind`'s layout cell, when it is in the view and open.
    #[cfg(test)]
    pub(super) fn panel_cell(&self, kind: PanelKind) -> Option<Rect> {
        self.view_slots()
            .into_iter()
            .find(|(s, _)| *s == Slot::Panel(kind))
            .map(|(_, r)| r)
    }

    /// Where panel `kind` draws this frame, when it is in the view: its
    /// cell, or where a drag shows it — under the pointer while held, gliding
    /// to the cell the drop would give it while another item is held, and
    /// after a drop — less the strips the global bars cover at the window's
    /// edges (by its real cell's place).
    pub(super) fn panel_place(
        &self,
        ctx: &egui::Context,
    ) -> impl Fn(PanelKind) -> Option<Placed> + '_ {
        let slots = self.view_slots();
        let drag = self.panel_drag_preview(ctx, &slots);
        let now = ctx.input(|i| i.time);
        let settling = now < self.drag_settle;
        let sided = self.side_place(ctx);
        let ctx = ctx.clone();
        move |kind| {
            if let Some(p) = sided(kind) {
                return Some(p);
            }
            let k = slots.iter().position(|(s, _)| *s == Slot::Panel(kind))?;
            let cell = slots[k].1;
            let held = drag.is_some_and(|(from, ..)| from == k);
            let (target, time) = match drag {
                Some((from, at, _)) if k == from => (at, 0.0),
                Some((from, _, to)) => (slots[preview_slot(k, from, to)].1.min, GLIDE),
                None => (cell.min, if settling { GLIDE } else { 0.0 }),
            };
            let at = glide_to(&ctx, Id::unique(("panel_glide", kind)), target, time);
            let (top, bot) = self.chrome_insets(cell);
            let shown = Rect::from_min_size(at, cell.size());
            Some(Placed {
                origin: at,
                rect: Rect::from_min_max(
                    Pos2::new(shown.min.x, shown.min.y + top),
                    Pos2::new(shown.max.x, shown.max.y - bot),
                ),
                held,
                bg: self.pane_bg(),
                ctrl_lift: false,
            })
        }
    }

    /// Where panel `kind` draws this frame (`panel_place`).
    pub(super) fn panel_placed(&self, ctx: &egui::Context, kind: PanelKind) -> Option<Placed> {
        self.panel_place(ctx)(kind)
    }

    /// The panel drag in progress over the view's `slots`: the held panel's
    /// slot, where its picture goes (under the pointer, kept inside the view)
    /// and the slot it would land in (the cell nearest its middle) — the pane
    /// grid's `pane_drag`, for a panel.
    pub(super) fn panel_drag_preview(
        &self,
        ctx: &egui::Context,
        slots: &[(Slot, Rect)],
    ) -> Option<(usize, Pos2, usize)> {
        let (kind, grab) = self.panel_drag?;
        let from = slots.iter().position(|(s, _)| *s == Slot::Panel(kind))?;
        let rects: Vec<Rect> = slots.iter().map(|&(_, r)| r).collect();
        let (at, to) = reorder::grid_drag(&rects, from, ctx.pointer_latest_pos()?, grab)?;
        Some((from, at, to))
    }

    /// Take up a panel drag `show_docked` started last frame, and on release
    /// move the held panel to the slot it was shown landing in (`remove` then
    /// `insert`, the others shift); then everything glides into place. Run at
    /// the top of the view's layout, so the frame lays out the result.
    pub(super) fn drive_panel_drag(&mut self, ctx: &egui::Context) {
        let start = ctx.data_mut(|d| {
            let s = d.get_temp::<(PanelKind, Vec2)>(drag_start_id());
            d.remove::<(PanelKind, Vec2)>(drag_start_id());
            s
        });
        if let Some(start) = start {
            if self.docked.iter().any(|&(k, _)| k == start.0) && self.drag_src.is_none() {
                self.panel_drag = Some(start);
            }
        }
        if self.panel_drag.is_none() || !ctx.input(|i| i.pointer.any_released()) {
            return;
        }
        let slots = self.view_slots();
        if let Some((from, _, to)) = self.panel_drag_preview(ctx, &slots) {
            let mut order: Vec<Slot> = slots.into_iter().map(|(s, _)| s).collect();
            let held = order.remove(from);
            order.insert(to, held);
            // Every open panel's place is its index in the new order, which is
            // exactly where `slot_order` inserts it back.
            for (at, s) in order.iter().enumerate() {
                if let Slot::Panel(k) = s {
                    if let Some(d) = self.docked.iter_mut().find(|(d, _)| d == k) {
                        d.1 = at;
                    }
                }
            }
        }
        self.panel_drag = None;
        self.drag_settle = ctx.input(|i| i.time) + GLIDE as f64;
    }

    /// Move panel `kind` into the view (after everything else), or out of it
    /// back to its window.
    pub(super) fn toggle_dock(&mut self, kind: PanelKind) {
        if self.is_sided(kind) {
            self.unside(kind);
            self.side_free.remove(&kind);
            for side in kind.side_panels() {
                self.side_free.remove(side);
            }
        } else if let Some(i) = self.docked.iter().position(|&(k, _)| k == kind) {
            self.docked.remove(i);
            // Out of the view, a side panel goes back beside its parent; and a
            // parent floating again takes its side panels back beside it.
            self.side_free.remove(&kind);
            for side in kind.side_panels() {
                self.side_free.remove(side);
            }
            if self.panel_drag.is_some_and(|(k, _)| k == kind) {
                self.panel_drag = None;
            }
        } else {
            self.docked.push((kind, usize::MAX));
        }
    }

    /// Side panel `kind` (the LUT editor, the operator parameters, the export
    /// preview, the keyboard shortcuts), `width` wide, drawn by `body`: in its
    /// cell when it is in the view, else floating beside its parent (`anchor`)
    /// in a window frame with no margin — its header (`side_header`) and body
    /// keep their own. Docked by the width it really had (the frame's stroke
    /// makes it a little wider than its content), so on the left it keeps the
    /// gap. Returns its rect while it floats beside its parent.
    pub(super) fn show_side_panel(
        &mut self,
        ctx: &egui::Context,
        kind: PanelKind,
        anchor: Rect,
        width: f32,
        mut body: impl FnMut(&mut Self, &mut egui::Ui),
    ) -> Option<Rect> {
        if let Some(cell) = self.panel_placed(ctx, kind) {
            show_docked(ctx, kind, cell, None, |ui| {
                ui.set_width(width);
                body(self, ui);
            });
            return None;
        }
        // Beside a window hidden in docking mode: hidden with it.
        if self.side_attached(kind) && self.side_parent(kind).is_some_and(|p| self.panel_hidden(p))
        {
            return None;
        }
        let id = side_panel_id(kind);
        let outer = ctx
            .memory(|m| m.area_rect(id))
            .map_or(width, |r| r.width().max(width));
        let shown = self
            .side_area(kind, id, dock_beside(ctx, anchor, outer))
            .show(ctx, |ui| {
                egui::Frame::window(ui.style())
                    .inner_margin(0.0)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        body(self, ui);
                    });
            });
        self.side_dragged(kind, &shown.response);
        self.side_attached(kind).then_some(shown.response.rect)
    }

    /// A side panel's header strip: `title` at the left (given the app, to
    /// read), its move button at the right and, with `close` (its hover
    /// text), a close button beyond. Returns whether that was clicked.
    pub(super) fn side_header(
        &mut self,
        ui: &mut egui::Ui,
        kind: PanelKind,
        title: impl FnOnce(&Self, &mut egui::Ui),
        close: Option<&str>,
    ) -> bool {
        let mut closed = false;
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    title(self, ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(hover) = close {
                            closed = close_button(ui).on_hover_text(hover).clicked();
                        }
                        self.dock_toggle_button(ui, kind);
                    });
                });
            });
        closed
    }

    /// The floating area of side panel `kind` (one docked beside another
    /// panel: the LUT editor, the operator parameters, the export preview, the
    /// keyboard shortcuts): held beside its parent at `beside`. Only while the
    /// parent is in the view can it be dragged away — then it is left where
    /// the user put it, as a window is; beside a floating parent it is part
    /// of that window and moves with it alone. Pass its response to
    /// [`CimApp::side_dragged`].
    pub(super) fn side_area(&self, kind: PanelKind, id: Id, beside: Pos2) -> egui::Area {
        let area = egui::Area::new(id)
            .fade_in(false)
            .movable(self.side_may_float(kind));
        if self.side_attached(kind) {
            area.current_pos(beside)
        } else {
            area.default_pos(beside)
        }
    }

    /// Note a drag of side panel `kind`'s area: from then on it floats free
    /// of its parent (until one of them is moved out of the view).
    pub(super) fn side_dragged(&mut self, kind: PanelKind, area: &egui::Response) {
        if area.dragged() && self.side_may_float(kind) {
            self.side_free.insert(kind);
        }
    }

    /// Whether side panel `kind` may be dragged away from its parent: only
    /// while the parent is in the view.
    fn side_may_float(&self, kind: PanelKind) -> bool {
        self.side_parent(kind).is_some_and(|p| self.is_docked(p))
    }

    /// The panel side panel `kind` opens beside (the inverse of
    /// [`PanelKind::side_panels`]).
    pub(super) fn side_parent(&self, kind: PanelKind) -> Option<PanelKind> {
        [PanelKind::Transform, PanelKind::Export, PanelKind::Settings]
            .into_iter()
            .find(|p| p.side_panels().contains(&kind))
    }

    /// Whether side panel `kind` still sits beside its parent.
    pub(super) fn side_attached(&self, kind: PanelKind) -> bool {
        !self.side_free.contains(&kind) || !self.side_may_float(kind)
    }

    /// Whether window `kind` is held in docking mode (with Ctrl): hidden, its
    /// title following the cursor instead. Not an OS window of its own,
    /// which turns into that label itself (`native_window`).
    pub(super) fn panel_hidden(&self, kind: PanelKind) -> bool {
        self.side_drag
            .is_some_and(|d| d.kind == kind && d.ctrl && d.ext.is_none())
    }

    /// Whether panel `kind` is in the view (open or not).
    pub(super) fn is_docked(&self, kind: PanelKind) -> bool {
        self.docked.iter().any(|&(k, _)| k == kind) || self.is_sided(kind)
    }

    /// A side panel's move button, for its own header (laid out right to
    /// left, after its close button): into the view, or back out.
    pub(super) fn dock_toggle_button(&mut self, ui: &mut egui::Ui, kind: PanelKind) {
        let docked = self.is_docked(kind);
        let hover = if docked {
            t!("window.undock")
        } else {
            t!("window.dock")
        };
        if dock_button(ui, docked).on_hover_text(hover).clicked() {
            self.toggle_dock(kind);
        }
    }

    /// Window `kind`'s place this frame, titled `title` when in the view.
    pub(super) fn dock(
        &self,
        ctx: &egui::Context,
        kind: PanelKind,
        title: impl Into<String>,
    ) -> Dock {
        Dock {
            kind,
            cell: self.panel_placed(ctx, kind),
            title: title.into(),
            toggle: false,
            saved: self.config.windows.get(kind.key()).map(|r| r.rect()),
            sized: true,
            shown: None,
            refloat: self.refloat.contains(&kind),
            hide: self.panel_hidden(kind),
            pin: self
                .side_drag
                .filter(|d| d.kind == kind && d.ext.is_none() && d.hidden && !d.ctrl)
                .and_then(|d| Some(ctx.pointer_latest_pos()? - d.grab)),
            dragging: false,
            grab: Vec2::ZERO,
        }
    }

    /// Apply what the window's move button asked for, and keep where the
    /// window is for the next time it opens (in this run or a later one).
    pub(super) fn apply_dock(&mut self, dock: Dock) {
        if dock.toggle {
            self.toggle_dock(dock.kind);
        }
        if dock.shown.is_some() {
            self.refloat.remove(&dock.kind);
        }
        if !self
            .panel_titles
            .get(&dock.kind)
            .is_some_and(|t| *t == dock.title)
        {
            self.panel_titles.insert(dock.kind, dock.title.clone());
        }
        // Dragged: Ctrl may dock it on a side of the view (`side_dock`).
        if dock.dragging {
            let from = self
                .config
                .windows
                .get(dock.kind.key())
                .map(|r| r.rect())
                .or(dock.shown)
                .unwrap_or(Rect::NOTHING);
            let size = dock.shown.map_or(Vec2::ZERO, |r| r.size());
            self.start_side_drag(dock.kind, from, dock.grab, size);
        }
        if let Some(rect) = dock.shown {
            self.config.remember_window(dock.kind.key(), rect);
        }
    }
}

/// The id of side panel `kind`'s floating area (`CimApp::show_side_panel`).
pub(super) fn side_panel_id(kind: PanelKind) -> Id {
    Id::unique(("side_panel", kind))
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
        if !*open || dock.hide {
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
        // In the app's own window (not an OS window of its own, `native_window`),
        // it opens where it was left, even in an earlier run: egui takes a
        // default only the first time a window shows.
        let root = ctx.viewport_id() == egui::ViewportId::ROOT;
        let mut window = self;
        if let Some(r) = dock.saved.filter(|_| root) {
            window = window.default_pos(r.min);
            if dock.sized {
                window = window.default_size(r.size());
            }
            // Out of a side: back where it floated before (egui would keep
            // it where it was dropped to dock).
            if dock.refloat {
                window = window.current_pos(r.min);
            }
        }
        // Back from docking mode: centred on the pointer, its title bar under it,
        // moved by the app until the button is released.
        if let Some(at) = dock.pin.filter(|_| root) {
            window = window.current_pos(at).movable(false);
        }
        // No collapse: the move button replaces it.
        let shown = window.collapsible(false).show(ctx, add)?;
        let win = &shown.response;
        if root {
            dock.shown = Some(win.rect);
            // Moved by its title bar (egui's own widget there), or by its
            // body where egui allows that.
            let area = win.layer_id.id;
            dock.dragging = (ctx.is_being_dragged(area.with("__title_click"))
                || ctx.is_being_dragged(area.with("move")))
                && ctx.input(|i| i.pointer.primary_down());
            // From the area's corner, which `current_pos` places (the
            // response's rect sits a little inside it).
            if let Some(p) = ctx.pointer_latest_pos().filter(|_| dock.dragging) {
                let at = ctx
                    .memory(|m| m.area_rect(area))
                    .map_or(win.rect.min, |r| r.min);
                dock.grab = p - at;
            }
        }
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
        if close_button(&mut button("cim_close", center))
            .on_hover_text(t!("window.close"))
            .clicked()
        {
            *open = false;
        }
        if dock_button(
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
    placed: Placed,
    header: Option<&mut Header<'_>>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let id = Id::unique(("docked_panel", kind));
    let cell = placed.rect;
    // Held, it is drawn over everything (the panes it passes, other panels).
    let order = if placed.held {
        egui::Order::Middle
    } else {
        egui::Order::Background
    };
    egui::Area::new(id)
        .fade_in(false)
        .order(order)
        .fixed_pos(cell.min)
        .movable(false)
        .constrain(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(cell);
            ui.set_min_size(cell.size());
            ui.set_max_size(cell.size());
            // Dragging the panel by its background (wherever no widget is: the
            // header, the margins, around the content) moves it to another
            // cell — sensed first, so every widget over it wins.
            let grab = ui.interact(cell, id.with("drag"), Sense::drag());
            if grab.drag_started_by(egui::PointerButton::Primary) {
                if let Some(p) = grab.interact_pointer_pos() {
                    let start = (kind, p - placed.origin);
                    ctx.data_mut(|d| d.insert_temp(drag_start_id(), start));
                }
            }
            // On a side, only Ctrl makes it movable.
            let movable = !placed.ctrl_lift || ctx.input(|i| i.modifiers.ctrl);
            if placed.held || (grab.dragged() && movable) {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            let painter = ui.painter();
            painter.rect_filled(cell, 0.0, placed.bg);
            let mut body = cell;
            if let Some(h) = header {
                let strip = Rect::from_min_size(cell.min, Vec2::new(cell.width(), HEADER_H));
                painter.rect_filled(strip, 0.0, BAR_FILL);
                let mut hui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(strip.shrink2(Vec2::new(8.0, 0.0)))
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                if close_button(&mut hui)
                    .on_hover_text(t!("window.close"))
                    .clicked()
                {
                    *h.open = false;
                }
                if dock_button(&mut hui, true)
                    .on_hover_text(t!("window.undock"))
                    .clicked()
                {
                    *h.toggle = true;
                }
                hui.add_space(6.0);
                hui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    // Not selectable: a drag on the title moves the panel.
                    ui.add(
                        egui::Label::new(egui::RichText::new(h.title).strong())
                            .truncate()
                            .selectable(false),
                    );
                });
                body.min.y = strip.max.y;
                if !placed.held
                    && movable
                    && grab.hovered()
                    && ctx.pointer_hover_pos().is_some_and(|p| strip.contains(p))
                {
                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
            // No border of its own in the view; held, outlined like a held pane.
            if placed.held {
                reorder::paint_held_outline(ui.painter(), cell);
            }
            let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body));
            bui.set_clip_rect(body);
            // Scrolls only a way it overflows by more than a rounding: a pixel
            // or two over would show a bar with nothing to scroll.
            let fits = id.with("overflows");
            let over: [bool; 2] = ctx.data(|d| d.get_temp(fits)).unwrap_or([true; 2]);
            let shown = egui::ScrollArea::new(over)
                .id_salt(id.with("scroll"))
                .auto_shrink([false, false])
                .show(&mut bui, |ui| centered(ui, id.with("size"), add));
            let spill = shown.content_size - body.size();
            let now = [spill.x > 2.0, spill.y > 2.0];
            if now != over {
                ctx.data_mut(|d| d.insert_temp(fits, now));
                ctx.request_repaint();
            }
            shown.inner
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
