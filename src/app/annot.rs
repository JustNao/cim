//! A pane's annotation layers (§19, [`crate::annot`]): reading the files named
//! for it off the UI thread, installing what lands, and drawing the items of
//! the frame on screen over the image — boxes (oriented or not), points and
//! their vectors, a class tag on each — with the hovered item's whole csv row
//! in a tooltip.

use super::*;

/// Tag text size and padding, as the probes' tags.
const TAG_FONT: f32 = 11.0;
const TAG_PAD: Vec2 = Vec2::new(3.0, 1.0);
/// A point's mark radius, and how near the pointer must come to hover it
/// (screen points).
const POINT_R: f32 = 3.5;
const POINT_HIT: f32 = 6.0;
/// The arrow head's length on a point's vector (screen points).
const ARROW_HEAD: f32 = 7.0;

impl CimApp {
    /// Read pane `i`'s annotation files (`Pane.annot_files`) on the worker; the
    /// layers it shows stay up until the new ones land. A pane with none named
    /// drops what it had.
    pub(super) fn request_annot(&mut self, i: usize) {
        let Some(p) = self.panes.get_mut(i) else {
            return;
        };
        if p.annot_files.is_empty() {
            p.annot.clear();
            self.work.annot.cancel(p.id);
            return;
        }
        let job = crate::annot::Job {
            paths: p.annot_files.clone(),
        };
        self.work.annot.request(p.id, job);
    }

    /// Install the layers read, on their still-open pane; a file that couldn't
    /// be read is worth a status note.
    pub(super) fn pump_annot(&mut self) {
        for (id, layers) in self.work.annot.drain() {
            let Some(p) = self.panes.iter_mut().find(|p| p.id == id) else {
                continue; // pane closed
            };
            if let Some(err) = layers.iter().flat_map(|l| &l.errors).next() {
                self.status.set(t!("status.annot_read_failed", err = err));
            }
            p.annot = layers;
        }
    }

    /// The lowercased stem of the image file pane `idx` shows at `frame` — what
    /// a folder of per-image csv binds by.
    fn annot_stem(&self, idx: usize, frame: usize) -> Option<String> {
        let p = &self.panes[idx];
        let path = match p.media.local_file(frame) {
            Some((path, _)) => path,
            None => match &p.source {
                Source::File(path, _) => path.as_path(),
                _ => return None,
            },
        };
        Some(path.file_stem()?.to_string_lossy().to_lowercase())
    }

    /// Pane `idx`'s annotation items on the frame it shows (`coord_area`
    /// mapping it, drawn within `clip`), and — while the pointer is `here` —
    /// the tooltip of the item under it. Not on a Surface pane, whose pixels
    /// aren't the image's.
    pub(in crate::app) fn draw_annotations(
        &self,
        ui: &egui::Ui,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
        here: bool,
    ) {
        let p = &self.panes[idx];
        if p.annot.is_empty() || self.is_surface(idx) {
            return;
        }
        let frame = self.frame_disp(idx);
        let stem = self.annot_stem(idx, frame);
        let painter = ui.painter_at(clip);
        let pointer = ui
            .ctx()
            .pointer_hover_pos()
            .filter(|&q| here && clip.contains(q));
        let to_screen = |x: f32, y: f32| self.rot_img_to_screen(idx, Vec2::new(x, y), coord_area);
        let mut hovered: Option<&crate::annot::Item> = None;
        for layer in &p.annot {
            for item in layer.items(frame, stem.as_deref()) {
                let col = theme::annot_color(item.colour_key());
                let (anchor, hit) = match item.shape {
                    crate::annot::Shape::Box { .. } => {
                        let corners = item.shape.corners().unwrap_or_default();
                        let pts: Vec<Pos2> =
                            corners.iter().map(|c| to_screen(c[0], c[1])).collect();
                        let hit = pointer.is_some_and(|q| {
                            let quad: Vec<[f32; 2]> = pts.iter().map(|s| [s.x, s.y]).collect();
                            crate::annot::in_convex(&quad, [q.x, q.y])
                        });
                        painter.add(egui::Shape::closed_line(
                            pts.clone(),
                            Stroke::new(if hit { 2.5 } else { 1.5 }, col),
                        ));
                        // The tag hangs above the corner highest on screen.
                        let top = pts
                            .iter()
                            .copied()
                            .min_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap())
                            .unwrap_or_default();
                        (top, hit)
                    }
                    crate::annot::Shape::Point { x, y, vector } => {
                        let at = to_screen(x, y);
                        let hit = pointer.is_some_and(|q| q.distance(at) <= POINT_HIT);
                        painter.circle_stroke(
                            at,
                            POINT_R,
                            Stroke::new(if hit { 2.5 } else { 1.5 }, col),
                        );
                        if let Some([dx, dy]) = vector {
                            paint_arrow(&painter, at, to_screen(x + dx, y + dy), col);
                        }
                        (at + Vec2::new(POINT_R, -POINT_R), hit)
                    }
                };
                if let Some(text) = item.tag() {
                    paint_tag(&painter, anchor, text, col, hit);
                }
                if hit {
                    hovered = Some(item);
                }
            }
        }
        if let Some(item) = hovered {
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                Id::unique(("annot_tip", p.id)),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                egui::Grid::new("annot_row").num_columns(2).show(ui, |ui| {
                    for (k, v) in item.row.pairs() {
                        ui.label(egui::RichText::new(k).color(theme::MUTED));
                        ui.label(v);
                        ui.end_row();
                    }
                });
            });
        }
    }
}

/// An arrow from `a` to `b` (a point's vector), its head at `b`.
fn paint_arrow(painter: &egui::Painter, a: Pos2, b: Pos2, col: Color32) {
    let stroke = Stroke::new(1.5, col);
    painter.line_segment([a, b], stroke);
    let d = b - a;
    if d.length() < 1.0 {
        return;
    }
    let back = -d.normalized() * ARROW_HEAD;
    for turn in [0.45_f32, -0.45] {
        let (s, c) = turn.sin_cos();
        let wing = Vec2::new(back.x * c - back.y * s, back.x * s + back.y * c);
        painter.line_segment([b, b + wing], stroke);
    }
}

/// An item's tag, its bottom-left at `anchor`: dark with the item's colour
/// round it, filled with it while hovered.
fn paint_tag(painter: &egui::Painter, anchor: Pos2, text: String, col: Color32, lit: bool) {
    let ink = if lit { Color32::from_gray(17) } else { col };
    let galley = painter.layout_no_wrap(text, FontId::monospace(TAG_FONT), ink);
    let rect = Rect::from_min_size(
        anchor - Vec2::new(0.0, galley.size().y + 2.0 * TAG_PAD.y),
        galley.size() + 2.0 * TAG_PAD,
    );
    if !painter.clip_rect().intersects(rect) {
        return;
    }
    painter.rect_filled(
        rect,
        0.0,
        if lit {
            col
        } else {
            Color32::from_black_alpha(170)
        },
    );
    painter.galley(rect.min + TAG_PAD, galley, ink);
}
