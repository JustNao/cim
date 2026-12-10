//! The right-drag statistics region ("zone"): selection input, the committed
//! outline (edited in place like the export crop — `region_edit.rs`: handles,
//! move, size box and the Global / Local LUT switch), each pane's `μ ± σ` chip
//! hanging under it, and the one **Zone statistics** window the chips open: the
//! media's zone histograms overlaid (`hist_lut::draw_zone_plot`) and a
//! μ / σ / Δμ / Δσ table against a reference media. The zone lives in image
//! space, so it and its stats replicate across every pane.

use super::hist_lut::{draw_zone_plot, lin_log, value_labels, MUTED, PANEL_PLOT_H};
use super::{
    media_table, media_table_height, media_table_hovered, EditTarget, MediaColumns, MediaRow,
};
use crate::app::*;
use crate::histo::{fmt_delta, fmt_value, ZoneAxis};

/// The Zone statistics window's first content width, the least it can be
/// narrowed to, and its first height without the table.
const ZONE_W: f32 = 344.0;
const ZONE_MIN_W: f32 = 300.0;
const ZONE_DEFAULT_H: f32 = 240.0;
/// The chip: `rgba(14,14,14,.82)`, its text.
const CHIP_FILL: Color32 = Color32::from_rgba_premultiplied(11, 11, 11, 209);
const CHIP_TEXT: Color32 = Color32::from_rgb(0xe6, 0xe6, 0xe6);
/// The chip's offset under the zone's bottom edge.
const CHIP_GAP: f32 = 3.0;

/// One media's row of the Zone statistics table.
struct ZoneRow {
    idx: usize,
    name: String,
    color: Color32,
    /// `None` while its frame isn't decoded yet (the row shows dashes).
    stats: Option<ZoneStats>,
}

