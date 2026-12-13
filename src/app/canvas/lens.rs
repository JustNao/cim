//! The magnifying glass: a round lens that replaces the cursor over the panes
//! and shows what is under it magnified over the pane's own zoom, replicated on
//! every image pane at the shared cursor (`Action::ToggleLens`, middle button
//! by default).
//!
//! The lens is a textured mesh: a circle in **image space** round the cursor's
//! image point, clipped to each texture it draws from, its vertices mapped to
//! the screen through the pane's own view and orientation and then scaled about
//! the cursor by the lens factor. The view is a similarity, so the mapping is
//! affine and a flat triangle fan textures it exactly, on a turned or mirrored
//! pane too.
//!
//! Its pixels come from a **patch** rendered for it (`lens_patch`): the
//! displayed textures are decimated when zoomed out, and a lens magnifying those
//! would show the decimation, not the source pixels. The patch is a small
//! region at the step the lens' own magnification needs, keyed and cached with
//! the adaptive regions (`RegionKey`), snapped to their grid so a moving lens
//! keeps reusing it. An operator pane's output depends on its whole input, so a
//! patch would not tone like the pane does: that pane's lens draws from the
//! textures on screen instead.

use crate::app::*;

/// The magnification a lens starts at, over the pane's own zoom.
pub(in crate::app) const LENS_DEFAULT: f32 = 4.0;
/// The range the wheel moves it in.
const LENS_MIN: f32 = 1.0;
const LENS_MAX: f32 = 64.0;
/// The lens' radius, in points.
const LENS_RADIUS: f32 = 110.0;
/// Vertices round its rim.
const LENS_SEGMENTS: usize = 96;

impl CimApp {
    /// The wheel over a pane while the lens is on changes its magnification
    /// (as it would the zoom: `scroll` and `speed` as `zoom_at` takes them).
    pub(super) fn lens_wheel(&mut self, scroll: f32, speed: f32) {
        if let Some(f) = &mut self.lens {
            *f = (*f * (scroll * speed).exp()).clamp(LENS_MIN, LENS_MAX);
        }
    }

    /// Centre the lens on screen point `p` over pane `idx` (mapped through
    /// `coord_area`, hovered within `clip`) — the layouts call this for the pane
    /// under the cursor. A Surface pane has no image under the cursor; its lens
    /// centres on the source pixel its probe picks, for the other panes.
    pub(super) fn set_lens_at(&mut self, idx: usize, coord_area: Rect, clip: Rect, p: Pos2) {
        if self.lens.is_none() || !clip.contains(p) {
            return;
        }
        let img = if self.is_surface(idx) {
            match self.cursor_img {
                Some(c) => c,
                None => return,
            }
        } else {
            self.rot_screen_to_img(idx, p, coord_area)
        };
        self.lens_at = Some((idx, coord_area, img));
    }

    /// Draw the lens on every pane of `panes` (pane, the area mapping it, the
    /// clip it is drawn in) that shows an image, and hide the OS cursor on the
    /// hovered one — the lens is the cursor there. Last over the panes, so it
    /// covers their bars like a cursor would.
    pub(super) fn draw_lens(
        &mut self,
        ui: &egui::Ui,
        ctx: &egui::Context,
        panes: &[(usize, Rect, Rect)],
        hide_cursor: bool,
    ) {
        for p in &mut self.panes {
            p.lens_key = None;
        }
        // Over a floating window or a global bar the cursor is the UI's.
        let over_ui = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| {
            ctx.layer_id_at(p)
                .is_some_and(|l| l.order != egui::Order::Background)
        });
        let (Some(k), Some((hovered, _, c_img)), false) = (self.lens, self.lens_at, over_ui) else {
            self.lens_at = None;
            return;
        };
        for &(idx, area, clip) in panes {
            if self.is_surface(idx) || self.shows_compute_form(idx) {
                continue;
            }
            let painter = ui.painter_at(self.bleed(clip));
            self.paint_lens(ctx, &painter, idx, area, c_img, k, idx == hovered);
        }
        if hide_cursor && !self.is_surface(hovered) {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
    }

