//! The Settings window and its keyboard-shortcuts side panel (§12).

use super::*;

/// The keyboard-shortcuts panel's content width.
pub(in crate::app) const SHORTCUTS_W: f32 = 380.0;
/// The library folder field's width in Settings.
const LIB_DIR_W: f32 = 240.0;
/// The width a plugin's state wraps at in Settings.
const PLUGIN_NOTE_W: f32 = 380.0;
/// The Settings window's id.
pub(in crate::app) const SETTINGS_WINDOW: &str = "settings_window";

/// Where the Settings content's width is kept from frame to frame.
fn settings_width_id() -> Id {
    Id::unique("settings_content_width")
}

/// Where the Manager toggle's width is kept from frame to frame.
fn manager_width_id() -> Id {
    Id::unique("settings_manager_width")
}

impl CimApp {
    pub(in crate::app) fn draw_settings(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let mut dock = self
            .dock(ctx, PanelKind::Settings, t!("settings.title"))
            .auto_sized();
        let shown = egui::Window::new(t!("settings.title"))
            .id(Id::unique(SETTINGS_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 240.0))
            // Sized to its content both ways (see the Export window): nothing
            // inside fills the width — `fit_separator`, a fixed-width path field.
            .auto_sized()
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                ui.heading(t!("settings.interface"));
                ui.horizontal(|ui| {
                    ui.label(t!("settings.language"));
                    // The picker lists every language in its own name; changing it
                    // re-points rust-i18n immediately, so the window under the
                    // cursor redraws translated on the very next frame.
                    let cur = crate::settings::LANGUAGES
                        .iter()
                        .find(|(code, _)| *code == self.config.language)
                        .map(|(_, name)| *name)
                        .unwrap_or(crate::settings::DEFAULT_LANGUAGE);
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            for (code, name) in crate::settings::LANGUAGES {
                                if ui
                                    .selectable_label(self.config.language == code, name)
                                    .clicked()
                                {
                                    self.config.language = code.to_owned();
                                    crate::settings::apply_locale(code);
                                }
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.background"));
                    let mut c = self.pane_bg();
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        self.config.background = [c.r(), c.g(), c.b()];
                    }
                    if ui
                        .add_enabled(
                            self.config.background != crate::settings::DEFAULT_BACKGROUND,
                            egui::Button::new(t!("settings.background_reset")),
                        )
                        .clicked()
                    {
                        self.config.background = crate::settings::DEFAULT_BACKGROUND;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.ui_scale"));
                    // Typed, and applied only on Enter / focus loss: rescaling
                    // the whole UI on every keystroke moved the field away
                    // under the cursor mid-edit (Escape keeps the old value).
                    let shown = format!("{:.2}", self.config.ui_scale);
                    let (_, typed) = util::commit_field(
                        ui,
                        &mut self.ui_scale_edit,
                        egui::Id::unique("settings_ui_scale"),
                        || shown,
                        |f| f.desired_width(48.0),
                    );
                    if let Some(v) = typed.as_deref().and_then(parse_ui_scale) {
                        self.config.ui_scale = v;
                    }
                    ui.label("×");
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.header_parents"));
                    ui.add(egui::Slider::new(&mut self.config.header_parents, 0..=5))
                        .on_hover_text(t!("settings.header_parents_hover"));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.config.cursor_dot, t!("settings.cursor_dot"))
                        .on_hover_text(t!("settings.cursor_dot_hover"));
                    // How the square is drawn — only meaningful while it's on.
                    if self.config.cursor_dot {
                        ui.checkbox(
                            &mut self.config.cursor_square_filled,
                            t!("settings.cursor_square_filled"),
                        )
                        .on_hover_text(t!("settings.cursor_square_filled_hover"));
                        ui.add(
                            egui::Slider::new(
                                &mut self.config.cursor_square_size,
                                crate::settings::CURSOR_SIZE,
                            )
                            .step_by(2.0)
                            .suffix(" px"),
                        )
                        .on_hover_text(t!("settings.cursor_square_size_hover"));
                    }
                });
                ui.checkbox(
                    &mut self.config.timeline_preview,
                    t!("settings.timeline_preview"),
                )
                .on_hover_text(t!("settings.timeline_preview_hover"));
                self.settings_side_toggle(ui, PanelKind::Shortcuts);
                ui.add_space(8.0);
                fit_separator(ui);
                ui.heading(t!("settings.performance"));
                ui.checkbox(
                    &mut self.config.adaptive_render,
                    t!("settings.adaptive_render"),
                )
                .on_hover_text(t!("settings.adaptive_render_hover"));
                ui.horizontal(|ui| {
                    ui.label(t!("settings.frame_cache"));
                    ui.add(
                        egui::Slider::new(&mut self.config.cache_budget_mb, 128..=32768)
                            .suffix(" MiB")
                            .logarithmic(true),
                    )
                    .on_hover_text(t!("settings.frame_cache_hover"));
                    // The budget means nothing in the abstract — what matters is
                    // how far along the timeline it reaches with what's open.
                    if let Some(frames) = self.cache_budget_frames() {
                        let media = self.panes.len();
                        ui.weak(t!("settings.frame_cache_frames", n = frames))
                            .on_hover_text(t!(
                                "settings.frame_cache_frames_hover",
                                media = media,
                                size = self.frame_size_label()
                            ));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.cpu_budget"));
                    ui.add(egui::Slider::new(
                        &mut self.config.cpu_budget,
                        crate::cpu::MIN..=crate::cpu::MAX,
                    ))
                    .on_hover_text(t!("settings.cpu_budget_hover"));
                    // The budget alone doesn't say where the threads go; show the
                    // split so raising it for one heavy job has a visible effect.
                    let (decode, rayon) = crate::cpu::split(self.config.cpu_budget);
                    ui.weak(t!(
                        "settings.cpu_budget_split",
                        decode = decode,
                        rayon = rayon
                    ));
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.jp2_detail"));
                    ui.add(
                        egui::Slider::new(&mut self.config.jp2_max_mp, 0..=512)
                            .suffix(" MP")
                            .logarithmic(true)
                            .custom_formatter(|n, _| {
                                if n < 1.0 {
                                    t!("settings.jp2_detail_full").into_owned()
                                } else {
                                    format!("{n:.0}")
                                }
                            }),
                    )
                    .on_hover_text(t!("settings.jp2_detail_hover"));
                    // A megapixel ceiling doesn't say what it does to the file in
                    // front of you; name the level the open panes landed on.
                    if let Some(note) = self.jp2_level_note() {
                        ui.weak(note);
                    }
                });
                // Shelved: offered only under `CIM_GPU=1`. The path is kept
                // compiled and tested, but it measured as a loss over VNC — see
                // `crate::gpu::exposed` for what was measured and why.
                if crate::gpu::exposed() {
                    ui.horizontal(|ui| {
                        ui.checkbox(
                            &mut self.config.hardware_accel,
                            t!("settings.hardware_accel"),
                        )
                        .on_hover_text(t!("settings.hardware_accel_hover"));
                        // What the toggle resolves to on *this* machine — which it
                        // can't say on its own, since asking for the GPU means
                        // nothing until you know whether there is a card to find.
                        let status = self.gpu_status();
                        ui.weak(status)
                            .on_hover_text(t!("settings.hardware_accel_hover"));
                        // The renderer is chosen once, before the window exists.
                        if self.config.hardware_accel != self.gpu_accel_active {
                            ui.weak(t!("settings.hardware_accel_restart"));
                        }
                    });
                }
                ui.add_space(8.0);
                fit_separator(ui);
                ui.heading(t!("settings.operators"));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(t!("settings.library_folder")).on_hover_text(t!(
                        "settings.library_folder_hover",
                        ops = crate::imageproc::Libs::EVERY_OPERATOR.names()
                    ));
                    if ui.button(t!("settings.browse")).clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            self.config.cpp_lib_dir = dir.to_string_lossy().into_owned();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.config.cpp_lib_dir)
                            .hint_text(t!("settings.library_folder_hint"))
                            .desired_width(LIB_DIR_W),
                    );
                });
                // Live found/not-found indicator for the operator libraries, by colour:
                // green all present, orange some, red none. A pure filesystem
                // check on the configured folder — it doesn't load anything.
                let dir = super::cpp_lib_dir(&self.config);
                let found = crate::imageproc::libs_present(dir.as_deref());
                ui.horizontal(|ui| {
                    let (color, msg) = if found.all() {
                        (
                            Color32::from_rgb(120, 210, 120),
                            t!("settings.libs_all").into_owned(),
                        )
                    } else if found.none() {
                        (
                            Color32::from_rgb(230, 120, 120),
                            t!("settings.libs_none").into_owned(),
                        )
                    } else {
                        (
                            WARN,
                            t!("settings.libs_some", libs = found.names()).into_owned(),
                        )
                    };
                    ui.colored_label(color, msg);
                });

                // What's actually loaded right now. Libraries auto-load when the
                // folder changes (see the `update` loop / `CimApp::load_cpp_libs`),
                // so this reflects the effect of the path above without any button.
                let libs = crate::imageproc::loaded();
                let loaded = if libs.none() {
                    t!("settings.libs_loaded_none")
                } else {
                    t!("settings.libs_loaded", libs = libs.names())
                };
                ui.label(egui::RichText::new(loaded).weak());
                ui.checkbox(
                    &mut self.config.force_ops_non_u16,
                    t!("settings.force_ops_non_u16"),
                )
                .on_hover_text(t!("settings.force_ops_non_u16_hover"));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.config.gpu_operators, t!("settings.gpu_operators"))
                        .on_hover_text(t!("settings.gpu_operators_hover"));
                    draw_gpu_status(ui, self.config.gpu_operators);
                });
                ui.add_space(8.0);
                fit_separator(ui);
                self.draw_plugins_section(ui);
                ui.add_space(8.0);
                fit_separator(ui);
                self.draw_profiles_section(ui);
                // What the widest row took, for the Manager toggle's place.
                let w = ui.min_rect().width();
                ui.ctx().data_mut(|d| d.insert_temp(settings_width_id(), w));
                // Settings save themselves shortly after an edit settles (see
                // `autosave_config`), so there's nothing to press.
            });
        // The shortcuts or the profiles dock beside the window, like the
        // export preview: one at a time.
        if let Some(r) = shown {
            match self.settings_side {
                Some(PanelKind::Shortcuts) => self.draw_shortcuts_window(ctx, r.response.rect),
                Some(PanelKind::Profiles) => self.draw_profiles_window(ctx, r.response.rect),
                _ => {}
            }
        }
        self.apply_dock(dock);
        self.show_settings = open;
    }

    /// Settings' Plugins section (§20): each one found, its switch and where it
    /// stands. Switching applies to what opens from then on. Folded at first — the
    /// window must fit the screen however many there are — its title then saying
    /// how many, and in the warnings' colour when one has a problem.
    fn draw_plugins_section(&mut self, ui: &mut egui::Ui) {
        use crate::plugins::State;
        let all = crate::plugins::all();
        let wrong =
            |p: &&crate::plugins::Plugin| matches!(p.state(), State::Crashed | State::Failed(_));
        let mut title =
            egui::RichText::new(format!("{} ({})", t!("settings.plugins"), all.len())).heading();
        if all.iter().any(wrong) {
            title = title.color(WARN);
        }
        egui::CollapsingHeader::new(title)
            .id_salt("cim_settings_plugins")
            .show(ui, |ui| self.plugin_rows(ui, &all));
    }

    fn plugin_rows(&mut self, ui: &mut egui::Ui, all: &[&'static crate::plugins::Plugin]) {
        use crate::plugins::State;
        if all.is_empty() {
            let dir = crate::settings::config_dir().map(|d| d.join("plugins"));
            let path = dir.unwrap_or_default().display().to_string();
            ui.label(egui::RichText::new(t!("settings.plugins_none", path = path)).weak());
        }
        for p in all {
            let (text, colour) = match p.state() {
                State::Off => (t!("settings.plugin_off").into_owned(), MUTED),
                State::Ready => (t!("settings.plugin_ready").into_owned(), MUTED),
                State::Loaded => (t!("settings.plugin_loaded").into_owned(), MUTED),
                State::Crashed => (t!("settings.plugin_crashed").into_owned(), WARN),
                State::Failed(why) => (why.to_string(), WARN),
            };
            ui.horizontal(|ui| {
                let mut on = p.is_on();
                let label = format!("{} {}", p.name(), p.manifest.version);
                let hover = t!(
                    "settings.plugins_hover",
                    description = p.manifest.description,
                    path = p.dir.display()
                );
                if ui.checkbox(&mut on, label).on_hover_text(hover).changed() {
                    p.set_on(on);
                    self.config.plugins_off.retain(|n| n != p.name());
                    if !on {
                        self.config.plugins_off.push(p.name().to_string());
                    }
                }
            });
            // Its own row, wrapped: a reason may be long, the window fits it.
            ui.scope(|ui| {
                ui.set_max_width(PLUGIN_NOTE_W);
                ui.indent(p.name(), |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(text).color(colour).small())
                            .wrap()
                            .selectable(true),
                    );
                });
            });
        }
    }

    /// The keyboard shortcuts: a side panel of Settings, docked to its right
    /// edge (its left when there's no room), top-aligned with it and following
    /// it until dragged away — the export preview's behaviour. Framed with no
    /// margin, a header strip like the preview's.
    fn draw_shortcuts_window(&mut self, ctx: &egui::Context, settings: Rect) {
        // The list sets the width (the longest action name and chord, which
        // depend on the language): the header spans what it took last frame,
        // so the move button sits at the panel's right edge.
        let width_id = super::dock::side_panel_id(PanelKind::Shortcuts).with("width");
        let width = ctx
            .data(|d| d.get_temp::<f32>(width_id))
            .unwrap_or(SHORTCUTS_W)
            .max(SHORTCUTS_W);
        let kind = PanelKind::Shortcuts;
        self.show_side_panel(ctx, kind, settings, width, |this, ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            this.draw_shortcuts(ui);
            let used = ui.min_rect().width();
            ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
        });
    }

    /// Settings' Profiles section: the default profile, and the two toggles
    /// opening the side panel beside Settings — Profiles or Shortcuts.
    /// Settings' Profiles section: the default profile and, at the row's
    /// right end, the Manager toggle opening the Profiles side panel.
    fn draw_profiles_section(&mut self, ui: &mut egui::Ui) {
        ui.heading(t!("settings.profiles"));
        ui.add_space(4.0);
        let count = self.profile_count();
        ui.horizontal(|ui| {
            ui.label(t!("profiles.default"))
                .on_hover_text(t!("profiles.default_hover"));
            let cur = self.config.default_profile.min(count - 1);
            egui::ComboBox::from_id_salt("default_profile")
                .selected_text(self.profile_name(cur))
                .show_ui(ui, |ui| {
                    for k in 0..count {
                        let name = self.profile_name(k);
                        ui.selectable_value(&mut self.config.default_profile, k, name);
                    }
                });
            // At the window's right edge: the window sizes itself to its
            // content, so a right-to-left layout would widen it for good. Push
            // the button over by what the widest row took last frame instead.
            let (total, btn) = ui.ctx().data(|d| {
                (
                    d.get_temp::<f32>(settings_width_id()).unwrap_or(0.0),
                    d.get_temp::<f32>(manager_width_id()).unwrap_or(0.0),
                )
            });
            let gap = total - ui.min_rect().width() - btn - ui.spacing().item_spacing.x;
            if gap > 0.0 {
                ui.add_space(gap);
            }
            let r = self.settings_side_toggle(ui, PanelKind::Profiles);
            ui.ctx()
                .data_mut(|d| d.insert_temp(manager_width_id(), r.rect.width()));
        });
    }

    /// The toggle opening side panel `kind` beside Settings (Profiles or
    /// Shortcuts: one at a time).
    fn settings_side_toggle(&mut self, ui: &mut egui::Ui, kind: PanelKind) -> egui::Response {
        let (label, hover) = match kind {
            PanelKind::Profiles => (
                t!("settings.profiles_manager"),
                t!("settings.profiles_hover"),
            ),
            _ => (t!("settings.shortcuts"), t!("settings.shortcuts_hover")),
        };
        let on = self.settings_side == Some(kind);
        let r = ui.add(Toggle::new(on, label)).on_hover_text(hover);
        if r.clicked() {
            self.settings_side = (!on).then_some(kind);
        }
        r
    }

    fn draw_shortcuts(&mut self, ui: &mut egui::Ui) {
        let title = |_: &Self, ui: &mut egui::Ui| {
            ui.strong(t!("settings.shortcuts"));
        };
        let close = t!("settings.close_side");
        if self.side_header(ui, PanelKind::Shortcuts, title, Some(&close)) {
            self.settings_side = None;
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
                self.draw_shortcut_list(ui);
            });
    }

    /// One action's row: its name, its chord (or the prompt while it is being
    /// rebound), and Rebind / Clear / Reset.
    fn draw_shortcut_row(&mut self, ui: &mut egui::Ui, action: Action) {
        match action {
            Action::ApplyProfile(k) => ui.label(t!(
                "settings.profile_slot",
                n = k + 1,
                name = self.profile_name(k)
            )),
            _ => ui.label(action.label()),
        };
        let chord = self.config.keybindings.chord_for(action);
        if self.rebinding == Some(action) {
            ui.colored_label(Color32::from_rgb(240, 200, 120), t!("settings.press_key"));
        } else {
            ui.monospace(chord.map(|c| c.name()).unwrap_or_else(|| "—".into()));
        }
        ui.horizontal(|ui| {
            if ui.button(t!("settings.rebind")).clicked() {
                self.rebinding = Some(action);
            }
            if ui.button(t!("settings.clear")).clicked() {
                self.config.keybindings.clear(action);
            }
            let default = crate::settings::Keybindings::default_for(action);
            let hover = match default {
                Some(c) => t!("settings.reset_one_hover", chord = c.name()),
                None => t!("settings.reset_one_unbound"),
            };
            if ui
                .add_enabled(
                    chord != default,
                    egui::Button::new(t!("settings.reset_one")),
                )
                .on_hover_text(hover.clone())
                .on_disabled_hover_text(hover)
                .clicked()
            {
                self.config.keybindings.reset(action);
            }
        });
        ui.end_row();
    }

    fn draw_shortcut_list(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new(t!("settings.shortcuts_help"))
                .weak()
                .small(),
        );
        ui.add_space(4.0);

        // A fixed height, not "whatever the window has left": the window
        // grows to last frame's content, and a scroll area sized from the
        // leftover space only ever gained the footer's height per frame —
        // so the list crept open a row at a time. Asking for the full
        // height up front (still shrinking to a shorter list) lets the
        // window take it all in the next frame.
        const KEYS_HEIGHT: f32 = 360.0;
        egui::ScrollArea::vertical()
            .max_height(KEYS_HEIGHT)
            .min_scrolled_height(KEYS_HEIGHT)
            .show(ui, |ui| {
                egui::Grid::new("keys")
                    .num_columns(3)
                    .striped(true)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        for (k, group) in crate::settings::ActionGroup::ALL.into_iter().enumerate()
                        {
                            // Bold, larger and set apart, so a group's name
                            // doesn't read as one more shortcut row.
                            bold_heading(ui, &group.label(), if k > 0 { 10.0 } else { 0.0 });
                            ui.end_row();
                            let profiles = self.profile_count();
                            for action in Action::all() {
                                // A slot is listed only while a profile holds it.
                                let shown = match action {
                                    Action::ApplyProfile(k) => k < profiles,
                                    _ => true,
                                };
                                if action.group() == group && shown {
                                    self.draw_shortcut_row(ui, action);
                                }
                            }
                        }
                    });
            });

        ui.add_space(8.0);
        ui.separator();
        if ui
            .button(t!("settings.reset"))
            .on_hover_text(t!("settings.reset_hover"))
            .clicked()
        {
            self.config.keybindings = Default::default();
            self.status.set(t!("status.settings_reset"));
        }
    }
}

