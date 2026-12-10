//! The single global "Transformations" panel (toolbar button / `V`): a floating
//! window whose contents track the currently selected pane (`current`), split
//! into a **Visualization** group (LUT + options, RC/details, Overlay) and a
//! **Geometry** group (rotation), each collapsible and each with its own "Sync"
//! toggle, plus the pane histogram always shown at the bottom (`hist_lut`,
//! with the LUT editor docked beside the panel).
//! `draw_tone_options` is THE place to add a tone knob (grow the mode's
//! `ToneOptions` sub-struct, add a row, read it in `stage`/`tone_sig`).

use crate::app::*;

use super::transform::*;

/// The Transformations window's id: fixed, as its title follows the UI language.
pub(in crate::app) const TRANSFORM_WINDOW: &str = "cim_transform_panel";

impl CimApp {
    /// The global Transformations panel. Its contents follow the selected pane
    /// (`current`); selecting another pane while it's open updates it live. Edits
    /// target the pane's *effective* Transformations — the shared set when the
    /// matching sync group is on (and every synced pane re-renders), otherwise the
    /// pane's own. Nothing is written unless something changed.
    pub(crate) fn draw_transform_panel(&mut self, ctx: &egui::Context) {
        let mut open = self.show_transform;
        // No pane to configure — still show the window (with a hint) so the
        // toolbar toggle has a visible effect.
        if self.panes.is_empty() {
            let mut dock = self.dock(ctx, PanelKind::Transform, t!("transform.title"));
            egui::Window::new(t!("transform.title"))
                .fade_in(false)
                .fade_out(false)
                .id(egui::Id::unique(TRANSFORM_WINDOW))
                .default_pos(window_pos(ctx, 290.0))
                .resizable(false)
                .show_panel(ctx, &mut open, &mut dock, |ui| {
                    ui.label(t!("transform.no_media"));
                });
            self.apply_dock(dock);
            self.show_transform = open;
            return;
        }
        let idx = self.current.min(self.panes.len() - 1);
        let pane_id = self.panes[idx].id;

        // Edit the effective values (shared when the group is synced, else own).
        let mut contrast = self.visual(idx).contrast;
        let mut tone = self.visual(idx).tone;
        let mut details = self.visual(idx).details;
        let mut rotation = self.rotation_of(idx);

        // The proprietary operators (LUT_ALPHA / Boost / Details) each need their
        // own loaded library and an accepted frame (`imageproc::accepts`); gate their
        // controls independently and explain why when disabled.
        let op_input = self.pane_is_op_input(idx);
        // Raw shows the samples untouched, so Details (an operator) is off under it.
        let details_ok =
            crate::imageproc::details_available() && op_input && contrast != ContrastMode::Raw;
        // Raw is a 1:1 view of an 8-bit mono / RGB frame (`tone::raw_accepts`).
        let raw_ok = {
            let f = self.frame_disp(idx);
            self.panes[idx]
                .media
                .resident(f)
                .is_some_and(|fr| crate::tone::raw_accepts(&fr))
        };
        // Why a tone `m` can't be picked, or `None` when it can.
        let tone_blocked = |m: ContrastMode| {
            if m == ContrastMode::Raw {
                (!raw_ok).then(|| t!("transform.raw_needs_u8"))
            } else if !m.is_operator() {
                None
            } else if !m.library_loaded() {
                Some(t!("transform.op_missing_lib", lib = m.label()))
            } else if !op_input {
                Some(op_input_hint())
            } else {
                None
            }
        };
        let details_hint = if !crate::imageproc::details_available() {
            t!("transform.op_missing_lib", lib = "Details")
        } else if contrast == ContrastMode::Raw {
            t!("transform.rc_raw")
        } else {
            op_input_hint()
        };

        // Overlay: the media available to tint over this pane — a boolean mask, a
        // grayscale image / sequence, or a colour (RGB) one — plus the current
        // selection/colour/alpha. Excludes the pane itself; not offered on a mask.
        // The flag marks a **colour** source: it carries its own colours, so the
        // tint picker is meaningless for it and the row hides it (§9).
        let sources: Vec<(u64, String, bool)> = self
            .panes
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx && self.overlay_source_size(*i).is_some())
            .map(|(i, p)| (p.id, self.pane_name(i), self.overlay_src_is_color(i)))
            .collect();
        let self_is_mask = self.panes[idx].media.is_mask();
        let (mut ov_src, mut ov_color, mut ov_alpha, mut ov_shown) = match self.visual(idx).overlay
        {
            Some(o) => (Some(o.src_id), o.color, o.opacity, o.shown),
            None => (None, Color32::from_rgb(240, 60, 60), 0.5, true),
        };

