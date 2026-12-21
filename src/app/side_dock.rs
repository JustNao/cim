//! Windows docked on a side of the view, beside the panes. A floating window
//! dragged with **Ctrl** held is in docking mode, as VS Code docks its
//! panels: hidden, its title following the cursor (`paint_dock_label`), and
//! the view shows where it would dock: near a free edge of the panes' area
//! (`band`), the view lays itself out as if it were dropped there — the
//! panes give up that side, easing into place, and the slot it would take
//! stays open and tinted — and releasing with Ctrl docks it. A side holds
//! any number of windows, dividing its length by their weights
//! (`CimApp::side_weight`), changed by dragging the seam between two of them;
//! one dropped on a side that has some goes before or after them by where
//! along the side it is dropped, and takes half the side. A side a window
//! opens on the left or right is as wide as the window was floating; on the
//! top or bottom, it takes half of what the panes had. The toolbar and frame bar stay where they are: the docks run
//! under them, as the panes do (`chrome_insets`).
//!
//! Left and right docks run the view's whole height, top and bottom ones
//! between them. Each side's thickness is `CimApp::side_size`, changed by
//! dragging the seam between it and the panes. A docked window's header has
//! the move button (back to a window, where it was before it docked) and
//! the close one; dragging it by its background with Ctrl held lifts it out
//! in docking mode, to another side, or floating where it is dropped
//! without Ctrl. Without Ctrl, a drag on it is its content's.
//! Per session, like the panels in the view's cells (`dock`).

use super::*;
use dock::{PanelKind, Placed};

/// How near a free edge of the panes' area the pointer docks on side `side`:
/// a sixth of the view `full`, across that side (its width for left and
/// right, its height for top and bottom). Not drawn: only the slot a drop
/// would give is.
pub(super) fn band(full: Rect, side: Side) -> f32 {
    if side.upright() {
        full.width() / 6.0
    } else {
        full.height() / 6.0
    }
}
/// The thinnest a side is shown.
const MIN_SIDE: f32 = 160.0;
/// What the docks leave the panes at least, each way.
const MIN_REST: f32 = 200.0;
/// The shortest a window on a side is made by the seam between two of them.
const MIN_ALONG: f32 = 80.0;
/// The width of the grip on the seam between a side and the panes.
const SEAM: f32 = 6.0;
/// A side's thickness until the user drags its seam: left, right, top, bottom.
pub(super) const DEFAULT_SIDE_SIZE: [f32; 4] = [320.0, 320.0, 220.0, 220.0];
/// The line between a left or right dock and the panes: a slight gray.
const SIDE_LINE: Color32 = Color32::from_gray(58);
/// How long the docks' layout eases into a new place (`ease_rect`).
const DOCK_EASE: f32 = 0.15;
/// How far under the cursor the docking label's top sits.
pub(super) const LABEL_BELOW: f32 = 18.0;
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

/// The pointer less a window's top-left that puts the window centred
/// horizontally on the pointer and its title bar vertically: where a window
/// `width` wide comes back out of docking mode (Ctrl released, or dropped
/// with no side to dock on). The title bar's middle is the window frame's
/// top margin plus half the heading's row, as egui lays the title out.
pub(super) fn title_grab(ctx: &egui::Context, width: f32) -> Vec2 {
    let style = ctx.global_style();
    let top = egui::Frame::window(&style).total_margin().top;
    let row = ctx.fonts_mut(|f| f.row_height(&egui::TextStyle::Heading.resolve(&style)));
    Vec2::new(width / 2.0, top + row / 2.0)
}

