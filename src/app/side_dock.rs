//! Windows docked on a side of the view, beside the panes. A floating window
//! dragged with **Ctrl** held shows, over the view, where it would dock: near a
//! free edge of the panes' area (`BAND`), the view lays itself out as if it
//! were dropped there — the panes give up that side, and the slot it would
//! take stays open and tinted — and releasing with Ctrl docks it. A side holds
//! any number of windows, dividing its length equally; one dropped on a side
//! that has some goes before or after them by where along the side it is
//! dropped. The toolbar and frame bar stay where they are: the docks run
//! under them, as the panes do (`chrome_insets`).
//!
//! Left and right docks run the view's whole height, top and bottom ones
//! between them. Each side's thickness is `CimApp::side_size`, changed by
//! dragging the seam between it and the panes. A docked window's header has
//! the move button (back to a window, where it was before it docked) and
//! the close one; dragging it by its background with Ctrl held lifts it out
//! under the pointer, to another side, or floating where it is dropped
//! without Ctrl. Without Ctrl, a drag on it is its content's.
//! Per session, like the panels in the view's cells (`dock`).

use super::*;
use dock::{PanelKind, Placed};

/// How near a free edge of the panes' area the pointer docks on that side.
pub(super) const BAND: f32 = 64.0;
/// The thinnest a side is shown.
const MIN_SIDE: f32 = 160.0;
/// What the docks leave the panes at least, each way.
const MIN_REST: f32 = 200.0;
/// The width of the grip on the seam between a side and the panes.
const SEAM: f32 = 6.0;
/// A side's thickness until the user drags its seam: left, right, top, bottom.
pub(super) const DEFAULT_SIDE_SIZE: [f32; 4] = [320.0, 320.0, 220.0, 220.0];
/// The line between a left or right dock and the panes: a slight gray.
const SIDE_LINE: Color32 = Color32::from_gray(58);
/// How far the pointer moves, button held, before a docked window lifts.
const LIFT_AFTER: f32 = 6.0;
/// A window lifted out of a side, when it has never floated (no saved size).
const LIFTED_SIZE: Vec2 = Vec2::new(360.0, 280.0);

/// A side of the view.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    pub(super) const ALL: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];
    /// The sides a window may dock on: not the left, which the vertical
    /// panels (the tool rail, the windows opening beside it) keep.
    pub(super) const DOCKABLE: [Side; 3] = [Side::Right, Side::Top, Side::Bottom];

    fn index(self) -> usize {
        self as usize
    }

    /// Its name in the saved config (`Config::docks`). Never changed.
    fn key(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
            Side::Top => "top",
            Side::Bottom => "bottom",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// Left and right stack their windows top to bottom; top and bottom, side
    /// by side.
    fn upright(self) -> bool {
        matches!(self, Side::Left | Side::Right)
    }
}

/// A window held over the view, which a release with Ctrl docks on a side.
#[derive(Clone, Copy, Debug)]
pub(super) struct SideDrag {
    pub kind: PanelKind,
    /// Lifted out of a side, so drawn by the app under the pointer; else a
    /// floating window, which egui moves itself.
    pub from_view: bool,
    /// From the view: the pointer less its picture's top-left, and its size.
    pub grab: Vec2,
    pub size: Vec2,
    /// A floating window: where it was before the drag, to float back to.
    pub from: Rect,
    /// Ctrl is held.
    pub ctrl: bool,
    /// Where a drop would dock it: the side, and its place among the side's
    /// windows.
    pub target: Option<(Side, usize)>,
    /// An OS window of its own the app moves (`native_window`): the pointer
    /// (in the app's window), the button and Ctrl as that window last saw
    /// them, for the app's window sees none of them.
    pub ext: Option<(Pos2, bool, bool)>,
}

impl SideDrag {
    /// The size the window has while held: a side it opens takes it.
    fn held_size(&self) -> Vec2 {
        if self.from_view || !self.from.is_finite() {
            self.size
        } else {
            self.from.size()
        }
    }
}

