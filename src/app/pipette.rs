//! The **Pipette**: the rail's tool for pinning a pixel, or a small square
//! of them, read across every media in the Probe panel.
//!
//! It adds no statistic of its own: a click (or the Pin pixel shortcut, with
//! any tool) makes the probe the **stats zone** itself — a new pixel probe —
//! so the Probe panel's Frame and Over time tabs read it; a pixel's profile
//! over time is Over time on a 1 × 1 zone. Under the pointer, a square shows
//! what a click would pin.
//!
//! A pin is an *image* pixel ([`Pipette::pin`]): its zone holds the pixels
//! round it (`media::Zone::block`) whatever angle a frame is shown at, so it
//! stays on its pixel while a sequence's DAI rotation varies.
//!
//! The panel shows the centre (typed values move the pin), the size (a slider
//! to [`SLIDER_MAX`], a field past it; Alt + wheel over an image steps it) and
//! a table of each media's value; Ctrl+C copies that table as tab-separated
//! rows.

use super::canvas::{media_table, media_table_hovered, MediaColumns, MediaRow};
use super::*;
use crate::histo::fmt_value;

/// One media's statistics of the probe: its pane and, once landed and
/// unless the probe is off its frame, the values.
type Reading = (usize, Option<ZoneStats>);

/// The size slider's end; the field next to it takes any size.
pub(super) const SLIDER_MAX: u32 = 64;
/// Wheel travel, in points, per size step (egui's line: one wheel notch).
const WHEEL_STEP: f32 = 40.0;

/// The Pipette's state (`CimApp::pipette`).
pub(super) struct Pipette {
    /// The probe's side, in image pixels.
    pub size: u32,
    /// The pin: the stats zone it was set as, and its image pixel.
    pub pin: Option<(Rect, [i64; 2])>,
    /// Wheel travel not yet turned into a size step.
    wheel: f32,
}

impl Default for Pipette {
    fn default() -> Self {
        Self {
            size: 1,
            pin: None,
            wheel: 0.0,
        }
    }
}

/// How many pixels of an `n`-pixel side come before its centre pixel: an even
/// side has no middle one, so its extra pixel goes after (right, below).
fn before(n: u32) -> u32 {
    (n.max(1) - 1) / 2
}

/// A whole size as the panel's widgets edit it.
fn clamp_size(n: i64) -> u32 {
    n.clamp(1, u32::MAX as i64) as u32
}

impl CimApp {
    /// The stats-zone rectangle — in pane `idx`'s *unrotated view frame*, like
    /// every zone — of the `n` × `n` probe round image pixel `px`: centred on
    /// where the pane shows that pixel's centre.
    pub(super) fn probe_rect(&self, idx: usize, px: [i64; 2], n: u32) -> Rect {
        let [w, h] = self.disp_size(idx);
        let pivot = Pos2::new(w as f32 / 2.0, h as f32 / 2.0);
        let o = self.pane_orient(idx);
        let c = Pos2::new(px[0] as f32 + 0.5, px[1] as f32 + 0.5);
        let mut min = o.apply(c, pivot) - Vec2::splat(before(n) as f32 + 0.5);
        if o.theta == 0.0 {
            // Unturned, the corners are whole pixels: rounding off the float
            // error keeps a plain zone from touching its neighbours.
            min = min.round();
        }
        Rect::from_min_size(min, Vec2::splat(n.max(1) as f32))
    }

    /// The image pixel at the centre of zone `rect` as pane `idx` shows it —
    /// the inverse of [`probe_rect`](Self::probe_rect) for a probe's zone, the
    /// pixel nearest the middle for any other.
    #[cfg(test)]
    pub(super) fn probe_centre(&self, idx: usize, rect: Rect) -> [i64; 2] {
        let [w, h] = self.disp_size(idx);
        let pivot = Pos2::new(w as f32 / 2.0, h as f32 / 2.0);
        let side = |len: f32| before(len.round().max(1.0) as u32) as f32 + 0.5;
        let c = rect.min + Vec2::new(side(rect.width()), side(rect.height()));
        let p = self.pane_orient(idx).invert(c, pivot);
        [p.x.floor() as i64, p.y.floor() as i64]
    }

