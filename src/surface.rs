//! The **Surface** Compute pane's maths (§9 "Surface"): a source frame as a 3D
//! height field — x/y the pixel position, height the sample value — projected on
//! the CPU and painted as one egui mesh. egui has no 3D; an orthographic view of
//! a height field needs none: painter's order from the corner farthest from the
//! camera is already correct, so nothing is ever sorted.
//!
//! Everything here is pure (no app state), so it is unit-tested directly:
//! - [`build_grid`] — one value per block of the frame (or of the stats zone) on a
//!   coarse grid ([`auto_factor`] keeps it under [`CELL_CAP`] points): the block's
//!   mean, or its max / min pixel (so a single-pixel anomaly survives the grid);
//! - [`tone_cells`] — per-point heights (`0..=1`, or `-1..=1` centred on the
//!   mean) and base colours through the source pane's own tone curve;
//! - [`Projector`] — the camera (azimuth / elevation / Z scale / zoom / pan)
//!   fitted to the pane;
//! - [`project_grid`], [`build_mesh`], [`pick`] — screen points, the painted
//!   (lit) mesh, and the front-most cell under the cursor.

use eframe::egui::epaint::{Mesh, Vertex, WHITE_UV};
use eframe::egui::{Color32, Pos2, Rect, Vec2};
use rayon::prelude::*;

use crate::curve::Curve;
use crate::media::{FrameData, Samples};

/// Most grid points a surface holds ("Auto" grid): ~80 k points, 160 k
/// triangles — what a CPU-tessellated egui mesh repaints comfortably, VNC
/// included.
pub const CELL_CAP: usize = 80_000;

/// The fixed grid factors the HUD's slider steps through: `1/1` (every
/// pixel a point) to `1/32`, by powers of two.
pub const FACTORS: [usize; 6] = [1, 2, 4, 8, 16, 32];

/// Most grid points a *fixed* grid may hold (2048²): past it the mesh alone
/// would take hundreds of MB and seconds to rebuild, so a factor too fine for
/// a large frame is raised to the finest that fits ([`finest_factor`]).
pub const POINTS_MAX: usize = 2048 * 2048;

/// Elevation limit (degrees): `-EL_MAX..=EL_MAX`, never past straight down or
/// straight up. Below 0 the surface is seen from underneath — the outliers
/// under the mean plane of a centred surface, or any surface's underside.
pub const EL_MAX: f32 = 89.0;

/// Z scale slider range.
pub const Z_RANGE: std::ops::RangeInclusive<f32> = 0.05..=2.0;

/// What one grid point stands for: its block's mean (smooth, but a lone pixel
/// is diluted by the block's area), or its most extreme pixel — the max or the
/// min — so a single-pixel anomaly keeps its full height at any grid size, and
/// the probe lands on that very pixel.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CellValue {
    #[default]
    Mean,
    Max,
    Min,
}

impl CellValue {
    pub const ALL: [CellValue; 3] = [CellValue::Mean, CellValue::Max, CellValue::Min];

    /// Locale key of its label.
    pub fn label_key(self) -> &'static str {
        match self {
            CellValue::Mean => "surface.mean",
            CellValue::Max => "surface.max",
            CellValue::Min => "surface.min",
        }
    }
}

/// The grid resolution: [`auto_factor`], or one of [`FACTORS`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum GridSel {
    #[default]
    Auto,
    Fixed(usize),
}

impl GridSel {
    /// The block size for a `w × h` footprint.
    pub fn factor(self, w: usize, h: usize) -> usize {
        match self {
            GridSel::Auto => auto_factor(w, h, CELL_CAP),
            GridSel::Fixed(f) => f.max(finest_factor(w, h)),
        }
    }
}

/// The finest of [`FACTORS`] whose grid over a `w × h` footprint stays within
/// [`POINTS_MAX`] points (the coarsest when none does).
pub fn finest_factor(w: usize, h: usize) -> usize {
    FACTORS
        .into_iter()
        .find(|&f| {
            let [gw, gh] = grid_dims(w, h, f);
            gw * gh <= POINTS_MAX
        })
        .unwrap_or(FACTORS[FACTORS.len() - 1])
}

/// The view: orbit angles (degrees), Z scale, zoom about the pane centre and a
/// pan (points).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Camera {
    pub az: f32,
    pub el: f32,
    pub z: f32,
    pub zoom: f32,
    pub pan: Vec2,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            az: 35.0,
            el: 32.0,
            z: 0.55,
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }
}

impl Camera {
    /// A drag of `d` points: horizontal turns the azimuth (wrapping), vertical
    /// tilts the elevation (clamped to `±EL_MAX`: under the surface too).
    pub fn orbit(&mut self, d: Vec2) {
        self.az = (self.az - d.x * 0.4).rem_euclid(360.0);
        self.el = (self.el + d.y * 0.3).clamp(-EL_MAX, EL_MAX);
    }

    /// Back to the default angles, Z and a fitted view.
    pub fn reset(&mut self) {
        *self = Camera::default();
    }
}

/// A Surface pane's options — all set from its HUD (the form only picks the
/// source; the surface always covers the whole frame the source shows, its
/// heights the raw values). All of it rides the view command
/// ([`SurfaceOpts::token`]).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SurfaceOpts {
    pub grid: GridSel,
    pub cell: CellValue,
    /// Heights relative to the mean: the mean is the base plane (z = 0) and
    /// values below it go down — negative outliers show (best seen from
    /// under the surface).
    pub centred: bool,
    /// Heights upside down ([`Cells::invert`]): low values stand up — a dip
    /// or a dark feature reads as a peak.
    pub inverted: bool,
    pub camera: Camera,
}

impl Default for SurfaceOpts {
    fn default() -> Self {
        Self {
            grid: GridSel::Auto,
            cell: CellValue::Mean,
            centred: false,
            inverted: false,
            camera: Camera::default(),
        }
    }
}

impl SurfaceOpts {
    /// The options that differ from the defaults, as the comma-separated tail
    /// of a `compute:surface:<src>:<opts>` token (empty when all are default).
    /// Words: `max` / `min`, `centred`, `inv`, `g4` / `g8` / `g16`, and the camera's
    /// `az` / `el` / `z` / `zm` / `px` / `py` numbers.
    pub fn token(&self) -> String {
        let d = SurfaceOpts::default();
        let mut w: Vec<String> = Vec::new();
        match self.cell {
            CellValue::Mean => {}
            CellValue::Max => w.push("max".into()),
            CellValue::Min => w.push("min".into()),
        }
        if self.centred {
            w.push("centred".into());
        }
        if self.inverted {
            w.push("inv".into());
        }
        if let GridSel::Fixed(f) = self.grid {
            w.push(format!("g{f}"));
        }
        let (c, dc) = (self.camera, d.camera);
        let num = |v: f32| {
            let s = format!("{v:.2}");
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        };
        for (key, v, dv) in [
            ("az", c.az, dc.az),
            ("el", c.el, dc.el),
            ("z", c.z, dc.z),
            ("zm", c.zoom, dc.zoom),
            ("px", c.pan.x, dc.pan.x),
            ("py", c.pan.y, dc.pan.y),
        ] {
            if (v - dv).abs() > 0.005 {
                w.push(format!("{key}{}", num(v)));
            }
        }
        w.join(",")
    }