    /// One pane's lens, centred on image point `c_img`, magnifying `k` times.
    #[allow(clippy::too_many_arguments)]
    fn paint_lens(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        idx: usize,
        area: Rect,
        c_img: Vec2,
        k: f32,
        hovered: bool,
    ) {
        let centre = self.rot_img_to_screen(idx, c_img, area);
        let mag = k * self.view_ref(idx).zoom;
        // Screen point of image point `p` under the lens.
        let to_screen =
            |app: &Self, p: Vec2| centre + (app.rot_img_to_screen(idx, p, area) - centre) * k;
        let r_img = LENS_RADIUS / mag;
        let circle: Vec<Vec2> = (0..LENS_SEGMENTS)
            .map(|s| {
                let a = s as f32 / LENS_SEGMENTS as f32 * std::f32::consts::TAU;
                c_img + Vec2::angled(a) * r_img
            })
            .collect();

        // The textures to draw from, bottom up, each with the image rect it
        // covers: the lens' own patch, else what the pane shows; the mask
        // overlay on top either way.
        let size = self.disp_size(idx);
        let full = crate::view::image_bounds(size);
        let mut layers: Vec<(TextureId, Rect)> = Vec::new();
        if let Some(patch) = self.lens_patch(ctx, idx, c_img, mag) {
            layers.push(patch);
        } else {
            layers.extend(self.pane_texture(idx).map(|t| (t, full)));
            layers.extend(self.region_of(idx));
        }
        layers.extend(self.prepare_overlay(ctx, idx).map(|t| (t, full)));

        painter.circle_filled(centre, LENS_RADIUS, self.pane_bg());
        for (tex, rect) in layers {
            let poly = clip_to_rect(&circle, rect.intersect(full));
            if poly.len() < 3 {
                continue;
            }
            let mut mesh = egui::Mesh::with_texture(tex);
            for p in &poly {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: to_screen(self, *p),
                    uv: ((*p - rect.min.to_vec2()) / rect.size()).to_pos2(),
                    color: Color32::WHITE,
                });
            }
            for i in 1..poly.len() as u32 - 1 {
                mesh.indices.extend_from_slice(&[0, i, i + 1]);
            }
            painter.add(egui::Shape::mesh(mesh));
        }

        // With the Pipette, the probe's square round the centre pixel, as
        // the pane draws it: orange over a dark halo, magnified.
        if self.tool == crate::app::rail::Tool::Pipette && !self.is_surface(idx) {
            let c = self.cursor_img.unwrap_or(c_img);
            let px = [c.x.floor() as i64, c.y.floor() as i64];
            let r = self.probe_rect(idx, px, self.pipette.size);
            let quad: Vec<Pos2> = [
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
            ]
            .into_iter()
            // The rect is in the pane's view frame, already turned.
            .map(|p| centre + (self.view_ref(idx).img_to_screen(p.to_vec2(), area) - centre) * k)
            .collect();
            let clip = painter.with_clip_rect(
                Rect::from_center_size(centre, Vec2::splat(2.0 * LENS_RADIUS))
                    .intersect(painter.clip_rect()),
            );
            for (w, col) in [(3.0_f32, Color32::from_black_alpha(160)), (1.5, PROBE_COL)] {
                clip.add(egui::Shape::closed_line(quad.clone(), Stroke::new(w, col)));
            }
        }

        // The rim: black on the content, white around it, so it shows on a
        // dark image as on a light one.
        painter.circle_stroke(centre, LENS_RADIUS, Stroke::new(2.0_f32, Color32::BLACK));
        painter.circle_stroke(
            centre,
            LENS_RADIUS + 1.75,
            Stroke::new(1.5_f32, Color32::WHITE),
        );
        // The magnification, under the lens the cursor drives.
        if hovered {
            let text = crate::view::fmt_zoom(k);
            let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), TEXT_DEFAULT);
            let pos = centre + Vec2::new(-galley.size().x / 2.0, LENS_RADIUS + 6.0);
            let bg = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(5.0, 2.0));
            painter.rect_filled(bg, 0.0, Color32::from_black_alpha(200));
            painter.galley(pos, galley, TEXT_DEFAULT);
        }
    }

    /// The patch of pane `idx`'s shown frame the lens draws from, centred on
    /// `c_img` at magnification `mag` (screen points per image pixel): its
    /// texture and the image rect it covers, rendered now when not cached. At
    /// full resolution until the lens shows the image smaller than the screen's
    /// pixels, then decimated like a region at that zoom would be. `None` for an
    /// operator pane, and while the pane has no frame on screen.
    fn lens_patch(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        c_img: Vec2,
        mag: f32,
    ) -> Option<(TextureId, Rect)> {
        if self.pane_ops_active(idx) {
            return None;
        }
        // The frame and tone the pane is showing, so the lens never runs ahead
        // of (or lags behind) the image around it.
        let (shown, sig) = {
            let front = self.panes[idx].tex.front.as_ref()?;
            (front.shown, front.sig)
        };
        let frame = self.panes[idx].media.resident(shown)?;
        let step = roi::roi_step((1.0 / (mag * self.ppp).max(1e-6)).floor() as usize);
        let span = Vec2::splat(2.0 * LENS_RADIUS / mag);
        let dims = roi::region_dims(span, 1.0, step, frame.size);
        let key = roi::RegionKey {
            pane: self.panes[idx].id,
            uid: frame.uid(),
            sig,
            step,
            origin: roi::region_origin(c_img, dims, frame.size, step),
            dims,
        };
        self.panes[idx].lens_key = Some(key);
        if self.work.regions.get(&key).is_none() {
            // Inline for a plain pane: the patch is a few hundred texels a side
            // whatever the image, well under the off-thread threshold.
            self.render_region(ctx, idx, shown, &frame, key, false);
        }
        let tex = self.work.regions.get(&key)?.id();
        self.work.regions.touch(&key, self.clock);
        let s = step as f32;
        let rect = Rect::from_min_max(
            Pos2::new(key.origin[0] as f32 * s, key.origin[1] as f32 * s),
            Pos2::new(
                (key.origin[0] + dims[0]) as f32 * s,
                (key.origin[1] + dims[1]) as f32 * s,
            ),
        );
        Some((tex, rect))
    }
}