        // Histogram of this pane's current frame.
        self.ensure_pane_histogram(idx);
        // The Bits section's: how many bits the frame has and which it uses.
        let bits = self.pane_bits(idx);

        // Whether a group's Sync toggle was flipped this frame — if so, skip that
        // group's edit writeback so enabling sync makes the pane *adopt* the shared
        // set (via `set_sync_*`'s snapshot) rather than pushing its own values into
        // the shared set (the stale effective values read above).
        let mut vis_sync_changed = false;
        let mut geo_sync_changed = false;

        let mut dock = self.dock(ctx, PanelKind::Transform, t!("transform.title"));
        let shown = egui::Window::new(t!("transform.title"))
            .fade_in(false)
            .fade_out(false)
            .id(egui::Id::unique(TRANSFORM_WINDOW))
            // Centered on first appearance each run (position then sticks for the
            // session; not persisted across runs — see `persist_egui_memory`).
            .default_pos(window_pos(ctx, 290.0))
            // `scroll(false)` + `resizable([true, false])` lets the window **shrink**
            // its height to the content — so collapsing a group actually makes the
            // panel shorter (the default Window scroll area would hold it open).
            .scroll(false)
            .resizable([true, false])
            .default_width(290.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                // The current media's name, so it's clear which pane the panel
                // is acting on (it follows the selection).
                ui.label(
                    egui::RichText::new(format!("{}  {}", idx + 1, self.pane_name(idx))).weak(),
                );

                // ---- Bits (integer media only, collapsed by default) ----------
                if let Some((depth, used)) = bits {
                    egui::CollapsingHeader::new(egui::RichText::new(t!("transform.bits")).strong())
                        .id_salt("cim_transform_bits")
                        .default_open(false)
                        .show(ui, |ui| draw_bits(ui, depth, used, &mut tone.bits_off));
                }

                // ---- Visualization group (open by default) -------------------
                // A CollapsingState (not CollapsingHeader) so the group's **Sync**
                // toggle lives on the *right of the header row* — visible and usable
                // while the group is collapsed, without expanding it first.
                let vis_id = ui.make_persistent_id("cim_transform_visualization");
                let mut vis_title_clicked = false;
                let mut vis_header =
                    egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        vis_id,
                        true,
                    )
                    .show_header(ui, |ui| {
                        // Clicking the group *name* (not just the triangle) toggles it.
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(t!("transform.visualization")).strong(),
                                )
                                .selectable(false)
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            vis_title_clicked = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let mut sync = self.panes[idx].sync_tone;
                            if ui
                                .checkbox(&mut sync, t!("transform.sync"))
                                .on_hover_text(t!("transform.sync_visu_hover"))
                                .changed()
                            {
                                self.set_sync_tone(idx, sync);
                                vis_sync_changed = true;
                            }
                        });
                    });
                if vis_title_clicked {
                    vis_header.toggle();
                }
                vis_header.body(|ui| {
                    egui::Grid::new(("vis_grid", pane_id))
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(t!("transform.lut"));
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt(("opt_tone", pane_id))
                                    .selected_text(contrast.label())
                                    .width(130.0)
                                    .show_ui(ui, |ui| {
                                        for m in ContrastMode::ORDER {
                                            // An operator tone needs its library + a
                                            // 16-bit frame, Raw an 8-bit one; disable
                                            // it otherwise (unless
                                            // it's already the pane's mode, so it stays
                                            // visible / switchable away).
                                            match tone_blocked(m).filter(|_| contrast != m) {
                                                Some(why) => {
                                                    ui.add_enabled(
                                                        false,
                                                        egui::Button::selectable(false, m.label()),
                                                    )
                                                    .on_disabled_hover_text(why);
                                                }
                                                None => {
                                                    ui.selectable_value(
                                                        &mut contrast,
                                                        m,
                                                        m.label(),
                                                    );
                                                }
                                            }
                                        }
                                    });
                            });
                            ui.end_row();

                            // An operator tone's preset, right under it like
                            // Linear's clip, with the ⚙ for its parameters panel.
                            if let Some(op) = super::op_params_panel::tunable_op(contrast) {
                                self.draw_op_preset_row(ui, pane_id, op, &mut tone);
                            }
                            let integer = self.media_is_integer(idx);
                            draw_tone_options(ui, pane_id, contrast, &mut tone, integer);

                            // The operator's real name when `proprietary.yaml` gives
                            // it, else the toggle's short label.
                            let op = crate::imageproc::Op::Details;
                            if op.named() {
                                ui.label(op.name());
                            } else {
                                ui.label(t!("transform.rc"));
                            }
                            ui.add_enabled(details_ok, egui::Checkbox::without_text(&mut details))
                                .on_hover_text(t!("transform.rc_hover"))
                                .on_disabled_hover_text(details_hint.clone());
                            ui.end_row();
                            // Its preset, right under the toggle while it runs,
                            // like an operator tone's under LUT.
                            if details && details_ok {
                                self.draw_op_preset_row(ui, pane_id, op, &mut tone);
                            }
                            // Last of the tone: swaps black and white on what
                            // everything above produced.
                            ui.label(t!("transform.invert"));
                            ui.add(egui::Checkbox::without_text(&mut tone.invert))
                                .on_hover_text(t!("transform.invert_hover"));
                            ui.end_row();
                        });

                    // Overlay picker + colour/alpha. Shown for any non-mask pane
                    // (a mask can't itself take an overlay); when no single-channel
                    // media is available to tint, the row still shows with a hint so
                    // the control is discoverable.
                    if !self_is_mask {
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(t!("transform.overlay"));
                            if sources.is_empty() {
                                ui.label(
                                    egui::RichText::new(t!("transform.overlay_none_available"))
                                        .weak()
                                        .small(),
                                );
                            } else {
                                let sel = ov_src
                                    .and_then(|id| sources.iter().find(|(m, ..)| *m == id))
                                    .map(|(_, n, _)| n.clone())
                                    .unwrap_or_else(|| t!("transform.overlay_none").into_owned());
                                // The full name, never ellipsized: telling two
                                // similarly named sources apart beats fitting the
                                // panel, so a long one may run past its right edge.
                                egui::ComboBox::from_id_salt(("opt_overlay", pane_id))
                                    .selected_text(sel)
                                    .width(120.0)
                                    .wrap_mode(egui::TextWrapMode::Extend)
                                    .show_ui(ui, |ui| {
                                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                        ui.selectable_value(
                                            &mut ov_src,
                                            None,
                                            t!("transform.overlay_none"),
                                        );
                                        for (mid, mname, _) in &sources {
                                            ui.selectable_value(
                                                &mut ov_src,
                                                Some(*mid),
                                                mname.as_str(),
                                            );
                                        }
                                    });
                            }
                        });
                        if let Some(sid) = ov_src {
                            // A colour source supplies its own colours (black keyed
                            // out), so only the opacity applies to it.
                            let src_is_color =
                                sources.iter().any(|(m, _, color)| *m == sid && *color);
                            ui.horizontal(|ui| {
                                if !src_is_color {
                                    ui.color_edit_button_srgba(&mut ov_color);
                                }
                                // A slider to sweep it, the field to type it.
                                ui.add(
                                    egui::Slider::new(&mut ov_alpha, 0.0..=1.0).show_value(false),
                                );
                                ui.add(
                                    egui::DragValue::new(&mut ov_alpha)
                                        .speed(0.02)
                                        .range(0.0..=1.0)
                                        .fixed_decimals(2)
                                        .prefix("α "),
                                );
                                ui.checkbox(&mut ov_shown, t!("transform.overlay_shown"))
                                    .on_hover_text(self.hover_for(
                                        Action::ToggleOverlay,
                                        &t!("transform.overlay_shown_hover"),
                                    ));
                            });
                        }
                    }
                });

                // ---- Geometry group (open by default) ------------------------
                let geo_id = ui.make_persistent_id("cim_transform_geometry");
                let mut geo_title_clicked = false;
                let mut geo_header =
                    egui::collapsing_header::CollapsingState::load_with_default_open(
                        ui.ctx(),
                        geo_id,
                        true,
                    )
                    .show_header(ui, |ui| {
                        // Clicking the group *name* (not just the triangle) toggles it.
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(t!("transform.geometry")).strong(),
                                )
                                .selectable(false)
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            geo_title_clicked = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let mut gsync = self.panes[idx].sync_geometry;
                            if ui
                                .checkbox(&mut gsync, t!("transform.sync"))
                                .on_hover_text(t!("transform.sync_geom_hover"))
                                .changed()
                            {
                                self.set_sync_geometry(idx, gsync);
                                geo_sync_changed = true;
                            }
                        });
                    });
                if geo_title_clicked {
                    geo_header.toggle();
                }
                geo_header.body(|ui| {
                    // Display rotation (about the image centre). Also editable
                    // directly on the pane with Alt + drag.
                    ui.horizontal(|ui| {
                        ui.label(t!("transform.rotate"));
                        // Drag bar (its numeric readout is the text box).
                        ui.add(
                            egui::Slider::new(&mut rotation, -180.0..=180.0)
                                .step_by(1.0)
                                .show_value(false),
                        )
                        .on_hover_text(t!("transform.rotate_hover"));

                        // Manual angle entry: a click selects the whole value so
                        // it can be typed straight over; committed on Enter /
                        // focus loss. While the field is focused, keep the buffer
                        // as-typed; otherwise mirror the live angle.
                        if self.rotation_edit_pane != Some(pane_id) {
                            self.rotation_edit = fmt_angle(rotation);
                        }
                        let mut out = egui::TextEdit::singleline(&mut self.rotation_edit)
                            .id(Id::unique(("rot_edit", pane_id)))
                            // Wide enough for a signed three-digit angle ("-180.5").
                            .desired_width(44.0)
                            .show(ui);
                        if out.response.gained_focus() {
                            self.rotation_edit_pane = Some(pane_id);
                            let end = self.rotation_edit.chars().count();
                            out.state
                                .cursor
                                .set_char_range(Some(egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(end),
                                )));
                            out.state.store(ui.ctx(), out.response.id);
                        }
                        if out.response.lost_focus() {
                            if let Ok(v) = self
                                .rotation_edit
                                .trim()
                                .trim_end_matches('°')
                                .trim()
                                .parse::<f32>()
                            {
                                rotation = wrap180(v);
                            }
                            self.rotation_edit_pane = None;
                        }
                        ui.label("°");
                        if ui
                            .add(egui::Button::new(t!("transform.reset")))
                            .on_hover_text(t!("transform.rotate_reset_hover"))
                            .clicked()
                        {
                            rotation = 0.0;
                            self.rotation_edit_pane = None;
                        }
                    });
                    // The camera rotation recorded in the media's DAI, added to
                    // the angle above (which is then relative to it). Shown only
                    // when the DAI carries one — or has a column one may be read
                    // from, picked beside the toggle.
                    let columns = !self.panes[idx].media.is_computed()
                        && !self.dai_rotation_columns(idx).is_empty();
                    if self.has_dai_rotation(idx) || columns {
                        let mut on = self.panes[idx].dai_rotate;
                        let angle = {
                            let p = &self.panes[idx];
                            let f = p
                                .tex
                                .front
                                .as_ref()
                                .map_or_else(|| self.frame_disp(idx), |t| t.shown);
                            self.dai_rotation_at(idx, f)
                        };
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut on, t!("transform.with_dai"))
                                .on_hover_text(t!("transform.with_dai_hover"));
                            ui.weak(format!("({})", fmt_angle(angle)));
                            if columns {
                                self.draw_rotation_column_button(ui, idx);
                            }
                        });
                        self.panes[idx].dai_rotate = on;
                    }
                    // Display mirror, applied before the rotation. Toggles
                    // rather than one-shot buttons, so the state is visible.
                    ui.horizontal(|ui| {
                        ui.label(t!("transform.flip"));
                        let mut flip = self.flip_of(idx);
                        let mut changed = false;
                        for (axis, label, hover) in [
                            (0, t!("transform.flip_h"), t!("transform.flip_h_hover")),
                            (1, t!("transform.flip_v"), t!("transform.flip_v_hover")),
                        ] {
                            // A framed button (a bare toggle has no border
                            // until hovered), shown pressed while mirrored.
                            if ui
                                .add(egui::Button::new(label).selected(flip[axis]))
                                .on_hover_text(hover)
                                .clicked()
                            {
                                flip[axis] = !flip[axis];
                                changed = true;
                            }
                        }
                        if changed {
                            self.set_flip(idx, flip);
                        }
                    });
                });

                // ---- Histogram (always visible, at the bottom) ---------------
                ui.separator();
                self.draw_hist_section(ui, idx, contrast, &mut tone);
            });
        self.apply_dock(dock);
        self.show_transform = open;

        // Reconcile the Visualization edits (overlay + tone), unless the Sync
        // toggle was just flipped (then the pane adopts the shared set instead of
        // pushing its own stale effective values into it).
        if !vis_sync_changed {
            // Reconcile the overlay. It rides the Visualization sync: when synced, edit
            // the shared overlay and rebuild every synced pane's tinted texture;
            // otherwise just this pane's. A newly *selected* source must match this
            // pane's pixel size — reject a mismatch with an error popup (colour/alpha
            // edits on the same source skip the check).
            let synced = self.panes[idx].sync_tone;
            let cur = self.visual(idx).overlay;
            let new = ov_src.map(|src_id| OverlaySpec {
                src_id,
                color: ov_color,
                opacity: ov_alpha,
                shown: ov_shown,
            });
            if cur != new {
                let src_changed = new.map(|n| n.src_id) != cur.map(|c| c.src_id);
                let size_ok = match new.filter(|_| src_changed) {
                    Some(spec) => match self.panes.iter().position(|p| p.id == spec.src_id) {
                        Some(src) => {
                            let (base, ov) = (self.disp_size(idx), self.disp_size(src));
                            if base == ov {
                                true
                            } else {
                                let sname = self.pane_name(src);
                                self.error_popup = Some(
                                    t!(
                                        "error.overlay_size",
                                        bw = base[0],
                                        bh = base[1],
                                        name = sname,
                                        ow = ov[0],
                                        oh = ov[1]
                                    )
                                    .into_owned(),
                                );
                                false
                            }
                        }
                        None => false, // source vanished; leave the overlay unchanged
                    },
                    None => true, // clearing, or a colour/alpha edit on the same source
                };
                if size_ok {
                    self.visual_mut(idx).overlay = new;
                    if synced {
                        for p in &mut self.panes {
                            if p.sync_tone {
                                p.overlay_tex = None;
                            }
                        }
                    } else {
                        self.panes[idx].overlay_tex = None;
                    }
                }
            }

            let v = self.visual_mut(idx);
            v.contrast = contrast;
            v.tone = tone;
            v.details = details;
        } // !vis_sync_changed

        // Rotation is applied at draw time (no texture to invalidate); it rides
        // the Geometry sync, so a synced edit turns every synced pane. Skip when
        // the Geometry Sync toggle was just flipped (adopt the shared angle).
        if !geo_sync_changed {
            rotation = wrap180(rotation);
            if self.rotation_of(idx) != rotation {
                self.set_rotation(idx, rotation);
            }
        }

        // The operator-parameters panel docks beside this one — drawn after the
        // writeback above, so its own edits aren't overwritten by it. Not while
        // the panel is collapsed or closed.
        // The LUT editor docks beside both (to the right of the operator panel
        // when that one is open too).
        if self.show_transform {
            if let Some(r) = shown.filter(|r| r.inner.is_some()) {
                let mut anchor = r.response.rect;
                if let Some(op) = self.draw_op_params_window(ctx, anchor, idx) {
                    anchor = anchor.union(op);
                }
                if self.config.lut_editor {
                    self.draw_lut_editor_window(ctx, anchor, idx);
                }
            }
        }
    }
}