    /// The pane the window's centre and size refer to: the selected one.
    pub(super) fn probe_pane(&self) -> Option<usize> {
        (!self.panes.is_empty()).then(|| self.current.min(self.panes.len() - 1))
    }

    /// The image pixel pinned as zone `rect`: the pin's, or a kept pixel
    /// probe's. `None` for a zone drawn by hand (or one reshaped since).
    pub(in crate::app) fn pin_of(&self, rect: Rect) -> Option<[i64; 2]> {
        if let Some((r, px)) = self.pipette.pin {
            if r == rect {
                return Some(px);
            }
        }
        self.probes.items.iter().find_map(|k| match k.shape {
            probes::Shape::Pixel(r, px) if r == rect => Some(px),
            _ => None,
        })
    }

    /// The pinned probe: the stats zone's pixel and size, when the zone is a
    /// pin.
    pub(super) fn pinned(&self) -> Option<([i64; 2], u32)> {
        let reg = self.edit_shown(canvas::EditTarget::Stats)?;
        let px = self.pin_of(reg)?;
        Some((px, reg.width().round().max(1.0) as u32))
    }

    /// Pin the probe round image pixel `px` of pane `idx`: it becomes the
    /// stats zone — a new probe when `new` (a click, the Pin key), else the
    /// pinned one moved (a typed centre). Moving a pin keeps the zone's
    /// statistics up until the new ones land, as a zone drag does.
    pub(super) fn pin_pixel(&mut self, idx: usize, px: [i64; 2], new: bool) {
        let rect = self.probe_rect(idx, px, self.pipette.size);
        self.pipette.pin = Some((rect, px));
        if new {
            self.probes.expect_zone(true);
            self.zone_zoom = Default::default();
            self.set_stats_region(Some(rect));
            return;
        }
        if self.stats_region == Some(rect) {
            return;
        }
        if self.stats_region.is_some() {
            self.move_stats_region(rect);
        } else {
            self.zone_zoom = Default::default(); // a new zone, other values
            self.probes.expect_zone(true);
            self.set_stats_region(Some(rect));
        }
    }

    /// Pin the pixel under screen point `pos` of pane `idx` (`coord_area`
    /// mapping it), when there is one.
    pub(super) fn pin_at_screen(&mut self, idx: usize, coord_area: Rect, pos: Pos2) {
        if self.is_surface(idx) {
            return;
        }
        let p = self.rot_screen_to_img(idx, pos, coord_area);
        let [w, h] = self.disp_size(idx);
        if p.x >= 0.0 && p.y >= 0.0 && (p.x as usize) < w && (p.y as usize) < h {
            self.pin_pixel(idx, [p.x.floor() as i64, p.y.floor() as i64], true);
        }
    }

    /// The Pin pixel shortcut: pin the pixel under the cursor, whatever the
    /// tool.
    pub(super) fn pin_under_cursor(&mut self) {
        let (Some(idx), Some(c)) = (self.cursor_pane, self.cursor_img) else {
            return;
        };
        if idx < self.panes.len() && !self.is_surface(idx) {
            self.pin_pixel(idx, [c.x.floor() as i64, c.y.floor() as i64], true);
            // The panel, if up, shows the pin.
            self.probe.kind = super::probe::ProbeKind::Pixel;
        }
    }

    /// Set the probe's size; a pin keeps its pixel.
    pub(super) fn resize_probe(&mut self, n: u32) {
        let n = n.max(1);
        if n == self.pipette.size {
            return;
        }
        self.pipette.size = n;
        if let (Some((px, _)), Some(idx)) = (self.pinned(), self.probe_pane()) {
            let rect = self.probe_rect(idx, px, n);
            self.pipette.pin = Some((rect, px));
            self.move_stats_region(rect);
        }
    }

