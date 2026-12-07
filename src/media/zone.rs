//! A zone of a frame's pixels as the user sees it outlined: a rectangle drawn
//! in a pane's *unrotated view frame* (the stats zone, the export crop — §9
//! "Region selection is viewer-aligned"), plus the orientation that pane shows
//! the image with. On a turned or mirrored pane the rectangle stays square to
//! the screen, so the pixels under it are a turned quad of the image; every
//! scan over a zone (its statistics, histogram, region tone) walks exactly
//! those, row by row, through [`Zone::bounds`] and [`Zone::span`].

use eframe::egui::{Pos2, Rect, Vec2};

/// [`Zone::pixels_key`].
pub type PixelsKey = (Option<(usize, usize, usize, usize)>, Option<[u32; 6]>);

/// A rectangle in a pane's view frame and the orientation the pane shows its
/// image with — `flip` first, then a turn by `theta` radians, about the image
/// centre (`canvas::Orient`). Unturned, it is the plain pixel rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub rect: Rect,
    pub theta: f32,
    pub flip: [bool; 2],
}

impl Zone {
    /// `rect` on an unturned pane: its own pixels.
    pub fn plain(rect: Rect) -> Self {
        Self::new(rect, 0.0, [false; 2])
    }

    pub fn new(rect: Rect, theta: f32, flip: [bool; 2]) -> Self {
        Self { rect, theta, flip }
    }

    /// Whether the zone is the plain pixel rectangle (no turn, no mirror).
    pub fn is_plain(&self) -> bool {
        self.theta == 0.0 && self.flip == [false; 2]
    }

    /// Hashable identity (for cache keys and render signatures).
    pub fn key(&self) -> [u32; 6] {
        let r = self.rect;
        [
            r.min.x.to_bits(),
            r.min.y.to_bits(),
            r.max.x.to_bits(),
            r.max.y.to_bits(),
            self.theta.to_bits(),
            self.flip[0] as u32 | (self.flip[1] as u32) << 1,
        ]
    }

    /// What decides which pixels the zone holds on a `size` frame, as a cache
    /// key: the pixel rectangle when plain (so a sub-pixel move rescans
    /// nothing), the exact zone too when turned.
    pub fn pixels_key(&self, size: [usize; 2]) -> PixelsKey {
        (self.bounds(size), (!self.is_plain()).then(|| self.key()))
    }

    /// The zone's corners in image pixels on a `size` frame, in order around
    /// it: the view-frame corners taken back through the orientation about
    /// the image centre — the inverse of what the pane draws.
    pub fn corners(&self, size: [usize; 2]) -> [Pos2; 4] {
        let r = self.rect;
        let c = Pos2::new(size[0] as f32 / 2.0, size[1] as f32 / 2.0);
        let (s, co) = (-self.theta).sin_cos();
        let flip = self.flip;
        [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
        ]
        .map(|p| {
            let d = p - c;
            let d = Vec2::new(d.x * co - d.y * s, d.x * s + d.y * co);
            let d = Vec2::new(
                if flip[0] { -d.x } else { d.x },
                if flip[1] { -d.y } else { d.y },
            );
            c + d
        })
    }

    /// The pixel rectangle `[x0, x1) × [y0, y1)` holding the zone on a `size`
    /// frame, or `None` when it covers no pixel. Plain, every pixel the
    /// rectangle touches (as ever); turned, the pixels whose centre is inside.
    pub fn bounds(&self, size: [usize; 2]) -> Option<(usize, usize, usize, usize)> {
        let (w, h) = (size[0], size[1]);
        if self.is_plain() {
            let reg = self.rect;
            let x0 = (reg.min.x.floor().max(0.0) as usize).min(w);
            let y0 = (reg.min.y.floor().max(0.0) as usize).min(h);
            let x1 = (reg.max.x.ceil().max(0.0) as usize).min(w);
            let y1 = (reg.max.y.ceil().max(0.0) as usize).min(h);
            return (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1));
        }
        let q = self.corners(size);
        let fold = |f: fn(f32, f32) -> f32, a: fn(Pos2) -> f32| q.iter().map(|&p| a(p)).reduce(f);
        let (min_x, max_x) = (fold(f32::min, |p| p.x)?, fold(f32::max, |p| p.x)?);
        let (min_y, max_y) = (fold(f32::min, |p| p.y)?, fold(f32::max, |p| p.y)?);
        let (x0, x1) = centres(min_x, max_x, w);
        let (y0, y1) = centres(min_y, max_y, h);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    /// The pixels of row `y` inside the zone, as `[a, b)` within the bounds'
    /// columns `[x0, x1)` (empty as `a == b`). The zone is convex, so a row's
    /// pixels are one run: those whose centre lies between the row's crossings
    /// of the quad's edges.
    pub fn span(&self, size: [usize; 2], y: usize, x0: usize, x1: usize) -> (usize, usize) {
        if self.is_plain() {
            return (x0, x1);
        }
        let q = self.corners(size);
        let yc = y as f32 + 0.5;
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for i in 0..4 {
            let (a, b) = (q[i], q[(i + 1) % 4]);
            if (a.y <= yc) != (b.y <= yc) {
                let x = a.x + (yc - a.y) * (b.x - a.x) / (b.y - a.y);
                lo = lo.min(x);
                hi = hi.max(x);
            }
        }
        if lo > hi {
            return (x0, x0);
        }
        let (a, b) = centres(lo, hi, size[0]);
        let (a, b) = (a.clamp(x0, x1), b.clamp(x0, x1));
        (a, b.max(a))
    }
}

