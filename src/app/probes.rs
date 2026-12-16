//! **Probes**: every zone drawn, line drawn or pixel pinned is kept, numbered,
//! in a list ([`ProbeList`]) the Probe panel shows and the images tag. The
//! stats zone and the profile line are the list's *active* zone and line —
//! the ones the handles edit, the Frame tab reads and the Local tone uses —
//! and [`ProbeList::sync`] keeps the list in step with them, whatever
//! changed them: a drawing adds a probe, an edit moves the active one, a clear
//! removes it. The others are drawn as outlines with their tag; a click on a
//! tag (or a row) makes that probe the active one.
//!
//! A probe's outline takes the style of its line on the Over time graph:
//! under **Colour: Media** the pane's media colour and the probe's dash,
//! under **Colour: Probe** the probe's colour and the pane's dash.
//!
//! Also the right-click menu on a probe drawn on the images: **Rename**,
//! **Hide**, **Remove**, and on the stats zone its **LUT over this zone**
//! switch (the Local tone, shown by the zone's corners turning into
//! brackets).

use super::*;

/// A kept probe's shape, in the images' shared space (the zone's view frame,
/// the line's image space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shape {
    /// A pinned pixel (or the Pipette's square round it): a zone.
    Pixel(Rect),
    /// A zone drawn by hand.
    Zone(Rect),
    Line(LineProfile),
}

impl Shape {
    pub(super) fn kind(self) -> probe::ProbeKind {
        match self {
            Shape::Pixel(_) => probe::ProbeKind::Pixel,
            Shape::Zone(_) => probe::ProbeKind::Zone,
            Shape::Line(_) => probe::ProbeKind::Line,
        }
    }
}

/// One kept probe.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Kept {
    /// Its number: its tag, and what names it until renamed. Never reused
    /// while the list lives.
    pub n: u32,
    pub shape: Shape,
    pub name: Option<String>,
    /// Not drawn, not measured; kept in the list.
    pub hidden: bool,
}

/// What a probe's line (and outline) is coloured by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ColourBy {
    /// The media's colour, the probe's dash.
    #[default]
    Media,
    /// The probe's colour, the media's dash.
    Probe,
}

/// A line's dash: the four a graph tells lines apart by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dash {
    Solid,
    Dashed,
    Dotted,
    Long,
}

impl Dash {
    /// The `k`-th dash, repeating.
    pub(super) fn nth(k: usize) -> Self {
        [Dash::Solid, Dash::Dashed, Dash::Dotted, Dash::Long][k % 4]
    }

    /// Its (dash, gap) lengths, `None` for solid.
    fn pattern(self) -> Option<(f32, f32)> {
        match self {
            Dash::Solid => None,
            Dash::Dashed => Some((6.0, 4.0)),
            Dash::Dotted => Some((1.5, 3.0)),
            Dash::Long => Some((12.0, 4.0)),
        }
    }
}

/// The probes kept (`CimApp::probes`).
#[derive(Default)]
pub(super) struct ProbeList {
    pub items: Vec<Kept>,
    next: u32,
    /// The probe the stats zone is, and the one the line is.
    pub zone: Option<u32>,
    pub line: Option<u32>,
    /// The probe the panel shows (its Frame tab).
    pub selected: Option<u32>,
    /// The probe under the pointer (a tag, a row, a graph line), last pass.
    pub hovered: Option<u32>,
    /// What this pass found under the pointer, for the next.
    pub hover_now: Option<u32>,
    pub colour_by: ColourBy,
    /// The row being renamed, and its text.
    pub renaming: Option<(u32, String)>,
    /// The next zone set is a new probe (`Some(true)`: a pinned pixel), not an
    /// edit of the active one.
    new_zone: Option<bool>,
    /// Likewise for the line.
    new_line: bool,
}

impl ProbeList {
    pub(super) fn get(&self, n: u32) -> Option<&Kept> {
        self.items.iter().find(|k| k.n == n)
    }

    fn get_mut(&mut self, n: u32) -> Option<&mut Kept> {
        self.items.iter_mut().find(|k| k.n == n)
    }

    /// The next zone set is a new probe (a pinned pixel when `pixel`).
    pub(super) fn expect_zone(&mut self, pixel: bool) {
        self.new_zone = Some(pixel);
    }

