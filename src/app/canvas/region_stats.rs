//! The right-drag statistics region ("zone"): selection input, the committed
//! outline (edited in place like the export crop — `region_edit.rs`: handles,
//! move, size box and the Global / Local LUT switch), each pane's `μ ± σ` chip
//! hanging under it, and the one **Zone statistics** window the chips open: the
//! media's zone histograms overlaid (`hist_lut::draw_zone_plot`) and a
//! μ / σ / Δμ / Δσ table against a reference media. The zone lives in image
//! space, so it and its stats replicate across every pane.

use super::hist_lut::{caption, draw_zone_plot, lin_log, value_labels, MUTED, PRESSED_FILL};
use super::EditTarget;
use crate::app::*;
use crate::histo::{fmt_delta, fmt_value, Axis, ZoneAxis};

/// The Zone statistics window's content width.
const ZONE_W: f32 = 344.0;
/// Its table: the swatch and the four number columns (the name takes the
/// rest), the gap between columns and the row's side padding.
const COL_SWATCH: f32 = 12.0;
const COL_NUM: [f32; 4] = [46.0, 42.0, 42.0, 42.0];
const COL_GAP: f32 = 6.0;
const ROW_PAD: f32 = 6.0;
const ROW_H: f32 = 22.0;
const ROW_HOVER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x2e);
const TABLE_TEXT: Color32 = Color32::from_rgb(0xe2, 0xe2, 0xe2);
/// The chip: `rgba(14,14,14,.82)`, its text.
const CHIP_FILL: Color32 = Color32::from_rgba_premultiplied(11, 11, 11, 209);
const CHIP_TEXT: Color32 = Color32::from_rgb(0xe6, 0xe6, 0xe6);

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
                ui.painter_at(clip_rect)
                    .rect_stroke(r, 0.0, Stroke::new(1.5_f32, REGION_COL));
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
        ui.painter_at(clip_rect)
            .rect_stroke(r, 0.0, Stroke::new(1.5_f32, REGION_COL));

        // Resize / move handles, and the size box + Global / Local switch.
        let full = Rect::from_two_pos(
            v.img_to_screen(reg.min.to_vec2(), coord_area),
            v.img_to_screen(reg.max.to_vec2(), coord_area),
        );
        self.region_edit(ui, ctx, EditTarget::Stats, idx, coord_area, clip_rect, full);

        // The pane's `μ ± σ` chip under the zone (it opens the panel).
        self.ensure_region_stats(idx);
        self.draw_zone_chip(ui, idx, r, clip_rect);
    }

    /// Track the right-button drag with simple edge detection on the secondary
    /// button: start on the pane under the cursor, follow while held, finalize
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
            && (ctx.input(|i| i.modifiers.shift) || self.line_sel.grab.is_some())
        {
            return;
        }
        let down = ctx.input(|i| i.pointer.secondary_down());
        let pos = ctx.input(|i| i.pointer.interact_pos());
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
        let chip = Rect::from_min_size(r.left_bottom(), size);
        if chip.width() > r.width() || chip.bottom() > clip.bottom() {
            return;
        }
        let resp = ui
            .interact(
                chip,
                Id::new(("zone_chip", self.panes[idx].id)),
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
    /// on the pane per `(frame, stats_gen, axis)`. Only the open panel calls
    /// this, so a closed one costs nothing beyond the chips.
    fn ensure_zone_hist(&mut self, idx: usize, axis: &ZoneAxis) {
        let Some(reg) = self.stats_region else {
            return;
        };
        let f = self.frame_disp(idx);
        let key = (f, self.stats_gen, axis.key());
        if self.panes[idx].zone_hist.as_ref().map(|h| h.key) == Some(key) {
            return;
        }
        let Some(frame) = self.panes[idx].media.resident(f) else {
            return; // not decoded yet; keep the last one until it lands
        };
        self.panes[idx].zone_hist = pixel_bounds(reg, frame.size).map(|(x0, y0, x1, y1)| {
            let bins = crate::cpu::install(|| frame.zone_hist(x0, y0, x1, y1, axis));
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
        let Some(reg) = self.stats_region else {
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
        let mut series: Vec<(Color32, Vec<u64>)> = Vec::new();
        if let Some(axis) = &axis {
            for &(idx, _) in &ready {
                self.ensure_zone_hist(idx, axis);
                if let Some(h) = self.panes[idx]
                    .zone_hist
                    .as_ref()
                    .filter(|h| h.key.2 == axis.key())
                {
                    series.push((media_color(idx), h.bins.clone()));
                }
            }
        }
        let (x, y) = (reg.min.x.floor(), reg.min.y.floor());
        let extent = t!(
            "zone.extent",
            w = (reg.max.x.ceil() - x) as i64,
            h = (reg.max.y.ceil() - y) as i64,
            x = x as i64,
            y = y as i64,
            frame = reference.map_or(self.shared_frame, |i| self.frame_disp(i)) + 1,
        );

        let mut open = true;
        let mut log = self.zone_log;
        let mut pick = None;
        egui::Window::new(t!("zone.title"))
            .id(Id::new("zone_stats"))
            .default_pos(window_pos(ctx, ZONE_W))
            .scroll(false)
            .resizable(false)
            .default_width(ZONE_W)
            .show_closable(ctx, &mut open, |ui| {
                ui.set_width(ZONE_W);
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
                    });
                });
                if title_clicked {
                    header.toggle();
                }
                header.body_unindented(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let refs: Vec<(Color32, &[u64])> =
                        series.iter().map(|(c, b)| (*c, b.as_slice())).collect();
                    match &axis {
                        Some(axis) => {
                            draw_zone_plot(ui, ZONE_W, axis, &refs, log, integer);
                            let dax = Axis::new(axis.min, axis.max).drawable();
                            value_labels(ui, ZONE_W, dax, 5, |v| fmt_value(v, integer));
                        }
                        None => {
                            ui.label(egui::RichText::new(t!("lut.no_data")).color(MUTED));
                        }
                    }
                });

                // ---- Table ------------------------------------------------
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    zone_table_header(ui);
                    for row in &rows {
                        let is_ref = Some(row.idx) == reference;
                        let cells = zone_cells(row.stats, is_ref, ref_stats);
                        if zone_table_row(ui, row, is_ref, &cells).clicked() {
                            pick = Some(row.idx);
                        }
                    }
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(t!("zone.hint")).size(11.0).color(MUTED));
                });
            });
        self.zone_log = log;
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