    /// Parse a [`token`](Self::token) tail. Unknown or malformed words are
    /// ignored, so a hand-edited command still replays what it can — an older
    /// command's `wire` / `ridges` look, `lut` heights, `zone` region and
    /// `fr<N>` pinned frame included (the surface is always shaded, raw,
    /// whole-frame and following now).
    pub fn parse(s: &str) -> SurfaceOpts {
        let mut o = SurfaceOpts::default();
        for word in s.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            let word = word.to_ascii_lowercase();
            let num = |p: &str| word.strip_prefix(p).and_then(|v| v.parse::<f32>().ok());
            match word.as_str() {
                "mean" => o.cell = CellValue::Mean,
                "max" => o.cell = CellValue::Max,
                "min" => o.cell = CellValue::Min,
                "centred" | "centered" => o.centred = true,
                "inv" | "inverted" => o.inverted = true,
                _ => {
                    if let Some(v) = num("zm") {
                        o.camera.zoom = v.clamp(0.05, 50.0);
                    } else if let Some(v) = num("az") {
                        o.camera.az = v.rem_euclid(360.0);
                    } else if let Some(v) = num("el") {
                        o.camera.el = v.clamp(-EL_MAX, EL_MAX);
                    } else if let Some(v) = num("z") {
                        o.camera.z = v.clamp(*Z_RANGE.start(), *Z_RANGE.end());
                    } else if let Some(v) = num("px") {
                        o.camera.pan.x = v;
                    } else if let Some(v) = num("py") {
                        o.camera.pan.y = v;
                    } else if let Some(f) = word.strip_prefix('g').and_then(|v| v.parse().ok()) {
                        if FACTORS.contains(&f) {
                            o.grid = GridSel::Fixed(f);
                        }
                    }
                }
            }
        }
        o
    }
}

/// The smallest power-of-two block size whose grid over a `w × h` footprint
/// has at most `cap` points (1 for anything already that small).
pub fn auto_factor(w: usize, h: usize, cap: usize) -> usize {
    let mut f = 1;
    while w.div_ceil(f) * h.div_ceil(f) > cap.max(1) {
        f *= 2;
    }
    f
}

/// Grid points across a `w × h` footprint at block size `f` (a partial last
/// block still counts).
pub fn grid_dims(w: usize, h: usize, f: usize) -> [usize; 2] {
    [w.div_ceil(f.max(1)).max(1), h.div_ceil(f.max(1)).max(1)]
}

/// Where a grid sits on its source: `dims` points, each the mean of one
/// `factor`-square block of the `size` footprint at `origin` (source pixels).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Geom {
    pub dims: [usize; 2],
    pub factor: usize,
    pub origin: [usize; 2],
    pub size: [usize; 2],
}

impl Geom {
    /// Centre of block `g` along `axis`, in footprint pixels (a partial last
    /// block's own centre, not a whole block's).
    fn centre(&self, axis: usize, g: usize) -> f32 {
        let f = self.factor;
        let a = g * f;
        let b = ((g + 1) * f).min(self.size[axis]);
        (a + b) as f32 / 2.0
    }

    /// The footprint coordinate of fractional grid coordinate `g` along `axis`.
    fn coord(&self, axis: usize, g: f32) -> f32 {
        let n = self.dims[axis];
        if n < 2 {
            return self.centre(axis, 0);
        }
        let g = g.clamp(0.0, (n - 1) as f32);
        let i = (g.floor() as usize).min(n - 2);
        let t = g - i as f32;
        self.centre(axis, i) * (1.0 - t) + self.centre(axis, i + 1) * t
    }

    /// The fractional grid coordinate of footprint coordinate `p` along `axis`
    /// (the inverse of [`coord`](Self::coord), clamped to the grid).
    fn grid_of(&self, axis: usize, p: f32) -> f32 {
        let n = self.dims[axis];
        if n < 2 {
            return 0.0;
        }
        let mut i = 0;
        while i + 2 < n && p >= self.centre(axis, i + 1) {
            i += 1;
        }
        let (a, b) = (self.centre(axis, i), self.centre(axis, i + 1));
        let t = if b > a { (p - a) / (b - a) } else { 0.0 };
        (i as f32 + t).clamp(0.0, (n - 1) as f32)
    }

    /// World x/y of grid point `(gx, gy)` (fractional allowed): footprint
    /// pixels, centred on the footprint's middle.
    pub fn world(&self, gx: f32, gy: f32) -> [f32; 2] {
        [
            self.coord(0, gx) - self.size[0] as f32 / 2.0,
            self.coord(1, gy) - self.size[1] as f32 / 2.0,
        ]
    }

    /// The source pixel under fractional grid coordinate `(gx, gy)`.
    pub fn pixel(&self, gx: f32, gy: f32) -> [usize; 2] {
        let px = |axis: usize, g: f32| {
            let p = self.coord(axis, g).floor().max(0.0) as usize;
            self.origin[axis] + p.min(self.size[axis].saturating_sub(1))
        };
        [px(0, gx), px(1, gy)]
    }

    /// The fractional grid coordinate of source pixel `(x, y)`'s centre, or
    /// `None` when it lies outside the footprint.
    pub fn grid_of_pixel(&self, x: f32, y: f32) -> Option<[f32; 2]> {
        let (fx, fy) = (x - self.origin[0] as f32, y - self.origin[1] as f32);
        if fx < 0.0 || fy < 0.0 || fx >= self.size[0] as f32 || fy >= self.size[1] as f32 {
            return None;
        }
        let (cx, cy) = (fx.floor() + 0.5, fy.floor() + 0.5);
        Some([self.grid_of(0, cx), self.grid_of(1, cy)])
    }
}

/// A frame reduced to one value per block: what the heights and colours are
/// built from.
pub struct Grid {
    pub geom: Geom,
    /// Per grid point (row-major): the block's value — its mean, max or min
    /// ([`CellValue`]); luminance for an RGB source — over its finite pixels;
    /// NaN when it has none (a hole).
    pub lum: Vec<f32>,
    /// Per-channel values of an RGB source (for its colours): the block's
    /// channel means, or the extreme pixel's own channels. `None` for a
    /// single-channel source.
    pub rgb: Option<Vec<[f32; 3]>>,
    /// Under Max / Min, the source pixel each point's value came from — what
    /// the probe reports, so it lands on the anomaly itself. `None` for Mean.
    pub at: Option<Vec<[u32; 2]>>,
    /// The mean over every finite pixel of the footprint (luminance for RGB):
    /// the base plane of a centred surface.
    pub mean: f32,
}

impl Grid {
    /// The source pixel the probe reports at fractional grid coordinate
    /// `(gx, gy)`, and the grid position its dot sits at: under Mean the pixel
    /// right there; under Max / Min the extreme pixel of the nearest point,
    /// with the dot snapped onto that point.
    pub fn probe(&self, gx: f32, gy: f32) -> ([usize; 2], [f32; 2]) {
        match &self.at {
            Some(at) => {
                let [gw, gh] = self.geom.dims;
                let (x, y) = (
                    (gx.round().max(0.0) as usize).min(gw - 1),
                    (gy.round().max(0.0) as usize).min(gh - 1),
                );
                let [px, py] = at[y * gw + x];
                ([px as usize, py as usize], [x as f32, y as f32])
            }
            None => (self.geom.pixel(gx, gy), [gx, gy]),
        }
    }
}

/// One block's reduction: what [`build_grid`] keeps of it.
#[derive(Clone, Copy)]
struct Block {
    /// Channel means (only `[0]` for a single-channel frame) and their luminance.
    mean: [f32; 3],
    lum: f32,
    /// The extreme pixel's luminance, channels and position (Max / Min only).
    ext: f32,
    ext_ch: [f32; 3],
    ext_at: [u32; 2],
    /// Luminance sum and count, for the footprint's mean.
    sum: f64,
    n: u32,
}

