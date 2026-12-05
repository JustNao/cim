//! The in-pane Compute controls: the config form (mode + source pickers +
//! Compute, plus the Surface options for that mode) while unconfigured, then just the status line over the result (a
//! computed pane always refreshes itself when its inputs change, so there is
//! no toggle). The compute engine itself is in app (recompute_pane).

use crate::app::*;

impl CimApp {
    /// Overlay a Compute pane with a top-left foreground `Area`. Two states:
    /// **unconfigured** shows the config form (mode + source combos + a
    /// **Compute** button that runs it); once computed, the result image shows
    /// with only its status line (the refresh is automatic — see
    /// `refresh_auto_compute`). Edits are written back and a recompute is
    /// dispatched after.
    /// `header_bottom` is the header strip's bottom edge relative to the cell's
    /// top (its height *plus* any chrome inset above it), so the panel clears
    /// the header in the top row as well.
    pub(super) fn draw_compute_ui(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        img_area: Rect,
        header_bottom: f32,
    ) {
        let pane_id = self.panes[idx].id;
        let (mut kind, mut source_id, mut source_b, computed, status, mut sopts) = {
            let c = self.panes[idx].compute.as_ref().unwrap();
            (
                c.kind,
                c.source_id,
                c.source_b,
                c.computed,
                c.status.clone(),
                c.surface.opts,
            )
        };
        // The Surface grid hint needs the source's size (as of this frame).
        let src_size = source_id
            .and_then(|id| self.pane_idx(id))
            .map(|j| self.panes[j].media.size());
        // A computed pane shows only its status line; with nothing to say there
        // is no panel at all, so it doesn't sit over the result for nothing.
        if computed && status.is_empty() {
            return;
        }
        // The source list depends on the mode (the reductions only take real
        // stacks), so it is built *after* the mode row has had its say this
        // frame — a list filtered by the previous mode would briefly offer the
        // wrong panes.
        let sources = |kind: Reduce| self.compute_sources(idx, kind);
        let mut recompute = false;

        // The config form sits in the middle of the (still empty) pane; once
        // computed, the status line moves to the top-left of the cell, just under
        // the header strip, off the result. Constrained to the cell either way so
        // it can't spill into a neighbour.
        let area = egui::Area::new(Id::unique(("compute_ctrl", pane_id)))
            .fade_in(false)
            .order(egui::Order::Foreground)
            .movable(false)
            .constrain_to(img_area);
        let area = if computed {
            area.anchor(egui::Align2::LEFT_TOP, Vec2::new(6.0, header_bottom + 6.0))
        } else {
            area.pivot(egui::Align2::CENTER_CENTER)
                .fixed_pos(img_area.center())
        };
        area.show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                // Narrower in a small pane, so a long media name is elided by
                // the pickers instead of pushing the form past the cell.
                // (The Surface options' rows of choices need more room.)
                let max_w = if kind.is_surface() { 320.0 } else { 240f32 };
                ui.set_max_width(max_w.min(img_area.width() - 24.0).max(80.0));
                if !computed {
                    // Config form: pick the mode + source(s), then Compute.
                    ui.label(egui::RichText::new(t!("compute.new")).strong());
                    compute_config_rows(
                        ui,
                        pane_id,
                        sources,
                        &mut kind,
                        &mut source_id,
                        &mut source_b,
                    );
                    if kind.is_surface() {
                        surface_rows(ui, &mut sopts, src_size);
                    }
                    let ready = source_id.is_some() && (!kind.is_binary() || source_b.is_some());
                    if ui
                        .add_enabled(ready, egui::Button::new(t!("compute.compute")))
                        .clicked()
                    {
                        recompute = true;
                    }
                }
                if !status.is_empty() {
                    ui.label(egui::RichText::new(&status).weak().small());
                }
            });
        });

        // Write edits back, then dispatch heavier work outside the closures.
        {
            let c = self.panes[idx].compute.as_mut().unwrap();
            c.kind = kind;
            c.source_id = source_id;
            c.source_b = source_b;
            c.surface.opts = sopts;
            if recompute {
                // A surface not following playback holds the frame shown now.
                c.surface.pinned = None;
            }
            // Pressing Compute is what arms the pane's automatic refresh; from
            // here on it recomputes itself whenever its inputs change.
            c.armed |= recompute;
        }
        if recompute {
            // Defer to the top of the next update (before `refresh_textures`) so
            // the fresh result re-renders in the same lock-step commit as the
            // others (`recompute_pane` bumps `render_gen` and keeps the last
            // texture, so the pane never draws black).
            self.pending_recompute = Some(self.panes[idx].id);
        }
    }
}