impl CimApp {
    /// The Bits section's facts about pane `idx`'s shown frame: its bit depth
    /// (8 or 16) and the bits any of its samples set, or `None` when it has no
    /// bits to show (a float frame, a mask, nothing resident). The scan is
    /// cached per frame (`Pane::bits_used`).
    fn pane_bits(&mut self, idx: usize) -> Option<(u32, u16)> {
        let frame = self.panes[idx].media.resident(self.frame_disp(idx))?;
        if frame.is_mask() {
            return None;
        }
        let depth = match frame.samples {
            media::Samples::U8(_) => 8,
            media::Samples::U16(_) => 16,
            media::Samples::F32(_) => return None,
        };
        let used = match self.panes[idx].bits_used {
            Some((uid, used)) if uid == frame.uid() => used,
            _ => {
                let used = crate::cpu::install(|| frame.bits_used());
                self.panes[idx].bits_used = Some((frame.uid(), used));
                used
            }
        };
        Some((depth, used?))
    }
}

/// The Bits section: one small toggle per bit of a `depth`-bit sample, from
/// the top one down to bit 0 — 16 to a row when they fit, else 8. A bit no
/// sample of the frame sets (`used`) shows off and can't be toggled: dropping
/// it would change nothing. Writes the bits turned off into `bits_off`.
fn draw_bits(ui: &mut egui::Ui, depth: u32, used: u16, bits_off: &mut u16) {
    let font = egui::FontId::proportional(11.0);
    // One width for every button — the widest label's — so `15` and `0` take
    // the same room and the rows line up column for column.
    let widest = ui.fonts_mut(|f| {
        f.layout_no_wrap((depth - 1).to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
    });
    let size = Vec2::new(
        (widest + 2.0 * ui.spacing().button_padding.x)
            .max(22.0)
            .ceil(),
        18.0,
    );
    let gap = ui.spacing().item_spacing.x;
    let per_row = if depth as f32 * (size.x + gap) <= ui.available_width() {
        depth
    } else {
        8
    };
    for row in 0..depth.div_ceil(per_row) {
        ui.horizontal(|ui| {
            for k in 0..per_row {
                let bit = depth - 1 - (row * per_row + k);
                let mask = 1u16 << bit;
                let in_use = used & mask != 0;
                let on = in_use && *bits_off & mask == 0;
                let text = egui::RichText::new(bit.to_string()).font(font.clone());
                let resp = ui
                    .add_enabled_ui(in_use, |ui| {
                        ui.add_sized(size, egui::Button::selectable(on, text))
                    })
                    .inner
                    .on_hover_text(t!("transform.bit_hover", bit = bit))
                    .on_disabled_hover_text(t!("transform.bit_unused", bit = bit));
                if resp.clicked() {
                    *bits_off ^= mask;
                }
            }
        });
    }
}

/// Why an operator is unavailable on an otherwise eligible pane: the frame isn't
/// one the operators take (`imageproc::accepts`), which with the force setting
/// on means it isn't single-channel, and off means it isn't `uint16` either.
fn op_input_hint() -> std::borrow::Cow<'static, str> {
    if crate::imageproc::force_non_u16() {
        t!("transform.op_needs_mono")
    } else {
        t!("transform.op_needs_u16")
    }
}