/// The pixels a scan walks: a bounding pixel rectangle `[x0, x1) × [y0, y1)`
/// and, for a turned zone, which run of each row is inside it.
#[derive(Clone, Copy, Debug)]
pub struct Pixels {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
    zone: Option<(Zone, [usize; 2])>,
}

impl Pixels {
    /// The whole of the pixel rectangle `[x0, x1) × [y0, y1)`.
    pub fn rect(x0: usize, y0: usize, x1: usize, y1: usize) -> Self {
        Self {
            x0,
            y0,
            x1,
            y1,
            zone: None,
        }
    }

    /// The pixels of `zone` on a `size` frame; `None` when it covers none.
    pub fn of(zone: &Zone, size: [usize; 2]) -> Option<Self> {
        let (x0, y0, x1, y1) = zone.bounds(size)?;
        Some(Self {
            x0,
            y0,
            x1,
            y1,
            zone: (!zone.is_plain()).then_some((*zone, size)),
        })
    }

    /// Row `y`'s pixels, `[a, b)`.
    #[inline]
    pub fn row(&self, y: usize) -> (usize, usize) {
        match &self.zone {
            None => (self.x0, self.x1),
            Some((z, size)) => z.span(*size, y, self.x0, self.x1),
        }
    }

    /// The bounding rectangle's pixel count (an upper bound on the scan).
    pub fn area(&self) -> usize {
        self.y1.saturating_sub(self.y0) * self.x1.saturating_sub(self.x0)
    }

    /// Whether these are every pixel of a `size` frame.
    pub fn covers(&self, size: [usize; 2]) -> bool {
        self.zone.is_none() && (self.x0, self.y0, self.x1, self.y1) == (0, 0, size[0], size[1])
    }
}

/// The pixels `[a, b)` of an axis whose centres (`i + 0.5`) lie in `[lo, hi]`,
/// clamped to `[0, n)`.
fn centres(lo: f32, hi: f32, n: usize) -> (usize, usize) {
    let a = (lo - 0.5).ceil().max(0.0) as usize;
    let b = ((hi - 0.5).floor() + 1.0).max(0.0) as usize;
    (a.min(n), b.min(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pixel the zone scans: the bounds' rows, each row's span.
    fn pixels(z: &Zone, size: [usize; 2]) -> Vec<(usize, usize)> {
        let Some((x0, y0, x1, y1)) = z.bounds(size) else {
            return Vec::new();
        };
        (y0..y1)
            .flat_map(|y| {
                let (a, b) = z.span(size, y, x0, x1);
                (a..b).map(move |x| (x, y))
            })
            .collect()
    }

    /// A pixel is in a turned zone exactly when its centre, shown through the
    /// pane's orientation, lands in the drawn rectangle — checked against
    /// that test pixel by pixel, over turns, mirrors and edge-clipped zones.
    #[test]
    fn a_turned_zone_holds_the_pixels_seen_under_it() {
        let size = [40, 30];
        let c = Pos2::new(20.0, 15.0);
        for (theta, flip) in [
            (0.3, [false, false]),
            (-1.2, [true, false]),
            (2.5, [false, true]),
            (0.0, [true, true]),
        ] {
            for rect in [
                Rect::from_min_max(Pos2::new(12.0, 8.0), Pos2::new(27.0, 19.0)),
                Rect::from_min_max(Pos2::new(-10.0, -6.0), Pos2::new(9.0, 12.0)),
            ] {
                let z = Zone::new(rect, theta, flip);
                let shown = |x: usize, y: usize| {
                    let p = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let mut d = p - c;
                    if flip[0] {
                        d.x = -d.x;
                    }
                    if flip[1] {
                        d.y = -d.y;
                    }
                    let (s, co) = theta.sin_cos();
                    c + Vec2::new(d.x * co - d.y * s, d.x * s + d.y * co)
                };
                let want: Vec<(usize, usize)> = (0..size[1])
                    .flat_map(|y| (0..size[0]).map(move |x| (x, y)))
                    .filter(|&(x, y)| rect.contains(shown(x, y)))
                    .collect();
                let mut got = pixels(&z, size);
                got.sort_by_key(|&(x, y)| (y, x));
                // Centres exactly on an edge may go either way.
                let diff = want.iter().filter(|p| !got.contains(p)).count()
                    + got.iter().filter(|p| !want.contains(p)).count();
                assert!(diff <= 2, "theta {theta} flip {flip:?} {rect:?}: {diff}");
                assert!(!want.is_empty());
            }
        }
    }

    /// Unturned, a zone is the plain pixel rectangle — every pixel it
    /// touches, as before turned zones existed.
    #[test]
    fn a_plain_zone_is_its_pixel_rectangle() {
        let z = Zone::plain(Rect::from_min_max(Pos2::new(1.5, 2.0), Pos2::new(4.2, 3.0)));
        assert_eq!(z.bounds([10, 10]), Some((1, 2, 5, 3)));
        assert_eq!(z.span([10, 10], 2, 1, 5), (1, 5));
        assert_eq!(
            Zone::plain(Rect::from_min_max(
                Pos2::new(20.0, 0.0),
                Pos2::new(30.0, 4.0)
            ))
            .bounds([10, 10]),
            None
        );
    }
}