/// Reduce `frame` over `region` (`[x, y, w, h]`, clamped to the frame) to one
/// value per `factor`-square block — its `cell` value. A pixel with a NaN or
/// ±∞ sample is left out; a block with none left is a hole (NaN). Rows run in
/// parallel.
pub fn build_grid(frame: &FrameData, region: [usize; 4], factor: usize, cell: CellValue) -> Grid {
    let [fw, fh] = frame.size;
    let x = region[0].min(fw.saturating_sub(1));
    let y = region[1].min(fh.saturating_sub(1));
    let w = region[2].min(fw - x).max(1);
    let h = region[3].min(fh - y).max(1);
    let factor = factor.max(1);
    let geom = Geom {
        dims: grid_dims(w, h, factor),
        factor,
        origin: [x, y],
        size: [w, h],
    };
    let cc = frame.color_channels();
    let max = cell == CellValue::Max;
    let blocks = match &frame.samples {
        Samples::U8(v) => blocks(v, frame, &geom, max),
        Samples::U16(v) => blocks(v, frame, &geom, max),
        Samples::F32(v) => blocks(v, frame, &geom, max),
    };
    let (sum, n) = blocks
        .iter()
        .fold((0f64, 0u64), |(s, n), b| (s + b.sum, n + b.n as u64));
    let mean = if n > 0 { (sum / n as f64) as f32 } else { 0.0 };
    let extreme = cell != CellValue::Mean;
    Grid {
        geom,
        lum: blocks
            .iter()
            .map(|b| if extreme { b.ext } else { b.lum })
            .collect(),
        rgb: (cc == 3).then(|| {
            blocks
                .iter()
                .map(|b| if extreme { b.ext_ch } else { b.mean })
                .collect()
        }),
        at: extreme.then(|| blocks.iter().map(|b| b.ext_at).collect()),
        mean,
    }
}

