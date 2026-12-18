//! The toolbar and the floating tool windows: the frame bar (`frame_bar`),
//! the View command window (`view_cmd`), the media manager (`manager`) and
//! Settings with its keyboard shortcuts (`settings`); the toolbar and the
//! Debug window are here.

use super::*;

mod frame_bar;
mod manager;
mod profiles;
mod settings;
mod view_cmd;

#[cfg(test)]
pub(super) use manager::MANAGER_WINDOW;
#[cfg(test)]
pub(super) use settings::{SETTINGS_WINDOW, SHORTCUTS_W};

impl CimApp {
    pub(in crate::app) fn draw_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(t!("toolbar.open"))
                .on_hover_text(self.hover_for(Action::OpenFiles, ""))
                .clicked()
            {
                self.open_dialog(ui.ctx());
            }
            ui.separator();
            for (mode, label, action) in [
                (Mode::Grid, t!("toolbar.grid"), Action::ViewGrid),
                (Mode::Single, t!("toolbar.single"), Action::ViewSingle),
                (Mode::Ab, t!("toolbar.ab"), Action::ViewAb),
            ] {
                if ui
                    .selectable_label(self.mode == mode, label)
                    .on_hover_text(self.hover_for(action, ""))
                    .clicked()
                {
                    self.mode = mode;
                }
            }
            ui.separator();
            if ui
                .button(t!("toolbar.fit"))
                .on_hover_text(self.hover_for(Action::ResetView, ""))
                .clicked()
            {
                self.apply_action_local(Action::ResetView);
            }
            if ui
                .button("x1")
                .on_hover_text(self.hover_for(Action::ActualSize, ""))
                .clicked()
                && !self.panes.is_empty()
            {
                let size = self.panes[self.current].media.size();
                self.view_mut(self.current).actual_size(size);
            }
            // The zoom as a factor (`x4`, `x1/2`), typeable: a click selects it
            // all so a level can be typed straight over, committed on Enter /
            // focus loss about the view centre. Mirrors the live zoom otherwise.
            let shown = crate::view::fmt_zoom(self.view_zoom_label());
            let (resp, typed) = util::commit_field(
                ui,
                &mut self.zoom_edit,
                egui::Id::unique("toolbar_zoom"),
                || shown,
                |f| f.desired_width(48.0).align(egui::Align2::CENTER_CENTER),
            );
            resp.on_hover_text(t!("toolbar.zoom_hover"));
            if let Some(z) = typed.as_deref().and_then(crate::view::parse_zoom) {
                if !self.panes.is_empty() {
                    let v = self.view_mut(self.current.min(self.panes.len() - 1));
                    v.zoom = z;
                    v.needs_fit = false;
                }
            }
            // Playback (Play/speed/Load all) and the scrubber live in the
            // full-width bottom frame bar, shown when the media is a sequence.

            ui.separator();
            ui.label(t!("toolbar.cols"));
            ui.add(egui::Slider::new(&mut self.config.max_columns, 1..=8))
                .on_hover_text(t!("toolbar.cols_hover"));
            ui.separator();
            if ui
                .selectable_label(self.show_manager, t!("toolbar.media"))
                .on_hover_text(self.hover_for(Action::ToggleManager, ""))
                .clicked()
            {
                self.show_manager = !self.show_manager;
            }
            if ui
                .selectable_label(self.show_settings, t!("toolbar.settings"))
                .on_hover_text(
                    self.hover_for(Action::ToggleSettings, &t!("toolbar.settings_hover")),
                )
                .clicked()
            {
                self.show_settings = !self.show_settings;
            }
            if ui
                .selectable_label(self.show_help, t!("toolbar.help"))
                .on_hover_text(t!("toolbar.help_hover"))
                .clicked()
            {
                self.show_help = !self.show_help;
                // Read the document on the first open, so a Help button that's
                // never pressed costs no file I/O.
                if self.show_help {
                    self.load_help(false);
                }
            }
            // Pipeline profiler — only offered when launched with CIM_DEBUG=1.
            if crate::debug::enabled()
                && ui
                    .selectable_label(self.show_debug, t!("toolbar.debug"))
                    .on_hover_text(t!("toolbar.debug_hover"))
                    .clicked()
            {
                self.show_debug = !self.show_debug;
            }

