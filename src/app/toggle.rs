//! The button that stays on once clicked: Loop, Step, Reverse, Flip, Scale,
//! Control, Follow, the View command options. Blue in both states, dim and
//! outlined while off and the full accent while on, so it reads as something to
//! switch on, next to the grey buttons that do something once (Play, Load all).
//! It takes no more room than a plain button.
//!
//! [`toggle`] switches a `bool`; [`Toggle`] is the widget alone, for a click
//! that does something else or a button that can be disabled
//! (`ui.add_enabled`).

use super::*;

/// Off: the accent, dimmed, and the outline around it. The outline's colour
/// fills the button under the pointer.
const OFF_FILL: Color32 = Color32::from_rgb(0x24, 0x36, 0x4f);
const OFF_BORDER: Color32 = Color32::from_rgb(0x2f, 0x5f, 0x9e);
/// The accent under the pointer: a hovered toggle that is on.
const ON_HOVER_FILL: Color32 = Color32::from_rgb(0x43, 0x77, 0xb5);

/// A toggle that shows `on`, and reports its clicks like a button.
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
        let (fill, border) = match (self.on, hovered) {
            (false, false) => (OFF_FILL, OFF_BORDER),
            (false, true) => (OFF_BORDER, OFF_BORDER),
            (true, false) => (ACCENT, ACCENT),
            (true, true) => (ON_HOVER_FILL, ON_HOVER_FILL),
        };
        let resp = ui.add(egui::Button::new(self.label).selected(self.on).fill(fill));
        // Over the button's own outline: setting that one would change its size.
        ui.painter().rect_stroke(
            resp.rect,
            0.0,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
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