/// Beside the "GPU operators" toggle: each GPU build the libraries offer and
/// how it stands — loaded (and, once warmed, whether it fell back to its CPU
/// code), or refused because its parameters differ from the CPU build's, the
/// reason on hover. Says so when no GPU build is loaded at all.
fn draw_gpu_status(ui: &mut egui::Ui, on: bool) {
    use crate::imageproc::{gpu_backend, gpu_mismatch, gpu_name, GpuBackend, Op};
    let mut any = false;
    for op in Op::ALL {
        if let Some(why) = gpu_mismatch(op) {
            any = true;
            ui.colored_label(WARN, t!("settings.gpu_refused", op = gpu_name(op)))
                .on_hover_text(why);
        } else if op.gpu_available() {
            any = true;
            if on && gpu_backend(op) == GpuBackend::Cpu {
                ui.weak(format!("{}: {}", gpu_name(op), t!("settings.gpu_fallback")))
                    .on_hover_text(t!("settings.gpu_fallback_hover"));
            } else {
                ui.weak(gpu_name(op));
            }
        }
    }
    if !any {
        ui.weak(t!("settings.gpu_none"));
    }
}

/// The Settings UI-scale field's text as a scale: a factor (`1.25`, `1,25`,
/// `x1.25`) or a percentage (`125%`), held to the range the UI stays usable in.
fn parse_ui_scale(text: &str) -> Option<f32> {
    let t = text
        .trim()
        .trim_start_matches(['x', 'X'])
        .trim_end_matches('×');
    let (t, pct) = match t.strip_suffix('%') {
        Some(t) => (t, true),
        None => (t, false),
    };
    let v: f32 = t.trim().replace(',', ".").parse().ok()?;
    let v = if pct { v / 100.0 } else { v };
    v.is_finite().then(|| v.clamp(0.6, 2.0))
}

