//! The app's own small widgets, shared by every panel: the painted icon
//! buttons (close ✕, move, pop-out, reset, trash…), the segmented choice and
//! the Lin | Log switch built on it, and a plot caption. A new panel takes
//! them from here (and its colours from `theme`) rather than restating one.

use super::*;

/// The tone curve's blue, which lights a painted icon button that is on.
const ON_INK: Color32 = Color32::from_rgb(0x4e, 0xa1, 0xff);

/// A small uppercase muted caption.
pub(in crate::app) fn caption(s: std::borrow::Cow<'_, str>) -> egui::RichText {
    egui::RichText::new(s.to_uppercase())
        .size(10.0)
        .color(MUTED)
}

/// A turning arc, `size` across: something is at work. Ten steps a second:
/// egui's `Spinner` repaints the whole app at every frame while it shows,
/// which costs over VNC.
pub(in crate::app) fn busy_mark(ui: &mut egui::Ui, size: f32) {
    const STEP: f64 = 0.1;
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let step = (ui.input(|i| i.time) / STEP).floor();
    // A turn a second, over three quarters of a circle.
    let from = (step * STEP).fract() as f32 * std::f32::consts::TAU;
    let r = size * 0.5 - 1.0;
    let arc: Vec<Pos2> = (0..=16)
        .map(|k| {
            let a = from + k as f32 / 16.0 * 0.75 * std::f32::consts::TAU;
            rect.center() + r * Vec2::angled(a)
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(arc, Stroke::new(1.5_f32, ACCENT)));
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(STEP));
}

/// The `Lin | Log` y-scale toggle.
pub(in crate::app) fn lin_log(ui: &mut egui::Ui, log: &mut bool) {
    segmented(
        ui,
        log,
        &[
            (false, t!("lut.lin").into_owned()),
            (true, t!("lut.log").into_owned()),
        ],
    );
}

/// A segmented control: touching selectable labels, the chosen one filled
/// (its text white: egui would draw it in the selection colour, the fill's).
pub(in crate::app) fn segmented<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    value: &mut T,
    opts: &[(T, String)],
) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().button_padding = Vec2::new(7.0, 2.0);
        let vis = ui.visuals_mut();
        vis.selection.bg_fill = TOGGLE_OFF_BORDER;
        vis.selection.stroke = Stroke::new(1.0_f32, TOGGLE_OFF_BORDER);
        vis.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x2e, 0x2e, 0x2e);
        vis.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x47, 0x47, 0x47));
        // Inside a right-to-left row the items are laid out backwards; walk
        // them backwards too so the control still reads left to right.
        let rtl = ui.layout().prefer_right_to_left();
        let order: Vec<&(T, String)> = if rtl {
            opts.iter().rev().collect()
        } else {
            opts.iter().collect()
        };
        let mut hovered = None;
        for (val, label) in order {
            let on = *value == *val;
            let mut text = egui::RichText::new(label).size(11.0);
            if on {
                text = text.color(Color32::WHITE);
            }
            let r = ui.add(egui::Button::new(text).selected(on));
            if r.clicked() && !on {
                *value = *val;
                changed = true;
            }
            if r.hovered() {
                hovered = Some(r.rect);
            }
        }
        // The segments touch, so the next one's fill covers the hovered one's
        // right edge: paint its border again, over all of them.
        if let Some(r) = hovered {
            let stroke = ui.visuals().widgets.hovered.bg_stroke;
            ui.painter()
                .rect_stroke(r, 0.0, stroke, egui::StrokeKind::Middle);
        }
    });
    changed
}

/// A painted close cross (the fonts lack `✕`), framed only while hovered.
pub(in crate::app) fn close_button(ui: &mut egui::Ui) -> egui::Response {
    icon_button(ui, Icon::Close, false, true, ICON_SMALL)
}

/// A text field's clear cross: never framed, its ink lightening while
/// hovered.
pub(in crate::app) fn clear_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(ICON_SMALL, Sense::click());
    let ink = Color32::from_gray(if resp.hovered() { 0xf0 } else { 0x8a });
    let s = Stroke::new(1.3_f32, ink);
    let (c, d) = (rect.center(), 4.0);
    let p = ui.painter();
    p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
    p.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
    resp
}

/// A painted pen (rename), framed only while hovered like [`close_button`].
pub(in crate::app) fn edit_button(ui: &mut egui::Ui) -> egui::Response {
    icon_button(ui, Icon::Edit, false, true, ICON_SMALL)
}