/// The mode + source combo rows shared by the floating compute draft and a
/// realized Compute pane. `salt` disambiguates widget ids between the two.
/// `sources` builds the source list for a mode; it is called once the mode row
/// has been drawn, so the pickers always filter by the mode shown. Returns true if any
/// selection changed (so the caller can recompute). The binary ops show an A and
/// a B picker; the reductions show a single Source.
fn compute_config_rows(
    ui: &mut egui::Ui,
    salt: u64,
    sources: impl Fn(Reduce) -> Vec<(u64, String)>,
    kind: &mut Reduce,
    source_id: &mut Option<u64>,
    source_b: &mut Option<u64>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(t!("compute.mode"));
        egui::ComboBox::from_id_salt(("ckind", salt))
            .selected_text(kind.label())
            .show_ui(ui, |ui| {
                for k in Reduce::ALL {
                    if ui.selectable_value(kind, k, k.label()).clicked() {
                        changed = true;
                    }
                }
            });
    });
    let binary = kind.is_binary();
    let sources = sources(*kind);
    let mut pick = |ui: &mut egui::Ui, label: &str, id: &str, sel: &mut Option<u64>| {
        ui.horizontal(|ui| {
            ui.label(label);
            let cur = sel
                .and_then(|s| sources.iter().find(|(m, _)| *m == s))
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| "—".into());
            // Names are elided ("…") to the form's width, in the button and the
            // list alike; the full name is on hover.
            let max_w = ui.max_rect().width();
            egui::ComboBox::from_id_salt((id, salt))
                .selected_text(cur.clone())
                .truncate()
                .show_ui(ui, |ui| {
                    ui.set_max_width(max_w);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    for (mid, mname) in &sources {
                        let text = format!("{} {}", mid, mname);
                        if ui
                            .selectable_value(sel, Some(*mid), text.clone())
                            .on_hover_text(text)
                            .clicked()
                        {
                            changed = true;
                        }
                    }
                })
                .response
                .on_hover_text(cur);
        });
    };
    pick(
        ui,
        &if binary {
            "A ".to_owned()
        } else {
            format!("{} ", t!("compute.source"))
        },
        "csrc",
        source_id,
    );
    if binary {
        // The operator between the two pickers, centred across the panel, so
        // the form reads as the sum / difference it computes.
        let span = ui.min_rect().x_range();
        let font = egui::TextStyle::Heading.resolve(ui.style());
        let color = ui.visuals().strong_text_color();
        let galley = ui.painter().layout_no_wrap(kind.sign().into(), font, color);
        let (row, _) = ui.allocate_exact_size(
            Vec2::new(span.span(), galley.size().y),
            egui::Sense::hover(),
        );
        let pos = egui::pos2(span.center() - galley.size().x / 2.0, row.top());
        ui.painter().galley(pos, galley, color);
        pick(ui, "B ", "csrcb", source_b);
    }
    changed
}

/// The Surface options of the form (one row each): follow playback, height
/// source, grid (with what Auto resolves to for the chosen source), cell value
/// and region. Centring and the camera are the result's HUD's.
fn surface_rows(
    ui: &mut egui::Ui,
    opts: &mut crate::surface::SurfaceOpts,
    src_size: Option<[usize; 2]>,
) {
    use crate::surface::{grid_dims, CellValue, GridSel, HeightFrom, RegionSel, FACTORS};
    ui.horizontal(|ui| {
        ui.label(t!("surface.frame_row"));
        ui.checkbox(&mut opts.follow, t!("surface.follow"));
    });
    ui.horizontal(|ui| {
        ui.label(t!("surface.height"));
        ui.selectable_value(&mut opts.height, HeightFrom::Raw, t!("surface.raw"));
        ui.selectable_value(&mut opts.height, HeightFrom::Display, t!("surface.display"));
    });
    ui.horizontal(|ui| {
        ui.label(t!("surface.grid"));
        ui.selectable_value(&mut opts.grid, GridSel::Auto, t!("surface.auto"));
        for f in FACTORS {
            ui.selectable_value(&mut opts.grid, GridSel::Fixed(f), format!("1/{f}"));
        }
    });
    if let Some([w, h]) = src_size {
        let f = opts.grid.factor(w, h);
        let [gw, gh] = grid_dims(w, h, f);
        let hint = t!("surface.grid_hint", f = f, w = gw, h = gh);
        ui.label(egui::RichText::new(hint).monospace().weak().small());
    }
    ui.horizontal(|ui| {
        ui.label(t!("surface.cell"));
        for v in CellValue::ALL {
            ui.selectable_value(&mut opts.cell, v, t!(v.label_key()))
                .on_hover_text(t!("surface.cell_hover"));
        }
    });
    ui.horizontal(|ui| {
        ui.label(t!("surface.region"));
        ui.selectable_value(&mut opts.region, RegionSel::Whole, t!("surface.whole"));
        ui.selectable_value(&mut opts.region, RegionSel::Zone, t!("surface.zone"));
    });
}