/// A window held over the view, which a release with Ctrl docks on a side.
#[derive(Clone, Copy, Debug)]
pub(super) struct SideDrag {
    pub kind: PanelKind,
    /// Lifted out of a side; else a floating window.
    pub from_view: bool,
    /// The pointer less the window's top-left, and its size: where the
    /// window goes back under the pointer when docking mode ends.
    pub grab: Vec2,
    pub size: Vec2,
    /// A floating window: where it was before the drag, to float back to.
    pub from: Rect,
    /// Ctrl is held: docking mode, the window hidden and its title shown
    /// under the cursor (`paint_dock_label`).
    pub ctrl: bool,
    /// Docking mode hid it during this drag: from then on the app places
    /// it under the pointer (egui's own move of it ended when it hid).
    pub hidden: bool,
    /// Where a drop would dock it: the side, and its place among the side's
    /// windows.
    pub target: Option<(Side, usize)>,
    /// An OS window of its own the app moves (`native_window`): the pointer
    /// (in the app's window), the button and Ctrl as that window last saw
    /// them, for the app's window sees none of them.
    pub ext: Option<(Pos2, bool, bool)>,
}

/// Each docked window's share of its side's length, against the others on
/// that side (`CimApp::side_weight`). One not in it weighs 1.
pub(super) type Weights = HashMap<PanelKind, f32>;

/// The weight of `kind` in `weights`.
fn weight_of(weights: &Weights, kind: PanelKind) -> f32 {
    weights
        .get(&kind)
        .copied()
        .filter(|w| w.is_finite() && *w > 0.0)
        .unwrap_or(1.0)
}

/// The docks `docks` (the open docked windows, each with its side, in order
/// along their sides) laid out in the view's `full` area at the sides'
/// thicknesses `size`, each side's length divided by the windows' `weights`:
/// each window's side and rect, and what is left for the panes. A side is no
/// thinner than `MIN_SIDE`, and the sides of one axis shrink together to
/// leave the panes `MIN_REST`.
pub(super) fn side_layout(
    full: Rect,
    docks: &[(PanelKind, Side)],
    size: [f32; 4],
    weights: &Weights,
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
        let total: f32 = on.iter().map(|&k| weight_of(weights, k)).sum();
        let q = sides[s.index()];
        let mut a = 0.0;
        for k in on {
            let z = (a + weight_of(weights, k) / total).min(1.0);
            let rect = if s.upright() {
                let y = |f: f32| (q.min.y + q.height() * f).round();
                Rect::from_x_y_ranges(q.x_range(), y(a)..=y(z))
            } else {
                let x = |f: f32| (q.min.x + q.width() * f).round();
                Rect::from_x_y_ranges(x(a)..=x(z), q.y_range())
            };
            out.push((k, s, rect));
            a = z;
        }
    }
    (out, rest)
}

/// Where a window dropped at `p` would dock, with the docks `base` (the held
/// one left out) laid out in `full`: over a side that has windows, before or
/// after them by where along it; else on the nearest free side whose edge of
/// the panes' area is within its `band` — or, for the side it is already shown
/// on (`prev`), within that side's thickness, so the slot opening under the
/// pointer keeps it.
pub(super) fn side_target(
    full: Rect,
    base: &[(PanelKind, Side)],
    size: [f32; 4],
    weights: &Weights,
    p: Pos2,
    prev: Option<(Side, usize)>,
) -> Option<(Side, usize)> {
    if !full.contains(p) {
        return None;
    }
    let (rects, rest) = side_layout(full, base, size, weights);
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
                size[s.index()].max(band(full, *s))
            } else {
                band(full, *s)
            };
            (0.0..band).contains(&d[s.index()])
        })
        .min_by(|a, b| d[a.index()].total_cmp(&d[b.index()]))
        .map(|s| (s, 0))
}