/// The docks `docks` (the open docked windows, each with its side, in order
/// along their sides) laid out in the view's `full` area at the sides'
/// thicknesses `size`: each window's side and rect, and what is left for the
/// panes. A side is no thinner than `MIN_SIDE`, and the sides of one axis
/// shrink together to leave the panes `MIN_REST`.
pub(super) fn side_layout(
    full: Rect,
    docks: &[(PanelKind, Side)],
    size: [f32; 4],
) -> (Vec<(PanelKind, Side, Rect)>, Rect) {
    let mut t = [0.0_f32; 4];
    for s in Side::ALL {
        if docks.iter().any(|d| d.1 == s) {
            t[s.index()] = size[s.index()].max(MIN_SIDE).round();
        }
    }
    let fit = |a: f32, b: f32, len: f32| {
        let room = (len - MIN_REST).max(0.0);
        if a + b > room && a + b > 0.0 {
            let k = room / (a + b);
            ((a * k).floor(), (b * k).floor())
        } else {
            (a, b)
        }
    };
    let (l, r) = fit(t[0], t[1], full.width());
    let (top, b) = fit(t[2], t[3], full.height());
    let sides = [
        Rect::from_min_max(full.min, Pos2::new(full.min.x + l, full.max.y)),
        Rect::from_min_max(Pos2::new(full.max.x - r, full.min.y), full.max),
        Rect::from_min_max(
            Pos2::new(full.min.x + l, full.min.y),
            Pos2::new(full.max.x - r, full.min.y + top),
        ),
        Rect::from_min_max(
            Pos2::new(full.min.x + l, full.max.y - b),
            Pos2::new(full.max.x - r, full.max.y),
        ),
    ];
    let rest = Rect::from_min_max(
        Pos2::new(full.min.x + l, full.min.y + top),
        Pos2::new(full.max.x - r, full.max.y - b),
    );
    let mut out = Vec::new();
    for s in Side::ALL {
        let on: Vec<PanelKind> = docks.iter().filter(|d| d.1 == s).map(|d| d.0).collect();
        let n = on.len() as f32;
        let q = sides[s.index()];
        for (i, k) in on.into_iter().enumerate() {
            let (a, z) = (i as f32 / n, (i + 1) as f32 / n);
            let rect = if s.upright() {
                let y = |f: f32| (q.min.y + q.height() * f).round();
                Rect::from_x_y_ranges(q.x_range(), y(a)..=y(z))
            } else {
                let x = |f: f32| (q.min.x + q.width() * f).round();
                Rect::from_x_y_ranges(x(a)..=x(z), q.y_range())
            };
            out.push((k, s, rect));
        }
    }
    (out, rest)
}

/// Where a window dropped at `p` would dock, with the docks `base` (the held
/// one left out) laid out in `full`: over a side that has windows, before or
/// after them by where along it; else on the nearest free side whose edge of
/// the panes' area is within `BAND` — or, for the side it is already shown
/// on (`prev`), within that side's thickness, so the slot opening under the
/// pointer keeps it.
pub(super) fn side_target(
    full: Rect,
    base: &[(PanelKind, Side)],
    size: [f32; 4],
    p: Pos2,
    prev: Option<(Side, usize)>,
) -> Option<(Side, usize)> {
    if !full.contains(p) {
        return None;
    }
    let (rects, rest) = side_layout(full, base, size);
    for s in Side::ALL {
        let mine: Vec<Rect> = rects.iter().filter(|x| x.1 == s).map(|x| x.2).collect();
        let q = mine.iter().fold(Rect::NOTHING, |a, r| a.union(*r));
        if mine.is_empty() || !q.contains(p) {
            continue;
        }
        let n = mine.len();
        let t = if s.upright() {
            (p.y - q.min.y) / q.height().max(1.0)
        } else {
            (p.x - q.min.x) / q.width().max(1.0)
        };
        return Some((s, ((t * (n + 1) as f32).floor().max(0.0) as usize).min(n)));
    }
    let d = [
        p.x - rest.min.x,
        rest.max.x - p.x,
        p.y - rest.min.y,
        rest.max.y - p.y,
    ];
    Side::DOCKABLE
        .into_iter()
        .filter(|s| !base.iter().any(|x| x.1 == *s))
        .filter(|s| {
            let band = if prev.is_some_and(|q| q.0 == *s) {
                size[s.index()].max(BAND)
            } else {
                BAND
            };
            (0.0..band).contains(&d[s.index()])
        })
        .min_by(|a, b| d[a.index()].total_cmp(&d[b.index()]))
        .map(|s| (s, 0))
}

