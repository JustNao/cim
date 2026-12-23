//! The DAI window's table, and a click on a frame jumping the timeline there.

use super::*;

impl CimApp {
    /// The selected columns as a table — `frame | value | value …` —
    /// virtualised (only the visible rows are laid out), with the column names
    /// in a header that stays put while the rows scroll and the current frame
    /// highlighted. Many columns scroll sideways. The rows that `pass` the
    /// filter are tinted, the others dimmed. Each header has its column's
    /// pin; the last is the preview's when `preview`. Returns a clicked frame
    /// and a column whose pin was clicked.
    #[allow(clippy::too_many_arguments)] // what to draw, all from the one caller
    pub(super) fn draw_dai_table(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        dai: &Dai,
        cols: &[usize],
        preview: bool,
        pass: Option<&Pass>,
        span: usize,
        current: usize,
    ) -> (Option<usize>, Option<usize>) {
        let row_h = ui.text_style_height(&egui::TextStyle::Body).max(18.0);
        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let frame_w = ui.fonts_mut(|f| {
            f.layout_no_wrap("0000000".into(), mono.clone(), Color32::WHITE)
                .size()
                .x
        }) + 16.0;
        // Each column as wide as its name (within reason); a longer value is
        // truncated, with the whole of it on hover.
        let body = egui::TextStyle::Body.resolve(ui.style());
        let widths: Vec<f32> = cols
            .iter()
            .map(|&c| {
                let name = &dai.columns[c].name;
                let w = ui.fonts_mut(|f| {
                    f.layout_no_wrap(name.clone(), body.clone(), Color32::WHITE)
                        .size()
                        .x
                });
                (w + 16.0).clamp(90.0, 260.0)
            })
            .collect();
        // A separator and the gaps around it before each column.
        let sep_w = 6.0 + 2.0 * ui.spacing().item_spacing.x;
        let row_w = frame_w + widths.iter().map(|w| w + sep_w).sum::<f32>();
        let (mut jump, mut pin) = (None, None);
        let mut user_scrolled = false;
        let scroll_to = self.dai_panel.scroll_to.take();
        let media = &self.panes[i].media;
        let any_filled = dai.any_filled();
        egui::ScrollArea::horizontal()
            .id_salt("dai_table_h")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [frame_w, row_h],
                        egui::Label::new(egui::RichText::new(t!("dai.frame")).strong()),
                    );
                    for (n, (&c, &w)) in cols.iter().zip(&widths).enumerate() {
                        let col = &dai.columns[c];
                        let is_preview = preview && n + 1 == cols.len();
                        ui.separator();
                        // The cell: the column's pin, then its name.
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, row_h), Sense::hover());
                        if is_preview {
                            ui.painter().rect_filled(rect, 0.0, ROW_PREVIEW);
                            dashed_rect(ui.painter(), rect.shrink(0.5), PREVIEW_LINE);
                        }
                        let mut cell = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        if pin_button(&mut cell, !is_preview, is_preview)
                            .on_hover_text(if is_preview {
                                t!("dai.pin_hover")
                            } else {
                                t!("dai.unpin_hover")
                            })
                            .clicked()
                        {
                            pin = Some(c);
                        }
                        let mut name = egui::RichText::new(&col.name).strong();
                        if is_preview {
                            name = name.italics();
                        }
                        cell.add(egui::Label::new(name).truncate())
                            .on_hover_text(format!("{} ({})", col.name, type_label(col.ty)));
                    }
                });
                ui.separator();
                let mut area = egui::ScrollArea::vertical()
                    .id_salt("dai_table")
                    .auto_shrink([true, false]);
                if let Some(r) = scroll_to {
                    let step = row_h + ui.spacing().item_spacing.y;
                    let offset = (r as f32 * step - ui.available_height() / 2.0).max(0.0);
                    area = area.vertical_scroll_offset(offset);
                }
                let out = area.show_rows(ui, row_h, span, |ui, rows| {
                    for f in rows {
                        ui.horizontal(|ui| {
                            ui.set_height(row_h);
                            let passes = pass.is_none_or(|p| p.contains(f));
                            if pass.is_some() && passes {
                                let row =
                                    Rect::from_min_size(ui.max_rect().min, Vec2::new(row_w, row_h));
                                ui.painter().rect_filled(row, 0.0, pass_tint());
                            }
                            let dim = |t: egui::RichText| if passes { t } else { t.weak() };
                            let label = dim(egui::RichText::new(format!("{f:>7}")).monospace());
                            if ui
                                .add_sized(
                                    [frame_w, row_h],
                                    egui::Button::selectable(f == current, label),
                                )
                                .on_hover_text(t!("dai.jump_hover"))
                                .clicked()
                            {
                                jump = Some(f);
                            }
                            for (&c, &w) in cols.iter().zip(&widths) {
                                ui.separator();
                                let mut text = dai
                                    .value(media, f, c)
                                    .map_or_else(|| "—".into(), |v| v.display());
                                let filled = any_filled && dai.filled(media, f, c);
                                if filled {
                                    text.insert(0, '~');
                                }
                                let mut cell = dim(egui::RichText::new(&text).monospace());
                                if filled {
                                    cell = cell.italics();
                                    text = format!("{text}\n{}", t!("dai.filled_hover"));
                                }
                                ui.add_sized([w, row_h], egui::Label::new(cell).truncate())
                                    .on_hover_text(text);
                            }
                        });
                    }
                });
                // The wheel over the rows hands the scrollbar back to the user.
                user_scrolled = ui.rect_contains_pointer(out.inner_rect)
                    && ui.input(|i| raw_scroll(i).y != 0.0);
            });
        if user_scrolled {
            self.dai_panel.follow = false;
        }
        (jump, pin)
    }

    /// Jump pane `i`'s timeline to `target` from the DAI window. A frame past
    /// what has been discovered is reached by **offsets** — a fast jump when the
    /// layout allows, else riding the frontier with header probes — never by
    /// decoding the frames in between.
    pub(super) fn dai_jump(&mut self, i: usize, target: usize) {
        let clock = self.clock;
        let p = &mut self.panes[i];
        if target >= p.media.frame_count()
            && !p.media.at_end()
            && media::fast_jump(&mut p.media, target).is_ok()
        {
            p.media.touch(target, clock);
        }
        if i == self.transport() && self.transport_own() {
            self.transport_seek(target);
        } else if !self.panes[i].sync_temporal {
            let len = self.panes[i].media.frame_count().max(1);
            self.panes[i].frame = target.min(len - 1);
        } else {
            self.seek_to(self.timeline_position(i, target));
        }
    }
}