            // Transient notifications (e.g. "Settings saved") sit on the far
            // right of this same row, at normal size; they auto-clear after
            // `STATUS_TTL` (see `update`). A DAI still loading shows beside them
            // for as long as it takes (`dai_loading_note`).
            let dai = self.dai_loading_note(ui.ctx());
            if !self.status.is_empty() || dai.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(note) = dai {
                        ui.add(egui::Spinner::new());
                        ui.label(note);
                    }
                    if !self.status.is_empty() {
                        ui.label(self.status.text());
                    }
                });
            }
        });

        // A/B operand pickers.
        if self.mode == Mode::Ab && !self.panes.is_empty() {
            ui.horizontal(|ui| {
                self.ab_picker(ui, true);
                ui.separator();
                self.ab_picker(ui, false);
            });
        }
    }

    pub(in crate::app) fn ab_picker(&mut self, ui: &mut egui::Ui, is_a: bool) {
        let n = self.panes.len();
        let cur = (if is_a { self.slot_a } else { self.slot_b }).min(n - 1);
        ui.label(if is_a { "A:" } else { "B:" });
        // A dropdown listing every open media (1-based index · name).
        let cur_text = format!("{}·{}", cur + 1, self.pane_name(cur));
        let mut chosen = cur;
        egui::ComboBox::from_id_salt(if is_a { "ab_pick_a" } else { "ab_pick_b" })
            .selected_text(cur_text)
            .show_ui(ui, |ui| {
                for i in 0..n {
                    let label = format!("{}·{}", i + 1, self.pane_name(i));
                    ui.selectable_value(&mut chosen, i, label);
                }
            });
        if is_a {
            self.slot_a = chosen;
        } else {
            self.slot_b = chosen;
        }
    }

    // ---- full-width frame bar -------------------------------------------

    /// The `CIM_DEBUG` profiler window: one row per pipeline stage (read →
    /// display) with last / average / min / max times over the recent window, so
    /// the slowest stage stands out. Only reachable when `crate::debug::enabled()`.
    pub(in crate::app) fn draw_debug(&mut self, ctx: &egui::Context) {
        use crate::debug::Stage;
        let mut open = self.show_debug;
        let mut dock = self.dock(ctx, PanelKind::Debug, t!("debug.title"));
        egui::Window::new(t!("debug.title"))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 440.0))
            .resizable(true)
            .default_width(440.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                // Its figures are copied out to be reported.
                ui.style_mut().interaction.selectable_labels = true;
                ui.horizontal(|ui| {
                    ui.label(t!("debug.intro"));
                    if ui
                        .button(t!("debug.reset"))
                        .on_hover_text(t!("debug.reset_hover"))
                        .clicked()
                    {
                        self.metrics = Default::default();
                        self.steps_committed = 0;
                        self.steps_waited = 0;
                    }
                });
                ui.add_space(6.0);

                // Plain ASCII only in this window: its text is copied out to be
                // reported, and a VNC clipboard mangles anything past Latin-1.
                let ms =
                    |v: Option<f64>| v.map(|v| format!("{v:.2}")).unwrap_or_else(|| "-".into());
                let row = |ui: &mut egui::Ui, name: std::borrow::Cow<'_, str>, s: &Stage| {
                    ui.label(name);
                    ui.monospace(ms(s.last()));
                    ui.monospace(ms(s.avg()));
                    ui.monospace(ms(s.std()));
                    ui.monospace(ms(s.min()));
                    ui.monospace(ms(s.max()));
                    ui.monospace(format!("{}", s.count()));
                    ui.end_row();
                };

                egui::Grid::new("debug_timings")
                    .num_columns(7)
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong(t!("debug.col_stage"));
                        ui.strong(t!("debug.col_last"));
                        ui.strong(t!("debug.col_avg"));
                        ui.strong(t!("debug.col_std"));
                        ui.strong(t!("debug.col_min"));
                        ui.strong(t!("debug.col_max"));
                        ui.strong(t!("debug.col_n"));
                        ui.end_row();

                        let m = &self.metrics;
                        row(ui, t!("debug.stage_read"), &m.read);
                        row(ui, t!("debug.stage_decode"), &m.decode);
                        row(ui, t!("debug.stage_render"), &m.lut);
                        row(ui, t!("debug.stage_operators"), &m.operators);
                        row(ui, t!("debug.stage_expand"), &m.expand);
                        row(ui, t!("debug.stage_upload"), &m.upload);
                        row(ui, t!("debug.stage_paint"), &m.paint);
                        row(ui, t!("debug.stage_paint_upload"), &m.paint_upload);
                        row(ui, t!("debug.stage_paint_idle"), &m.paint_idle);
                        row(ui, t!("debug.stage_update"), &m.frame);
                        row(ui, t!("debug.stage_present"), &m.present);
                        row(ui, t!("debug.stage_interval"), &m.interval);
                    });

                // The texture data behind the paint row, and how much of it the
                // ahead queue is holding back (`drain_uploads`).
                ui.add_space(6.0);
                let mib =
                    |v: Option<f64>| v.map(|v| format!("{v:.1}")).unwrap_or_else(|| "-".into());
                ui.label(t!(
                    "debug.uploaded",
                    last = mib(self.metrics.uploaded.last()),
                    avg = mib(self.metrics.uploaded.avg()),
                    max = mib(self.metrics.uploaded.max()),
                    queued = self.work.uploads.len()
                ));
                // Playback: how often a step found its frame not ready when it
                // was due, and how far ahead each shown pane has rendered —
                // together they say whether rendering keeps up (an empty
                // queue) or the display is the limit (a full one).
                ui.add_space(6.0);
                ui.label(t!(
                    "debug.steps_waited",
                    waited = self.steps_waited,
                    steps = self.steps_committed
                ));
                let ahead: Vec<String> = self
                    .displayed_indices()
                    .into_iter()
                    // Rendered, whether uploaded yet or still in the queue.
                    .map(|i| {
                        let queued = self.work.queued_bases(self.panes[i].id);
                        (self.panes[i].tex.ready_ahead() + queued).to_string()
                    })
                    .collect();
                ui.label(t!(
                    "debug.ahead",
                    depth = self.render_ahead_depth(),
                    panes = ahead.join(", ")
                ));
                // Adaptive rendering: how much texture memory the cached
                // viewport regions hold (the pan-back cache).
                if self.config.adaptive_render {
                    ui.add_space(6.0);
                    ui.label(t!(
                        "debug.regions",
                        mb = self.work.regions.resident_bytes() >> 20
                    ));
                }
            });
        self.apply_dock(dock);
        self.show_debug = open;
    }

    pub(in crate::app) fn view_zoom_label(&self) -> f32 {
        if self.panes.is_empty() {
            1.0
        } else {
            self.view_ref(self.current.min(self.panes.len() - 1)).zoom
        }
    }

    pub(in crate::app) fn apply_action_local(&mut self, action: Action) {
        if action == Action::ResetView {
            self.shared_view.request_fit();
            for p in &mut self.panes {
                p.transform.request_fit();
            }
        }
    }
}