    /// Alt + wheel over an image with the Pipette: one size step a notch.
    pub(super) fn probe_wheel(&mut self, scroll: f32) {
        // A wheel turned the other way starts afresh.
        if scroll.signum() != self.pipette.wheel.signum() {
            self.pipette.wheel = 0.0;
        }
        self.pipette.wheel += scroll;
        let steps = (self.pipette.wheel / WHEEL_STEP).trunc();
        if steps == 0.0 {
            // A notch smaller than egui's line (a fine wheel, a touchpad)
            // still counts once it has gone a line.
            return;
        }
        self.pipette.wheel -= steps * WHEEL_STEP;
        let n = self.pipette.size as i64 + steps as i64;
        self.resize_probe(clamp_size(n));
    }

    /// Under the pointer with the Pipette, on pane `idx`: the square a click
    /// would pin, in the probes' orange. Not on another pane for a 1-pixel
    /// probe, whose cursor square already marks it.
    pub(super) fn draw_probe(
        &self,
        painter: &egui::Painter,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
    ) {
        if self.tool != Tool::Pipette
            || self.is_surface(idx)
            || (self.pipette.size == 1 && self.cursor_pane != Some(idx))
        {
            return;
        }
        let Some(c) = self.cursor_img else { return };
        let px = [c.x.floor() as i64, c.y.floor() as i64];
        let rect = self.probe_rect(idx, px, self.pipette.size);
        let v = self.view_ref(idx);
        let r = Rect::from_two_pos(
            v.img_to_screen(rect.min.to_vec2(), coord_area),
            v.img_to_screen(rect.max.to_vec2(), coord_area),
        );
        if !r.intersects(clip) {
            return;
        }
        let painter = painter.with_clip_rect(clip);
        let dark = Color32::from_black_alpha(160);
        painter.rect_stroke(r, 0.0, Stroke::new(3.0_f32, dark), egui::StrokeKind::Middle);
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.5_f32, PROBE_COL),
            egui::StrokeKind::Middle,
        );
    }

    /// The media the window reads: the shown ones with values (no mask, no
    /// Surface).
    fn probed_panes(&self) -> Vec<usize> {
        self.visible_indices()
            .into_iter()
            .filter(|&i| {
                let p = &self.panes[i];
                !self.is_surface(i)
                    && !p.media.is_mask()
                    && !p
                        .media
                        .resident(self.frame_disp(i))
                        .is_some_and(|f| f.is_mask())
            })
            .collect()
    }

    /// Each read media's statistics of the pin on its shown frame (`None`
    /// while not landed, or off its frame), and the pin's pixel.
    fn probe_values(&mut self) -> (Option<[i64; 2]>, Vec<Reading>) {
        let Some((centre, _)) = self.pinned() else {
            return (None, Vec::new());
        };
        let rows = self
            .probed_panes()
            .into_iter()
            .map(|i| {
                self.ensure_region_stats(i);
                (i, self.panes[i].stats.as_ref().and_then(|s| s.data))
            })
            .collect();
        (Some(centre), rows)
    }

    /// Ctrl+C with the Pipette: the probe's values as tab-separated rows, a
    /// header first, ready to paste into a spreadsheet.
    pub(super) fn copy_probe(&mut self, ctx: &egui::Context) {
        let (Some([x, y]), rows) = self.probe_values() else {
            return;
        };
        let single = self.probe_is_single();
        let mut out = if single {
            String::from("media\tx\ty\tvalue\n")
        } else {
            String::from("media\tx\ty\tsize\tmean\tstd\tmin\tmax\n")
        };
        let size = self.probe_size_label();
        for (i, z) in rows {
            let name = self.pane_name(i);
            let cells = match z {
                Some(z) if single => raw(z.mean, z.integer),
                Some(z) => format!(
                    "{size}\t{}\t{}\t{}\t{}",
                    raw(z.mean, false),
                    raw(z.std, false),
                    raw(z.min as f64, z.integer),
                    raw(z.max as f64, z.integer)
                ),
                None if single => String::new(),
                None => format!("{size}\t\t\t\t"),
            };
            out.push_str(&format!("{name}\t{x}\t{y}\t{cells}\n"));
        }
        ctx.copy_text(out);
    }

    /// The pin reads one pixel.
    pub(super) fn probe_is_single(&self) -> bool {
        self.pinned().is_some_and(|(_, n)| n == 1)
    }

    /// The pin's extent as `W×H`.
    fn probe_size_label(&self) -> String {
        let n = self.pinned().map_or(self.pipette.size, |(_, n)| n);
        format!("{n}x{n}")
    }

    /// The Probe panel's rows for a pixel: the centre (typed values move the
    /// pin) and the size.
    pub(super) fn pipette_controls(&mut self, ui: &mut egui::Ui) {
        let centre = self.pinned().map(|(c, _)| c);
        let max_side = self
            .probe_pane()
            .map(|i| {
                let [w, h] = self.disp_size(i);
                w.max(h).max(1) as i64
            })
            .unwrap_or(SLIDER_MAX as i64);
        let mut size = self.pipette.size as i64;
        let mut typed: Option<[i64; 2]> = None;
        egui::Grid::new("pipette_grid")
            .num_columns(2)
            .spacing(Vec2::new(10.0, 6.0))
            .show(ui, |ui| {
                ui.label(egui::RichText::new(t!("pipette.centre")).color(MUTED));
                ui.horizontal(|ui| {
                    let [mut x, mut y] = centre.unwrap_or([0, 0]);
                    ui.add_enabled_ui(centre.is_some(), |ui| {
                        ui.label("x");
                        let rx = ui.add(egui::DragValue::new(&mut x).speed(0.25));
                        ui.label("y");
                        let ry = ui.add(egui::DragValue::new(&mut y).speed(0.25));
                        if rx.changed() || ry.changed() {
                            typed = Some([x, y]);
                        }
                    });
                });
                ui.end_row();

                ui.label(egui::RichText::new(t!("pipette.size")).color(MUTED));
                ui.horizontal(|ui| {
                    let mut slide = size.min(SLIDER_MAX as i64);
                    let r = ui.add(
                        egui::Slider::new(&mut slide, 1..=SLIDER_MAX as i64).show_value(false),
                    );
                    if r.changed() {
                        size = slide;
                    }
                    ui.add(
                        egui::DragValue::new(&mut size)
                            .range(1..=max_side)
                            .speed(0.2)
                            .suffix(" px"),
                    )
                    .on_hover_text(t!("pipette.size_hover"));
                });
                ui.end_row();
            });
        self.resize_probe(clamp_size(size));
        if let (Some(px), Some(idx)) = (typed, self.probe_pane()) {
            self.pin_pixel(idx, px, false);
        }
    }

    /// The Probe panel's **Frame** tab on a pin of one pixel: each media's
    /// value on one value axis, and the table of values, Δ to the selected
    /// media.
    pub(super) fn pixel_frame_body(&mut self, ui: &mut egui::Ui) {
        let (centre, values) = self.probe_values();
        if centre.is_none() {
            ui.label(egui::RichText::new(t!("pipette.empty_pinned")).color(MUTED));
            return;
        }
        let single = self.probe_is_single();
        let integer = values.iter().filter_map(|(_, z)| *z).all(|z| z.integer);
        let dash = || "—".to_string();
        let reference = values
            .iter()
            .find(|(i, _)| *i == self.current)
            .or(values.first())
            .and_then(|(i, z)| z.map(|z| (*i, z.mean)));
        let w = ui.available_width();
        ui.spacing_mut().item_spacing.y = 10.0;
        let hovered = media_table_hovered(ui);
        let dots: Vec<(usize, f32)> = values
            .iter()
            .filter_map(|&(i, z)| z.map(|z| (i, z.mean as f32)))
            .collect();
        draw_value_axis(ui, w, &dots, hovered, integer && single);
        let pick = if single {
            let rows: Vec<MediaRow<2>> = values
                .iter()
                .map(|&(i, z)| MediaRow {
                    idx: i,
                    name: self.pane_name(i),
                    color: media_color(i),
                    cells: [
                        z.map_or_else(dash, |z| fmt_value(z.mean as f32, z.integer)),
                        match (z, reference) {
                            (Some(z), Some((r, m))) if r != i => {
                                crate::histo::fmt_delta(z.mean - m, z.integer)
                            }
                            _ => dash(),
                        },
                    ],
                    selected: i == self.current,
                })
                .collect();
            let cols = MediaColumns {
                heads: [
                    t!("pipette.value").into_owned(),
                    t!("pipette.delta").into_owned(),
                ],
                widths: [64.0, 56.0],
                muted_from: 1,
            };
            media_table(ui, w, &cols, &rows)
        } else {
            let rows: Vec<MediaRow> = values
                .iter()
                .map(|&(i, z)| MediaRow {
                    idx: i,
                    name: self.pane_name(i),
                    color: media_color(i),
                    cells: match z {
                        Some(z) => [
                            fmt_value(z.mean as f32, false),
                            fmt_value(z.std as f32, false),
                            fmt_value(z.min, integer),
                            fmt_value(z.max, integer),
                        ],
                        None => std::array::from_fn(|_| dash()),
                    },
                    selected: i == self.current,
                })
                .collect();
            media_table(ui, w, &MediaColumns::series_stats(), &rows)
        };
        ui.label(
            egui::RichText::new(t!("pipette.copy_hint"))
                .size(11.0)
                .color(MUTED),
        );
        if let Some(i) = pick {
            self.focus_media(i);
        }
    }
}