/// Each grid point's colour read from `rgba`, a rendered 8-bit display image
/// of the whole source frame (`width` pixels wide, 4 bytes a pixel) — what a
/// Surface shows when its source runs the proprietary operators, whose output
/// no tone curve describes. Under Mean a point is the average of its block's
/// pixels; under Max / Min, the colour of the extreme pixel itself (`at`),
/// as its height is that pixel's value.
pub fn colors_from_display(grid: &Grid, rgba: &[u8], width: usize) -> Vec<Color32> {
    let g = &grid.geom;
    let [gw, gh] = g.dims;
    let px = |x: usize, y: usize| -> [u8; 3] {
        let o = (y * width + x) * 4;
        match rgba.get(o..o + 3) {
            Some(c) => [c[0], c[1], c[2]],
            None => [0; 3],
        }
    };
    if let Some(at) = &grid.at {
        return at
            .iter()
            .map(|&[x, y]| {
                let [r, gg, b] = px(x as usize, y as usize);
                Color32::from_rgb(r, gg, b)
            })
            .collect();
    }
    let f = g.factor;
    (0..gw * gh)
        .into_par_iter()
        .map(|k| {
            let (bx, by) = (k % gw, k / gw);
            let x0 = g.origin[0] + bx * f;
            let y0 = g.origin[1] + by * f;
            let x1 = g.origin[0] + ((bx + 1) * f).min(g.size[0]);
            let y1 = g.origin[1] + ((by + 1) * f).min(g.size[1]);
            let mut sum = [0u64; 3];
            for y in y0..y1 {
                for x in x0..x1 {
                    let c = px(x, y);
                    for i in 0..3 {
                        sum[i] += c[i] as u64;
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)).max(1) as u64;
            let avg = |i: usize| ((sum[i] + n / 2) / n) as u8;
            Color32::from_rgb(avg(0), avg(1), avg(2))
        })
        .collect()
}

/// Every block's [`Block`]; the extreme tracked is the max when `max`, else
/// the min.
fn blocks<T: Copy + Into<f32> + Sync>(
    v: &[T],
    frame: &FrameData,
    g: &Geom,
    max: bool,
) -> Vec<Block> {
    let (stride, ch, cc) = (frame.size[0], frame.channels, frame.color_channels());
    let [gw, gh] = g.dims;
    let f = g.factor;
    let rows: Vec<Vec<Block>> = (0..gh)
        .into_par_iter()
        .map(|gy| {
            let y0 = g.origin[1] + gy * f;
            let y1 = (g.origin[1] + ((gy + 1) * f).min(g.size[1])).max(y0 + 1);
            (0..gw)
                .map(|gx| {
                    let x0 = g.origin[0] + gx * f;
                    let x1 = (g.origin[0] + ((gx + 1) * f).min(g.size[0])).max(x0 + 1);
                    let mut sum = [0f64; 3];
                    let mut lsum = 0f64;
                    let mut n = 0u32;
                    let mut ext = f32::NAN;
                    let mut ext_ch = [f32::NAN; 3];
                    let mut ext_at = [x0 as u32, y0 as u32];
                    for yy in y0..y1 {
                        let row = yy * stride;
                        for xx in x0..x1 {
                            let base = (row + xx) * ch;
                            let mut px = [0f32; 3];
                            for (c, p) in px.iter_mut().enumerate().take(cc) {
                                *p = v[base + c].into();
                            }
                            if !px[..cc].iter().all(|s| s.is_finite()) {
                                continue;
                            }
                            let l = if cc == 3 {
                                0.2126 * px[0] + 0.7152 * px[1] + 0.0722 * px[2]
                            } else {
                                px[0]
                            };
                            for c in 0..cc {
                                sum[c] += px[c] as f64;
                            }
                            lsum += l as f64;
                            n += 1;
                            let better = if max { l > ext } else { l < ext };
                            if ext.is_nan() || better {
                                ext = l;
                                ext_ch = px;
                                ext_at = [xx as u32, yy as u32];
                            }
                        }
                    }
                    let m = |c: usize| {
                        if n > 0 {
                            (sum[c] / n as f64) as f32
                        } else {
                            f32::NAN
                        }
                    };
                    Block {
                        mean: [m(0), m(1), m(2)],
                        lum: if n > 0 {
                            (lsum / n as f64) as f32
                        } else {
                            f32::NAN
                        },
                        ext,
                        ext_ch,
                        ext_at,
                        sum: lsum,
                        n,
                    }
                })
                .collect()
        })
        .collect();
    rows.into_iter().flatten().collect()
}

/// A grid toned for display: per point, its height (`0..=1`; `-1..=1` when
/// centred; NaN = hole) and its base colour (the source's tone, before
/// lighting).
pub struct Cells {
    pub h: Vec<f32>,
    pub base: Vec<Color32>,
}

impl Cells {
    /// Turn the heights upside down (**Invert Z**): the highest value lies on
    /// the base plane and the lowest at the top — `1 − h`, or `−h` centred, so
    /// the surface keeps its range and holes stay holes.
    pub fn invert(&mut self, centred: bool) {
        for h in &mut self.h {
            *h = if centred { -*h } else { 1.0 - *h };
        }
    }
}

/// Heights and base colours of `grid` under the source pane's tone `curve` (and
/// `palette` when its Colormap tone applies). Heights are the raw values
/// normalised to `extent` (`[lo, hi]` — the frame's, or the global one); a flat
/// extent gives a flat plane at 0 rather than dividing by zero.
///
/// `centred` measures from the footprint's mean instead: the mean is 0 and
/// the farther side of the extent from it is ±1, so values above and below
/// the mean keep one scale.
pub fn tone_cells(
    grid: &Grid,
    curve: Curve,
    palette: Option<&[[u8; 3]; 256]>,
    extent: (f32, f32),
    centred: bool,
) -> Cells {
    let map = curve.map_u8();
    let (lo, hi) = extent;
    let (base, span) = if centred {
        let m = grid.mean;
        (m, (hi - m).max(m - lo))
    } else {
        (lo, hi - lo)
    };
    let (min_h, max_h) = if centred { (-1.0, 1.0) } else { (0.0, 1.0) };
    let h = grid
        .lum
        .iter()
        .map(|&v| {
            if !v.is_finite() {
                return f32::NAN;
            }
            if span > 0.0 && span.is_finite() {
                ((v - base) / span).clamp(min_h, max_h)
            } else {
                0.0
            }
        })
        .collect();
    let base = match &grid.rgb {
        Some(rgb) => rgb
            .iter()
            .map(|m| Color32::from_rgb(map(m[0]), map(m[1]), map(m[2])))
            .collect(),
        None => grid
            .lum
            .iter()
            .map(|&v| {
                let g = map(v);
                match palette {
                    Some(p) => {
                        let [r, gg, b] = p[g as usize];
                        Color32::from_rgb(r, gg, b)
                    }
                    None => Color32::from_gray(g),
                }
            })
            .collect(),
    };
    Cells { h, base }
}

/// The camera fitted to a pane: maps world points (footprint pixels, z up) to
/// the screen. Orthographic — rotate by the azimuth about z, tilt by the
/// elevation: `sx = xr`, `sy = yr·sin(el) − z·cos(el)`, depth `yr` (larger =
/// nearer the viewer).
#[derive(Clone, Copy, Debug)]
pub struct Projector {
    ca: f32,
    sa: f32,
    ce: f32,
    se: f32,
    /// Screen points per world unit.
    pub scale: f32,
    /// Screen position of the world origin (the footprint's middle at z = 0).
    origin: Pos2,
    /// World height of a full-scale (`h = 1`) point.
    pub zw: f32,
    /// The lowest height (`h`) the surface reaches: 0, or −1 when centred.
    pub h_min: f32,
}

impl Projector {
    /// `cam` looking at a `size` footprint, fitted to `rect` with a margin.
    /// The fit reads only the footprint's half-diagonal and the elevation, never
    /// the azimuth: turning the surface never resizes it (it spans at most the
    /// diagonal across, whatever the angle), and only a tilt refits it.
    /// `centred` makes room for heights down to −1 (and for looking from
    /// below, where the elevation is negative).
    pub fn new(cam: &Camera, rect: Rect, size: [usize; 2], centred: bool) -> Self {
        let (sa, ca) = cam.az.to_radians().sin_cos();
        let (se, ce) = cam.el.to_radians().sin_cos();
        let (w, h) = (size[0].max(1) as f32, size[1].max(1) as f32);
        let zw = cam.z * 0.5 * w.max(h);
        let half_diag = ((w / 2.0).powi(2) + (h / 2.0).powi(2)).sqrt();
        let h_min = if centred { -1.0 } else { 0.0 };
        // Across: the diagonal. Down: the diagonal foreshortened by the tilt,
        // plus the full height range seen at it.
        let across = 2.0 * half_diag;
        let down = 2.0 * half_diag * se.abs() + (1.0 - h_min) * zw * ce;
        let fit = (rect.width().max(1.0) / across).min(rect.height().max(1.0) / down);
        let scale = 0.92 * fit * cam.zoom;
        let c = rect.center() + cam.pan;
        // Centre the box's middle (half its height range) on the pane.
        let mid = (1.0 + h_min) / 2.0 * zw;
        let origin = Pos2::new(c.x, c.y + scale * mid * ce);
        Self {
            ca,
            sa,
            ce,
            se,
            scale,
            origin,
            zw,
            h_min,
        }
    }

    /// Screen position of world point `(x, y, z)`.
    #[inline]
    pub fn project(&self, x: f32, y: f32, z: f32) -> Pos2 {
        let xr = x * self.ca - y * self.sa;
        let yr = x * self.sa + y * self.ca;
        Pos2::new(
            self.origin.x + self.scale * xr,
            self.origin.y + self.scale * (yr * self.se - z * self.ce),
        )
    }

    /// Whether the camera is under the base plane (negative elevation).
    pub fn is_below(&self) -> bool {
        self.se < 0.0
    }

    /// View depth of world `(x, y)`: larger is nearer the viewer.
    #[inline]
    pub fn depth(&self, x: f32, y: f32) -> f32 {
        x * self.sa + y * self.ca
    }

    /// The world x, y and z unit axes as screen directions (unscaled) — the
    /// orbit indicator.
    pub fn axes(&self) -> [Vec2; 3] {
        [
            Vec2::new(self.ca, self.sa * self.se),
            Vec2::new(-self.sa, self.ca * self.se),
            Vec2::new(0.0, -self.ce),
        ]
    }

    /// The light (unit vector toward it, world frame): fixed in the *view* at
    /// the upper-left, slightly toward the viewer — `(−0.5, up 0.6, 0.62)`.
    /// From below (centred), the mirror image through the base plane of the
    /// light seen from as far above, so the underside is lit as the top is —
    /// a view-fixed light keeps coming from above at a shallow angle under the
    /// surface, leaving the underside on its ambient alone.
    fn light(&self) -> [f32; 3] {
        // In the rotated frame (xr, yr, z): screen-right is (1, 0, 0), screen-up
        // (0, −sin el, cos el) and toward-viewer (0, cos el, sin el) — here at
        // |el|, then z mirrored when below.
        let se = self.se.abs();
        let xr = -0.5;
        let yr = -0.6 * se + 0.62 * self.ce;
        let z = (0.6 * self.ce + 0.62 * se) * self.se.signum();
        let x = xr * self.ca + yr * self.sa;
        let y = -xr * self.sa + yr * self.ca;
        let n = (x * x + y * y + z * z).sqrt();
        [x / n, y / n, z / n]
    }

    /// Unit vector toward the viewer, world frame — whose side of a cell is
    /// seen (from below, its underside).
    fn toward_viewer(&self) -> [f32; 3] {
        // (0, cos el, sin el) in the rotated frame.
        [self.ce * self.sa, self.ce * self.ca, self.se]
    }
}

/// Which way each grid axis runs so the first cell drawn is the farthest from
/// the camera: `(x ascending, y ascending)`. Only the azimuth's quadrant
/// matters — the far corner is the one of least depth.
pub fn far_first(az_deg: f32) -> (bool, bool) {
    let (sa, ca) = az_deg.to_radians().sin_cos();
    (sa >= 0.0, ca >= 0.0)
}

/// `0..n` in the direction `asc` says.
fn run(n: usize, asc: bool) -> Box<dyn Iterator<Item = usize>> {
    if asc {
        Box::new(0..n)
    } else {
        Box::new((0..n).rev())
    }
}

/// The cells of a `cols × rows` cell grid in painter's order for azimuth
/// `az_deg` — back to front, rows outer.
pub fn cell_order(cols: usize, rows: usize, az_deg: f32) -> impl Iterator<Item = (usize, usize)> {
    let (xa, ya) = far_first(az_deg);
    run(rows, ya).flat_map(move |cy| run(cols, xa).map(move |cx| (cx, cy)))
}

/// Every grid point's screen position (NaN for a hole), as the camera sees it.
pub struct Projected {
    pub dims: [usize; 2],
    pub pts: Vec<Pos2>,
    /// The azimuth the points were projected at (picking walks cells in the
    /// reverse of its painter's order).
    pub az: f32,
}

/// Project every grid point.
pub fn project_grid(geom: &Geom, cells: &Cells, proj: &Projector, az: f32) -> Projected {
    let [gw, gh] = geom.dims;
    let mut pts = vec![Pos2::new(f32::NAN, f32::NAN); gw * gh];
    if gw > 0 {
        pts.par_chunks_mut(gw).enumerate().for_each(|(gy, row)| {
            for (gx, p) in row.iter_mut().enumerate() {
                let h = cells.h[gy * gw + gx];
                if h.is_finite() {
                    let [x, y] = geom.world(gx as f32, gy as f32);
                    *p = proj.project(x, y, h * proj.zw);
                }
            }
        });
    }
    Projected {
        dims: geom.dims,
        pts,
        az,
    }
}

/// `col` scaled by `s` (`0..=1`), opaque.
fn shade(col: Color32, s: f32) -> Color32 {
    let m = |c: u8| (c as f32 * s).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(m(col.r()), m(col.g()), m(col.b()))
}

fn quad(mesh: &mut Mesh, p: [Pos2; 4], col: [Color32; 4]) {
    let i = mesh.vertices.len() as u32;
    for k in 0..4 {
        mesh.vertices.push(Vertex {
            pos: p[k],
            uv: WHITE_UV,
            color: col[k],
        });
    }
    mesh.indices
        .extend_from_slice(&[i, i + 1, i + 2, i, i + 2, i + 3]);
}

/// Grid indices `0..n` every `step`, always ending on the last.
fn lattice(n: usize, step: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).step_by(step.max(1)).collect();
    if v.last() != Some(&(n - 1)) {
        v.push(n - 1);
    }
    v
}