/// A panel's move button, framed only while hovered like [`close_button`]:
/// a grid with one cell filled (into the view), or, `docked`, a box with an
/// arrow leaving it (back to a window).
pub(in crate::app) fn dock_button(ui: &mut egui::Ui, docked: bool) -> egui::Response {
    let icon = if docked { Icon::Undock } else { Icon::Dock };
    icon_button(ui, icon, false, true, ICON_SMALL)
}

#[derive(Clone, Copy)]
pub(in crate::app) enum Icon {
    /// A 2x2 grid with one cell filled (move a panel into the view); framed
    /// only while hovered.
    Dock,
    /// [`Icon::PopOut`], framed only while hovered (move a panel back out).
    Undock,
    /// A pen (rename); framed only while hovered.
    Edit,
    Reset,
    PopOut,
    /// A trash can (remove a point).
    Remove,
    /// A cross (close the editor); framed only while hovered.
    Close,
    /// An open eye (shown: a click hides); framed only while hovered.
    Eye,
    /// The eye struck through (hidden: a click shows); framed only while
    /// hovered.
    EyeOff,
    /// A plus (add something: a layer to a media).
    Plus,
}

/// The header's icon buttons, and the table's.
pub(in crate::app) const ICON_BTN: Vec2 = Vec2::new(24.0, 20.0);
pub(in crate::app) const ICON_SMALL: Vec2 = Vec2::new(20.0, 20.0);

/// A small icon button, painted (the default fonts lack ↺ / ↗ / 🗑), drawn
/// pressed (accent fill) when `on`.
pub(in crate::app) fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    on: bool,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = if enabled {
        resp
    } else {
        resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
    };
    let resp = if enabled {
        resp
    } else {
        // A disabled button reports no clicks.
        ui.interact(rect, resp.id.with("disabled"), Sense::hover())
    };
    let hovered = enabled && resp.hovered();
    let (fill, border) = if on {
        (ACCENT, ACCENT)
    } else if hovered {
        (
            Color32::from_rgb(0x3a, 0x3a, 0x3a),
            Color32::from_rgb(0x55, 0x55, 0x55),
        )
    } else {
        (
            Color32::from_rgb(0x2e, 0x2e, 0x2e),
            Color32::from_rgb(0x47, 0x47, 0x47),
        )
    };
    let p = ui.painter();
    if !matches!(
        icon,
        Icon::Close | Icon::Edit | Icon::Dock | Icon::Undock | Icon::Eye | Icon::EyeOff
    ) || hovered
    {
        p.rect(
            rect,
            0.0,
            fill,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Middle,
        );
    }
    let ink = if !enabled {
        Color32::from_gray(90)
    } else if on {
        ON_INK
    } else {
        Color32::from_gray(0xcf)
    };
    let s = Stroke::new(1.3_f32, ink);
    let c = rect.center();
    match icon {
        Icon::Reset => {
            // An open circle with an arrowhead at its start.
            let r = 5.0;
            let pts: Vec<Pos2> = (0..=20)
                .map(|k| {
                    let a = std::f32::consts::PI * (0.75 + 1.5 * k as f32 / 20.0);
                    c + Vec2::new(a.cos(), -a.sin()) * r
                })
                .collect();
            let head = pts[0];
            p.add(egui::Shape::line(pts, s));
            p.add(egui::Shape::convex_polygon(
                vec![
                    head + Vec2::new(-3.0, -2.5),
                    head + Vec2::new(2.5, -2.5),
                    head + Vec2::new(0.0, 2.5),
                ],
                ink,
                Stroke::NONE,
            ));
        }
        Icon::Dock => {
            let b = Rect::from_center_size(c, Vec2::splat(10.0));
            p.rect_stroke(b, 0.0, s, egui::StrokeKind::Middle);
            p.line_segment([Pos2::new(c.x, b.top()), Pos2::new(c.x, b.bottom())], s);
            p.line_segment([Pos2::new(b.left(), c.y), Pos2::new(b.right(), c.y)], s);
            p.rect_filled(Rect::from_min_max(c, b.max), 0.0, ink);
        }
        Icon::PopOut | Icon::Undock => {
            // A box with an arrow leaving its top-right corner.
            let b = Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::splat(9.0));
            p.line_segment([b.left_top(), Pos2::new(b.center().x, b.top())], s);
            p.line_segment([b.left_top(), b.left_bottom()], s);
            p.line_segment([b.left_bottom(), b.right_bottom()], s);
            p.line_segment([b.right_bottom(), Pos2::new(b.right(), b.center().y)], s);
            let tip = c + Vec2::new(5.0, -5.0);
            p.line_segment([c + Vec2::new(-0.5, 0.5), tip], s);
            p.line_segment([tip, tip + Vec2::new(-4.0, 0.0)], s);
            p.line_segment([tip, tip + Vec2::new(0.0, 4.0)], s);
        }
        Icon::Edit => {
            // A pen lying bottom-left to top-right: a slim barrel, a cap line
            // near its top end and a pointed nib at the bottom.
            let along = Vec2::new(1.0, -1.0).normalized();
            let across = Vec2::new(along.y, -along.x) * 1.8;
            let nib = c + Vec2::new(-5.0, 5.0);
            let base = nib + along * 3.0;
            let top = c + Vec2::new(4.5, -4.5);
            p.add(egui::Shape::closed_line(
                vec![base + across, top + across, top - across, base - across],
                s,
            ));
            let cap = top - along * 2.5;
            p.line_segment([cap + across, cap - across], s);
            p.add(egui::Shape::convex_polygon(
                vec![base + across, nib, base - across],
                ink,
                Stroke::NONE,
            ));
        }
        Icon::Eye | Icon::EyeOff => {
            // An almond of two arcs round a round pupil.
            let (w, h) = (6.5, 3.8);
            let arc = |sign: f32| -> Vec<Pos2> {
                (0..=12)
                    .map(|k| {
                        let t = k as f32 / 12.0 * 2.0 - 1.0;
                        c + Vec2::new(t * w, sign * h * (1.0 - t * t))
                    })
                    .collect()
            };
            p.add(egui::Shape::line(arc(-1.0), s));
            p.add(egui::Shape::line(arc(1.0), s));
            p.circle_filled(c, 1.9, ink);
            if matches!(icon, Icon::EyeOff) {
                p.line_segment([c + Vec2::new(-5.5, 5.0), c + Vec2::new(5.5, -5.0)], s);
            }
        }
        Icon::Plus => {
            let d = 4.5;
            p.line_segment([c + Vec2::new(-d, 0.0), c + Vec2::new(d, 0.0)], s);
            p.line_segment([c + Vec2::new(0.0, -d), c + Vec2::new(0.0, d)], s);
        }
        Icon::Close => {
            let d = 4.0;
            p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
            p.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
        }
        Icon::Remove => {
            // A trash can: lid with a handle, a tapered body with two ribs.
            let lid = c.y - 3.5;
            p.line_segment([Pos2::new(c.x - 4.5, lid), Pos2::new(c.x + 4.5, lid)], s);
            p.line_segment(
                [
                    Pos2::new(c.x - 1.5, lid - 1.5),
                    Pos2::new(c.x + 1.5, lid - 1.5),
                ],
                s,
            );
            let body = vec![
                Pos2::new(c.x - 3.5, lid + 1.5),
                Pos2::new(c.x - 2.8, c.y + 5.0),
                Pos2::new(c.x + 2.8, c.y + 5.0),
                Pos2::new(c.x + 3.5, lid + 1.5),
            ];
            p.add(egui::Shape::line(body, s));
            for dx in [-1.2, 1.2] {
                p.line_segment(
                    [
                        Pos2::new(c.x + dx, lid + 3.0),
                        Pos2::new(c.x + dx, c.y + 3.5),
                    ],
                    Stroke::new(1.0_f32, ink),
                );
            }
        }
    }
    resp
}

