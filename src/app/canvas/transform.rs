//! Pane-space geometry shared by drawing, overlays and A/B: the orientation-aware
//! (flip + rotation) image<->screen mappings (the view is a pure similarity, so
//! mirroring and rotating about the image centre commute with it),
//! viewer-aligned region selection, and the small angle/painting helpers.

use crate::app::*;

impl CimApp {
    /// Convert a screen-space rect (drawn in Single view over `area`) into the
    /// export crop, aligned to the viewer (see [`select_region_bounds`]).
    pub(super) fn screen_rect_to_image(&self, r: Rect, area: Rect) -> Option<Rect> {
        let idx = self.current.min(self.panes.len().checked_sub(1)?);
        self.select_region_bounds(idx, r, area)
    }

    /// Convert a screen-space selection rect into the image-space region it
    /// covers for pane `idx`, using the pane's view **without its rotation** —
    /// so the region is aligned to the viewer's axis (exactly the rectangle the
    /// user dragged), not the image's. The rotation is re-applied downstream: the
    /// export samples each pixel through `unrotate`, and the overlays draw the
    /// region back with the same plain view. Because the view is a pure
    /// similarity (no rotation), a screen-axis-aligned rect maps to an
    /// axis-aligned image rect, so two opposite corners suffice.
    ///
    /// Clamped to the image bounds only on an **unrotated** pane, so a rotated
    /// crop can include the background outside the image (the export renders it
    /// as transparent); an unrotated crop drops the background exactly as before.
    /// Shared by the export crop and the right-drag stats region so both convert
    /// a release identically.
    pub(super) fn select_region_bounds(&self, idx: usize, r: Rect, area: Rect) -> Option<Rect> {
        let v = self.view_ref(idx);
        let a = v.screen_to_img(r.min, area);
        let b = v.screen_to_img(r.max, area);
        let mut reg = Rect::from_two_pos(a.to_pos2(), b.to_pos2());
        if self.pane_orient(idx).theta == 0.0 {
            let [w, h] = self.disp_size(idx);
            reg = reg.intersect(Rect::from_min_max(
                Pos2::ZERO,
                Pos2::new(w as f32, h as f32),
            ));
        }
        (reg.width() >= 1.0 && reg.height() >= 1.0).then_some(reg)
    }

    /// The image-space position under screen point `pos` for pane `idx`, but only
    /// when it lands on a real pixel of that pane (so the shared cursor tracks an
    /// actual source sample). `coord_area` maps screen↔image; `clip` bounds where
    /// the pointer counts as being over this pane.
    pub(in crate::app) fn hover_img_pos(
        &self,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
        pos: Pos2,
    ) -> Option<Vec2> {
        if !clip.contains(pos) {
            return None;
        }
        // A Surface pane has no 2D view: the cursor is the source pixel its
        // probe picks, in the source's image space — which the other panes'
        // cursor dot then follows.
        if self.is_surface(idx) {
            return self.surface_hover(idx, pos);
        }
        let p = self.rot_screen_to_img(idx, pos, coord_area);
        let [w, h] = self.disp_size(idx);
        (p.x >= 0.0 && p.y >= 0.0 && (p.x as usize) < w && (p.y as usize) < h).then_some(p)
    }

    /// Pane `idx`'s effective display orientation: its flip, then a rotation of
    /// the user's angle plus, with **with DAI** on, the camera rotation its DAI
    /// records for the shown frame — so a manual rotation is relative to it.
    /// See [`Orient::compose`] for why the DAI angle changes sign under a flip.
    pub(in crate::app) fn pane_orient(&self, idx: usize) -> Orient {
        Orient::compose(
            self.flip_of(idx),
            self.rotation_of(idx).to_radians(),
            self.dai_rotation(idx).to_radians(),
        )
    }

    /// The stats zone or export crop `rect` — drawn in the pane's unrotated
    /// view frame, square to the screen — as pane `idx` shows it on its frame
    /// `frame`: under the pane's flip, rotation and that frame's DAI angle, so
    /// a scan over it reads the pixels the outline covers. The probe's own
    /// square (the pinned pixel, the cursor probe) is instead its `n` × `n`
    /// image pixels ([`media::Zone::block`]).
    pub(in crate::app) fn zone_at(&self, idx: usize, rect: Rect, frame: usize) -> media::Zone {
        let dai = if self.panes[idx].dai_rotate && !self.is_surface(idx) {
            self.dai_rotation_at(idx, frame)
        } else {
            0.0
        };
        let orient = Orient::compose(
            self.flip_of(idx),
            self.rotation_of(idx).to_radians(),
            dai.to_radians(),
        );
        // A probe's square holds whole image pixels, turned with the image.
        if let Some(px) = self.pin_of(rect) {
            media::Zone::block(rect, orient, px)
        } else {
            media::Zone::new(rect, orient)
        }
    }

    /// Screen position of image point `p` for pane `idx`, including the pane's
    /// flip and rotation about its image centre. Inverse of [`rot_screen_to_img`]. Because
    /// the view is a similarity (uniform scale + translate, no rotation), rotating
    /// in image space about the image centre is the same as rotating the mapped
    /// screen point about the image-centre's screen position — so the drawn mesh
    /// (which rotates the image rect's corners) and every overlay stay aligned.
    pub(in crate::app) fn rot_img_to_screen(&self, idx: usize, p: Vec2, area: Rect) -> Pos2 {
        rotate_img_to_screen(
            self.view_ref(idx),
            self.disp_size(idx),
            area,
            p,
            self.pane_orient(idx),
        )
    }