/// Put `kind` on side `side` at place `at` among the windows of that side that
/// `counts` (the open ones): before the `at`-th, or after the last.
pub(super) fn insert_side(
    docks: &mut Vec<(PanelKind, Side)>,
    kind: PanelKind,
    (side, at): (Side, usize),
    counts: impl Fn(PanelKind) -> bool,
) {
    docks.retain(|d| d.0 != kind);
    let on: Vec<usize> = (0..docks.len())
        .filter(|&i| docks[i].1 == side && counts(docks[i].0))
        .collect();
    let i = on
        .get(at)
        .copied()
        .unwrap_or_else(|| on.last().map_or(docks.len(), |&i| i + 1));
    docks.insert(i, (kind, side));
}

impl CimApp {
    /// The open docked windows as the view shows them: as a drop would leave
    /// them while a window is held.
    /// The sides' thicknesses as the view shows them: a side a held window
    /// would open takes its size, as the drop will give it.
    pub(super) fn side_sizes(&self) -> [f32; 4] {
        let mut size = self.side_size;
        if let Some(d) = self.side_drag {
            if let Some((s, _)) = d.target {
                let empty = !self.side_open().iter().any(|x| x.1 == s && x.0 != d.kind);
                let held = d.held_size();
                let along = if s.upright() { held.x } else { held.y };
                if empty && along.is_finite() && along > 0.0 {
                    size[s.index()] = along.max(MIN_SIDE);
                }
            }
        }
        size
    }

    pub(super) fn side_docks(&self) -> Vec<(PanelKind, Side)> {
        let mut v = self.side_open();
        if let Some(d) = self.side_drag {
            match d.target {
                Some(t) => insert_side(&mut v, d.kind, t, |_| true),
                None => v.retain(|x| x.0 != d.kind),
            }
        }
        v
    }

    /// The open docked windows, as they are.
    fn side_open(&self) -> Vec<(PanelKind, Side)> {
        self.sided
            .iter()
            .copied()
            .filter(|d| self.panel_open(d.0))
            .collect()
    }

    /// Where the windows are docked, as the config keeps it across runs.
    fn dock_places(&self) -> crate::settings::DockPlaces {
        crate::settings::DockPlaces {
            sides: self
                .sided
                .iter()
                .map(|(k, s)| (k.key().to_owned(), s.key().to_owned()))
                .collect(),
            side_size: Some(self.side_size),
            cells: self
                .docked
                .iter()
                .map(|&(k, at)| (k.key().to_owned(), at))
                .collect(),
        }
    }

    /// Write where the windows are docked into the config, when it changed
    /// (saved with it). Not while a window is held: only where it lands.
    fn keep_docks(&mut self) {
        if self.side_drag.is_some() || self.panel_drag.is_some() {
            return;
        }
        let places = self.dock_places();
        if self.config.docks != places {
            self.config.docks = places;
        }
    }

    /// Dock the windows where the config says they were (at startup).
    pub(super) fn restore_docks(&mut self) {
        let places = self.config.docks.clone();
        let known = |k: &str| PanelKind::from_key(k);
        for (k, s) in &places.sides {
            let s = Side::from_key(s).filter(|s| Side::DOCKABLE.contains(s));
            if let (Some(k), Some(s)) = (known(k), s) {
                if !self.sided.iter().any(|x| x.0 == k) {
                    self.sided.push((k, s));
                }
            }
        }
        for (k, at) in &places.cells {
            if let Some(k) = known(k).filter(|&k| !self.is_docked(k)) {
                self.docked.push((k, *at));
            }
        }
        if let Some(size) = places.side_size {
            self.side_size = size.map(|s| s.max(MIN_SIDE));
        }
    }

