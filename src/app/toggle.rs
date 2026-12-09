//! The on / off button: the one look of everything a click switches on and
//! leaves on (Loop, Step, the toolbar's windows, Follow, Auto-reload…).
//!
//! Off, it is filled like any button, so it reads as clickable, and a light
//! line along its bottom edge says it stays on once pressed — what an action
//! (Play, Load all) doesn't have. On, it fills with the accent and the line
//! lights up. It takes no more room than a plain button.
//!
//! Use [`toggle`] for a `bool`, [`Toggle`] when the click does something else
//! or the button can be disabled (`ui.add_enabled`), and [`paint`] on a button
//! painted by hand. Not for a choice among several (`selectable_value`,
//! `canvas::segmented`, the Grid / Single / A/B tabs), nor for a setting in a
//! form, which is a checkbox.

use super::*;

/// The accent under the pointer: a hovered toggle that is on.
const ON_HOVER_FILL: Color32 = Color32::from_rgb(0x43, 0x77, 0xb5);
/// The height of the line along the bottom edge.
const EDGE_H: f32 = 2.0;

/// A toggle's fill, bottom line and text.
struct Look {
    fill: Color32,
    edge: Color32,
    text: Color32,
}

fn look(on: bool, hovered: bool) -> Look {
    let (fill, edge, text) = match (on, hovered) {
        (false, false) => (Color32::from_gray(50), Color32::from_gray(138), TEXT_BUTTON),
        (false, true) => (
            BUTTON_HOVER_FILL,
            Color32::from_gray(200),
            TEXT_BUTTON_HOVER,
        ),
        (true, false) => (ACCENT, Color32::from_gray(230), TEXT_BUTTON_ACTIVE),
        (true, true) => (ON_HOVER_FILL, Color32::from_gray(230), TEXT_BUTTON_ACTIVE),
    };
    Look { fill, edge, text }
}

fn paint_edge(p: &egui::Painter, rect: Rect, color: Color32) {
    let line = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - EDGE_H), rect.max);
    p.rect_filled(line, 0.0, color);
}

/// Paint a toggle's ground over `rect`, for a button painted by hand; returns
/// the colour of what goes on it. `on_accent`: the bar under it is itself
/// accent-filled (the focused pane's header), so on takes the lighter blue.
pub(super) fn paint(
    p: &egui::Painter,
    rect: Rect,
    on: bool,
    hovered: bool,
    on_accent: bool,
) -> Color32 {
    let l = look(on, hovered || (on && on_accent));
    p.rect_filled(rect, 0.0, l.fill);
    paint_edge(p, rect, l.edge);
    l.text
}

/// The toggle as a widget: shows `on`, and reports its clicks like a button.
pub(super) struct Toggle {
    on: bool,
    label: egui::WidgetText,
}

impl Toggle {
    pub fn new(on: bool, label: impl Into<egui::WidgetText>) -> Self {
        Self {
            on,
            label: label.into(),
        }
    }
}

impl egui::Widget for Toggle {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        // The button's own response of the last pass, as egui's styling reads it.
        let hovered = ui.is_enabled()
            && ui
                .ctx()
                .read_response(ui.next_auto_id())
                .is_some_and(|r| r.hovered() || r.has_focus());
        let l = look(self.on, hovered);
        let resp = ui.add(egui::Button::new(self.label).selected(self.on).fill(l.fill));
        paint_edge(ui.painter(), resp.rect, l.edge);
        resp
    }
}

/// A [`Toggle`] over `on`: a click flips it, and the response is `changed`.
pub(super) fn toggle(
    ui: &mut egui::Ui,
    on: &mut bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    let mut resp = ui.add(Toggle::new(*on, label));
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click flips the value once and reports a change; disabled, it does
    /// neither. The toggle takes exactly a plain button's room.
    #[test]
    fn a_click_flips_it_and_it_is_as_compact_as_a_button() {
        let ctx = egui::Context::default();
        let mut on = false;
        let run = |on: &mut bool, enabled: bool, events: Vec<egui::Event>| {
            let mut out = (Rect::NOTHING, Rect::NOTHING, false);
            let mut full = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 100.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        let t = toggle(ui, on, "Loop");
                        out = (t.rect, ui.button("Loop").rect, t.changed());
                    });
                },
            );
            full.textures_delta.clear(); // nothing is painted
            out
        };
        let (t, b, _) = run(&mut on, true, vec![]);
        assert_eq!(t.size(), b.size());
        let click = || {
            let press = |pressed| egui::Event::PointerButton {
                pos: t.center(),
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            vec![
                egui::Event::PointerMoved(t.center()),
                press(true),
                press(false),
            ]
        };
        assert!(run(&mut on, true, click()).2);
        assert!(on);
        assert!(!run(&mut on, true, vec![]).2);
        run(&mut on, false, click());
        assert!(on, "disabled, a click does nothing");
        run(&mut on, true, vec![]);
        run(&mut on, true, click());
        assert!(!on);
    }
}