/// A heading in bold: the UI font has one weight (light), so the text is
/// painted twice, the second a fraction of a point to the right. `gap_above`
/// is left empty over it (a grid cell takes no `add_space`).
fn bold_heading(ui: &mut egui::Ui, text: &str, gap_above: f32) {
    const SIZE: f32 = 16.0;
    const EMBOLDEN: f32 = 0.7;
    let color = ui.visuals().strong_text_color();
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(SIZE), color);
    let size = galley.size() + Vec2::new(EMBOLDEN, gap_above);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let at = rect.min + Vec2::new(0.0, gap_above);
    let painter = ui.painter();
    painter.galley(at, galley.clone(), color);
    painter.galley(at + Vec2::new(EMBOLDEN, 0.0), galley, color);
}

#[cfg(test)]
mod tests {
    use super::parse_ui_scale;

    #[test]
    fn the_ui_scale_field_reads_factors_and_percentages() {
        assert_eq!(parse_ui_scale("1.25"), Some(1.25));
        assert_eq!(parse_ui_scale(" 1,5 "), Some(1.5));
        assert_eq!(parse_ui_scale("x1.2"), Some(1.2));
        assert_eq!(parse_ui_scale("150%"), Some(1.5));
        assert_eq!(parse_ui_scale("9"), Some(2.0));
        assert_eq!(parse_ui_scale("abc"), None);
        assert_eq!(parse_ui_scale(""), None);
    }
}