/// Convex polygon `poly` clipped to rect `r` (Sutherland–Hodgman, one edge of
/// the rect at a time). Empty when they don't overlap.
fn clip_to_rect(poly: &[Vec2], r: Rect) -> Vec<Vec2> {
    let mut out = poly.to_vec();
    // Each edge: which side is inside, as a signed distance.
    let edges: [&dyn Fn(Vec2) -> f32; 4] = [
        &|p| p.x - r.min.x,
        &|p| r.max.x - p.x,
        &|p| p.y - r.min.y,
        &|p| r.max.y - p.y,
    ];
    for inside in edges {
        if out.is_empty() {
            break;
        }
        let input = std::mem::take(&mut out);
        for (i, &b) in input.iter().enumerate() {
            let a = input[(i + input.len() - 1) % input.len()];
            let (da, db) = (inside(a), inside(b));
            if (da >= 0.0) != (db >= 0.0) {
                out.push(a + (b - a) * (da / (da - db)));
            }
            if db >= 0.0 {
                out.push(b);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_keeps_the_part_inside_the_rect() {
        let square = [
            Vec2::new(-1.0, -1.0),
            Vec2::new(1.0, -1.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(-1.0, 1.0),
        ];
        // Wholly inside: unchanged.
        let r = Rect::from_min_max(Pos2::new(-2.0, -2.0), Pos2::new(2.0, 2.0));
        assert_eq!(clip_to_rect(&square, r).len(), 4);
        // Half over the rect's left edge: the right half is what's left.
        let r = Rect::from_min_max(Pos2::new(0.0, -2.0), Pos2::new(2.0, 2.0));
        let clipped = clip_to_rect(&square, r);
        assert!(clipped.iter().all(|p| p.x >= 0.0 && p.x <= 1.0));
        let area = shoelace(&clipped);
        assert!((area - 2.0).abs() < 1e-5, "{area}");
        // Clear of it: nothing.
        let r = Rect::from_min_max(Pos2::new(5.0, 5.0), Pos2::new(6.0, 6.0));
        assert!(clip_to_rect(&square, r).is_empty());
    }

    fn shoelace(p: &[Vec2]) -> f32 {
        let n = p.len();
        (0..n)
            .map(|i| p[i].x * p[(i + 1) % n].y - p[(i + 1) % n].x * p[i].y)
            .sum::<f32>()
            .abs()
            / 2.0
    }
}