/// Each media's value as a dot on one horizontal value axis, its number over
/// it (staggered in three rows so close values stay readable); a hovered
/// table row's dot drawn larger. `whole` prints the labels whole.
fn draw_value_axis(
    ui: &mut egui::Ui,
    w: f32,
    dots: &[(usize, f32)],
    hovered: Option<usize>,
    whole: bool,
) {
    const H: f32 = 86.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, H), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, PLOT_BG);
    if dots.is_empty() {
        return;
    }
    let (lo, hi) = dots
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &(_, v)| {
            (a.min(v), b.max(v))
        });
    let pad = ((hi - lo) * 0.12).max(if whole { 2.0 } else { 1e-3 });
    let (lo, hi) = (lo - pad, hi + pad);
    let inner = rect.shrink2(Vec2::new(14.0, 0.0));
    let x_of = |v: f32| inner.left() + (v - lo) / (hi - lo) * inner.width();
    let base = rect.bottom() - 22.0;
    p.line_segment(
        [
            Pos2::new(inner.left(), base),
            Pos2::new(inner.right(), base),
        ],
        Stroke::new(1.0_f32, MUTED),
    );
    let font = egui::FontId::monospace(10.0);
    for (k, &(i, v)) in dots.iter().enumerate() {
        let x = x_of(v);
        let col = media_color(i);
        let on = hovered == Some(i);
        let top = base - 14.0 - (k % 3) as f32 * 14.0;
        p.line_segment(
            [Pos2::new(x, top + 4.0), Pos2::new(x, base)],
            Stroke::new(if on { 2.0 } else { 1.0 }, col),
        );
        p.circle_filled(Pos2::new(x, base), if on { 5.0 } else { 3.5 }, col);
        p.text(
            Pos2::new(x, top),
            egui::Align2::CENTER_BOTTOM,
            format!("{}", i + 1),
            font.clone(),
            col,
        );
    }
    for (v, align) in [(lo, egui::Align2::LEFT_TOP), (hi, egui::Align2::RIGHT_TOP)] {
        let x = if align == egui::Align2::LEFT_TOP {
            inner.left()
        } else {
            inner.right()
        };
        p.text(
            Pos2::new(x, base + 5.0),
            align,
            fmt_value(v, whole),
            font.clone(),
            MUTED,
        );
    }
}

/// A value as a spreadsheet reads it: whole when the frame holds integers,
/// else as precise as it is, with a dot.
fn raw(v: f64, integer: bool) -> String {
    if integer {
        format!("{}", v.round() as i64)
    } else {
        format!("{v}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An even side has its extra pixel after the centre.
    #[test]
    fn sides_before_the_centre() {
        assert_eq!([1, 2, 3, 4, 5, 64].map(before), [0, 0, 1, 1, 2, 31]);
        assert_eq!(before(0), 0);
    }

    #[test]
    fn spreadsheet_values() {
        assert_eq!(raw(41230.0, true), "41230");
        assert_eq!(raw(0.25, false), "0.25");
    }
}