    /// The next line set is a new probe.
    pub(super) fn expect_line(&mut self) {
        self.new_line = true;
    }

    fn add(&mut self, shape: Shape) -> u32 {
        self.next += 1;
        let n = self.next;
        self.items.push(Kept {
            n,
            shape,
            name: None,
            hidden: false,
        });
        self.selected = Some(n);
        n
    }

    /// Take the stats zone and the line as they are now into the list: a
    /// zone (line) where there was none, or one expected new, is a new probe;
    /// one changed is the active probe edited; one gone removes it.
    pub(super) fn sync(&mut self, zone: Option<Rect>, line: Option<LineProfile>) {
        let fresh = self.new_zone.take();
        match (self.zone, zone) {
            (Some(n), Some(r)) if fresh.is_none() && self.get(n).is_some() => {
                let k = self.get_mut(n).expect("active");
                k.shape = match k.shape {
                    Shape::Pixel(_) => Shape::Pixel(r),
                    _ => Shape::Zone(r),
                };
            }
            (_, Some(r)) => {
                let shape = if fresh == Some(true) {
                    Shape::Pixel(r)
                } else {
                    Shape::Zone(r)
                };
                self.zone = Some(self.add(shape));
            }
            (Some(n), None) => {
                self.remove(n);
            }
            (None, None) => {}
        }
        let fresh = std::mem::take(&mut self.new_line);
        match (self.line, line) {
            (Some(n), Some(l)) if !fresh && self.get(n).is_some() => {
                self.get_mut(n).expect("active").shape = Shape::Line(l);
            }
            (_, Some(l)) => self.line = Some(self.add(Shape::Line(l))),
            (Some(n), None) => self.remove(n),
            (None, None) => {}
        }
    }

    /// Drop probe `n` from the list (not the zone or line it may be).
    fn remove(&mut self, n: u32) {
        self.items.retain(|k| k.n != n);
        for slot in [&mut self.zone, &mut self.line, &mut self.selected] {
            if *slot == Some(n) {
                *slot = None;
            }
        }
        if self.selected.is_none() {
            self.selected = self.items.last().map(|k| k.n);
        }
    }

    /// The name a probe shows: its own, else its default.
    pub(super) fn label(&self, n: u32) -> String {
        match self.get(n) {
            Some(Kept { name: Some(s), .. }) => s.clone(),
            _ => self.default_label(n),
        }
    }

    /// Rename probe `n` (`None`: back to its default name).
    pub(super) fn set_name(&mut self, n: u32, name: Option<String>) {
        if let Some(k) = self.get_mut(n) {
            k.name = name;
        }
    }

    /// A probe's name until renamed: `Pixel 3`, `Zone 1`, `Line 2`.
    pub(super) fn default_label(&self, n: u32) -> String {
        match self.get(n) {
            Some(k) => {
                let kind = match k.shape {
                    Shape::Pixel(_) => t!("probe.pixel"),
                    Shape::Zone(_) => t!("probe.zone"),
                    Shape::Line(_) => t!("probe.line"),
                };
                format!("{kind} {n}")
            }
            None => String::new(),
        }
    }
}

/// What a probe menu is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuOn {
    /// The stats zone (its probe, and the Local switch).
    Zone,
    /// A probe's tag.
    Probe(u32),
}

/// An open probe menu: where, and about what.
pub(super) struct ProbeMenu {
    at: Pos2,
    on: MenuOn,
    /// Opened this pass: the click that opened it doesn't close it.
    fresh: bool,
}

/// The tag's text size and padding.
const TAG_FONT: f32 = 11.0;
const TAG_PAD: Vec2 = Vec2::new(4.0, 1.0);

/// The probes' colours under **Colour: Probe**, by number, repeating.
const PROBE_PALETTE: [Color32; 8] = [
    Color32::from_rgb(0xff, 0xd1, 0x66),
    Color32::from_rgb(0x5a, 0xd2, 0xe6),
    Color32::from_rgb(0xff, 0x9a, 0x6b),
    Color32::from_rgb(0xa6, 0xe3, 0x6b),
    Color32::from_rgb(0xc3, 0x9b, 0xff),
    Color32::from_rgb(0xf2, 0xf2, 0xf2),
    Color32::from_rgb(0xff, 0x6f, 0x91),
    Color32::from_rgb(0x7a, 0xd7, 0xa8),
];