/// Render the tone options for `mode` as label/value rows inside a 2-column
/// `Grid` (each row ends with `end_row`). Extend by adding a `match` arm or a
/// row: each mode reads/writes its own sub-struct of `ToneOptions`, so options
/// never collide across modes.
///
/// `integer`: the media holds integer samples, whose clip still applies under
/// Global statistics (over every frame in memory together).
fn draw_tone_options(
    ui: &mut egui::Ui,
    _pane_id: u64,
    mode: ContrastMode,
    tone: &mut ToneOptions,
    integer: bool,
) {
    match mode {
        // Linear and Colormap share the same bounds controls (clip + share);
        // Colormap additionally picks a palette.
        ContrastMode::Linear => draw_clip_and_share(ui, tone, integer),
        ContrastMode::Colormap => {
            ui.label(t!("transform.palette"));
            egui::ComboBox::from_id_salt(("opt_palette", _pane_id))
                .selected_text(tone.palette.label())
                .width(130.0)
                .show_ui(ui, |ui| {
                    for p in crate::palette::Palette::ORDER {
                        ui.selectable_value(&mut tone.palette, p, p.label());
                    }
                });
            ui.end_row();
            draw_clip_and_share(ui, tone, integer);
        }
        // The operator tones' preset row (and the ⚙ to their parameters panel)
        // is drawn by the caller, which holds the app state it needs
        // (`draw_op_preset_row`). Add a knob here: one row + a field on
        // `ToneOptions`.
        ContrastMode::LutAlpha | ContrastMode::Boost => {}
        // Raw is the samples as they are: nothing to set.
        ContrastMode::Raw => {}
    }
}

