//! A small CPU rasteriser for tessellated egui output (`ClippedPrimitive`s):
//! what lets the export burn a view that is *drawn* rather than textured — the
//! 3D Surface pane — into an image, from the very shapes the live pane paints
//! (§10, "the export replicates the view"). Triangles are filled at pixel
//! centres (top-left rule, so shared edges are covered once), colours and UVs
//! interpolated, the texture (the font atlas — glyphs, and the white texel
//! every untextured shape samples) read bilinearly, and each pixel blended
//! premultiplied-over in order, as the GPU does. Edges are as soft as the
//! tessellator's feathering makes them: there is no multisampling.

use eframe::egui::{epaint::Primitive, ClippedPrimitive, Color32, ColorImage, Pos2};
use rayon::prelude::*;

/// Rows per parallel band: each band walks every triangle in paint order, so
/// order (and therefore the blend) is exactly the serial one.
const BAND: usize = 16;

/// One triangle, in output pixels, ready to fill.
struct Tri {
    p: [[f32; 2]; 3],
    c: [[f32; 4]; 3],
    uv: [[f32; 2]; 3],
    /// All three UVs equal (a flat-coloured shape): the texel is read once.
    flat: Option<[f32; 4]>,
    /// Pixel bounds, clip included: `[x0, y0, x1, y1)`.
    bb: [usize; 4],
}

fn rgba(c: Color32) -> [f32; 4] {
    [c.r() as f32, c.g() as f32, c.b() as f32, c.a() as f32]
}

/// Bilinear sample of `tex` at normalised `uv` (premultiplied, 0..=255).
fn sample(tex: &ColorImage, uv: [f32; 2]) -> [f32; 4] {
    let [w, h] = tex.resolution();
    if w == 0 || h == 0 {
        return [255.0; 4];
    }
    let x = (uv[0] * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (uv[1] * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let px = |x: usize, y: usize| rgba(tex.pixels()[y * w + x]);
    let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bot = c[i] + (d[i] - c[i]) * fx;
        top + (bot - top) * fy
    })
}

/// Rasterise `prims` (tessellated in points) into a `w × h` **RGB8** image
/// whose top-left is point `origin`, at `k` pixels per point, over an opaque
/// `bg`. `tex` is the font atlas the primitives' UVs index (every mesh egui
/// tessellates samples it — untextured shapes at its white texel); meshes on
/// another texture and paint callbacks are skipped.
pub fn rasterize(
    prims: &[ClippedPrimitive],
    tex: &ColorImage,
    origin: Pos2,
    k: f32,
    [w, h]: [usize; 2],
    bg: Color32,
) -> Vec<u8> {
    paint(prims, tex, origin, [k, k], [w, h], rgba(bg))
        .into_iter()
        .flat_map(|[r, g, b, _]| [r, g, b].map(|v| v.round().clamp(0.0, 255.0) as u8))
        .collect()
}

/// [`rasterize`] over a **transparent** `w × h` layer, at `k` pixels per
/// point across and down: each pixel's premultiplied RGBA (0..=255), for the
/// caller to lay over an image of its own — how the export burns the
/// annotations in (§19), over pixels it has already composed.
pub fn layer(
    prims: &[ClippedPrimitive],
    tex: &ColorImage,
    origin: Pos2,
    k: [f32; 2],
    [w, h]: [usize; 2],
) -> Vec<[f32; 4]> {
    paint(prims, tex, origin, k, [w, h], [0.0; 4])
}

/// The pixel box `[x0, y0, x1, y1)` the meshes of `prims` reach (clip rects
/// included) in a `w × h` image whose top-left is point `origin`, at `k`
/// pixels per point; `None` when they draw nothing there.
pub fn reach(
    prims: &[ClippedPrimitive],
    origin: Pos2,
    k: [f32; 2],
    [w, h]: [usize; 2],
) -> Option<[usize; 4]> {
    let to_px = |p: Pos2| [(p.x - origin.x) * k[0], (p.y - origin.y) * k[1]];
    let mut bb = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for cp in prims {
        let Primitive::Mesh(mesh) = &cp.primitive else {
            continue;
        };
        let [cx0, cy0] = to_px(cp.clip_rect.min);
        let [cx1, cy1] = to_px(cp.clip_rect.max);
        for v in &mesh.vertices {
            let [x, y] = to_px(v.pos);
            let (x, y) = (x.clamp(cx0, cx1), y.clamp(cy0, cy1));
            bb = [bb[0].min(x), bb[1].min(y), bb[2].max(x), bb[3].max(y)];
        }
    }
    let x0 = bb[0].floor().max(0.0) as usize;
    let y0 = bb[1].floor().max(0.0) as usize;
    let x1 = (bb[2].ceil().max(0.0) as usize + 1).min(w);
    let y1 = (bb[3].ceil().max(0.0) as usize + 1).min(h);
    (bb[0].is_finite() && x0 < x1 && y0 < y1).then_some([x0, y0, x1, y1])
}