    /// Whether `kind` is docked on a side (open or not).
    pub(super) fn is_sided(&self, kind: PanelKind) -> bool {
        self.sided.iter().any(|d| d.0 == kind)
    }

    /// Take a window out of its side, to float again where it was before.
    pub(super) fn unside(&mut self, kind: PanelKind) {
        self.sided.retain(|d| d.0 != kind);
        self.refloat.insert(kind);
        if self.side_drag.is_some_and(|d| d.kind == kind) {
            self.side_drag = None;
        }
    }

    /// The view's `full` area split between the docks and the panes, as the
    /// frame shows it: run first in the view's layout, so the panes (and
    /// everything sized from `last_area`) get what the docks leave. Takes up
    /// a drag started on a docked window last frame, follows the one held,
    /// and applies its drop.
    pub(super) fn lay_out_sides(&mut self, ctx: &egui::Context, full: Rect) {
        self.full_area = full;
        self.keep_docks();
        self.lift_side(ctx);
        self.drive_side_drag(ctx);
        let (_, rest) = side_layout(full, &self.side_docks(), self.side_sizes());
        self.last_area = rest;
    }

    /// A drag `show_docked` started on a docked window: lift it out under
    /// the pointer, at the size it floats at.
    ///
    /// Only with Ctrl held: without it, a press or drag on a docked window
    /// is the window's own. egui starts the drag on the press itself (the
    /// background senses nothing but drags), so the press is only noted
    /// (`side_press`): the window lifts once the pointer has moved
    /// `LIFT_AFTER` with the button and Ctrl held.
    fn lift_side(&mut self, ctx: &egui::Context) {
        if let Some((kind, grab)) = dock::peek_drag_start(ctx) {
            if self.is_sided(kind) && self.side_drag.is_none() {
                dock::take_drag_start(ctx);
                self.side_press = Some((kind, grab));
            }
        }
        let Some((kind, grab)) = self.side_press else {
            return;
        };
        let (down, moved, ctrl) = ctx.input(|i| {
            let p = &i.pointer;
            let moved = p
                .press_origin()
                .zip(p.latest_pos())
                .map_or(0.0, |(a, b)| a.distance(b));
            (p.primary_down(), moved, i.modifiers.ctrl)
        });
        if !down || !self.is_sided(kind) || self.side_drag.is_some() {
            self.side_press = None;
            return;
        }
        if moved < LIFT_AFTER || !ctrl {
            return;
        }
        self.side_press = None;
        let (rects, _) = side_layout(self.full_area, &self.side_docks(), self.side_size);
        let Some(&(_, side, rect)) = rects.iter().find(|r| r.0 == kind) else {
            return;
        };
        let size = self
            .config
            .windows
            .get(kind.key())
            .map_or(LIFTED_SIZE, |r| r.rect().size());
        let grab = Vec2::new(
            grab.x * size.x / rect.width().max(1.0),
            grab.y.min(size.y - 8.0),
        );
        let at = self
            .side_open()
            .iter()
            .filter(|d| d.1 == side)
            .position(|d| d.0 == kind)
            .unwrap_or(0);
        self.side_drag = Some(SideDrag {
            kind,
            from_view: true,
            grab,
            size,
            from: Rect::NOTHING,
            ctrl: true,
            // It keeps its place until moved elsewhere.
            target: Some((side, at)),
            ext: None,
        });
    }

    /// A floating window's drag seen by its `show_panel` (`Dock::dragging`):
    /// it may dock from now on, if Ctrl is held. `from` is where it was.
    pub(super) fn start_side_drag(&mut self, kind: PanelKind, from: Rect) {
        if self.side_drag.is_none() {
            self.side_drag = Some(SideDrag {
                kind,
                from_view: false,
                grab: Vec2::ZERO,
                size: Vec2::ZERO,
                from,
                ctrl: false,
                target: None,
                ext: None,
            });
        }
    }