/// A push pin centred on `c`, 14 px tall: a narrow body over a wide collar
/// (filled when `solid`), then its needle. The one pin of the app: a DAI
/// column's and lane's, and the tool rail's.
pub(in crate::app) fn paint_pin(p: &egui::Painter, c: Pos2, solid: bool, ink: Color32) {
    let at = |x: f32, y: f32| c + Vec2::new(x - 8.0, y - 8.0);
    let (body, collar) = (
        // overlapping the collar, so no seam shows between them
        vec![at(6.0, 1.5), at(10.0, 1.5), at(9.9, 6.2), at(6.1, 6.2)],
        vec![
            at(6.6, 5.7),
            at(9.4, 5.7),
            at(12.0, 8.3),
            at(12.0, 9.5),
            at(4.0, 9.5),
            at(4.0, 8.3),
        ],
    );
    if solid {
        p.add(egui::Shape::convex_polygon(body, ink, Stroke::NONE));
        p.add(egui::Shape::convex_polygon(collar, ink, Stroke::NONE));
    }
    let outline = vec![
        at(6.0, 1.5),
        at(10.0, 1.5),
        at(9.4, 5.7),
        at(12.0, 8.3),
        at(12.0, 9.5),
        at(4.0, 9.5),
        at(4.0, 8.3),
        at(6.6, 5.7),
    ];
    p.add(egui::Shape::closed_line(outline, Stroke::new(1.2_f32, ink)));
    p.line_segment([at(8.0, 9.5), at(8.0, 14.5)], (1.2, ink));
}
