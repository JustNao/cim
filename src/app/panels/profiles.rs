//! The Profiles side panel, beside Settings (§12): the list on the left —
//! Basic first, built in — and the picked profile on the right: its name,
//! whether it is the default, its shortcut, and what it changes from Basic.

use super::*;

/// The list's width.
const LIST_W: f32 = 150.0;
/// The picked profile's column width.
const DETAIL_W: f32 = 290.0;
/// The name field's width.
const NAME_W: f32 = 200.0;

impl CimApp {
    /// The Profiles panel, docked beside Settings' rect `settings` like the
    /// shortcuts.
    pub(in crate::app) fn draw_profiles_window(&mut self, ctx: &egui::Context, settings: Rect) {
        let width = LIST_W + DETAIL_W + 40.0;
        self.show_side_panel(ctx, PanelKind::Profiles, settings, width, |this, ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let title = |_: &Self, ui: &mut egui::Ui| {
                ui.strong(t!("settings.profiles"));
            };
            let close = t!("settings.close_side");
            if this.side_header(ui, PanelKind::Profiles, title, Some(&close)) {
                this.settings_side = None;
            }
            egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 8,
                    right: 8,
                    top: 0,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(LIST_W);
                            this.draw_profile_list(ui);
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.set_width(DETAIL_W);
                            this.draw_profile_detail(ui);
                        });
                    });
                });
        });
    }

    /// Every profile, Basic first, and New profile under them.
    fn draw_profile_list(&mut self, ui: &mut egui::Ui) {
        let count = self.profile_count();
        self.profiles.sel = self.profiles.sel.min(count - 1);
        for k in 0..count {
            let tag = if k == self.config.default_profile {
                Some(t!("profiles.tag_default"))
            } else if k == 0 {
                Some(t!("profiles.tag_built_in"))
            } else {
                None
            };
            ui.horizontal(|ui| {
                let name = ellipsize(&self.profile_name(k), 18);
                if ui.selectable_label(self.profiles.sel == k, name).clicked() {
                    self.profiles.sel = k;
                }
                if let Some(tag) = tag {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(caption(tag));
                    });
                }
            });
        }
        ui.add_space(8.0);
        let room = count < crate::profiles::MAX;
        let hover = if room {
            t!("profiles.new_hover")
        } else {
            t!("profiles.full", n = crate::profiles::MAX)
        };
        if ui
            .add_enabled(room, egui::Button::new(t!("profiles.new")))
            .on_hover_text(hover.clone())
            .on_disabled_hover_text(hover)
            .clicked()
        {
            self.new_profile();
        }
    }

    /// The picked profile: name, default, shortcut, and its changes.
    fn draw_profile_detail(&mut self, ui: &mut egui::Ui) {
        let k = self.profiles.sel;
        let action = Action::ApplyProfile(k);
        egui::Grid::new("profile_detail")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(t!("profiles.name"));
                if k == 0 {
                    ui.label(self.profile_name(0))
                        .on_hover_text(t!("profiles.basic_hover"));
                } else if let Some(p) = self.config.profiles.get_mut(k - 1) {
                    let field =
                        ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(NAME_W));
                    if std::mem::take(&mut self.profiles.focus_name) {
                        field.request_focus();
                        let mut state =
                            egui::TextEdit::load_state(ui.ctx(), field.id).unwrap_or_default();
                        let all = egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(p.name.chars().count()),
                        );
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), field.id);
                    }
                }
                ui.end_row();

                ui.label(t!("profiles.default"));
                let on = self.config.default_profile == k;
                if ui
                    .add(Toggle::new(on, t!("profiles.default")))
                    .on_hover_text(t!("profiles.default_hover"))
                    .clicked()
                {
                    self.config.default_profile = if on { 0 } else { k };
                }
                ui.end_row();

                ui.label(t!("profiles.shortcut"));
                ui.horizontal(|ui| {
                    if self.rebinding == Some(action) {
                        ui.colored_label(WARN, t!("settings.press_key"));
                    } else {
                        let chord = self.config.keybindings.chord_for(action);
                        ui.monospace(chord.map(|c| c.name()).unwrap_or_else(|| "—".into()));
                    }
                    if ui.button(t!("settings.rebind")).clicked() {
                        self.rebinding = Some(action);
                    }
                    if ui.button(t!("settings.clear")).clicked() {
                        self.config.keybindings.clear(action);
                    }
                });
                ui.end_row();
            });

        ui.add_space(4.0);
        fit_separator(ui);
        ui.label(caption(t!("profiles.changes")));
        let changes = self.profile_changes(k);
        if k == 0 {
            ui.label(caption(t!("profiles.basic_none")));
        } else if changes.is_empty() {
            ui.label(caption(t!("profiles.none")));
        } else {
            egui::Grid::new("profile_changes")
                .num_columns(2)
                .spacing([12.0, 2.0])
                .show(ui, |ui| {
                    for (label, value) in changes.rows() {
                        ui.label(caption(label));
                        ui.label(value);
                        ui.end_row();
                    }
                });
        }
        if k == 0 {
            return;
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let any = !self.panes.is_empty();
            if ui
                .add_enabled(any, egui::Button::new(t!("profiles.update")))
                .on_hover_text(t!("profiles.update_hover"))
                .clicked()
            {
                self.update_profile(k);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, Icon::Remove, false, true, ICON_SMALL)
                    .on_hover_text(t!("profiles.delete_hover"))
                    .clicked()
                {
                    self.delete_profile(k);
                }
            });
        });
    }
}