    /// An OS window of its own (`kind`, `size`) that the app moves itself,
    /// as its pass saw it: the pointer `at` (in the app's window), the button
    /// and Ctrl. Held over the view, it may dock like a floating window.
    pub(super) fn own_side_drag(
        &mut self,
        kind: PanelKind,
        at: Pos2,
        down: bool,
        ctrl: bool,
        size: Vec2,
    ) {
        match &mut self.side_drag {
            Some(d) if d.kind == kind => d.ext = Some((at, down, ctrl)),
            Some(_) => {}
            None if down => {
                self.side_drag = Some(SideDrag {
                    kind,
                    from_view: false,
                    grab: Vec2::ZERO,
                    size,
                    from: Rect::NOTHING,
                    ctrl,
                    target: None,
                    ext: Some((at, down, ctrl)),
                });
            }
            None => {}
        }
    }

    /// Follow the held window: where a drop would dock it, by the pointer
    /// and Ctrl; and on release, dock it there, or float it.
    fn drive_side_drag(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.side_drag else {
            return;
        };
        let (pos, ctrl, down, now) = ctx.input(|i| {
            (
                i.pointer.latest_pos(),
                i.modifiers.ctrl,
                i.pointer.primary_down(),
                i.time,
            )
        });
        // An OS window of its own: what it saw.
        let (pos, ctrl, down) = match d.ext {
            Some((at, down, ctrl)) => (Some(at), ctrl, down),
            None => (pos, ctrl, down),
        };
        let mut base = self.side_open();
        base.retain(|x| x.0 != d.kind);
        if let Some(p) = pos {
            d.ctrl = ctrl;
            d.target = if ctrl {
                side_target(self.full_area, &base, self.side_sizes(), p, d.target)
            } else {
                None
            };
        }
        if down {
            self.side_drag = Some(d);
            return;
        }
        self.side_drag = None;
        self.drag_settle = now + GLIDE as f64;
        let key = d.kind.key();
        match d.target {
            Some(t) => {
                // A window in one of the view's cells leaves it.
                self.docked.retain(|x| x.0 != d.kind);
                let open: Vec<PanelKind> = self.side_open().iter().map(|x| x.0).collect();
                // A side it opens takes its width (or height) as it floated.
                if !base.iter().any(|x| x.1 == t.0) {
                    let size = d.held_size();
                    let along = if t.0.upright() { size.x } else { size.y };
                    if along.is_finite() && along > 0.0 {
                        self.side_size[t.0.index()] = along.max(MIN_SIDE);
                    }
                }
                insert_side(&mut self.sided, d.kind, t, |k| open.contains(&k));
                if !d.from_view && d.from.is_finite() {
                    // Back where it was, when it floats again.
                    self.config.remember_window(key, d.from);
                    self.refloat.insert(d.kind);
                }
            }
            None if d.from_view => {
                self.sided.retain(|x| x.0 != d.kind);
                if let Some(p) = pos {
                    self.config
                        .remember_window(key, Rect::from_min_size(p - d.grab, d.size));
                }
                self.refloat.insert(d.kind);
            }
            None => {}
        }
    }