/// The clip toggle/percentile, the "Global statistics" and "Share clip" rows,
/// shared by the Linear and Colormap tones (both stretch the native range the
/// same way before display).
fn draw_clip_and_share(ui: &mut egui::Ui, tone: &mut ToneOptions, integer: bool) {
    // Clip toggle + its per-tail percentile (percentile greyed only when the
    // toggle is off). On for >8-bit by default, off for 8-bit (set in add_pane).
    // These are NOT greyed out under "Share clip": since Share clip rides the
    // Transformations sync, the clip toggle/percentile edited on any synced pane
    // is the very statistic the Control media derives its shared [lo, hi] from.
    // Global statistics replace a float media's clip outright (its min/max), so
    // the row greys under them; an integer media's clip then applies to every
    // frame in memory together (`CimApp::global_bounds`).
    // A manual curve (edited on the histogram) replaces both: the row then says
    // so, and its Reset returns to the automatic curve.
    ui.label(t!("transform.clip"));
    if tone.curve.is_some() {
        ui.horizontal(|ui| draw_manual(ui, tone));
    } else {
        ui.add_enabled_ui(!tone.global || integer, |ui| {
            ui.horizontal(|ui| draw_clip(ui, tone));
        });
    }
    ui.end_row();

    // Global statistics: the min/max over every frame of the media in memory,
    // one fixed stretch for the whole sequence.
    ui.label(t!("transform.global_stats"));
    ui.add_enabled(
        tone.curve.is_none(),
        egui::Checkbox::without_text(&mut tone.global),
    )
    .on_hover_text(t!("transform.global_stats_hover"));
    ui.end_row();

    // Share clip: apply the Control media's exact [lo, hi] LUT to every pane, so
    // all panes share identical clamp/scaling (even if it over/under-saturates
    // some) rather than each auto-normalising. Rides the Transformations sync.
    ui.label(t!("transform.share_clip"));
    ui.add(egui::Checkbox::without_text(&mut tone.share_clip))
        .on_hover_text(t!("transform.share_clip_hover"));
    ui.end_row();
}