/// Probe `n`'s own colour (under **Colour: Probe**).
pub(super) fn probe_color(n: u32) -> Color32 {
    PROBE_PALETTE[(n.max(1) as usize - 1) % PROBE_PALETTE.len()]
}

/// Add the polyline `pts` (closed back to its start when `closed`) in
/// `stroke`, dashed by `dash`.
pub(super) fn add_dashed(
    painter: &egui::Painter,
    mut pts: Vec<Pos2>,
    closed: bool,
    stroke: Stroke,
    dash: Dash,
) {
    if pts.len() < 2 {
        return;
    }
    if closed {
        pts.push(pts[0]);
    }
    match dash.pattern() {
        None => {
            painter.add(egui::Shape::line(pts, stroke));
        }
        Some((d, g)) => {
            painter.extend(egui::Shape::dashed_line(&pts, stroke, d, g));
        }
    }
}

impl CimApp {
    /// Take this pass's zone and line into the probe list, and last pass's
    /// hover (from `tick`).
    pub(super) fn sync_probes(&mut self) {
        let (zone, line) = (self.stats_region, self.line_profile);
        self.probes.sync(zone, line);
        self.probes.hovered = self.probes.hover_now.take();
        if let Some(n) = self.probes.selected {
            if let Some(k) = self.probes.get(n) {
                self.probe.kind = k.shape.kind();
            }
        }
    }

    /// The style of probe `n`'s line for pane `idx`: on the graph, and its
    /// outline on that pane.
    pub(super) fn probe_style(&self, n: u32, idx: usize) -> (Color32, Dash) {
        match self.probes.colour_by {
            ColourBy::Media => (media_color(idx), Dash::nth(n.max(1) as usize - 1)),
            ColourBy::Probe => {
                let k = self
                    .visible_indices()
                    .iter()
                    .position(|&i| i == idx)
                    .unwrap_or(0);
                (probe_color(n), Dash::nth(k))
            }
        }
    }

    /// Make probe `n` the active one of its kind (the zone or the line) and
    /// the panel's.
    pub(super) fn activate_probe(&mut self, n: u32) {
        let Some(k) = self.probes.get(n).cloned() else {
            return;
        };
        self.probes.selected = Some(n);
        self.probe.kind = k.shape.kind();
        if k.hidden {
            return;
        }
        match k.shape {
            Shape::Pixel(r) | Shape::Zone(r) => {
                if self.probes.zone != Some(n) {
                    self.probes.zone = Some(n);
                    self.zone_zoom = Default::default();
                    self.set_stats_region(Some(r));
                }
                if matches!(k.shape, Shape::Pixel(_)) {
                    self.pipette.follow = pipette::Follow::Pinned;
                }
            }
            Shape::Line(l) => {
                self.probes.line = Some(n);
                self.line_profile = Some(l);
            }
        }
    }

    /// Remove probe `n`: the zone or line it is goes with it.
    pub(super) fn remove_probe(&mut self, n: u32) {
        if self.probes.zone == Some(n) {
            self.set_stats_region(None);
        }
        if self.probes.line == Some(n) {
            self.line_profile = None;
        }
        self.probes.sync(self.stats_region, self.line_profile);
        self.probes.remove(n);
    }

    /// Hide or show probe `n`. A hidden probe is no longer the zone or the
    /// line (they are cleared, the probe kept).
    pub(super) fn set_probe_hidden(&mut self, n: u32, hidden: bool) {
        if hidden {
            if self.probes.zone == Some(n) {
                self.probes.zone = None;
                self.set_stats_region(None);
            }
            if self.probes.line == Some(n) {
                self.probes.line = None;
                self.line_profile = None;
            }
        }
        if let Some(k) = self.probes.get_mut(n) {
            k.hidden = hidden;
        }
    }

    /// Remove every probe.
    pub(super) fn clear_probes(&mut self) {
        if self.stats_region.is_some() {
            self.set_stats_region(None);
        }
        self.line_profile = None;
        self.probes.sync(None, None);
        self.probes.items.clear();
        self.probes.selected = None;
    }

