//! The **Surface** Compute pane's maths (§9 "Surface"): a source frame as a 3D
//! height field — x/y the pixel position, height the sample value — projected on
//! the CPU and painted as one egui mesh. egui has no 3D; an orthographic view of
//! a height field needs none: painter's order from the corner farthest from the
//! camera is already correct, so nothing is ever sorted.
//!
//! Everything here is pure (no app state), so it is unit-tested directly:
//! - [`build_grid`] — block means of the frame (or of the stats zone) on a coarse
//!   grid ([`auto_factor`] keeps it under [`CELL_CAP`] points);
//! - [`tone_cells`] — per-point heights (`0..=1`) and base colours through the
//!   source pane's own tone curve;
//! - [`Projector`] — the camera (azimuth / elevation / Z scale / zoom / pan)
//!   fitted to the pane;
//! - [`project_grid`], [`build_mesh`], [`pick`] — screen points, the painted
//!   mesh (Shaded / Wire / Ridges), and the front-most cell under the cursor.

use eframe::egui::epaint::{Mesh, Vertex, WHITE_UV};
use eframe::egui::{Color32, Pos2, Rect, Vec2};
use rayon::prelude::*;

use crate::curve::Curve;
use crate::media::{FrameData, Samples};

/// Most grid points a surface holds ("Auto" grid): ~80 k points, 160 k
/// triangles — what a CPU-tessellated egui mesh repaints comfortably, VNC
/// included.
pub const CELL_CAP: usize = 80_000;

/// The fixed grid factors the form and the HUD offer (`1/4`, `1/8`, `1/16`).
pub const FACTORS: [usize; 3] = [4, 8, 16];

/// Elevation limits (degrees): never edge-on, never past straight down.
pub const EL_MIN: f32 = 5.0;
pub const EL_MAX: f32 = 89.0;

/// Z scale slider range.
pub const Z_RANGE: std::ops::RangeInclusive<f32> = 0.05..=2.0;

/// Lines a Wire or Ridges view draws across the longer side, at most: the
/// lattice is thinned to this so lines stay a few pixels apart on any grid.
const LINES_MAX: usize = 64;

/// How the surface is painted (the HUD's `Shaded | Wire | Ridges`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Look {
    /// Filled cells, lit (Lambert, a fixed light from the upper-left).
    #[default]
    Shaded,
    /// Hidden-line wireframe: cells filled with the pane background and
    /// stroked in their colour along a thinned lattice.
    Wire,
    /// Stacked profiles across the view, each occluding the ones behind.
    Ridges,
}

impl Look {
    pub const ALL: [Look; 3] = [Look::Shaded, Look::Wire, Look::Ridges];

    /// Locale key of the HUD label.
    pub fn label_key(self) -> &'static str {
        match self {
            Look::Shaded => "surface.shaded",
            Look::Wire => "surface.wire",
            Look::Ridges => "surface.ridges",
        }
    }
}

/// What the height is: the raw sample value, or the 0–255 level the source's
/// tone curve maps it to (exactly what the 2D pane shows).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HeightFrom {
    #[default]
    Raw,
    Display,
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
            GridSel::Fixed(f) => f.max(1),
        }
    }
}

/// Which pixels the surface covers.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RegionSel {
    #[default]
    Whole,
    /// The statistics zone (falls back to the whole image while there is none).
    Zone,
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
    /// tilts the elevation (clamped).
    pub fn orbit(&mut self, d: Vec2) {
        self.az = (self.az - d.x * 0.4).rem_euclid(360.0);
        self.el = (self.el + d.y * 0.3).clamp(EL_MIN, EL_MAX);
    }

    /// Back to the default angles, Z and a fitted view.
    pub fn reset(&mut self) {
        *self = Camera::default();
    }
}

/// A Surface pane's options: what the form sets, plus what the HUD changes.
/// All of it rides the view command ([`SurfaceOpts::token`]).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SurfaceOpts {
    /// Show the frame the source pane shows; off pins the frame at compute time.
    pub follow: bool,
    pub height: HeightFrom,
    pub grid: GridSel,
    pub region: RegionSel,
    pub look: Look,
    pub camera: Camera,
}

impl Default for SurfaceOpts {
    fn default() -> Self {
        Self {
            follow: true,
            height: HeightFrom::Raw,
            grid: GridSel::Auto,
            region: RegionSel::Whole,
            look: Look::Shaded,
            camera: Camera::default(),
        }
    }
}