/// The clip row under a manual curve: "Manual" in place of the percentile, and
/// the reset button back to the automatic curve.
fn draw_manual(ui: &mut egui::Ui, tone: &mut ToneOptions) {
    ui.label(egui::RichText::new(t!("transform.manual")).italics())
        .on_hover_text(t!("transform.manual_hover"));
    if ui
        .button(t!("transform.reset"))
        .on_hover_text(t!("transform.manual_reset_hover"))
        .clicked()
    {
        tone.curve = None;
    }
}

/// The clip toggle, its percentile and the reset button.
fn draw_clip(ui: &mut egui::Ui, tone: &mut ToneOptions) {
    ui.add(egui::Checkbox::without_text(&mut tone.clip.enabled))
        .on_hover_text(t!("transform.clip_hover"));
    ui.add_enabled(
        tone.clip.enabled,
        egui::DragValue::new(&mut tone.clip.percent)
            .speed(0.01)
            .range(0.0..=49.0)
            .max_decimals(2)
            .suffix(" %"),
    )
    .on_hover_text(t!("transform.clip_percent_hover"));
    // Reset the percentile back to the default.
    let default_pct = crate::settings::ClipOptions::default().percent;
    if ui
        .add_enabled(
            tone.clip.enabled && tone.clip.percent != default_pct,
            egui::Button::new(t!("transform.reset")),
        )
        .on_hover_text(t!("transform.clip_reset_hover", pct = default_pct))
        .clicked()
    {
        tone.clip.percent = default_pct;
    }
}