/// The painted surface, back to front, as one mesh: every cell a lit quad.
///
/// `stride` > 1 draws a coarser grid (every `stride`-th point) — the lighter
/// mesh an orbit falls back to when a full one would miss the frame budget.
pub fn build_mesh(
    geom: &Geom,
    cells: &Cells,
    projected: &Projected,
    proj: &Projector,
    stride: usize,
) -> Mesh {
    let [gw, gh] = geom.dims;
    if gw < 2 || gh < 2 {
        return Mesh::default();
    }
    let at = |gx: usize, gy: usize| gy * gw + gx;
    let pt = |gx: usize, gy: usize| projected.pts[at(gx, gy)];
    let ok = |gx: usize, gy: usize| cells.h[at(gx, gy)].is_finite();
    let xs = lattice(gw, stride);
    let ys = lattice(gh, stride);
    let light = proj.light();
    let eye = proj.toward_viewer();
    let dot3 = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (cols, rows) = (xs.len() - 1, ys.len() - 1);
    // Rows are the outer loop of the painter's order, so each row is built on
    // its own (in parallel) and the rows appended in that order.
    let (xa, ya) = far_first(projected.az);
    let row_order: Vec<usize> = run(rows, ya).collect();
    let row_mesh = |cy: usize| {
        let mut mesh = Mesh::default();
        mesh.reserve_vertices(cols * 4);
        mesh.reserve_triangles(cols * 2);
        for cx in run(cols, xa) {
            let (x0, x1, y0, y1) = (xs[cx], xs[cx + 1], ys[cy], ys[cy + 1]);
            if !(ok(x0, y0) && ok(x1, y0) && ok(x1, y1) && ok(x0, y1)) {
                continue; // a hole: not drawn
            }
            let p = [pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)];
            // Lambert on the cell's normal (from its diagonals), turned to the
            // side the viewer sees — the underside, from below.
            let w = |gx: usize, gy: usize| {
                let [x, y] = geom.world(gx as f32, gy as f32);
                [x, y, cells.h[at(gx, gy)] * proj.zw]
            };
            let (a, b, c, d) = (w(x0, y0), w(x1, y0), w(x1, y1), w(x0, y1));
            let d1 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let d2 = [d[0] - b[0], d[1] - b[1], d[2] - b[2]];
            let mut n = [
                d1[1] * d2[2] - d1[2] * d2[1],
                d1[2] * d2[0] - d1[0] * d2[2],
                d1[0] * d2[1] - d1[1] * d2[0],
            ];
            if dot3(n, eye) < 0.0 {
                n = [-n[0], -n[1], -n[2]];
            }
            let len = dot3(n, n).sqrt();
            let dot = if len > 0.0 {
                dot3(n, light) / len
            } else {
                light[2]
            };
            let s = 0.4 + 0.6 * dot.max(0.0);
            let col = |gx, gy| shade(cells.base[at(gx, gy)], s);
            quad(
                &mut mesh,
                p,
                [col(x0, y0), col(x1, y0), col(x1, y1), col(x0, y1)],
            );
        }
        mesh
    };
    let parts: Vec<Mesh> = row_order.into_par_iter().map(row_mesh).collect();
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(parts.iter().map(|m| m.vertices.len()).sum());
    mesh.reserve_triangles(parts.iter().map(|m| m.indices.len() / 3).sum());
    for part in parts {
        mesh.append(part);
    }
    mesh
}

/// The surface point under `pos`, front-most first: `(gx, gy)` fractional grid
/// coordinates, or `None` off the surface. Cells are tested in the reverse of
/// the painter's order, each as the two triangles the mesh draws.
pub fn pick(projected: &Projected, pos: Pos2) -> Option<[f32; 2]> {
    let [gw, gh] = projected.dims;
    if gw < 2 || gh < 2 {
        return None;
    }
    let order: Vec<(usize, usize)> = cell_order(gw - 1, gh - 1, projected.az).collect();
    let pt = |gx: usize, gy: usize| projected.pts[gy * gw + gx];
    for &(cx, cy) in order.iter().rev() {
        let p = [
            pt(cx, cy),
            pt(cx + 1, cy),
            pt(cx + 1, cy + 1),
            pt(cx, cy + 1),
        ];
        if p.iter().any(|q| !q.x.is_finite()) {
            continue;
        }
        let (min_x, max_x) = p
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q.x), b.max(q.x)));
        let (min_y, max_y) = p
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q.y), b.max(q.y)));
        if pos.x < min_x || pos.x > max_x || pos.y < min_y || pos.y > max_y {
            continue;
        }
        // Triangle (00, 10, 11): local (u, v) = (b + c, c); (00, 11, 01): (b, b + c).
        if let Some((b, c)) = bary(p[0], p[1], p[2], pos) {
            return Some([cx as f32 + b + c, cy as f32 + c]);
        }
        if let Some((b, c)) = bary(p[0], p[2], p[3], pos) {
            return Some([cx as f32 + b, cy as f32 + b + c]);
        }
    }
    None
}

/// Barycentric weights `(β, γ)` of `p` in triangle `abc` (for `b` and `c`),
/// when `p` is inside it (edges included).
fn bary(a: Pos2, b: Pos2, c: Pos2, p: Pos2) -> Option<(f32, f32)> {
    let (v0, v1, v2) = (b - a, c - a, p - a);
    let den = v0.x * v1.y - v1.x * v0.y;
    if den.abs() < 1e-9 {
        return None;
    }
    let beta = (v2.x * v1.y - v1.x * v2.y) / den;
    let gamma = (v0.x * v2.y - v2.x * v0.y) / den;
    const E: f32 = -1e-4;
    (beta >= E && gamma >= E && beta + gamma <= 1.0 - E).then_some((beta.max(0.0), gamma.max(0.0)))
}

/// Height (`h`, as [`Cells`]) at fractional grid coordinate `(gx, gy)`, interpolated on
/// the same two triangles per cell the mesh draws (so a probe sits exactly on
/// the painted surface). `None` on a hole.
pub fn height_at(geom: &Geom, cells: &Cells, gx: f32, gy: f32) -> Option<f32> {
    let [gw, gh] = geom.dims;
    let h = |x: usize, y: usize| cells.h[y * gw + x];
    if gw < 2 || gh < 2 {
        let v = h(0, 0);
        return v.is_finite().then_some(v);
    }
    let gx = gx.clamp(0.0, (gw - 1) as f32);
    let gy = gy.clamp(0.0, (gh - 1) as f32);
    let (cx, cy) = ((gx as usize).min(gw - 2), (gy as usize).min(gh - 2));
    let (u, v) = (gx - cx as f32, gy - cy as f32);
    let (h00, h10, h11, h01) = (h(cx, cy), h(cx + 1, cy), h(cx + 1, cy + 1), h(cx, cy + 1));
    let z = if u >= v {
        h00 + u * (h10 - h00) + v * (h11 - h10)
    } else {
        h00 + v * (h01 - h00) + u * (h11 - h01)
    };
    z.is_finite().then_some(z)
}

