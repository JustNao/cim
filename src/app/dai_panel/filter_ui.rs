//! The DAI window's filter side: a condition per pinned column, and the
//! Filter toggle (the window's and the frame bar's).

use super::*;

impl CimApp {
    /// The filter: how many frames pass, and a condition per selected column.
    pub(super) fn draw_dai_filter(&mut self, ui: &mut egui::Ui, i: usize) {
        let pane = self.panes[i].id;
        ui.horizontal(|ui| {
            ui.strong(t!("dai.filter"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let any = !self.dai_filter.conds.is_empty();
                if ui
                    .add_enabled(any, egui::Button::new(t!("dai.filter_clear")))
                    .on_hover_text(t!("dai.filter_clear_hover"))
                    .clicked()
                {
                    self.dai_filter.conds.clear();
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        });
        match self.dai_filter.pass(pane) {
            None => ui.weak(t!("dai.filter_all")),
            Some((p, _)) if p.frames.is_empty() => {
                ui.colored_label(NONE_PASS, t!("dai.filter_none"))
            }
            Some((p, total)) => ui.weak(t!(
                "dai.filter_count",
                n = p.frames.len(),
                total = total,
                runs = p.runs.len()
            )),
        };
        egui::ScrollArea::vertical()
            .id_salt("dai_filter")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for name in self.dai_panel.columns.clone() {
                    // Unknown until the worker has read the column.
                    let Some(info) = self.dai_filter.column(pane, &name).cloned() else {
                        continue;
                    };
                    let before = self.dai_filter.conds.get(&name).cloned();
                    let before = before.unwrap_or_default();
                    let mut cond = before.clone();
                    ui.push_id(&name, |ui| draw_cond(ui, &name, &info, &mut cond));
                    if cond != before {
                        if cond == Cond::default() {
                            self.dai_filter.conds.remove(&name);
                        } else {
                            self.dai_filter.conds.insert(name, cond);
                        }
                        self.dai_filter.off = false;
                        ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                    }
                }
                // The preview has no condition: it would vanish on the next
                // click. Pinning it gives it one.
                if let Some(name) = self.dai_panel.preview.clone() {
                    ui.horizontal(|ui| {
                        ui.add_enabled(false, egui::Label::new(&name));
                        if ui
                            .button(t!("dai.pin_to_filter"))
                            .on_hover_text(t!("dai.pin_to_filter_hover"))
                            .clicked()
                        {
                            self.dai_panel.pin(&name);
                        }
                    });
                }
                if self.dai_filter.active(pane) > 1 {
                    ui.separator();
                    ui.weak(t!("dai.filter_every"));
                }
            });
    }

    /// The **Filter** toggle and how many frames pass, in the frame bar and
    /// over the DAI view: on while the filter applies. Without a condition
    /// yet, it unfolds the filter to set one. `pane` = whose conditions;
    /// `count` = with how many pass.
    pub(in crate::app) fn filter_toggle(&mut self, ui: &mut egui::Ui, pane: u64, count: bool) {
        let pass = self
            .dai_filter
            .pass(pane)
            .map(|(p, total)| (p.frames.len(), total));
        let on = pass.is_some() && !self.dai_filter.off;
        if ui
            .add(Toggle::new(on, t!("dai.filter")))
            .on_hover_text(t!("dai.filter_hover"))
            .clicked()
        {
            if pass.is_some() {
                self.dai_filter.off = on;
            } else {
                self.dai_panel.filter_open = true;
            }
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        if let Some((n, total)) = pass.filter(|_| count) {
            let text = format!("{n} / {total}");
            if n == 0 {
                ui.colored_label(NONE_PASS, text)
                    .on_hover_text(t!("dai.filter_none"));
            } else {
                ui.weak(text);
            }
        }
    }
}

/// The note that no frame passes the filter: amber, as the other warnings.
pub(super) const NONE_PASS: Color32 = WARN;

/// A limit's text for the value `v` it was dragged to: as many decimals as the
/// axis tells apart (`step` = one pixel of it), none for a whole-number column.
pub(super) fn limit_text(v: f64, step: f64, int: bool) -> String {
    let decimals = match int {
        true => 0,
        false => (-step.log10()).ceil().clamp(0.0, 9.0) as usize,
    };
    let s = format!("{v:.decimals$}");
    let s = match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.'),
        false => &s,
    };
    if s == "-0" { "0" } else { s }.to_owned()
}

/// One column's condition in the filter: its name, what it keeps, and how many
/// frames that is.
pub(super) fn draw_cond(
    ui: &mut egui::Ui,
    name: &str,
    info: &super::dai_filter::ColInfo,
    cond: &mut Cond,
) {
    ui.separator();
    ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate());
    match info.kind {
        Kind::Range => {
            ui.horizontal(|ui| {
                for (mode, label) in [
                    (Mode::Any, t!("dai.filter_any")),
                    (Mode::Inside, t!("dai.filter_inside")),
                    (Mode::Outside, t!("dai.filter_outside")),
                ] {
                    if ui.selectable_label(cond.mode == mode, label).clicked() {
                        match mode {
                            Mode::Outside if cond.mode != mode => cond.set_outside(),
                            _ => cond.mode = mode,
                        }
                    }
                }
            });
            if cond.mode != Mode::Any {
                let outside = cond.mode == Mode::Outside;
                let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
                    ui.add(
                        egui::TextEdit::singleline(text)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(hint)
                            .desired_width(70.0),
                    );
                };
                ui.horizontal(|ui| {
                    ui.label(if outside { "≤" } else { "≥" });
                    field(ui, &mut cond.lo, &t!("dai.filter_min"));
                    if outside {
                        ui.label(t!("dai.filter_or"));
                    } else {
                        ui.label("≤");
                    }
                    field(ui, &mut cond.hi, &t!("dai.filter_max"));
                });
            }
        }
        Kind::Values => {
            // A picked value this media doesn't have stays shown, to unpick it.
            let gone: Vec<(String, usize)> = (cond.values.iter())
                .filter(|v| info.values.iter().all(|(have, _)| have != *v))
                .map(|v| (v.clone(), 0))
                .collect();
            ui.horizontal_wrapped(|ui| {
                for (value, count) in info.values.iter().chain(&gone) {
                    let mut on = cond.values.contains(value);
                    let label = format!("{}  {count}", ellipsize(value, 24));
                    if toggle(ui, &mut on, label)
                        .on_hover_text(t!("dai.filter_value_hover", n = count, value = value))
                        .changed()
                    {
                        if on {
                            cond.values.insert(value.clone());
                        } else {
                            cond.values.remove(value);
                        }
                    }
                }
            });
        }
        Kind::Text => {
            ui.add(
                egui::TextEdit::singleline(&mut cond.text)
                    .hint_text(t!("dai.filter_contains"))
                    .desired_width(f32::INFINITY),
            );
        }
    }
    ui.weak(match (info.kept, info.kind, info.range) {
        (Some(n), ..) => t!("dai.filter_kept", n = n),
        (None, Kind::Range, Some((a, b))) => t!(
            "dai.filter_from_to",
            min = crate::dai::fmt_float(a),
            max = crate::dai::fmt_float(b)
        ),
        _ => t!("dai.filter_any_value"),
    });
}
