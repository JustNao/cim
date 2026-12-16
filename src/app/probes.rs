//! The right-click menu on a probe drawn on the images. The stats zone's
//! offers its **LUT over this zone** switch (the Local tone, shown on the
//! image by the zone's corners turning into brackets) and its removal.

use super::*;

/// What a probe menu is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuOn {
    /// The stats zone.
    Zone,
}

/// An open probe menu: where, and about what.
pub(super) struct ProbeMenu {
    at: Pos2,
    on: MenuOn,
    /// Opened this pass: the click that opened it doesn't close it.
    fresh: bool,
}

impl CimApp {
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
        let mut picked = false;
        let r = ui
            .add_enabled(
                scope_ok,
                egui::Checkbox::new(&mut local, t!("zone.lut_here")),
            )
            .on_hover_text(t!("stats.lut_local_hover"))
            .on_disabled_hover_text(t!("stats.lut_scope_off"));
        if r.changed() {
            self.apply_region_tone(local);
            picked = true;
        }
        if ui.button(t!("zone.remove")).clicked() {
            self.set_stats_region(None);
            picked = true;
        }
        picked
    }
}