/// Screen position of the surface at fractional grid coordinate `(gx, gy)`.
pub fn surface_point(
    geom: &Geom,
    cells: &Cells,
    proj: &Projector,
    gx: f32,
    gy: f32,
) -> Option<Pos2> {
    let z = height_at(geom, cells, gx, gy)?;
    let [x, y] = geom.world(gx, gy);
    Some(proj.project(x, y, z * proj.zw))
}

/// The outline of `zone` (a polygon in source pixels — a rectangle turned
/// as the source pane shows it) draped over the surface: clipped to the
/// footprint, each edge sampled once per grid step, at the surface's height.
/// Empty when the zone misses the footprint.
pub fn drape(geom: &Geom, cells: &Cells, proj: &Projector, zone: &[Pos2]) -> Vec<Pos2> {
    let (ox, oy) = (geom.origin[0] as f32, geom.origin[1] as f32);
    let (w, h) = (geom.size[0] as f32, geom.size[1] as f32);
    let poly = clip_to_rect(
        zone,
        Rect::from_min_size(Pos2::new(ox, oy), Vec2::new(w, h)),
    );
    if poly.len() < 3 {
        return Vec::new();
    }
    let step = geom.factor as f32;
    let mut out = Vec::new();
    for (i, &a) in poly.iter().enumerate() {
        let b = poly[(i + 1) % poly.len()];
        let n = ((b - a).length() / step).ceil().max(1.0) as usize;
        for k in 0..n {
            let p = a + (b - a) * (k as f32 / n as f32);
            // Footprint coordinate (not a pixel centre): the outline runs
            // along pixel edges.
            let gx = geom.grid_of(0, (p.x - ox).clamp(0.0, w));
            let gy = geom.grid_of(1, (p.y - oy).clamp(0.0, h));
            let z = height_at(geom, cells, gx, gy).unwrap_or(0.0);
            let [wx, wy] = [p.x - ox - w / 2.0, p.y - oy - h / 2.0];
            out.push(proj.project(wx, wy, z * proj.zw));
        }
    }
    if let Some(&first) = out.first() {
        out.push(first);
    }
    out
}

/// Convex polygon `poly` clipped to `r` (Sutherland–Hodgman, one side at a
/// time). Fewer than three points when nothing is left.
fn clip_to_rect(poly: &[Pos2], r: Rect) -> Vec<Pos2> {
    // Each side as a signed distance, inside where it is not negative.
    let sides: [fn(Pos2, Rect) -> f32; 4] = [
        |p, r| p.x - r.min.x,
        |p, r| r.max.x - p.x,
        |p, r| p.y - r.min.y,
        |p, r| r.max.y - p.y,
    ];
    let mut pts = poly.to_vec();
    for dist in sides {
        if pts.is_empty() {
            break;
        }
        let mut next = Vec::with_capacity(pts.len() + 1);
        for (i, &a) in pts.iter().enumerate() {
            let b = pts[(i + 1) % pts.len()];
            let (da, db) = (dist(a, r), dist(b, r));
            if da >= 0.0 {
                next.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                next.push(a + (b - a) * (da / (da - db)));
            }
        }
        pts = next;
    }
    pts
}

/// The footprint's corners at z = 0 (world), in order around it.
pub fn plate(geom: &Geom) -> [[f32; 2]; 4] {
    let (w, h) = (geom.size[0] as f32 / 2.0, geom.size[1] as f32 / 2.0);
    [[-w, -h], [w, -h], [w, h], [-w, h]]
}