/// The one body behind [`rasterize`] and [`layer`]: `prims` filled in paint
/// order over `bg` (premultiplied), `k` pixels per point across and down.
fn paint(
    prims: &[ClippedPrimitive],
    tex: &ColorImage,
    origin: Pos2,
    k: [f32; 2],
    [w, h]: [usize; 2],
    bg: [f32; 4],
) -> Vec<[f32; 4]> {
    let to_px = |p: Pos2| [(p.x - origin.x) * k[0], (p.y - origin.y) * k[1]];
    let mut tris = Vec::new();
    for cp in prims {
        let Primitive::Mesh(mesh) = &cp.primitive else {
            continue;
        };
        if mesh.texture_id != Default::default() {
            continue;
        }
        let [cx0, cy0] = to_px(cp.clip_rect.min);
        let [cx1, cy1] = to_px(cp.clip_rect.max);
        let clip = [
            cx0.max(0.0).round() as usize,
            cy0.max(0.0).round() as usize,
            (cx1.round().max(0.0) as usize).min(w),
            (cy1.round().max(0.0) as usize).min(h),
        ];
        if clip[0] >= clip[2] || clip[1] >= clip[3] {
            continue;
        }
        for t in mesh.indices.as_chunks::<3>().0 {
            let v = [0, 1, 2].map(|i| &mesh.vertices[t[i] as usize]);
            let p = v.map(|v| to_px(v.pos));
            let (xs, ys) = (p.map(|p| p[0]), p.map(|p| p[1]));
            let lo = |a: [f32; 3]| a[0].min(a[1]).min(a[2]);
            let hi = |a: [f32; 3]| a[0].max(a[1]).max(a[2]);
            // Pixel centres x + 0.5 inside [lo, hi] → x in [lo - 0.5, hi - 0.5].
            let bb = [
                ((lo(xs) - 0.5).ceil().max(0.0) as usize).max(clip[0]),
                ((lo(ys) - 0.5).ceil().max(0.0) as usize).max(clip[1]),
                (((hi(xs) - 0.5).floor() + 1.0).max(0.0) as usize).min(clip[2]),
                (((hi(ys) - 0.5).floor() + 1.0).max(0.0) as usize).min(clip[3]),
            ];
            if bb[0] >= bb[2] || bb[1] >= bb[3] {
                continue;
            }
            let uv = v.map(|v| [v.uv.x, v.uv.y]);
            let flat = (uv[0] == uv[1] && uv[1] == uv[2]).then(|| sample(tex, uv[0]));
            tris.push(Tri {
                p,
                c: v.map(|v| rgba(v.color)),
                uv,
                flat,
                bb,
            });
        }
    }

    let mut acc = vec![bg; w * h];
    if w == 0 {
        return acc;
    }
    acc.par_chunks_mut(w * BAND)
        .enumerate()
        .for_each(|(band, rows)| {
            let y0 = band * BAND;
            let y1 = y0 + rows.len() / w;
            for t in &tris {
                if t.bb[3] <= y0 || t.bb[1] >= y1 {
                    continue;
                }
                fill(t, tex, rows, w, y0, y1);
            }
        });
    acc
}