impl SurfaceOpts {
    /// The options that differ from the defaults, as the comma-separated tail
    /// of a `compute:surface:<src>:<opts>` token (empty when all are default).
    /// `pinned` is the frame a non-following surface holds. Words: `wire` /
    /// `ridges`, `lut`, `g4` / `g8` / `g16`, `zone`, `fr<N>`, and the camera's
    /// `az` / `el` / `z` / `zm` / `px` / `py` numbers.
    pub fn token(&self, pinned: usize) -> String {
        let d = SurfaceOpts::default();
        let mut w: Vec<String> = Vec::new();
        match self.look {
            Look::Shaded => {}
            Look::Wire => w.push("wire".into()),
            Look::Ridges => w.push("ridges".into()),
        }
        if self.height == HeightFrom::Display {
            w.push("lut".into());
        }
        if let GridSel::Fixed(f) = self.grid {
            w.push(format!("g{f}"));
        }
        if self.region == RegionSel::Zone {
            w.push("zone".into());
        }
        if !self.follow {
            w.push(format!("fr{pinned}"));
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

    /// Parse a [`token`](Self::token) tail → the options and, when `fr<N>` was
    /// given, the pinned frame. Unknown or malformed words are ignored, so a
    /// hand-edited command still replays what it can.
    pub fn parse(s: &str) -> (SurfaceOpts, Option<usize>) {
        let mut o = SurfaceOpts::default();
        let mut pinned = None;
        for word in s.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            let word = word.to_ascii_lowercase();
            let num = |p: &str| word.strip_prefix(p).and_then(|v| v.parse::<f32>().ok());
            match word.as_str() {
                "shaded" => o.look = Look::Shaded,
                "wire" => o.look = Look::Wire,
                "ridges" => o.look = Look::Ridges,
                "lut" => o.height = HeightFrom::Display,
                "raw" => o.height = HeightFrom::Raw,
                "zone" => o.region = RegionSel::Zone,
                "whole" => o.region = RegionSel::Whole,
                "follow" => o.follow = true,
                _ => {
                    if let Some(v) = num("zm") {
                        o.camera.zoom = v.clamp(0.05, 50.0);
                    } else if let Some(v) = num("az") {
                        o.camera.az = v.rem_euclid(360.0);
                    } else if let Some(v) = num("el") {
                        o.camera.el = v.clamp(EL_MIN, EL_MAX);
                    } else if let Some(v) = num("z") {
                        o.camera.z = v.clamp(*Z_RANGE.start(), *Z_RANGE.end());
                    } else if let Some(v) = num("px") {
                        o.camera.pan.x = v;
                    } else if let Some(v) = num("py") {
                        o.camera.pan.y = v;
                    } else if let Some(f) = word.strip_prefix("fr").and_then(|v| v.parse().ok()) {
                        o.follow = false;
                        pinned = Some(f);
                    } else if let Some(f) = word.strip_prefix('g').and_then(|v| v.parse().ok()) {
                        if FACTORS.contains(&f) {
                            o.grid = GridSel::Fixed(f);
                        }
                    }
                }
            }
        }
        (o, pinned)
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

/// A frame reduced to block means: what the heights and colours are built from.
pub struct Grid {
    pub geom: Geom,
    /// Per grid point (row-major): the block's mean — luminance for an RGB
    /// source — over its finite samples; NaN when it has none (a hole).
    pub lum: Vec<f32>,
    /// Per-channel block means of an RGB source (for its colours); `None` for
    /// a single-channel one.
    pub rgb: Option<Vec<[f32; 3]>>,
}

/// Block-mean `frame` over `region` (`[x, y, w, h]`, clamped to the frame) at
/// block size `factor`. NaN and ±∞ samples are left out of a block's mean; a
/// block with none left is a hole (NaN). Rows run in parallel.
pub fn build_grid(frame: &FrameData, region: [usize; 4], factor: usize) -> Grid {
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
    let means = match &frame.samples {
        Samples::U8(v) => block_means(v, frame, &geom),
        Samples::U16(v) => block_means(v, frame, &geom),
        Samples::F32(v) => block_means(v, frame, &geom),
    };
    let lum = means
        .iter()
        .map(|m| {
            if cc == 3 {
                0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2]
            } else {
                m[0]
            }
        })
        .collect();
    Grid {
        geom,
        lum,
        rgb: (cc == 3).then_some(means),
    }
}

/// Per-channel block means (only `[0]` used for a single-channel frame).
fn block_means<T: Copy + Into<f32> + Sync>(v: &[T], frame: &FrameData, g: &Geom) -> Vec<[f32; 3]> {
    let (stride, ch, cc) = (frame.size[0], frame.channels, frame.color_channels());
    let [gw, gh] = g.dims;
    let f = g.factor;
    let rows: Vec<Vec<[f32; 3]>> = (0..gh)
        .into_par_iter()
        .map(|gy| {
            let y0 = g.origin[1] + gy * f;
            let y1 = (g.origin[1] + ((gy + 1) * f).min(g.size[1])).max(y0 + 1);
            (0..gw)
                .map(|gx| {
                    let x0 = g.origin[0] + gx * f;
                    let x1 = (g.origin[0] + ((gx + 1) * f).min(g.size[0])).max(x0 + 1);
                    let mut sum = [0f64; 3];
                    let mut n = [0u32; 3];
                    for yy in y0..y1 {
                        let row = yy * stride;
                        for xx in x0..x1 {
                            let base = (row + xx) * ch;
                            for c in 0..cc {
                                let s: f32 = v[base + c].into();
                                if s.is_finite() {
                                    sum[c] += s as f64;
                                    n[c] += 1;
                                }
                            }
                        }
                    }
                    let m = |c: usize| {
                        if n[c] > 0 {
                            (sum[c] / n[c] as f64) as f32
                        } else {
                            f32::NAN
                        }
                    };
                    [m(0), m(1), m(2)]
                })
                .collect()
        })
        .collect();
    rows.into_iter().flatten().collect()
}

/// A grid toned for display: per point, its height (`0..=1`, NaN = hole) and
/// its base colour (the source's tone, before lighting).
pub struct Cells {
    pub h: Vec<f32>,
    pub base: Vec<Color32>,
}

/// Heights and base colours of `grid` under the source pane's tone `curve` (and
/// `palette` when its Colormap tone applies). Raw heights are normalised to
/// `extent` (`[lo, hi]` — the frame's, or the global one); a flat extent gives
/// a flat plane at 0 rather than dividing by zero. Display heights are the
/// curve's level over 255.
pub fn tone_cells(
    grid: &Grid,
    curve: Curve,
    palette: Option<&[[u8; 3]; 256]>,
    height: HeightFrom,
    extent: (f32, f32),
) -> Cells {
    let map = curve.map_u8();
    let (lo, hi) = extent;
    let span = hi - lo;
    let h = grid
        .lum
        .iter()
        .map(|&v| {
            if !v.is_finite() {
                return f32::NAN;
            }
            match height {
                HeightFrom::Raw if span > 0.0 && span.is_finite() => {
                    ((v - lo) / span).clamp(0.0, 1.0)
                }
                HeightFrom::Raw => 0.0,
                HeightFrom::Display => curve.level(v) / 255.0,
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
}

impl Projector {
    /// `cam` looking at a `size` footprint, fitted to `rect` with a margin.
    /// The fit reads only the footprint's half-diagonal and the elevation, never
    /// the azimuth: turning the surface never resizes it (it spans at most the
    /// diagonal across, whatever the angle), and only a tilt refits it.
    pub fn new(cam: &Camera, rect: Rect, size: [usize; 2]) -> Self {
        let (sa, ca) = cam.az.to_radians().sin_cos();
        let (se, ce) = cam.el.to_radians().sin_cos();
        let (w, h) = (size[0].max(1) as f32, size[1].max(1) as f32);
        let zw = cam.z * 0.5 * w.max(h);
        let half_diag = ((w / 2.0).powi(2) + (h / 2.0).powi(2)).sqrt();
        // Across: the diagonal. Down: the diagonal foreshortened by the tilt,
        // plus the full height seen at it.
        let across = 2.0 * half_diag;
        let down = 2.0 * half_diag * se + zw * ce;
        let fit = (rect.width().max(1.0) / across).min(rect.height().max(1.0) / down);
        let scale = 0.92 * fit * cam.zoom;
        let c = rect.center() + cam.pan;
        // Centre the box's middle (half height) on the pane.
        let origin = Pos2::new(c.x, c.y + scale * zw / 2.0 * ce);
        Self {
            ca,
            sa,
            ce,
            se,
            scale,
            origin,
            zw,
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
    fn light(&self) -> [f32; 3] {
        // In the rotated frame (xr, yr, z): screen-right is (1, 0, 0), screen-up
        // (0, −sin el, cos el) and toward-viewer (0, cos el, sin el).
        let xr = -0.5;
        let yr = -0.6 * self.se + 0.62 * self.ce;
        let z = 0.6 * self.ce + 0.62 * self.se;
        let x = xr * self.ca + yr * self.sa;
        let y = -xr * self.sa + yr * self.ca;
        let n = (x * x + y * y + z * z).sqrt();
        [x / n, y / n, z / n]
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
    let mut pts = Vec::with_capacity(gw * gh);
    for gy in 0..gh {
        for gx in 0..gw {
            let h = cells.h[gy * gw + gx];
            if h.is_finite() {
                let [x, y] = geom.world(gx as f32, gy as f32);
                pts.push(proj.project(x, y, h * proj.zw));
            } else {
                pts.push(Pos2::new(f32::NAN, f32::NAN));
            }
        }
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

/// A line colour that stays visible on the dark background: the tone lifted
/// off black.
fn lift(col: Color32) -> Color32 {
    let m = |c: u8| (60.0 + c as f32 * 0.76) as u8;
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

/// A `width`-point line from `a` to `b`, as a quad in the mesh (so it keeps
/// its place in the painter's order).
fn segment(mesh: &mut Mesh, a: Pos2, b: Pos2, width: f32, col: Color32) {
    let d = b - a;
    let len = d.length();
    if len.is_nan() || len <= 0.0 {
        return;
    }
    let n = Vec2::new(-d.y, d.x) / len * (width / 2.0);
    quad(mesh, [a + n, b + n, b - n, a - n], [col; 4]);
}

/// Grid indices `0..n` every `step`, always ending on the last.
fn lattice(n: usize, step: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).step_by(step.max(1)).collect();
    if v.last() != Some(&(n - 1)) {
        v.push(n - 1);
    }
    v
}

/// Lattice step that keeps a Wire / Ridges view to about [`LINES_MAX`] lines.
pub fn line_step(dims: [usize; 2]) -> usize {
    dims[0].max(dims[1]).div_ceil(LINES_MAX).max(1)
}

/// The painted surface, back to front, as one mesh.
///
/// `stride` > 1 draws a coarser grid (every `stride`-th point) — the lighter
/// mesh a drag falls back to when a full one would miss the frame budget.
/// `bg` is the pane background (Wire / Ridges fill with it to hide what's
/// behind).
pub fn build_mesh(
    look: Look,
    geom: &Geom,
    cells: &Cells,
    projected: &Projected,
    proj: &Projector,
    stride: usize,
    bg: Color32,
) -> Mesh {
    let [gw, gh] = geom.dims;
    let mut mesh = Mesh::default();
    if gw < 2 || gh < 2 {
        return mesh;
    }
    let at = |gx: usize, gy: usize| gy * gw + gx;
    let pt = |gx: usize, gy: usize| projected.pts[at(gx, gy)];
    let ok = |gx: usize, gy: usize| cells.h[at(gx, gy)].is_finite();
    match look {
        Look::Shaded | Look::Wire => {
            let xs = lattice(gw, stride);
            let ys = lattice(gh, stride);
            let light = proj.light();
            let step = if look == Look::Wire {
                line_step(geom.dims).div_ceil(stride.max(1)).max(1)
            } else {
                0
            };
            let (cols, rows) = (xs.len() - 1, ys.len() - 1);
            mesh.reserve_vertices(cols * rows * if step > 0 { 12 } else { 4 });
            for (cx, cy) in cell_order(cols, rows, projected.az) {
                let (x0, x1, y0, y1) = (xs[cx], xs[cx + 1], ys[cy], ys[cy + 1]);
                if !(ok(x0, y0) && ok(x1, y0) && ok(x1, y1) && ok(x0, y1)) {
                    continue; // a hole: not drawn
                }
                let p = [pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)];
                if step == 0 {
                    // Lambert on the cell's normal (from its diagonals).
                    let w = |gx: usize, gy: usize| {
                        let [x, y] = geom.world(gx as f32, gy as f32);
                        [x, y, cells.h[at(gx, gy)] * proj.zw]
                    };
                    let (a, b, c, d) = (w(x0, y0), w(x1, y0), w(x1, y1), w(x0, y1));
                    let d1 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                    let d2 = [d[0] - b[0], d[1] - b[1], d[2] - b[2]];
                    let n = [
                        d1[1] * d2[2] - d1[2] * d2[1],
                        d1[2] * d2[0] - d1[0] * d2[2],
                        d1[0] * d2[1] - d1[1] * d2[0],
                    ];
                    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                    let dot = if len > 0.0 {
                        (n[0] * light[0] + n[1] * light[1] + n[2] * light[2]) / len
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
                } else {
                    quad(&mut mesh, p, [bg; 4]);
                    let col = lift(cells.base[at(x0, y0)]);
                    // Every edge on the lattice, so silhouettes close; the
                    // fill of nearer cells hides what's behind.
                    let on_x = |i: usize| {
                        (xs[i] / stride.max(1)).is_multiple_of(step) || i + 1 == xs.len()
                    };
                    let on_y = |j: usize| {
                        (ys[j] / stride.max(1)).is_multiple_of(step) || j + 1 == ys.len()
                    };
                    if on_x(cx) {
                        segment(&mut mesh, p[0], p[3], 1.0, col);
                    }
                    if on_x(cx + 1) {
                        segment(&mut mesh, p[1], p[2], 1.0, col);
                    }
                    if on_y(cy) {
                        segment(&mut mesh, p[0], p[1], 1.0, col);
                    }
                    if on_y(cy + 1) {
                        segment(&mut mesh, p[3], p[2], 1.0, col);
                    }
                }
            }
        }
        Look::Ridges => ridges(&mut mesh, geom, cells, projected, proj, bg),
    }
    mesh
}

/// Stacked profiles across the view direction, back to front: each one fills
/// down to the base with the background (hiding the profiles behind it), then
/// draws its line in the tone.
fn ridges(
    mesh: &mut Mesh,
    geom: &Geom,
    cells: &Cells,
    projected: &Projected,
    proj: &Projector,
    bg: Color32,
) {
    let [gw, gh] = geom.dims;
    let (xa, ya) = far_first(projected.az);
    let (sa, ca) = projected.az.to_radians().sin_cos();
    // Profiles run along the axis most across the view, so they never
    // collapse edge-on.
    let along_x = ca.abs() >= sa.abs();
    let (n_lines, n_pts, lines_asc, pts_asc) = if along_x {
        (gh, gw, ya, xa)
    } else {
        (gw, gh, xa, ya)
    };
    let step = line_step(geom.dims);
    let picks: Vec<usize> = lattice(n_lines, step);
    let ordered: Vec<usize> = if lines_asc {
        picks
    } else {
        picks.into_iter().rev().collect()
    };
    for line in ordered {
        let idx = |k: usize| {
            if along_x {
                (k, line)
            } else {
                (line, k)
            }
        };
        let seg_order: Vec<usize> = run(n_pts.saturating_sub(1), pts_asc).collect();
        let mut strokes = Vec::with_capacity(seg_order.len());
        for &k in &seg_order {
            let ((ax, ay), (bx, by)) = (idx(k), idx(k + 1));
            let (ha, hb) = (cells.h[ay * gw + ax], cells.h[by * gw + bx]);
            if !(ha.is_finite() && hb.is_finite()) {
                continue;
            }
            let (pa, pb) = (projected.pts[ay * gw + ax], projected.pts[by * gw + bx]);
            let [wax, way] = geom.world(ax as f32, ay as f32);
            let [wbx, wby] = geom.world(bx as f32, by as f32);
            let (ba, bb) = (proj.project(wax, way, 0.0), proj.project(wbx, wby, 0.0));
            quad(mesh, [pa, pb, bb, ba], [bg; 4]);
            strokes.push((pa, pb, lift(cells.base[ay * gw + ax])));
        }
        for (a, b, col) in strokes {
            segment(mesh, a, b, 1.2, col);
        }
    }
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

/// Height (`0..=1`) at fractional grid coordinate `(gx, gy)`, interpolated on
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

/// The outline of `zone` (source pixels) draped over the surface: each edge
/// sampled once per grid step, at the surface's height. Empty when the zone
/// misses the footprint.
pub fn drape(geom: &Geom, cells: &Cells, proj: &Projector, zone: Rect) -> Vec<Pos2> {
    let (ox, oy) = (geom.origin[0] as f32, geom.origin[1] as f32);
    let (w, h) = (geom.size[0] as f32, geom.size[1] as f32);
    let r = zone.intersect(Rect::from_min_size(Pos2::new(ox, oy), Vec2::new(w, h)));
    if !r.is_positive() {
        return Vec::new();
    }
    let corners = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
        r.left_top(),
    ];
    let step = geom.factor as f32;
    let mut out = Vec::new();
    for e in corners.windows(2) {
        let (a, b) = (e[0], e[1]);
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
            let proj = Projector::new(&cam(az, 40.0), rect, geom.size);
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
        let g = build_grid(&flat, [0, 0, 10, 6], 2);
        let c = tone_cells(
            &g,
            Curve::linear(0.0, 1000.0),
            None,
            HeightFrom::Raw,
            flat.value_extent(),
        );
        assert!(c.h.iter().all(|&h| h == 0.0));
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(300.0));
        let proj = Projector::new(&Camera::default(), rect, g.geom.size);
        let pr = project_grid(&g.geom, &c, &proj, 35.0);
        assert!(!build_mesh(Look::Shaded, &g.geom, &c, &pr, &proj, 1, Color32::BLACK).is_empty());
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
        let g = build_grid(&fr, [0, 0, 8, 4], 2);
        assert_eq!(g.lum[0], 1.0);
        assert!(g.lum[g.geom.dims[0] + 3].is_nan());
        for look in Look::ALL {
            let c = tone_cells(
                &g,
                Curve::linear(0.0, 2.0),
                None,
                HeightFrom::Raw,
                fr.value_extent(),
            );
            let proj = Projector::new(&Camera::default(), rect, g.geom.size);
            let pr = project_grid(&g.geom, &c, &proj, 35.0);
            let m = build_mesh(look, &g.geom, &c, &pr, &proj, 1, Color32::BLACK);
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
        let g = build_grid(&fr, [0, 0, 8, 8], 1);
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
            let c = tone_cells(
                &g,
                curve,
                palette.map(|p| p.table()),
                HeightFrom::Raw,
                (0.0, 1.0),
            );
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
        // Display heights are the same levels.
        let c = tone_cells(&g, curve, None, HeightFrom::Display, (0.0, 1.0));
        let px = render(None);
        for (i, h) in c.h.iter().enumerate() {
            assert!((h * 255.0 - px[i * 4] as f32).abs() <= 1.0);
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
        let g = build_grid(&fr, [0, 0, 64, 48], 4);
        let c = tone_cells(
            &g,
            Curve::linear(0.0, 2000.0),
            None,
            HeightFrom::Raw,
            fr.value_extent(),
        );
        let rect = Rect::from_min_size(Pos2::new(50.0, 20.0), Vec2::new(500.0, 400.0));
        for (az, el) in [(35.0, 32.0), (120.0, 60.0), (210.0, 20.0), (300.0, 80.0)] {
            let mut cm = cam(az, el);
            cm.z = 0.2;
            let proj = Projector::new(&cm, rect, g.geom.size);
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
        let g = build_grid(&fr, [10, 5, 8, 6], 2);
        assert_eq!(g.geom.dims, [4, 3]);
        assert_eq!(g.lum[0], 10.5); // mean of columns 10 and 11
        assert_eq!(g.geom.pixel(0.0, 0.0), [11, 6]);
        assert_eq!(g.geom.grid_of_pixel(9.0, 6.0), None);
    }

    #[test]
    fn options_round_trip_through_the_token() {
        let d = SurfaceOpts::default();
        assert_eq!(d.token(0), "");
        assert_eq!(SurfaceOpts::parse(""), (d, None));
        let o = SurfaceOpts {
            follow: false,
            height: HeightFrom::Display,
            grid: GridSel::Fixed(16),
            region: RegionSel::Zone,
            look: Look::Ridges,
            camera: Camera {
                az: 210.5,
                el: 60.0,
                z: 1.25,
                zoom: 2.0,
                pan: Vec2::new(-12.0, 30.0),
            },
        };
        let tok = o.token(7);
        assert!(!tok.contains(':') && !tok.contains(' '), "{tok}");
        assert_eq!(SurfaceOpts::parse(&tok), (o, Some(7)));
        // Junk is ignored, not fatal.
        assert_eq!(SurfaceOpts::parse("bogus,g5,wire").0.look, Look::Wire);
        assert_eq!(SurfaceOpts::parse("g5").0.grid, GridSel::Auto);
    }

    #[test]
    fn groups_thousands() {
        assert_eq!(group(2560), "2 560");
        assert_eq!(group(612), "612");
        assert_eq!(group(1234567), "1 234 567");
    }
}