impl CimApp {
    /// Process the right-drag selection for pane `idx` and draw its result: the
    /// live rubber band while dragging on this pane, otherwise the committed
    /// region outline plus the pane's stats chip. `coord_area` maps screen↔image (the
    /// pane's image area, or the shared A/B image rect); `clip_rect` bounds the
    /// visible side and where a drag may start.
    pub(super) fn region_overlay_for_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        coord_area: Rect,
        clip_rect: Rect,
        hovered: bool,
    ) {
        self.region_input(ctx, idx, coord_area, clip_rect, hovered);

        // While actively selecting on this pane, show only the rubber band.
        if self.region_sel.pane == Some(idx) {
            if let (Some(s), Some(n)) = (self.region_sel.start, self.region_sel.now) {
                let r = Rect::from_two_pos(s, n).intersect(clip_rect);
                ui.painter_at(clip_rect).rect_stroke(
                    r,
                    0.0,
                    Stroke::new(1.5_f32, REGION_COL),
                    egui::StrokeKind::Middle,
                );
            }
            return;
        }

        let Some(reg) = self.edit_shown(EditTarget::Stats) else {
            return;
        };

        // The region is stored in the pane's *unrotated* view frame (aligned to
        // the viewer, not the image — see `select_region_bounds`), so it maps
        // back with the plain view as an axis-aligned screen rect, matching the
        // rectangle the user dragged regardless of the pane's rotation.
        let v = self.view_ref(idx);
        let r = Rect::from_two_pos(
            v.img_to_screen(reg.min.to_vec2(), coord_area),
            v.img_to_screen(reg.max.to_vec2(), coord_area),
        )
        .intersect(clip_rect);
        if !r.is_positive() {
            return;
        }
        ui.painter_at(clip_rect).rect_stroke(
            r,
            0.0,
            Stroke::new(1.5_f32, REGION_COL),
            egui::StrokeKind::Middle,
        );

        // Resize / move handles, and the size box + Global / Local switch.
        let full = Rect::from_two_pos(
            v.img_to_screen(reg.min.to_vec2(), coord_area),
            v.img_to_screen(reg.max.to_vec2(), coord_area),
        );
        self.region_edit(ui, EditTarget::Stats, idx, coord_area, clip_rect, full);

        // The pane's `μ ± σ` chip under the zone (it opens the panel).
        self.ensure_region_stats(idx);
        self.draw_zone_chip(ui, idx, r, clip_rect);
    }

    /// Track the right-button drag (or the Zone tool's left one) with simple
    /// edge detection on the button: start on the pane under the cursor, follow while held, finalize
    /// on release. A near-zero drag clears the region instead.
    fn region_input(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        coord_area: Rect,
        hit_rect: Rect,
        hovered: bool,
    ) {
        if self.export.selecting {
            return; // the export-region drag owns the pointer
        }
        // Shift + right-drag is the intensity-profile line, not a stats region;
        // leave the pointer to `line_input` unless a stats drag is already going.
        // A profile drag in flight keeps the pointer even if shift is let go
        // mid-drag — otherwise releasing shift before the button would start a
        // region right on top of the line being drawn.
        if self.region_sel.pane.is_none()
            && ((ctx.input(|i| i.modifiers.shift) && self.tool_start.is_none())
                || self.line_sel.grab.is_some())
        {
            return;
        }
        let left = self.tool_start.filter(|_| self.tool == Tool::Zone);
        let (down, pos) = match (self.region_sel.pane, left) {
            // The Zone tool's left-drag, from where it was pressed.
            (None, Some(p)) => {
                self.region_sel.button = PointerButton::Primary;
                (true, Some(p))
            }
            (None, None) => {
                self.region_sel.button = PointerButton::Secondary;
                ctx.input(|i| (i.pointer.secondary_down(), i.pointer.interact_pos()))
            }
            (Some(_), _) => {
                let b = self.region_sel.button;
                ctx.input(|i| (i.pointer.button_down(b), i.pointer.interact_pos()))
            }
        };
        match self.region_sel.pane {
            None => {
                if down && hovered {
                    if let Some(p) = pos {
                        if hit_rect.contains(p) {
                            self.region_sel.pane = Some(idx);
                            self.region_sel.start = Some(p);
                            self.region_sel.now = Some(p);
                            self.region_sel.area = coord_area;
                        }
                    }
                }
            }
            Some(sel) if sel == idx => {
                if down {
                    if let Some(p) = pos {
                        self.region_sel.now = Some(p);
                    }
                } else {
                    self.finalize_region(idx);
                }
            }
            _ => {}
        }
    }

    /// Convert the finished right-drag into an image-space region (or clear it
    /// on a near-zero drag), using the pane's view and stored coordinate area.
    fn finalize_region(&mut self, idx: usize) {
        let start = self.region_sel.start.take();
        let now = self.region_sel.now.take();
        let area = self.region_sel.area;
        self.region_sel.pane = None;
        let (Some(s), Some(n)) = (start, now) else {
            return;
        };
        if (s - n).length() < MIN_DRAG_PX {
            self.set_stats_region(None); // treat a right-click as "clear"
            return;
        }
        self.zone_zoom = Default::default(); // another zone, other values
                                             // Same viewer-aligned release conversion as the export crop.
        self.set_stats_region(self.select_region_bounds(idx, Rect::from_two_pos(s, n), area));
    }

    /// Pane `idx` shows a mask (no statistics of its own: no chip, no row).
    fn zone_mask(&self, idx: usize) -> bool {
        let p = &self.panes[idx];
        p.media.is_mask()
            || p.media
                .resident(self.frame_disp(idx))
                .is_some_and(|f| f.is_mask())
    }

    /// Select media `idx` from the zone UI (its chip or its table row): it
    /// becomes `current`, and so the panel's reference.
    pub(in crate::app) fn pick_zone_media(&mut self, idx: usize) {
        self.focus_media(idx);
    }

    /// Pane `idx`'s chip, hanging under the zone's on-screen rect `r` from its
    /// bottom-left corner: the media's colour, then `μ mean ± std` from the
    /// cached zone statistics. A click opens the Zone statistics panel and
    /// selects the media. Left out on a mask pane, a pane the zone doesn't
    /// cover, and when the zone is too narrow (or too low in the pane) for it.
    fn draw_zone_chip(&mut self, ui: &mut egui::Ui, idx: usize, r: Rect, clip: Rect) {
        if self.zone_mask(idx) {
            return;
        }
        let Some(z) = self.panes[idx].stats.as_ref().and_then(|s| s.data) else {
            return;
        };
        let text = t!(
            "zone.chip",
            mean = fmt_value(z.mean as f32, z.integer),
            std = fmt_value(z.std as f32, z.integer),
        );
        let galley =
            ui.painter()
                .layout_no_wrap(text.into_owned(), FontId::monospace(11.0), CHIP_TEXT);
        let (bar, gap, pad) = (Vec2::new(8.0, 3.0), 6.0, Vec2::new(8.0, 2.0));
        let size = Vec2::new(bar.x + gap + galley.size().x, galley.size().y) + 2.0 * pad;
        // A few points below the zone, clear of its outline.
        let chip = Rect::from_min_size(r.left_bottom() + Vec2::new(0.0, CHIP_GAP), size);
        if chip.width() > r.width() || chip.bottom() > clip.bottom() {
            return;
        }
        let resp = ui
            .interact(
                chip,
                Id::unique(("zone_chip", self.panes[idx].id)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t!("zone.open_hover"));
        let painter = ui.painter_at(clip);
        let fill = if resp.hovered() {
            Color32::from_rgba_premultiplied(30, 30, 30, 224)
        } else {
            CHIP_FILL
        };
        painter.rect_filled(chip, 0.0, fill);
        // Bordered on three sides only: it reads as attached to the zone.
        let border = Stroke::new(1.0_f32, REGION_COL.gamma_multiply(0.45));
        let b = chip.shrink(0.5);
        painter.add(egui::Shape::line(
            vec![
                b.left_top(),
                b.left_bottom(),
                b.right_bottom(),
                b.right_top(),
            ],
            border,
        ));
        let inner = chip.shrink2(pad);
        painter.rect_filled(
            Rect::from_center_size(Pos2::new(inner.left() + bar.x / 2.0, inner.center().y), bar),
            0.0,
            media_color(idx),
        );
        painter.galley(
            Pos2::new(inner.left() + bar.x + gap, inner.top()),
            galley,
            CHIP_TEXT,
        );
        if resp.clicked() {
            self.zone_panel = true;
            self.pick_zone_media(idx);
        }
    }

    /// Pane `idx`'s zone levels binned on the panel's shared `axis`, cached
    /// on the pane per `(frame, pixels covered, axis)` — the zone as shown, so
    /// it follows a live move / resize. Only the open panel calls this, so a
    /// closed one costs nothing beyond the chips.
    fn ensure_zone_hist(&mut self, idx: usize, axis: &ZoneAxis) {
        let Some(reg) = self.edit_shown(EditTarget::Stats) else {
            return;
        };
        let f = self.frame_disp(idx);
        let Some(frame) = self.panes[idx].media.resident(f) else {
            return; // not decoded yet; keep the last one until it lands
        };
        let zone = self.zone_at(idx, reg, f);
        let pixels = zone.pixels_key(frame.size);
        let key = (f, pixels, axis.key());
        if self.panes[idx].zone_hist.as_ref().map(|h| h.key) == Some(key) {
            return;
        }
        self.panes[idx].zone_hist = pixels.0.map(|_| {
            let bins = crate::cpu::install(|| frame.zone_hist(&zone, axis));
            ZoneHistCache { key, bins }
        });
    }

    /// The table's rows: every shown, non-mask media whose frame the zone
    /// covers, in pane order.
    fn zone_rows(&mut self) -> Vec<ZoneRow> {
        let mut rows = Vec::new();
        for idx in self.visible_indices() {
            if self.zone_mask(idx) {
                continue;
            }
            self.ensure_region_stats(idx);
            let stats = match self.panes[idx].stats.as_ref() {
                Some(c) => match c.data {
                    Some(z) => Some(z),
                    None => continue, // covers no finite pixel
                },
                None => None,
            };
            rows.push(ZoneRow {
                idx,
                name: self.pane_name(idx),
                color: media_color(idx),
                stats,
            });
        }
        rows
    }

    /// The **Zone statistics** window: the zone's size and place, every media's
    /// zone histogram overlaid on one axis, and the μ / σ / Δμ / Δσ table.
    /// Clicking a row selects that media, which is the deltas' reference (the
    /// reference *is* the selection, so selecting a pane any other way moves
    /// it too; when the selection has no row, the first row stands in).
    pub(in crate::app) fn draw_zone_panel(&mut self, ctx: &egui::Context) {
        if self.stats_region.is_none() {
            self.zone_panel = false;
            return;
        }
        let Some(reg) = self.edit_shown(EditTarget::Stats) else {
            self.zone_panel = false;
            return;
        };
        let rows = self.zone_rows();
        let reference = rows
            .iter()
            .find(|r| r.idx == self.current)
            .or(rows.first())
            .map(|r| r.idx);
        let ref_stats = rows
            .iter()
            .find(|r| Some(r.idx) == reference)
            .and_then(|r| r.stats);
        let ready: Vec<(usize, ZoneStats)> = rows
            .iter()
            .filter_map(|r| r.stats.map(|z| (r.idx, z)))
            .collect();
        let integer = ready.iter().all(|(_, z)| z.integer);
        let axis = ZoneAxis::union(ready.iter().map(|(_, z)| (z.min, z.max)), integer);
        // Zoomed, the plot is cut from finer bins, counted once: zooming and
        // panning further scan nothing.
        let mut zoom = self.zone_zoom;
        let axis = axis.map(|a| if zoom.zoomed() { a.fine(integer) } else { a });
        let mut series: Vec<(usize, Vec<u64>)> = Vec::new();
        if let Some(axis) = &axis {
            for &(idx, _) in &ready {
                self.ensure_zone_hist(idx, axis);
                if let Some(h) = self.panes[idx]
                    .zone_hist
                    .as_ref()
                    .filter(|h| h.key.2 == axis.key())
                {
                    series.push((idx, h.bins.clone()));
                }
            }
        }
        let (x, y) = (reg.min.x.floor(), reg.min.y.floor());
        let (w, h) = (reg.max.x.ceil() - x, reg.max.y.ceil() - y);
        let extent = t!(
            "zone.extent",
            w = w as i64,
            h = h as i64,
            x = x as i64,
            y = y as i64,
            count = crate::histo::fmt_count((w.max(0.0) as u64) * (h.max(0.0) as u64)),
            frame = reference.map_or(self.shared_frame, |i| self.frame_disp(i)) + 1,
        );

        let table: Vec<MediaRow> = rows
            .iter()
            .map(|r| {
                let selected = Some(r.idx) == reference;
                MediaRow {
                    idx: r.idx,
                    name: r.name.clone(),
                    color: r.color,
                    cells: zone_cells(r.stats, selected, ref_stats),
                    selected,
                }
            })
            .collect();
        let cols = MediaColumns {
            heads: [
                t!("zone.mu").into_owned(),
                t!("zone.sigma").into_owned(),
                t!("zone.dmu").into_owned(),
                t!("zone.dsigma").into_owned(),
            ],
            widths: [46.0, 42.0, 42.0, 42.0],
            muted_from: 2,
        };
        let table_h = media_table_height(table.len());

        let mut open = true;
        let mut log = self.zone_log;
        let mut pick = None;
        // Resizable both ways: the width goes to the names (ellipsized to fit)
        // and the plot, extra height to the plot.
        let mut dock = self.dock(ctx, PanelKind::Zone, t!("zone.title"));
        egui::Window::new(t!("zone.title"))
            .fade_in(false)
            .fade_out(false)
            .id(Id::unique("zone_stats"))
            .default_pos(window_pos(ctx, ZONE_W))
            .scroll(false)
            .resizable(true)
            .default_width(ZONE_W)
            .default_height(ZONE_DEFAULT_H + table_h)
            .min_width(ZONE_MIN_W)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                let w = ui.available_width();
                // A hovered table row singles its media's line out.
                let hovered = media_table_hovered(ui);
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(
                    egui::RichText::new(extent)
                        .monospace()
                        .size(11.0)
                        .color(MUTED),
                );

                // ---- Histogram --------------------------------------------
                let id = ui.make_persistent_id("cim_zone_histogram");
                let mut title_clicked = false;
                let mut header = egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    id,
                    true,
                )
                .show_header(ui, |ui| {
                    if ui
                        .add(
                            egui::Label::new(t!("transform.histogram"))
                                .selectable(false)
                                .sense(Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        title_clicked = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.horizontal(|ui| lin_log(ui, &mut log));
                        zoom.whole_button(ui);
                    });
                });
                if title_clicked {
                    header.toggle();
                }
                header.body_unindented(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let refs: Vec<(Color32, &[u64])> = series
                        .iter()
                        .map(|(i, b)| (media_color(*i), b.as_slice()))
                        .collect();
                    // The reference (the selected media) draws over the rest.
                    let selected = series.iter().position(|(i, _)| Some(*i) == reference);
                    let focus = series.iter().position(|(i, _)| Some(*i) == hovered);
                    match &axis {
                        Some(axis) => {
                            // Labels (13 + 4), then 10 to the table.
                            let plot_h = (ui.available_height() - 27.0 - table_h).max(PANEL_PLOT_H);
                            let dax = draw_zone_plot(
                                ui,
                                Vec2::new(w, plot_h),
                                axis,
                                &refs,
                                selected,
                                focus,
                                log,
                                integer,
                                &mut zoom,
                            );
                            // Zoomed close, whole labels would repeat.
                            let whole = integer && (!zoom.zoomed() || dax.max - dax.min >= 16.0);
                            value_labels(ui, w, dax, 5, |v| fmt_value(v, whole));
                        }
                        None => {
                            ui.label(egui::RichText::new(t!("lut.no_data")).color(MUTED));
                        }
                    }
                });

                // ---- Table ------------------------------------------------
                pick = media_table(ui, w, &cols, &table);
            });
        self.zone_log = log;
        self.zone_zoom = zoom;
        self.apply_dock(dock);
        if !open {
            self.zone_panel = false;
        }
        if let Some(i) = pick {
            self.pick_zone_media(i);
        }
    }
}

/// A row's four numbers: μ, σ, then Δμ, Δσ against the reference (dashes on
/// the reference itself, and wherever a side has no statistics yet).
fn zone_cells(z: Option<ZoneStats>, is_ref: bool, r: Option<ZoneStats>) -> [String; 4] {
    let dash = || "—".to_owned();
    let Some(z) = z else {
        return [dash(), dash(), dash(), dash()];
    };
    let (dm, ds) = match r.filter(|_| !is_ref) {
        Some(r) => (
            fmt_delta(z.mean - r.mean, z.integer),
            fmt_delta(z.std - r.std, z.integer),
        ),
        None => (dash(), dash()),
    };
    [
        fmt_value(z.mean as f32, z.integer),
        fmt_value(z.std as f32, z.integer),
        dm,
        ds,
    ]
}