    /// Where the docked windows draw this frame: each one's rect, gliding
    /// while a drag reshapes the docks and after a drop, less the strips the
    /// bars cover; and the one lifted out, under the pointer.
    pub(super) fn side_place(
        &self,
        ctx: &egui::Context,
    ) -> impl Fn(PanelKind) -> Option<Placed> + '_ {
        let (rects, _) = side_layout(self.full_area, &self.side_docks(), self.side_sizes());
        let now = ctx.input(|i| i.time);
        let time = if self.side_drag.is_some() || now < self.drag_settle {
            GLIDE
        } else {
            0.0
        };
        let held = self.side_drag.filter(|d| d.from_view).and_then(|d| {
            let p = ctx.pointer_latest_pos()?;
            Some((d.kind, Rect::from_min_size(p - d.grab, d.size)))
        });
        // A floating window held over the view stays floating, over the
        // slot it would take.
        let floating = self.side_drag.filter(|d| !d.from_view).map(|d| d.kind);
        let ctx = ctx.clone();
        let bg = self.pane_bg();
        move |kind| {
            if floating == Some(kind) {
                return None;
            }
            let id = Id::unique(("panel_glide", kind));
            if let Some((_, r)) = held.filter(|h| h.0 == kind) {
                glide_to(&ctx, id, r.min, 0.0);
                return Some(Placed {
                    rect: r,
                    origin: r.min,
                    held: true,
                    bg,
                    ctrl_lift: true,
                });
            }
            let &(_, _, cell) = rects.iter().find(|r| r.0 == kind)?;
            let at = glide_to(&ctx, id, cell.min, time);
            let (top, bot) = self.chrome_insets(cell);
            let shown = Rect::from_min_size(at, cell.size());
            Some(Placed {
                origin: at,
                rect: Rect::from_min_max(
                    Pos2::new(shown.min.x, shown.min.y + top),
                    Pos2::new(shown.max.x, shown.max.y - bot),
                ),
                held: false,
                bg,
                ctrl_lift: true,
            })
        }
    }

    /// What a window held over the view shows on it, over the panes: with
    /// Ctrl, the free edges it can dock on, lit, and the slot a drop would
    /// give it, open; and a line saying what a release does. Then the seams
    /// between the docks and the panes, which drag to resize the sides.
    pub(super) fn draw_side_docks(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let painter = ui.painter().clone();
        if let Some(d) = self.side_drag {
            let mut base = self.side_open();
            base.retain(|x| x.0 != d.kind);
            if d.ctrl {
                let (_, rest) = side_layout(self.full_area, &base, self.side_size);
                for s in Side::DOCKABLE {
                    if base.iter().any(|x| x.1 == s) || d.target.is_some_and(|t| t.0 == s) {
                        continue;
                    }
                    let (band, edge) = match s {
                        Side::Left => {
                            let b = Rect::from_min_size(rest.min, Vec2::new(BAND, rest.height()));
                            (b, Rect::from_min_size(b.min, Vec2::new(3.0, b.height())))
                        }
                        Side::Right => {
                            let b = Rect::from_min_max(
                                Pos2::new(rest.max.x - BAND, rest.min.y),
                                rest.max,
                            );
                            (
                                b,
                                Rect::from_min_max(Pos2::new(b.max.x - 3.0, b.min.y), b.max),
                            )
                        }
                        Side::Top => {
                            let b = Rect::from_min_size(rest.min, Vec2::new(rest.width(), BAND));
                            (b, Rect::from_min_size(b.min, Vec2::new(b.width(), 3.0)))
                        }
                        Side::Bottom => {
                            let b = Rect::from_min_max(
                                Pos2::new(rest.min.x, rest.max.y - BAND),
                                rest.max,
                            );
                            (
                                b,
                                Rect::from_min_max(Pos2::new(b.min.x, b.max.y - 3.0), b.max),
                            )
                        }
                    };
                    painter.rect_filled(band, 0.0, ACCENT.gamma_multiply(0.12));
                    painter.rect_filled(edge, 0.0, ACCENT);
                }
            }
            if d.target.is_some() {
                let (rects, _) = side_layout(self.full_area, &self.side_docks(), self.side_sizes());
                if let Some(&(_, _, slot)) = rects.iter().find(|r| r.0 == d.kind) {
                    painter.rect_filled(slot, 0.0, self.pane_bg());
                    reorder::paint_open_slot(&painter, slot);
                }
            }
            let text = match d.target {
                None if !d.ctrl => t!("window.dock_hint"),
                None => t!("window.dock_edge"),
                Some((s, _)) if base.iter().any(|x| x.1 == s) => t!("window.dock_share"),
                Some(_) => t!("window.dock_release"),
            };
            let rest = self.last_area;
            let (top, _) = self.chrome_insets(rest);
            let at = Pos2::new(rest.center().x, rest.min.y + top + HEADER_H + 10.0);
            let galley =
                painter.layout_no_wrap(text.into_owned(), FontId::proportional(13.0), TEXT_DEFAULT);
            let r = Rect::from_center_size(
                at + Vec2::new(0.0, galley.size().y / 2.0 + 4.0),
                galley.size() + Vec2::new(20.0, 8.0),
            );
            painter.rect_filled(r, 0.0, Color32::from_black_alpha(210));
            painter.rect_stroke(r, 0.0, (1.0, TIP_BORDER), egui::StrokeKind::Inside);
            painter.galley(r.min + Vec2::new(10.0, 4.0), galley, TEXT_DEFAULT);
            return;
        }
        // A left or right dock is set off from the panes by a thin line on
        // the panes' edge, between the toolbar and the frame bar: on the
        // panes' layer, so every window comes over it.
        let docks = self.side_open();
        let (_, rest) = side_layout(self.full_area, &docks, self.side_size);
        let (top, bot) = self.chrome_insets(rest);
        for (_, side) in docks {
            let x = match side {
                Side::Left => rest.min.x,
                Side::Right => rest.max.x - 1.0,
                Side::Top | Side::Bottom => continue,
            };
            let line = Rect::from_x_y_ranges(x..=x + 1.0, rest.min.y + top..=rest.max.y - bot);
            painter.rect_filled(line, 0.0, SIDE_LINE);
        }
        self.side_seams(ctx);
    }

    /// The seams between the docked sides and the panes: dragged, they make
    /// a side thicker or thinner.
    fn side_seams(&mut self, ctx: &egui::Context) {
        let docks = self.side_open();
        let full = self.full_area;
        let (_, rest) = side_layout(full, &docks, self.side_size);
        for s in Side::ALL {
            if !docks.iter().any(|x| x.1 == s) {
                continue;
            }
            let seam = match s {
                Side::Left => Rect::from_x_y_ranges(
                    rest.min.x - SEAM / 2.0..=rest.min.x + SEAM / 2.0,
                    full.y_range(),
                ),
                Side::Right => Rect::from_x_y_ranges(
                    rest.max.x - SEAM / 2.0..=rest.max.x + SEAM / 2.0,
                    full.y_range(),
                ),
                Side::Top => Rect::from_x_y_ranges(
                    rest.x_range(),
                    rest.min.y - SEAM / 2.0..=rest.min.y + SEAM / 2.0,
                ),
                Side::Bottom => Rect::from_x_y_ranges(
                    rest.x_range(),
                    rest.max.y - SEAM / 2.0..=rest.max.y + SEAM / 2.0,
                ),
            };
            let thick = match s {
                Side::Left => rest.min.x - full.min.x,
                Side::Right => full.max.x - rest.max.x,
                Side::Top => rest.min.y - full.min.y,
                Side::Bottom => full.max.y - rest.max.y,
            };
            // On a layer of its own over the docks (whose background drags
            // the window out) and the panes; the floating windows can still
            // come over it.
            let r = egui::Area::new(Id::unique(("side_seam", s)))
                .fade_in(false)
                .order(egui::Order::Middle)
                .constrain(false)
                .fixed_pos(seam.min)
                .show(ctx, |ui| {
                    let (rect, r) = ui.allocate_exact_size(seam.size(), Sense::drag());
                    if r.hovered() || r.dragged() {
                        ui.painter().rect_filled(rect.shrink(1.5), 0.0, ACCENT);
                    }
                    r
                })
                .inner;
            if r.hovered() || r.dragged() {
                ctx.set_cursor_icon(if s.upright() {
                    egui::CursorIcon::ResizeHorizontal
                } else {
                    egui::CursorIcon::ResizeVertical
                });
            }
            if r.dragged() {
                let d = r.drag_delta();
                let delta = match s {
                    Side::Left => d.x,
                    Side::Right => -d.x,
                    Side::Top => d.y,
                    Side::Bottom => -d.y,
                };
                self.side_size[s.index()] = (thick + delta).max(MIN_SIDE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))
    }

    /// A side fills its whole length, its windows divide it, and the panes
    /// get the rest; left and right run the whole height.
    #[test]
    fn the_docks_fill_their_sides_and_the_panes_take_the_rest() {
        let docks = [
            (PanelKind::Probe, Side::Right),
            (PanelKind::Manager, Side::Right),
            (PanelKind::Help, Side::Bottom),
        ];
        let (rects, rest) = side_layout(full(), &docks, DEFAULT_SIDE_SIZE);
        assert_eq!(
            rest,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(960.0, 580.0))
        );
        let get = |k| rects.iter().find(|r| r.0 == k).unwrap().2;
        assert_eq!(
            get(PanelKind::Probe),
            Rect::from_min_max(Pos2::new(960.0, 0.0), Pos2::new(1280.0, 400.0))
        );
        assert_eq!(
            get(PanelKind::Manager),
            Rect::from_min_max(Pos2::new(960.0, 400.0), Pos2::new(1280.0, 800.0))
        );
        assert_eq!(
            get(PanelKind::Help),
            Rect::from_min_max(Pos2::new(0.0, 580.0), Pos2::new(960.0, 800.0))
        );
    }

    /// Sides too thick for the view shrink together, leaving the panes room.
    #[test]
    fn the_panes_keep_room_whatever_the_sides_ask() {
        let docks = [
            (PanelKind::Probe, Side::Left),
            (PanelKind::Help, Side::Right),
        ];
        let (_, rest) = side_layout(full(), &docks, [900.0, 900.0, 0.0, 0.0]);
        assert!(rest.width() >= MIN_REST - 1.0, "{rest:?}");
    }

    /// Near a free edge docks on it; on a docked side, the half under the
    /// pointer says before or after; in the middle, nothing.
    #[test]
    fn a_drop_docks_by_the_edge_or_the_half_it_is_over() {
        let none: [(PanelKind, Side); 0] = [];
        let at = |x, y| Pos2::new(x, y);
        let s = DEFAULT_SIDE_SIZE;
        assert_eq!(
            side_target(full(), &none, s, at(1250.0, 300.0), None),
            Some((Side::Right, 0))
        );
        assert_eq!(
            side_target(full(), &none, s, at(400.0, 20.0), None),
            Some((Side::Top, 0))
        );
        assert_eq!(side_target(full(), &none, s, at(640.0, 400.0), None), None);
        // Never the left: the vertical panels keep it.
        assert_eq!(side_target(full(), &none, s, at(30.0, 400.0), None), None);
        // Once shown there, it stays while the pointer is over the opened slot.
        assert_eq!(
            side_target(full(), &none, s, at(1000.0, 300.0), Some((Side::Right, 0))),
            Some((Side::Right, 0))
        );
        let one = [(PanelKind::Probe, Side::Right)];
        assert_eq!(
            side_target(full(), &one, s, at(1100.0, 100.0), None),
            Some((Side::Right, 0))
        );
        assert_eq!(
            side_target(full(), &one, s, at(1100.0, 700.0), None),
            Some((Side::Right, 1))
        );
    }

    /// The place counts only the windows that are open.
    #[test]
    fn a_window_goes_in_its_place_among_the_open_ones() {
        let mut d = vec![
            (PanelKind::Probe, Side::Right),
            (PanelKind::Help, Side::Right),
            (PanelKind::Manager, Side::Right),
        ];
        insert_side(&mut d, PanelKind::Dai, (Side::Right, 1), |k| {
            k != PanelKind::Help
        });
        let order: Vec<_> = d.iter().map(|x| x.0).collect();
        assert_eq!(
            order,
            [
                PanelKind::Probe,
                PanelKind::Help,
                PanelKind::Dai,
                PanelKind::Manager
            ]
        );
        insert_side(&mut d, PanelKind::Debug, (Side::Left, 3), |_| true);
        assert_eq!(d.last(), Some(&(PanelKind::Debug, Side::Left)));
    }
}