    /// Start renaming probe `n` in the panel (opened for it).
    pub(super) fn rename_probe(&mut self, n: u32) {
        let text = self.probes.label(n);
        self.probes.renaming = Some((n, text));
        self.probe.show = true;
    }

    /// A probe's menu items: Rename, Hide / Show, Remove. True when one was
    /// picked.
    pub(super) fn probe_menu_items(&mut self, ui: &mut egui::Ui, n: u32) -> bool {
        let hidden = self.probes.get(n).is_some_and(|k| k.hidden);
        if ui.button(t!("probe.rename")).clicked() {
            self.rename_probe(n);
            return true;
        }
        let hide = if hidden {
            t!("probe.show")
        } else {
            t!("probe.hide")
        };
        if ui.button(hide).clicked() {
            self.set_probe_hidden(n, !hidden);
            return true;
        }
        if ui.button(t!("probe.remove")).clicked() {
            self.remove_probe(n);
            return true;
        }
        false
    }

    /// Open the menu on `on` at screen point `at`.
    pub(super) fn open_probe_menu(&mut self, at: Pos2, on: MenuOn) {
        self.probe_menu = Some(ProbeMenu {
            at,
            on,
            fresh: true,
        });
    }

    /// The open probe menu, over everything; a click elsewhere or Escape
    /// closes it.
    pub(super) fn draw_probe_menu(&mut self, ctx: &egui::Context) {
        let Some(menu) = self.probe_menu.as_mut() else {
            return;
        };
        let fresh = std::mem::take(&mut menu.fresh);
        let (at, on) = (menu.at, menu.on);
        let mut close = false;
        let area = egui::Area::new(Id::unique("probe_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .fade_in(false)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.set_min_width(150.0);
                    match on {
                        MenuOn::Zone => close = self.zone_menu(ui),
                        MenuOn::Probe(n) => close = self.probe_menu_items(ui, n),
                    }
                })
            });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer();
        if close || (!fresh && outside) || ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.probe_menu = None;
        }
    }

    /// The stats zone's menu; true when an item was picked.
    fn zone_menu(&mut self, ui: &mut egui::Ui) -> bool {
        let idx = self.current.min(self.panes.len().saturating_sub(1));
        let scope_ok = self
            .panes
            .get(idx)
            .is_some_and(|_| !self.visual(idx).contrast.full_range());
        let mut local = self.panes.get(idx).is_some_and(|p| p.region_tone);
        let r = ui
            .add_enabled(
                scope_ok,
                egui::Checkbox::new(&mut local, t!("zone.lut_here")),
            )
            .on_hover_text(t!("stats.lut_local_hover"))
            .on_disabled_hover_text(t!("stats.lut_scope_off"));
        if r.changed() {
            self.apply_region_tone(local);
            return true;
        }
        match self.probes.zone {
            Some(n) => {
                ui.separator();
                self.probe_menu_items(ui, n)
            }
            None => {
                if ui.button(t!("zone.remove")).clicked() {
                    self.set_stats_region(None);
                    return true;
                }
                false
            }
        }
    }

    /// The kept probes on pane `idx` (`coord_area` mapping it, drawn within
    /// `clip`): the others' outlines in their style, and every probe's tag —
    /// a click on one makes it the active probe, a right-click opens its
    /// menu. Not on a Surface pane.
    pub(in crate::app) fn draw_kept_probes(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
    ) {
        if self.is_surface(idx) || self.probes.items.is_empty() {
            return;
        }
        let painter = ui.painter_at(clip);
        let v = *self.view_ref(idx);
        let items: Vec<Kept> = self
            .probes
            .items
            .iter()
            .filter(|k| !k.hidden)
            .cloned()
            .collect();
        for k in items {
            let (col, dash) = self.probe_style(k.n, idx);
            let lit = self.probes.hovered == Some(k.n) || self.probes.selected == Some(k.n);
            let active = self.probes.zone == Some(k.n) || self.probes.line == Some(k.n);
            // Where its tag hangs: above a zone's top-left corner, beside a
            // line's start.
            let anchor = match k.shape {
                Shape::Pixel(r) | Shape::Zone(r) => {
                    let s = Rect::from_two_pos(
                        v.img_to_screen(r.min.to_vec2(), coord_area),
                        v.img_to_screen(r.max.to_vec2(), coord_area),
                    );
                    if !active {
                        let w = if lit { 2.0 } else { 1.5 };
                        let pts = vec![
                            s.left_top(),
                            s.right_top(),
                            s.right_bottom(),
                            s.left_bottom(),
                        ];
                        add_dashed(&painter, pts, true, Stroke::new(w, col), dash);
                    }
                    s.left_top() - Vec2::new(0.0, 2.0)
                }
                Shape::Line(l) => {
                    let a = self.rot_img_to_screen(idx, l.a.to_vec2(), coord_area);
                    let b = self.rot_img_to_screen(idx, l.b.to_vec2(), coord_area);
                    if !active {
                        let w = if lit { 2.5 } else { 1.5 };
                        add_dashed(&painter, vec![a, b], false, Stroke::new(w, col), dash);
                    }
                    a - Vec2::new(LINE_HANDLE, LINE_HANDLE)
                }
            };
            self.draw_probe_tag(ui, &painter, idx, &k, anchor, lit);
        }
    }

    /// Probe `k`'s tag, its bottom-left at `anchor`: its number (and its name
    /// when renamed), filled while `lit`.
    fn draw_probe_tag(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        idx: usize,
        k: &Kept,
        anchor: Pos2,
        lit: bool,
    ) {
        let text = match &k.name {
            Some(name) => format!("{} {name}", k.n),
            None => k.n.to_string(),
        };
        let ink = if lit {
            Color32::from_gray(17)
        } else {
            PROBE_COL
        };
        let galley = painter.layout_no_wrap(text, FontId::monospace(TAG_FONT), ink);
        let rect = Rect::from_min_size(
            anchor - Vec2::new(0.0, galley.size().y + 2.0 * TAG_PAD.y),
            galley.size() + 2.0 * TAG_PAD,
        );
        if !painter.clip_rect().intersects(rect) {
            return;
        }
        let resp = ui
            .interact(
                rect,
                Id::unique(("probe_tag", self.panes[idx].id, k.n)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(self.probes.label(k.n));
        if lit {
            painter.rect_filled(rect, 0.0, PROBE_COL);
        } else {
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(190));
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0_f32, PROBE_COL),
                egui::StrokeKind::Inside,
            );
        }
        painter.galley(rect.min + TAG_PAD, galley, ink);
        if resp.hovered() {
            self.probes.hover_now = Some(k.n);
        }
        if resp.clicked() {
            self.activate_probe(k.n);
        }
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.open_probe_menu(p, MenuOn::Probe(k.n));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32) -> Rect {
        Rect::from_min_size(Pos2::new(x, x), Vec2::splat(10.0))
    }

    /// A drawing adds a probe, an edit moves the active one, a clear removes
    /// it, and a drawing over an active one adds another.
    #[test]
    fn the_list_follows_the_zone_and_the_line() {
        let mut p = ProbeList::default();
        p.sync(Some(r(0.0)), None);
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.zone, Some(1));
        p.sync(Some(r(5.0)), None);
        assert_eq!(p.items.len(), 1, "an edit");
        assert_eq!(p.items[0].shape, Shape::Zone(r(5.0)));
        p.expect_zone(true);
        p.sync(Some(r(20.0)), None);
        assert_eq!(p.items.len(), 2, "a new pin");
        assert_eq!(p.zone, Some(2));
        assert_eq!(p.items[1].shape, Shape::Pixel(r(20.0)));
        assert_eq!(p.items[0].shape, Shape::Zone(r(5.0)), "the old one stays");
        let l = LineProfile {
            a: Pos2::ZERO,
            b: Pos2::new(3.0, 4.0),
        };
        p.sync(Some(r(20.0)), Some(l));
        assert_eq!((p.items.len(), p.line), (3, Some(3)));
        p.sync(None, Some(l));
        assert_eq!(p.items.len(), 2, "the zone cleared");
        assert_eq!(p.zone, None);
        assert_eq!(p.items.iter().map(|k| k.n).collect::<Vec<_>>(), [1, 3]);
        p.sync(Some(r(1.0)), Some(l));
        assert_eq!(
            p.items.last().map(|k| k.n),
            Some(4),
            "numbers are not reused"
        );
    }
}