/// Fill triangle `t` into the band of rows `y0..y1` (`rows` holds just them).
fn fill(t: &Tri, tex: &ColorImage, rows: &mut [[f32; 4]], w: usize, y0: usize, y1: usize) {
    let [a, b, c] = t.p;
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area == 0.0 || !area.is_finite() {
        return;
    }
    // Orient counter-clockwise in a y-down frame (positive area) so every
    // edge function is positive inside.
    let (b, c, ib, ic) = if area > 0.0 {
        (b, c, 1, 2)
    } else {
        (c, b, 2, 1)
    };
    let area = area.abs();
    let edge = |p: [f32; 2], q: [f32; 2], x: f32, y: f32| {
        (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])
    };
    // Top-left rule: a pixel centre exactly on an edge belongs to the
    // triangle only for a top or left edge.
    let top_left = |p: [f32; 2], q: [f32; 2]| {
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        (dy == 0.0 && dx < 0.0) || dy > 0.0
    };
    let tl = [top_left(b, c), top_left(c, a), top_left(a, b)];
    let inside = |e: f32, tl: bool| e > 0.0 || (e == 0.0 && tl);
    let order = [0, ib, ic];
    let col = order.map(|i| t.c[i]);
    let uv = order.map(|i| t.uv[i]);
    for y in t.bb[1].max(y0)..t.bb[3].min(y1) {
        let py = y as f32 + 0.5;
        let row = &mut rows[(y - y0) * w..(y - y0 + 1) * w];
        for (x, dst) in row.iter_mut().enumerate().take(t.bb[2]).skip(t.bb[0]) {
            let px = x as f32 + 0.5;
            let (wa, wb, wc) = (edge(b, c, px, py), edge(c, a, px, py), edge(a, b, px, py));
            if !(inside(wa, tl[0]) && inside(wb, tl[1]) && inside(wc, tl[2])) {
                continue;
            }
            let (la, lb, lc) = (wa / area, wb / area, wc / area);
            let lerp = |v: [f32; 4], i: usize| v[i];
            let vc: [f32; 4] = std::array::from_fn(|i| {
                la * lerp(col[0], i) + lb * lerp(col[1], i) + lc * lerp(col[2], i)
            });
            let tx = match t.flat {
                Some(s) => s,
                None => sample(
                    tex,
                    [
                        la * uv[0][0] + lb * uv[1][0] + lc * uv[2][0],
                        la * uv[0][1] + lb * uv[1][1] + lc * uv[2][1],
                    ],
                ),
            };
            // Vertex colour × texel, both premultiplied; then src-over.
            let s: [f32; 4] = std::array::from_fn(|i| vc[i] * tx[i] / 255.0);
            let keep = 1.0 - s[3] / 255.0;
            for i in 0..4 {
                dst[i] = s[i] + dst[i] * keep;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{epaint::Mesh, Rect, Vec2};

    fn white_tex() -> ColorImage {
        ColorImage::filled([2, 2], Color32::WHITE)
    }

    fn quad(r: Rect, c: Color32) -> ClippedPrimitive {
        let mut m = Mesh::default();
        m.add_colored_rect(r, c);
        ClippedPrimitive {
            clip_rect: Rect::EVERYTHING,
            primitive: Primitive::Mesh(m),
        }
    }

    fn px(img: &[u8], w: usize, x: usize, y: usize) -> [u8; 3] {
        let i = (y * w + x) * 3;
        [img[i], img[i + 1], img[i + 2]]
    }

    /// A rect covers exactly the pixels whose centres it contains, at the
    /// scale asked, in paint order, with the background elsewhere.
    #[test]
    fn rects_cover_their_pixels_in_paint_order() {
        let prims = [
            quad(
                Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(4.0)),
                Color32::RED,
            ),
            quad(
                Rect::from_min_size(Pos2::new(12.0, 10.0), Vec2::splat(4.0)),
                Color32::BLUE,
            ),
        ];
        // Origin (10, 10), 2 px per point: 16 × 8 px.
        let img = rasterize(
            &prims,
            &white_tex(),
            Pos2::new(10.0, 10.0),
            2.0,
            [16, 10],
            Color32::BLACK,
        );
        assert_eq!(px(&img, 16, 0, 0), [255, 0, 0]);
        assert_eq!(px(&img, 16, 3, 7), [255, 0, 0]);
        assert_eq!(px(&img, 16, 4, 0), [0, 0, 255], "the later shape wins");
        assert_eq!(px(&img, 16, 11, 7), [0, 0, 255]);
        assert_eq!(px(&img, 16, 12, 0), [0, 0, 0], "past the blue rect");
        assert_eq!(px(&img, 16, 0, 8), [0, 0, 0], "below both");
    }

    /// Two triangles sharing an edge cover each pixel once: a translucent
    /// quad blends uniformly, with no doubled seam along its diagonal.
    #[test]
    fn a_shared_edge_is_covered_once() {
        let half = Color32::from_rgba_premultiplied(100, 0, 0, 128);
        let prims = [quad(
            Rect::from_min_size(Pos2::ZERO, Vec2::splat(9.0)),
            half,
        )];
        let img = rasterize(
            &prims,
            &white_tex(),
            Pos2::ZERO,
            1.0,
            [9, 9],
            Color32::BLACK,
        );
        for y in 0..9 {
            for x in 0..9 {
                assert_eq!(px(&img, 9, x, y), [100, 0, 0], "({x}, {y})");
            }
        }
    }

    /// The clip rect bounds a primitive.
    #[test]
    fn the_clip_rect_clips() {
        let mut p = quad(
            Rect::from_min_size(Pos2::ZERO, Vec2::splat(8.0)),
            Color32::WHITE,
        );
        p.clip_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(3.0, 8.0));
        let img = rasterize(&[p], &white_tex(), Pos2::ZERO, 1.0, [8, 8], Color32::BLACK);
        assert_eq!(px(&img, 8, 2, 4), [255; 3]);
        assert_eq!(px(&img, 8, 3, 4), [0; 3]);
    }
}