/// What a window docking on `side` beside the docks `base` (it left out)
/// starts at: the side's thickness when it opens the side — on the left or
/// right, the window's own `width` as it floated (`None`: half of what the
/// panes had), on the top or bottom, half of what the panes had — within
/// `MIN_SIDE` and what leaves the panes `MIN_REST`; and its weight, the
/// others' on that side together, so that it takes half the side.
pub(super) fn joining(
    full: Rect,
    base: &[(PanelKind, Side)],
    size: [f32; 4],
    weights: &Weights,
    side: Side,
    width: Option<f32>,
) -> (Option<f32>, f32) {
    let others: Vec<PanelKind> = base.iter().filter(|x| x.1 == side).map(|x| x.0).collect();
    if others.is_empty() {
        let (_, rest) = side_layout(full, base, size, weights);
        let room = if side.upright() {
            rest.width()
        } else {
            rest.height()
        };
        let want = match width.filter(|&w| side.upright() && w > 0.0) {
            Some(w) => w,
            None => room / 2.0,
        };
        let most = (room - MIN_REST).max(MIN_SIDE);
        return (Some(want.round().clamp(MIN_SIDE, most)), 1.0);
    }
    (None, others.iter().map(|&k| weight_of(weights, k)).sum())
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
        self.side_preview().0
    }

    /// The windows' weights along their sides as the view shows them: a held
    /// window joining a side takes half of it, as the drop will give it.
    pub(super) fn side_weights(&self) -> Weights {
        self.side_preview().1
    }

    /// The sides' thicknesses and the windows' weights, with what a drop of
    /// the held window would give them (`joining`).
    fn side_preview(&self) -> ([f32; 4], Weights) {
        let mut size = self.side_size;
        let mut weights = self.side_weight.clone();
        if let Some((s, _)) = self.side_drag.and_then(|d| d.target) {
            let kind = self.side_drag.map(|d| d.kind);
            let mut base = self.side_open();
            base.retain(|x| Some(x.0) != kind);
            if !self.side_drag.is_some_and(|d| d.from_view) || !self.is_sided_on(kind, s) {
                let width = self.side_drag.map(|d| d.size.x);
                let (thick, w) = joining(self.full_area, &base, size, &weights, s, width);
                if let Some(t) = thick {
                    size[s.index()] = t;
                }
                if let Some(k) = kind {
                    weights.insert(k, w);
                }
            }
        }
        (size, weights)
    }

    /// Whether `kind` is docked on `side` now.
    fn is_sided_on(&self, kind: Option<PanelKind>, side: Side) -> bool {
        self.sided.iter().any(|x| Some(x.0) == kind && x.1 == side)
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
            weights: self
                .sided
                .iter()
                .filter_map(|(k, _)| Some((k.key().to_owned(), *self.side_weight.get(k)?)))
                .collect(),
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
        for (k, w) in &places.weights {
            if let Some(k) = known(k).filter(|_| w.is_finite() && *w > 0.0) {
                self.side_weight.insert(k, *w);
            }
        }
    }

    /// Where the open windows are docked, for the view command (`--dock`):
    /// each side with its thickness and its windows' weights, then each
    /// window in a cell of the view. Not the view command's own window,
    /// which is open to copy it.
    pub(super) fn dock_specs(&self) -> Vec<cli::DockSpec> {
        let keep = |k: PanelKind| k != PanelKind::ViewCmd;
        let open = self.side_open();
        let mut out: Vec<cli::DockSpec> = Side::ALL
            .into_iter()
            .filter_map(|s| {
                let panels: Vec<(String, f32)> = open
                    .iter()
                    .filter(|x| x.1 == s && keep(x.0))
                    .map(|x| (x.0.key().to_owned(), weight_of(&self.side_weight, x.0)))
                    .collect();
                (!panels.is_empty()).then(|| cli::DockSpec {
                    place: s.key().to_owned(),
                    at: self.side_size[s.index()].round(),
                    panels,
                })
            })
            .collect();
        out.extend(
            self.docked_open()
                .into_iter()
                .filter(|x| keep(x.0))
                .map(|(k, at)| cli::DockSpec {
                    place: "view".to_owned(),
                    at: at as f32,
                    panels: vec![(k.key().to_owned(), 1.0)],
                }),
        );
        out
    }

    /// Dock and open the windows `specs` name (`--dock`), in place of where
    /// the config had them. A window or side this build doesn't know is
    /// skipped.
    pub(super) fn apply_docks(&mut self, specs: &[cli::DockSpec]) {
        if specs.is_empty() {
            return;
        }
        self.sided.clear();
        self.docked.clear();
        for spec in specs {
            let kinds = spec
                .panels
                .iter()
                .filter_map(|(k, w)| Some((PanelKind::from_key(k)?, *w)));
            if spec.place == "view" {
                for (k, _) in kinds {
                    self.docked.retain(|x| x.0 != k);
                    self.docked.push((k, spec.at as usize));
                    self.open_panel(k);
                }
                continue;
            }
            let Some(s) = Side::from_key(&spec.place).filter(|s| Side::DOCKABLE.contains(s)) else {
                continue;
            };
            self.side_size[s.index()] = spec.at.max(MIN_SIDE);
            for (k, w) in kinds {
                self.sided.retain(|x| x.0 != k);
                self.sided.push((k, s));
                self.side_weight.insert(k, w);
                self.open_panel(k);
            }
        }
    }

    /// Open window `kind` (and the one it sits beside, for a side panel). The
    /// operator parameters follow their tone and pane, so they are only
    /// placed: they show there once opened.
    pub(super) fn open_panel(&mut self, kind: PanelKind) {
        match kind {
            PanelKind::Manager => self.show_manager = true,
            PanelKind::Transform | PanelKind::OpParams => self.show_transform = true,
            PanelKind::LutEditor => {
                self.show_transform = true;
                self.config.lut_editor = true;
            }
            PanelKind::Export | PanelKind::ExportPreview => {
                if !self.export.show {
                    self.toggle_export();
                }
            }
            PanelKind::Settings => self.show_settings = true,
            PanelKind::Shortcuts | PanelKind::Profiles => {
                self.show_settings = true;
                self.settings_side = Some(kind);
            }
            PanelKind::ViewCmd => self.show_viewcmd = true,
            PanelKind::Help => self.show_help = true,
            PanelKind::Dai => self.dai_panel.show = true,
            PanelKind::Probe => self.probe.show = true,
            PanelKind::Layers => self.show_layers = true,
            PanelKind::Agent => self.chats.show = true,
            PanelKind::Debug => self.show_debug = crate::debug::enabled(),
        }
    }

    /// Close window `kind`, the way its own close button does. A side panel
    /// that can't be closed on its own (the export preview) is left.
    fn close_panel(&mut self, kind: PanelKind) {
        match kind {
            PanelKind::Manager => self.show_manager = false,
            PanelKind::Transform => self.show_transform = false,
            PanelKind::OpParams => self.op_panel.close(),
            PanelKind::LutEditor => self.config.lut_editor = false,
            PanelKind::Export => {
                if self.export.show {
                    self.toggle_export();
                }
            }
            PanelKind::ExportPreview => {}
            PanelKind::Settings => self.show_settings = false,
            PanelKind::Shortcuts | PanelKind::Profiles => self.settings_side = None,
            PanelKind::ViewCmd => self.show_viewcmd = false,
            PanelKind::Help => self.show_help = false,
            PanelKind::Dai => self.dai_panel.show = false,
            PanelKind::Probe => self.probe.show = false,
            PanelKind::Layers => self.show_layers = false,
            PanelKind::Agent => self.chats.show = false,
            PanelKind::Debug => self.show_debug = false,
        }
    }

    /// Close every floating window — every open one not docked in the view
    /// or on a side, a side panel floating free of a docked parent too (Esc).
    /// Whether any was.
    pub(super) fn close_floating(&mut self) -> bool {
        let floating: Vec<PanelKind> = PanelKind::ALL
            .into_iter()
            .filter(|&k| self.panel_open(k) && !self.is_docked(k))
            .filter(|&k| match self.side_parent(k) {
                // A side panel goes with its parent, unless that is docked.
                Some(parent) => self.is_docked(parent),
                None => true,
            })
            .filter(|&k| k != PanelKind::ExportPreview)
            .collect();
        for &k in &floating {
            self.close_panel(k);
        }
        !floating.is_empty()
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
        let (_, rest) = side_layout(
            full,
            &self.side_docks(),
            self.side_sizes(),
            &self.side_weights(),
        );
        // Eased into place when the docks change; snapped when the view
        // itself changes size, or a seam is dragged (it follows the pointer).
        self.dock_snap = full != self.dock_full || self.seam_held;
        self.dock_full = full;
        let time = self.dock_ease_secs();
        self.last_area = ease_rect(ctx, Id::unique("panes_area"), rest, time);
    }

    /// How long the docks' layout eases into a new place this frame: none
    /// while it must follow the view's size or a seam exactly.
    fn dock_ease_secs(&self) -> f32 {
        if self.dock_snap {
            0.0
        } else {
            DOCK_EASE
        }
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
        let (rects, _) = side_layout(
            self.full_area,
            &self.side_docks(),
            self.side_size,
            &self.side_weight,
        );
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
            hidden: true,
            // It keeps its place until moved elsewhere.
            target: Some((side, at)),
            ext: None,
        });
    }

    /// A floating window's drag seen by its `show_panel` (`Dock::dragging`):
    /// it may dock from now on, if Ctrl is held. `from` is where it was,
    /// `grab` the pointer less its top-left now and `size` its size.
    pub(super) fn start_side_drag(&mut self, kind: PanelKind, from: Rect, grab: Vec2, size: Vec2) {
        if self.side_drag.is_none() {
            self.side_drag = Some(SideDrag {
                kind,
                from_view: false,
                grab,
                size,
                from,
                ctrl: false,
                hidden: false,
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
                    hidden: false,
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
            d.hidden |= ctrl;
            if ctrl {
                // Out of docking mode it comes back centred on the pointer,
                // its title bar under it, wherever it was grabbed.
                d.grab = title_grab(ctx, d.size.x);
            }
            d.target = if ctrl {
                // The thicknesses as shown: the slot opened under the pointer
                // keeps the side (`side_target`'s `prev`).
                let (size, weights) = (self.side_sizes(), &self.side_weight);
                side_target(self.full_area, &base, size, weights, p, d.target)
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
                // A side it opens on the left or right takes its width as it
                // floated, on the top or bottom half of what the panes had; a
                // side it joins, half of the side. Put back where it was, it keeps
                // its share.
                if !(d.from_view && self.is_sided_on(Some(d.kind), t.0)) {
                    let (thick, w) = joining(
                        self.full_area,
                        &base,
                        self.side_size,
                        &self.side_weight,
                        t.0,
                        Some(d.size.x),
                    );
                    if let Some(thick) = thick {
                        self.side_size[t.0.index()] = thick;
                    }
                    self.side_weight.insert(d.kind, w);
                }
                insert_side(&mut self.sided, d.kind, t, |k| open.contains(&k));
                if !d.from_view && d.from.is_finite() {
                    // Back where it was, when it floats again.
                    self.config.remember_window(key, d.from);
                    self.refloat.insert(d.kind);
                }
            }
            // Lifted off a side, or hidden in docking mode: floating again
            // where it is dropped: under the pointer as it was grabbed, or
            // out of docking mode centred on it, its title bar under it.
            None if d.from_view || (d.hidden && d.ext.is_none()) => {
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
        let (rects, _) = side_layout(
            self.full_area,
            &self.side_docks(),
            self.side_sizes(),
            &self.side_weights(),
        );
        let time = self.dock_ease_secs();
        // The window held is not in the view: hidden while Ctrl is held,
        // else floating under the pointer (`CimApp::dock`).
        let held = self.side_drag.map(|d| d.kind);
        let ctx = ctx.clone();
        let bg = self.pane_bg();
        move |kind| {
            if held == Some(kind) {
                return None;
            }
            let &(_, _, cell) = rects.iter().find(|r| r.0 == kind)?;
            let id = Id::unique(("panel_ease", kind));
            let shown = ease_rect(&ctx, id, cell, time);
            let (top, bot) = self.chrome_insets(shown);
            Some(Placed {
                origin: shown.min,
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

    /// What a window held over the view shows on it, over the panes: the
    /// slot a drop would give it, in a light, faded accent blue, and in
    /// docking mode its title under the cursor. Then the seams
    /// between the docks and the panes, which drag to resize the sides.
    pub(super) fn draw_side_docks(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let painter = ui.painter().clone();
        if let Some(d) = self.side_drag {
            let mut base = self.side_open();
            base.retain(|x| x.0 != d.kind);
            if d.target.is_some() {
                let (rects, _) = side_layout(
                    self.full_area,
                    &self.side_docks(),
                    self.side_sizes(),
                    &self.side_weights(),
                );
                if let Some(&(_, _, slot)) = rects.iter().find(|r| r.0 == d.kind) {
                    // Eased from side to side, as the panes make room.
                    let slot = ease_rect(ctx, slot_ease_id(), slot, DOCK_EASE);
                    painter.rect_filled(slot, 0.0, self.pane_bg());
                    painter.rect_filled(slot, 0.0, DOCK_SLOT_FILL);
                    painter.rect_stroke(
                        slot,
                        0.0,
                        (1.5, DOCK_SLOT_BORDER),
                        egui::StrokeKind::Inside,
                    );
                }
            } else {
                forget_ease(ctx, slot_ease_id());
            }
            // Docking mode: the window hidden, its title under the cursor. An
            // OS window of its own is that label itself (`native_window`).
            if d.ctrl && d.ext.is_none() {
                if let (Some(p), Some(title)) =
                    (ctx.pointer_latest_pos(), self.panel_titles.get(&d.kind))
                {
                    let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("dock_label"));
                    let size = dock_label_size(ctx, title);
                    let at =
                        Rect::from_min_size(Pos2::new(p.x - size.x / 2.0, p.y + LABEL_BELOW), size);
                    paint_dock_label(&ctx.layer_painter(layer), at, title);
                }
            }
            return;
        }
        forget_ease(ctx, slot_ease_id());
        // A left or right dock is set off from the panes by a thin line on
        // the panes' edge, between the toolbar and the frame bar: on the
        // panes' layer, so every window comes over it.
        let docks = self.side_open();
        let (_, rest) = side_layout(self.full_area, &docks, self.side_size, &self.side_weight);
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
        let (rects, rest) = side_layout(full, &docks, self.side_size, &self.side_weight);
        self.seam_held = false;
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
                self.seam_held = true;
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
        // Between two windows of a side: moves the line between them, the
        // two sharing what they had.
        for s in Side::ALL {
            let on: Vec<(PanelKind, Rect)> = rects
                .iter()
                .filter(|r| r.1 == s)
                .map(|r| (r.0, r.2))
                .collect();
            let total: f32 = on
                .iter()
                .map(|&(k, _)| weight_of(&self.side_weight, k))
                .sum();
            for (i, pair) in on.windows(2).enumerate() {
                let ((a, ra), (b, rb)) = (pair[0], pair[1]);
                let seam = if s.upright() {
                    Rect::from_x_y_ranges(
                        ra.x_range(),
                        ra.max.y - SEAM / 2.0..=ra.max.y + SEAM / 2.0,
                    )
                } else {
                    Rect::from_x_y_ranges(
                        ra.max.x - SEAM / 2.0..=ra.max.x + SEAM / 2.0,
                        ra.y_range(),
                    )
                };
                let r = egui::Area::new(Id::unique(("side_split", s, i)))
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
                        egui::CursorIcon::ResizeVertical
                    } else {
                        egui::CursorIcon::ResizeHorizontal
                    });
                }
                if !r.dragged() {
                    continue;
                }
                self.seam_held = true;
                let d = r.drag_delta();
                let (la, lb, delta, len) = if s.upright() {
                    let len = on.iter().map(|x| x.1.height()).sum::<f32>();
                    (ra.height(), rb.height(), d.y, len)
                } else {
                    let len = on.iter().map(|x| x.1.width()).sum::<f32>();
                    (ra.width(), rb.width(), d.x, len)
                };
                if let Some((wa, wb)) = split_seam(la, lb, delta, len, total) {
                    self.side_weight.insert(a, wa);
                    self.side_weight.insert(b, wb);
                }
            }
        }
    }
}

/// The id the predicted slot eases under, while a window is held.
fn slot_ease_id() -> Id {
    Id::unique("dock_slot_ease")
}

/// Drop what `ease_rect` remembers under `id`: the next one starts where it
/// is asked to, rather than easing from where the last one ended.
fn forget_ease(ctx: &egui::Context, id: Id) {
    ctx.data_mut(|d| d.remove::<(Rect, Rect, f64)>(id));
}

/// The font of the docking label.
fn dock_label_font() -> FontId {
    FontId::proportional(13.0)
}

/// The room around the docking label's text.
const LABEL_PAD: Vec2 = Vec2::new(10.0, 5.0);

/// The size of the docking label showing `title` (`paint_dock_label`).
pub(super) fn dock_label_size(ctx: &egui::Context, title: &str) -> Vec2 {
    let text = ctx.fonts_mut(|f| {
        f.layout_no_wrap(title.to_owned(), dock_label_font(), TEXT_DEFAULT)
            .size()
    });
    (text + LABEL_PAD * 2.0).ceil()
}

/// The docking label: the held window's `title` in `rect`, on a faded dark
/// ground with a thin accent border. Square, like every box here; cut off by
/// the screen's edge rather than kept inside it.
pub(super) fn paint_dock_label(painter: &egui::Painter, rect: Rect, title: &str) {
    painter.rect_filled(rect, 0.0, Color32::from_black_alpha(190));
    painter.rect_stroke(
        rect,
        0.0,
        (1.0, ACCENT.gamma_multiply(0.7)),
        egui::StrokeKind::Inside,
    );
    let galley = painter.layout_no_wrap(title.to_owned(), dock_label_font(), TEXT_DEFAULT);
    painter.galley(rect.min + LABEL_PAD, galley, TEXT_DEFAULT);
}

/// The seam between two neighbouring windows of a side, `la` and `lb` long,
/// dragged by `delta`: their weights after it, out of `total` for a side
/// `len` long — what they had together shared anew, neither under
/// `MIN_ALONG` (unless they were already). `None` on an empty side.
fn split_seam(la: f32, lb: f32, delta: f32, len: f32, total: f32) -> Option<(f32, f32)> {
    if len <= 0.0 || total <= 0.0 {
        return None;
    }
    let both = la + lb;
    let lo = MIN_ALONG.min(both / 2.0);
    let na = (la + delta).clamp(lo, both - lo);
    let per = total / len;
    Some((na * per, (both - na) * per))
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
        let (rects, rest) = side_layout(full(), &docks, DEFAULT_SIDE_SIZE, &Weights::new());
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
        let (_, rest) = side_layout(full(), &docks, [900.0, 900.0, 0.0, 0.0], &Weights::new());
        assert!(rest.width() >= MIN_REST - 1.0, "{rest:?}");
    }

    /// Near a free edge docks on it; on a docked side, the half under the
    /// pointer says before or after; in the middle, nothing.
    #[test]
    fn a_drop_docks_by_the_edge_or_the_half_it_is_over() {
        let none: [(PanelKind, Side); 0] = [];
        let at = |x, y| Pos2::new(x, y);
        let s = DEFAULT_SIDE_SIZE;
        let w = Weights::new();
        assert_eq!(
            side_target(full(), &none, s, &w, at(1250.0, 300.0), None),
            Some((Side::Right, 0))
        );
        assert_eq!(
            side_target(full(), &none, s, &w, at(400.0, 20.0), None),
            Some((Side::Top, 0))
        );
        assert_eq!(
            side_target(full(), &none, s, &w, at(640.0, 400.0), None),
            None
        );
        // The band is a sixth of the view across the side: 213 of 1280
        // for the right, 133 of 800 for the bottom.
        assert_eq!(
            side_target(full(), &none, s, &w, at(1080.0, 400.0), None),
            Some((Side::Right, 0))
        );
        assert_eq!(
            side_target(full(), &none, s, &w, at(1060.0, 400.0), None),
            None
        );
        assert_eq!(
            side_target(full(), &none, s, &w, at(640.0, 670.0), None),
            Some((Side::Bottom, 0))
        );
        assert_eq!(
            side_target(full(), &none, s, &w, at(640.0, 660.0), None),
            None
        );
        // Never the left: the vertical panels keep it.
        assert_eq!(
            side_target(full(), &none, s, &w, at(30.0, 400.0), None),
            None
        );
        // Once shown there, it stays while the pointer is over the opened slot.
        assert_eq!(
            side_target(
                full(),
                &none,
                s,
                &w,
                at(1000.0, 300.0),
                Some((Side::Right, 0))
            ),
            Some((Side::Right, 0))
        );
        let one = [(PanelKind::Probe, Side::Right)];
        assert_eq!(
            side_target(full(), &one, s, &w, at(1100.0, 100.0), None),
            Some((Side::Right, 0))
        );
        assert_eq!(
            side_target(full(), &one, s, &w, at(1100.0, 700.0), None),
            Some((Side::Right, 1))
        );
    }

    /// A side's windows divide its length by their weights, end to end.
    #[test]
    fn a_side_s_windows_share_it_by_weight() {
        let docks = [
            (PanelKind::Probe, Side::Right),
            (PanelKind::Dai, Side::Right),
        ];
        let w = Weights::from([(PanelKind::Probe, 3.0)]);
        let (rects, _) = side_layout(full(), &docks, DEFAULT_SIDE_SIZE, &w);
        assert_eq!((rects[0].2.min.y, rects[0].2.max.y), (0.0, 600.0));
        assert_eq!((rects[1].2.min.y, rects[1].2.max.y), (600.0, 800.0));
    }

    /// The seam between two windows moves the line between them: they share
    /// what they had, neither below `MIN_ALONG`, the others untouched.
    #[test]
    fn a_seam_shares_two_windows_length_anew() {
        // Two of 400 on an 800 side of total weight 2: a 100 drag.
        let (a, b) = split_seam(400.0, 400.0, 100.0, 800.0, 2.0).unwrap();
        assert_eq!((a, b), (1.25, 0.75));
        let (a, b) = split_seam(400.0, 400.0, 1000.0, 800.0, 2.0).unwrap();
        assert!((a * 400.0 - (800.0 - MIN_ALONG)).abs() < 1e-3, "{a}");
        assert!((b * 400.0 - MIN_ALONG).abs() < 1e-3, "{b}");
        assert_eq!(split_seam(0.0, 0.0, 5.0, 0.0, 2.0), None);
    }

    /// A window opening the left or right side keeps its floating width,
    /// within the side's least and what the panes need; the top or bottom
    /// ignores it.
    #[test]
    fn a_window_docked_right_keeps_its_width() {
        let w = Weights::new();
        let none: [(PanelKind, Side); 0] = [];
        let open = |side, width| joining(full(), &none, DEFAULT_SIDE_SIZE, &w, side, Some(width)).0;
        assert_eq!(open(Side::Right, 360.0), Some(360.0));
        assert_eq!(open(Side::Left, 360.0), Some(360.0));
        assert_eq!(open(Side::Bottom, 360.0), Some(400.0));
        assert_eq!(open(Side::Right, 40.0), Some(MIN_SIDE));
        assert_eq!(open(Side::Right, 5000.0), Some(full().width() - MIN_REST));
    }

    /// A window opening a side takes half the panes' room; one joining a side
    /// takes half the side.
    #[test]
    fn a_new_window_takes_half_the_free_space() {
        let w = Weights::new();
        let none: [(PanelKind, Side); 0] = [];
        assert_eq!(
            joining(full(), &none, DEFAULT_SIDE_SIZE, &w, Side::Right, None),
            (Some(640.0), 1.0)
        );
        assert_eq!(
            joining(full(), &none, DEFAULT_SIDE_SIZE, &w, Side::Bottom, None),
            (Some(400.0), 1.0)
        );
        let two = [
            (PanelKind::Probe, Side::Right),
            (PanelKind::Help, Side::Right),
        ];
        let (thick, weight) = joining(full(), &two, DEFAULT_SIDE_SIZE, &w, Side::Right, None);
        assert_eq!((thick, weight), (None, 2.0));
        let mut docks = two.to_vec();
        docks.push((PanelKind::Dai, Side::Right));
        let w = Weights::from([(PanelKind::Dai, weight)]);
        let (rects, _) = side_layout(full(), &docks, DEFAULT_SIDE_SIZE, &w);
        assert_eq!(rects[2].2.height(), 400.0);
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