/// Thousands grouped with a space (`2 560`), as the axis labels and probe read.
pub fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn mono_u16(w: usize, h: usize, f: impl Fn(usize, usize) -> u16) -> FrameData {
        let v = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect();
        FrameData::new([w, h], 1, Samples::U16(v))
    }

    fn cam(az: f32, el: f32) -> Camera {
        Camera {
            az,
            el,
            ..Camera::default()
        }
    }

    /// The painter's order starts at the corner farthest from the camera, ends
    /// at the nearest, and never draws a cell before one behind it along
    /// either axis — checked against an explicit depth sort, in every azimuth
    /// quadrant (and on its boundaries).
    #[test]
    fn back_to_front_order_matches_a_depth_sort() {
        let geom = Geom {
            dims: [7, 5],
            factor: 1,
            origin: [0, 0],
            size: [7, 5],
        };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0));
        for az in [
            10.0, 35.0, 100.0, 170.0, 200.0, 260.0, 300.0, 350.0, 0.0, 90.0, 180.0, 270.0,
        ] {
            let proj = Projector::new(&cam(az, 40.0), rect, geom.size, false);
            let (cols, rows) = (geom.dims[0] - 1, geom.dims[1] - 1);
            let depth = |(cx, cy): (usize, usize)| {
                let [x, y] = geom.world(cx as f32 + 0.5, cy as f32 + 0.5);
                proj.depth(x, y)
            };
            let order: Vec<(usize, usize)> = cell_order(cols, rows, az).collect();
            assert_eq!(order.len(), cols * rows);
            let mut sorted = order.clone();
            sorted.sort_by(|a, b| depth(*a).total_cmp(&depth(*b)));
            let eps = 1e-3;
            assert!(
                (depth(order[0]) - depth(sorted[0])).abs() < eps,
                "az {az}: first drawn is the farthest"
            );
            assert!(
                (depth(*order.last().unwrap()) - depth(*sorted.last().unwrap())).abs() < eps,
                "az {az}: last drawn is the nearest"
            );
            // Along each axis (the only neighbours that can occlude one
            // another on a height field), depth never decreases.
            let pos = |c: (usize, usize)| order.iter().position(|&o| o == c).unwrap();
            for cy in 0..rows {
                for cx in 0..cols {
                    if cx + 1 < cols {
                        let (a, b) = ((cx, cy), (cx + 1, cy));
                        let (near, far) = if depth(a) > depth(b) + eps {
                            (a, b)
                        } else {
                            (b, a)
                        };
                        if (depth(a) - depth(b)).abs() > eps {
                            assert!(pos(far) < pos(near), "az {az}: x neighbours {a:?} {b:?}");
                        }
                    }
                    if cy + 1 < rows {
                        let (a, b) = ((cx, cy), (cx, cy + 1));
                        let (near, far) = if depth(a) > depth(b) + eps {
                            (a, b)
                        } else {
                            (b, a)
                        };
                        if (depth(a) - depth(b)).abs() > eps {
                            assert!(pos(far) < pos(near), "az {az}: y neighbours {a:?} {b:?}");
                        }
                    }
                }
            }
        }
    }

    /// Auto picks the smallest power-of-two block keeping the grid under the
    /// cap — the spec's 2560×1706 lands on 1/8.
    #[test]
    fn auto_grid_is_the_smallest_factor_under_the_cap() {
        for (w, h, want) in [
            (2560, 1706, 8),
            (256, 256, 1),
            (283, 283, 2),
            (640, 480, 2),
            (1280, 960, 4),
            (8192, 8192, 32),
            (1, 1, 1),
        ] {
            let f = auto_factor(w, h, CELL_CAP);
            assert_eq!(f, want, "{w}x{h}");
            let [gw, gh] = grid_dims(w, h, f);
            assert!(gw * gh <= CELL_CAP);
            if f > 1 {
                let [pw, ph] = grid_dims(w, h, f / 2);
                assert!(pw * ph > CELL_CAP, "{w}x{h}: half the factor would fit");
            }
        }
        assert_eq!(GridSel::Fixed(16).factor(2560, 1706), 16);
    }

    /// A constant frame is a flat plane at 0, and NaN / ±∞ samples drop out of
    /// their block (a block of nothing else is a hole) — no panic, no NaN
    /// leaking into the heights of the rest.
    #[test]
    fn constant_and_non_finite_frames_build() {
        let flat = mono_u16(10, 6, |_, _| 500);
        let g = build_grid(&flat, [0, 0, 10, 6], 2, CellValue::Mean);
        let c = tone_cells(
            &g,
            Curve::linear(0.0, 1000.0),
            None,
            flat.value_extent(),
            false,
        );
        assert!(c.h.iter().all(|&h| h == 0.0));
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(300.0));
        let proj = Projector::new(&Camera::default(), rect, g.geom.size, false);
        let pr = project_grid(&g.geom, &c, &proj, 35.0);
        assert!(!build_mesh(&g.geom, &c, &pr, &proj, 1).is_empty());
        assert!(
            pick(&pr, rect.center()).is_some(),
            "the probe still works on a flat plane"
        );

        let mut v = vec![1.0f32; 8 * 4];
        v[0] = f32::NAN; // block (0,0) keeps three finite samples
        v[1] = f32::INFINITY;
        for (x, y) in [(6, 2), (7, 2), (6, 3), (7, 3)] {
            v[y * 8 + x] = f32::NAN; // block (3,1): nothing finite
        }
        let fr = FrameData::new([8, 4], 1, Samples::F32(v));
        let g = build_grid(&fr, [0, 0, 8, 4], 2, CellValue::Mean);
        assert_eq!(g.lum[0], 1.0);
        assert!(g.lum[g.geom.dims[0] + 3].is_nan());
        for cell in CellValue::ALL {
            let g = build_grid(&fr, [0, 0, 8, 4], 2, cell);
            let c = tone_cells(&g, Curve::linear(0.0, 2.0), None, fr.value_extent(), false);
            let proj = Projector::new(&Camera::default(), rect, g.geom.size, false);
            let pr = project_grid(&g.geom, &c, &proj, 35.0);
            let m = build_mesh(&g.geom, &c, &pr, &proj, 1);
            assert!(m
                .vertices
                .iter()
                .all(|v| v.pos.x.is_finite() && v.pos.y.is_finite()));
        }
    }

    /// A point's base colour is exactly what the source's tone renders for its
    /// value: the 2D pane's own `ToneLut` table, mono and Colormap alike.
    #[test]
    fn base_colour_is_the_tone_lut_output() {
        let fr = mono_u16(8, 8, |x, y| (x * 900 + y * 3000) as u16);
        let g = build_grid(&fr, [0, 0, 8, 8], 1, CellValue::Mean);
        let curve = Curve::from_points(&[[100.0, 0.0], [5000.0, 90.0], [20000.0, 255.0]]);
        let render = |palette: Option<crate::palette::Palette>| {
            let mut lut = crate::media::ToneLut::default();
            let mut out: Vec<u8> = Vec::new();
            let whole = crate::media::Region::whole(fr.size, 1);
            match palette {
                Some(p) => fr.render_cmap(curve, whole, p, &mut lut, &mut out),
                None => fr.render_lut(curve, whole, &mut lut, &mut out),
            }
            out
        };
        let pal = crate::palette::Palette::Viridis;
        for palette in [None, Some(pal)] {
            let c = tone_cells(&g, curve, palette.map(|p| p.table()), (0.0, 1.0), false);
            let px = render(palette);
            for (i, col) in c.base.iter().enumerate() {
                let want = &px[i * 4..i * 4 + 3];
                assert_eq!(
                    [col.r(), col.g(), col.b()],
                    [want[0], want[1], want[2]],
                    "pixel {i}"
                );
            }
        }
    }

    /// Picking the screen point where a source pixel's surface point is drawn
    /// reports that same pixel back, from several camera angles.
    #[test]
    fn picking_maps_back_to_the_source_pixel() {
        // A gentle bump over a 64×48 frame, at 1/4: no part of it hides another.
        let fr = mono_u16(64, 48, |x, y| {
            let (dx, dy) = (x as f32 - 30.0, y as f32 - 20.0);
            (1000.0 + 800.0 * (-(dx * dx + dy * dy) / 300.0).exp()) as u16
        });
        let g = build_grid(&fr, [0, 0, 64, 48], 4, CellValue::Mean);
        let c = tone_cells(
            &g,
            Curve::linear(0.0, 2000.0),
            None,
            fr.value_extent(),
            false,
        );
        let rect = Rect::from_min_size(Pos2::new(50.0, 20.0), Vec2::new(500.0, 400.0));
        for (az, el) in [(35.0, 32.0), (120.0, 60.0), (210.0, 20.0), (300.0, 80.0)] {
            let mut cm = cam(az, el);
            cm.z = 0.2;
            let proj = Projector::new(&cm, rect, g.geom.size, false);
            let pr = project_grid(&g.geom, &c, &proj, az);
            for (x, y) in [(10, 10), (30, 20), (50, 40), (5, 40), (60, 3)] {
                let [gx, gy] = g.geom.grid_of_pixel(x as f32, y as f32).unwrap();
                let sp = surface_point(&g.geom, &c, &proj, gx, gy).unwrap();
                let [hx, hy] = pick(&pr, sp).expect("on the surface");
                assert_eq!(g.geom.pixel(hx, hy), [x, y], "az {az} el {el}");
            }
            assert!(pick(&pr, Pos2::new(-500.0, -500.0)).is_none());
        }
    }

    /// A stats-zone crop reduces only the zone, and maps its pixels back.
    #[test]
    fn a_zone_grid_covers_only_the_zone() {
        let fr = Arc::new(mono_u16(40, 30, |x, _| x as u16));
        let g = build_grid(&fr, [10, 5, 8, 6], 2, CellValue::Mean);
        assert_eq!(g.geom.dims, [4, 3]);
        assert_eq!(g.lum[0], 10.5); // mean of columns 10 and 11
        assert_eq!(g.geom.pixel(0.0, 0.0), [11, 6]);
        assert_eq!(g.geom.grid_of_pixel(9.0, 6.0), None);
    }

    /// The fixed grid runs 1/1 → 1/32 by powers of two, and a factor too fine
    /// for a large frame is raised to the finest within `POINTS_MAX`.
    #[test]
    fn a_fixed_grid_spans_1_to_32_within_the_point_cap() {
        assert_eq!(FACTORS, [1, 2, 4, 8, 16, 32]);
        for f in FACTORS {
            assert_eq!(SurfaceOpts::parse(&format!("g{f}")).grid, GridSel::Fixed(f));
        }
        assert_eq!(finest_factor(2048, 1536), 1);
        assert_eq!(GridSel::Fixed(1).factor(2048, 1536), 1);
        // 4096 × 3072 = 12.6 M pixels: 1/2 is 3.1 M points, within the cap.
        assert_eq!(finest_factor(4096, 3072), 2);
        assert_eq!(GridSel::Fixed(1).factor(4096, 3072), 2);
        assert_eq!(GridSel::Fixed(8).factor(4096, 3072), 8);
        assert_eq!(finest_factor(20_000, 20_000), 16);
    }

    /// Invert Z turns the heights upside down within the same range: `1 − h`
    /// (`−h` centred), holes kept; twice is the identity.
    #[test]
    fn invert_turns_the_heights_upside_down() {
        let mut c = Cells {
            h: vec![0.0, 0.25, 1.0, f32::NAN],
            base: vec![Color32::BLACK; 4],
        };
        c.invert(false);
        assert_eq!(&c.h[..3], &[1.0, 0.75, 0.0]);
        assert!(c.h[3].is_nan());
        let mut d = Cells {
            h: vec![-1.0, 0.5],
            base: vec![Color32::BLACK; 2],
        };
        d.invert(true);
        assert_eq!(d.h, vec![1.0, -0.5]);
        d.invert(true);
        assert_eq!(d.h, vec![-1.0, 0.5]);
    }

    #[test]
    fn options_round_trip_through_the_token() {
        let d = SurfaceOpts::default();
        assert_eq!(d.token(), "");
        assert_eq!(SurfaceOpts::parse(""), d);
        let o = SurfaceOpts {
            grid: GridSel::Fixed(16),
            cell: CellValue::Max,
            centred: true,
            inverted: true,
            camera: Camera {
                az: 210.5,
                el: -60.0,
                z: 1.25,
                zoom: 2.0,
                pan: Vec2::new(-12.0, 30.0),
            },
        };
        let tok = o.token();
        assert!(!tok.contains(':') && !tok.contains(' '), "{tok}");
        assert_eq!(SurfaceOpts::parse(&tok), o);
        // Junk — and an older command's `wire` look, `lut` heights, `zone`
        // region and `fr<N>` pinned frame — is ignored, not fatal.
        assert_eq!(
            SurfaceOpts::parse("bogus,g5,wire,lut,zone,fr3,min"),
            SurfaceOpts {
                cell: CellValue::Min,
                ..d
            }
        );
        // Under the surface only when centred.
        // Under the surface, centred or not.
        assert_eq!(SurfaceOpts::parse("el-40").camera.el, -40.0);
        assert_eq!(SurfaceOpts::parse("el-95").camera.el, -EL_MAX);
        assert_eq!(SurfaceOpts::parse("g5").grid, GridSel::Auto);
    }

    /// A lone hot (or cold) pixel is diluted to nothing by a 1/8 block mean,
    /// but Max (Min) keeps its full height — and the probe, anywhere near that
    /// grid point, reports the pixel itself.
    #[test]
    fn max_and_min_keep_a_single_pixel_anomaly() {
        let fr = mono_u16(64, 40, |x, y| match (x, y) {
            (21, 13) => 9000,
            (50, 30) => 0,
            _ => 1000,
        });
        let mean = build_grid(&fr, [0, 0, 64, 40], 8, CellValue::Mean);
        let max = build_grid(&fr, [0, 0, 64, 40], 8, CellValue::Max);
        let min = build_grid(&fr, [0, 0, 64, 40], 8, CellValue::Min);
        let gw = max.geom.dims[0];
        let (hot, cold) = (gw + 2, 3 * gw + 6); // blocks (2,1) and (6,3)
        assert!(
            mean.lum[hot] < 1200.0,
            "the mean dilutes it: {}",
            mean.lum[hot]
        );
        assert_eq!(max.lum[hot], 9000.0);
        assert_eq!(min.lum[cold], 0.0);
        assert_eq!(max.probe(2.3, 0.8).0, [21, 13]);
        assert_eq!(min.probe(5.6, 3.2).0, [50, 30]);
        assert_eq!(
            max.probe(2.3, 0.8).1,
            [2.0, 1.0],
            "the dot snaps to the point"
        );
        let c = tone_cells(
            &max,
            Curve::linear(0.0, 9000.0),
            None,
            fr.value_extent(),
            false,
        );
        assert_eq!(c.h[hot], 1.0);
        // The footprint's mean counts every pixel, whatever the cell value.
        assert_eq!(max.mean, mean.mean);
        assert!(mean.at.is_none() && max.at.is_some());
    }

    /// A near-flat surface seen from below shades as from as far above (the
    /// light is mirrored): no underside left on its ambient alone.
    #[test]
    fn the_underside_is_lit_as_the_top() {
        let fr = mono_u16(16, 16, |x, y| (1000 + 40 * x + 25 * y) as u16);
        let g = build_grid(&fr, [0, 0, 16, 16], 1, CellValue::Mean);
        let c = tone_cells(
            &g,
            Curve::linear(0.0, 2000.0),
            None,
            fr.value_extent(),
            true,
        );
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let colours = |el: f32| {
            let mut cm = cam(35.0, el);
            cm.z = 0.02; // near flat: the normals all but vertical
            let proj = Projector::new(&cm, rect, g.geom.size, true);
            let pr = project_grid(&g.geom, &c, &proj, cm.az);
            let m = build_mesh(&g.geom, &c, &pr, &proj, 1);
            let mut v: Vec<u8> = m.vertices.iter().map(|v| v.color.r()).collect();
            v.sort_unstable();
            v
        };
        for el in [20.0, 45.0, 80.0] {
            let (below, above) = (colours(-el), colours(el));
            for (b, a) in below.iter().zip(&above) {
                assert!(b.abs_diff(*a) <= 4, "el ±{el}: {b} below, {a} above");
            }
        }
    }

    /// Centred on the mean, values below it go negative on the same scale as
    /// those above, the mean itself sits at 0 — and the surface can be picked
    /// from below.
    #[test]
    fn a_centred_surface_goes_below_the_mean() {
        let fr = mono_u16(32, 32, |x, y| match (x, y) {
            (8, 8) => 500,
            (24, 24) => 1300,
            _ => 1000,
        });
        let g = build_grid(&fr, [0, 0, 32, 32], 1, CellValue::Mean);
        let c = tone_cells(
            &g,
            Curve::linear(0.0, 2000.0),
            None,
            fr.value_extent(),
            true,
        );
        let at = |x: usize, y: usize| c.h[y * 32 + x];
        assert!(
            (at(8, 8) + 1.0).abs() < 0.01,
            "the farthest side is -1: {}",
            at(8, 8)
        );
        assert!(at(24, 24) > 0.55 && at(24, 24) < 0.65, "{}", at(24, 24));
        assert!(at(0, 0).abs() < 0.01);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        for el in [-30.0, -70.0, 40.0] {
            let mut cm = cam(80.0, el);
            cm.z = 0.1;
            let proj = Projector::new(&cm, rect, g.geom.size, true);
            let pr = project_grid(&g.geom, &c, &proj, cm.az);
            // From below the pit faces the camera, from above the peak (the
            // other one is hidden behind the sheet, as it should be).
            let spike = if el < 0.0 { (8, 8) } else { (24, 24) };
            for (x, y) in [spike, (3, 20)] {
                let [gx, gy] = g.geom.grid_of_pixel(x as f32, y as f32).unwrap();
                let sp = surface_point(&g.geom, &c, &proj, gx, gy).unwrap();
                let [hx, hy] = pick(&pr, sp).expect("on the surface");
                assert_eq!(g.geom.pixel(hx, hy), [x, y], "el {el}");
            }
        }
    }

    #[test]
    fn groups_thousands() {
        assert_eq!(group(2560), "2 560");
        assert_eq!(group(612), "612");
        assert_eq!(group(1234567), "1 234 567");
    }

    /// A turned zone is clipped to the footprint as a polygon: inside it is
    /// left as is, across an edge it is cut along that edge, outside it is
    /// nothing.
    #[test]
    fn a_turned_zone_clips_to_the_footprint() {
        let r = Rect::from_min_max(Pos2::ZERO, Pos2::new(10.0, 10.0));
        let p = |x, y| Pos2::new(x, y);
        let inside = [p(5.0, 2.0), p(8.0, 5.0), p(5.0, 8.0), p(2.0, 5.0)];
        assert_eq!(clip_to_rect(&inside, r), inside.to_vec());
        // A diamond over the right edge: cut at x = 10, nothing beyond it.
        let across = [p(10.0, 2.0), p(13.0, 5.0), p(10.0, 8.0), p(7.0, 5.0)];
        let cut = clip_to_rect(&across, r);
        assert!(cut.len() >= 3);
        assert!(cut.iter().all(|q| r.expand(1e-4).contains(*q)), "{cut:?}");
        assert!(cut
            .iter()
            .any(|q| (q.x - 10.0).abs() < 1e-4 && (q.y - 2.0).abs() < 1e-4));
        assert!(cut
            .iter()
            .any(|q| (q.x - 10.0).abs() < 1e-4 && (q.y - 8.0).abs() < 1e-4));
        let outside = [p(20.0, 2.0), p(23.0, 5.0), p(20.0, 8.0), p(17.0, 5.0)];
        assert!(clip_to_rect(&outside, r).len() < 3);
    }
}