    /// Which image pixel is under screen point `s` for pane `idx`, undoing the
    /// pane's flip and rotation. Inverse of [`rot_img_to_screen`].
    pub(in crate::app) fn rot_screen_to_img(&self, idx: usize, s: Pos2, area: Rect) -> Vec2 {
        unrotate_screen_to_img(
            self.view_ref(idx),
            self.disp_size(idx),
            area,
            s,
            self.pane_orient(idx),
        )
    }
}

pub(in crate::app) use crate::view::Orient;

/// [`CimApp::rot_img_to_screen`] without the app — see
/// [`unrotate_screen_to_img`], of which this is the inverse.
pub(in crate::app) fn rotate_img_to_screen(
    v: &crate::view::ViewTransform,
    disp: [usize; 2],
    area: Rect,
    p: Vec2,
    o: Orient,
) -> Pos2 {
    let s = v.img_to_screen(p, area);
    if o.is_identity() {
        return s;
    }
    o.apply(s, v.img_to_screen(center_vec(disp), area))
}

/// [`CimApp::rot_screen_to_img`] without the app — the pure mapping, so the
/// geometry that depends on it (`roi::view_center`) can be unit-tested
/// headlessly and cannot drift from what the painter does.
pub(in crate::app) fn unrotate_screen_to_img(
    v: &crate::view::ViewTransform,
    disp: [usize; 2],
    area: Rect,
    s: Pos2,
    o: Orient,
) -> Vec2 {
    if o.is_identity() {
        return v.screen_to_img(s, area);
    }
    let pivot = v.img_to_screen(center_vec(disp), area);
    v.screen_to_img(o.invert(s, pivot), area)
}

#[cfg(test)]
use crate::view::rotate_around;

/// Image-space centre (in pixels) of a frame of the given size.
pub(super) fn center_vec(size: [usize; 2]) -> Vec2 {
    Vec2::new(size[0] as f32 / 2.0, size[1] as f32 / 2.0)
}

/// Paint texture `id` into `rect`, oriented by `o` (flipped, then rotated)
/// about the rect's centre. The identity takes the plain axis-aligned path;
/// otherwise a two-triangle textured mesh with the four corners mapped (clipped
/// by the painter's clip rect, so the image still can't spill past its pane).
pub(super) fn paint_rotated(painter: &egui::Painter, id: TextureId, rect: Rect, o: Orient) {
    paint_rotated_about(painter, id, rect, o, rect.center());
}

/// [`paint_rotated`] with an explicit rotation `pivot`: what a **sub-rect** of
/// the image (the adaptive viewport region) needs — rotating it about its own
/// centre would tear it away from the base underneath, so it rotates about the
/// whole image's screen pivot (the base rect's centre) and stays contiguous.
pub(in crate::app) fn paint_rotated_about(
    painter: &egui::Painter,
    id: TextureId,
    rect: Rect,
    o: Orient,
    pivot: Pos2,
) {
    if o.is_identity() {
        painter.image(id, rect, uv(), Color32::WHITE);
        return;
    }
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    let uvs = [
        Pos2::new(0.0, 0.0),
        Pos2::new(1.0, 0.0),
        Pos2::new(1.0, 1.0),
        Pos2::new(0.0, 1.0),
    ];
    let mut mesh = egui::Mesh::with_texture(id);
    for (corner, uv) in corners.into_iter().zip(uvs) {
        mesh.vertices.push(egui::epaint::Vertex {
            // A mirrored corner keeps its UV, so the texture mirrors with it.
            pos: o.apply(corner, pivot),
            uv,
            color: Color32::WHITE,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::mesh(mesh));
}

/// Shortest distance from point `p` to the segment `a`–`b` (screen space), used
/// to hit-test the profile line's body.
pub(in crate::app) fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Dim everything in `area` outside `r`, then outline `r` (export-region look).
pub(super) fn dim_outside(painter: &egui::Painter, area: Rect, r: Rect) {
    let dim = Color32::from_black_alpha(120);
    painter.rect_filled(
        Rect::from_min_max(area.min, Pos2::new(area.max.x, r.min.y)),
        0.0,
        dim,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(area.min.x, r.max.y), area.max),
        0.0,
        dim,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(area.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)),
        0.0,
        dim,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(area.max.x, r.max.y)),
        0.0,
        dim,
    );
    painter.rect_stroke(
        r,
        0.0,
        Stroke::new(2.0_f32, Color32::from_rgb(240, 200, 80)),
        egui::StrokeKind::Middle,
    );
}

/// Format a rotation angle for the Transformations text box: whole degrees
/// plainly, otherwise one decimal.
pub(super) fn fmt_angle(v: f32) -> String {
    if v.fract().abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `compose` folds the DAI angle (which levels the raw image, before the
    /// flip) into one rotation after it: `R(user)·F·R(dai)` for every flip.
    #[test]
    fn orient_compose_puts_dai_before_the_flip() {
        let pivot = Pos2::new(3.0, -2.0);
        let p = Pos2::new(10.0, 4.0);
        let (user, dai) = (0.7_f32, -0.3_f32);
        for flip in [[false, false], [true, false], [false, true], [true, true]] {
            let o = Orient::compose(flip, user, dai);
            let want = Orient { theta: user, flip }.apply(rotate_around(p, pivot, dai), pivot);
            assert!((o.apply(p, pivot) - want).length() < 1e-4, "{flip:?}");
            // And `invert` undoes it.
            assert!(
                (o.invert(o.apply(p, pivot), pivot) - p).length() < 1e-4,
                "{flip:?}"
            );
        }
    }
}