/// The table's column x ranges inside a row `rect`: swatch, name, then the
/// four numbers.
fn zone_columns(rect: Rect) -> (Rect, Rect, [Rect; 4]) {
    let inner = rect.shrink2(Vec2::new(ROW_PAD, 0.0));
    let mut right = inner.right();
    let mut nums = [Rect::NOTHING; 4];
    for k in (0..4).rev() {
        let left = right - COL_NUM[k];
        nums[k] = Rect::from_x_y_ranges(left..=right, inner.y_range());
        right = left - COL_GAP;
    }
    let swatch = Rect::from_x_y_ranges(inner.left()..=inner.left() + COL_SWATCH, inner.y_range());
    let name = Rect::from_x_y_ranges(swatch.right() + COL_GAP..=right, inner.y_range());
    (swatch, name, nums)
}

/// The table's header row: `MEDIA` as a caption, the Greek letters as they
/// are (an uppercase style would turn μ / σ into Μ / Σ).
fn zone_table_header(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ZONE_W, 16.0), Sense::hover());
    let (_, name, nums) = zone_columns(rect);
    let p = ui.painter();
    let media = caption(t!("zone.media")).text().to_owned();
    p.text(
        Pos2::new(name.left(), rect.bottom()),
        Align2::LEFT_BOTTOM,
        media,
        FontId::proportional(10.0),
        MUTED,
    );
    let heads = [
        t!("zone.mu"),
        t!("zone.sigma"),
        t!("zone.dmu"),
        t!("zone.dsigma"),
    ];
    for (r, h) in nums.iter().zip(heads) {
        p.text(
            Pos2::new(r.right(), rect.bottom()),
            Align2::RIGHT_BOTTOM,
            h,
            FontId::proportional(12.0),
            MUTED,
        );
    }
}

/// One media's row: its colour, its name (ellipsized, `ref` after the
/// reference's) and `cells`. Clickable; the reference row is highlighted.
fn zone_table_row(
    ui: &mut egui::Ui,
    row: &ZoneRow,
    is_ref: bool,
    cells: &[String; 4],
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ZONE_W, ROW_H), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if is_ref {
        p.rect_filled(rect, 0.0, PRESSED_FILL);
    } else if resp.hovered() {
        p.rect_filled(rect, 0.0, ROW_HOVER);
    }
    let (swatch, name, nums) = zone_columns(rect);
    p.rect_filled(
        Rect::from_center_size(
            Pos2::new(swatch.left() + 5.0, swatch.center().y),
            Vec2::new(10.0, 3.0),
        ),
        0.0,
        row.color,
    );
    let tag = is_ref.then(|| {
        p.layout_no_wrap(
            t!("zone.ref").into_owned(),
            FontId::proportional(10.0),
            MUTED,
        )
    });
    let tag_w = tag.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let mut job = egui::text::LayoutJob::single_section(
        row.name.clone(),
        egui::TextFormat::simple(FontId::proportional(12.0), TABLE_TEXT),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((name.width() - tag_w).max(8.0));
    let galley = ui.fonts(|f| f.layout_job(job));
    let name_w = galley.size().x;
    p.galley(
        Pos2::new(name.left(), name.center().y - galley.size().y / 2.0),
        galley,
        TABLE_TEXT,
    );
    if let Some(tag) = tag {
        let pos = Pos2::new(
            name.left() + name_w + 6.0,
            name.center().y - tag.size().y / 2.0 + 1.0,
        );
        p.galley(pos, tag, MUTED);
    }
    for (k, (r, text)) in nums.iter().zip(cells).enumerate() {
        p.text(
            Pos2::new(r.right(), r.center().y),
            Align2::RIGHT_CENTER,
            text,
            FontId::monospace(12.0),
            if k < 2 { TABLE_TEXT } else { MUTED },
        );
    }
    resp
}
