//! Shared zoom/pan transform. One transform drives every pane so images move
//! together — the whole point of a comparison tool.

use eframe::egui::{Pos2, Rect, Vec2};

#[derive(Clone, Copy)]
pub struct ViewTransform {
    /// Screen pixels per image pixel.
    pub zoom: f32,
    /// Image-space point (in pixels) shown at the centre of each pane.
    pub center: Vec2,
    /// True until the view is first placed (an image opens, or its size
    /// changes), or a fit is asked for — how, `place` says. Applied on the
    /// pane's next draw (`place_within`), where its area is known.
    pub needs_fit: bool,
    /// How a pending placement (`needs_fit`) lands: at actual size unless the
    /// **Fit** command asked for a fit (`request_fit`).
    pub place: Place,
}

/// How a view is placed when it next draws (`ViewTransform::place_within`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Place {
    /// Zoom x1 — one screen point per image pixel, as the toolbar's x1 — with
    /// the image centred: how media opens.
    #[default]
    Actual,
    /// The whole image fitted: the Fit command.
    Fit,
}

impl Default for ViewTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            center: Vec2::ZERO,
            needs_fit: true,
            place: Place::Actual,
        }
    }
}

/// An `img`-pixel image's own rect in image space.
pub fn image_bounds(img: [usize; 2]) -> Rect {
    Rect::from_min_size(Pos2::ZERO, Vec2::new(img[0] as f32, img[1] as f32))
}

impl ViewTransform {
    /// Fit an image of `img` pixels inside `pane`, centred.
    #[cfg(test)]
    pub fn fit(&mut self, img: [usize; 2], pane: Rect) {
        self.fit_within(img, pane, pane);
    }

    /// Fit an image of `img` pixels inside `inner`, a sub-rect of the view
    /// reference `pane` — the part of it no bar covers — centred in `inner`.
    /// The view still maps through `pane`, so the centre is offset by however
    /// far `inner`'s centre sits from `pane`'s.
    #[cfg(test)]
    pub fn fit_within(&mut self, img: [usize; 2], pane: Rect, inner: Rect) {
        self.fit_bounds_within(image_bounds(img), pane, inner);
    }

    /// Fit `bounds` — an image-space rect, e.g. a rotated image's outline or
    /// the union of several panes' images — inside `inner`, as
    /// [`fit_within`](Self::fit_within) fits a whole image.
    pub fn fit_bounds_within(&mut self, bounds: Rect, pane: Rect, inner: Rect) {
        let inner = if inner.is_positive() { inner } else { pane };
        let bw = bounds.width().max(1.0);
        let bh = bounds.height().max(1.0);
        // Fill the limiting dimension exactly (no shrink margin): the floating
        // pane header/footer bars sit outside `inner`, so a gap here would only
        // leave a sliver of pane background between a bar and the image.
        self.zoom = (inner.width() / bw).min(inner.height() / bh).max(1e-4);
        self.center = bounds.center().to_vec2() + (pane.center() - inner.center()) / self.zoom;
        self.needs_fit = false;
    }

    /// Ask for a fit on the next draw (the Fit command) — every other pending
    /// placement lands at actual size.
    pub fn request_fit(&mut self) {
        self.needs_fit = true;
        self.place = Place::Fit;
    }

    /// Apply the pending placement, as [`place`](Self::place) says, inside
    /// `inner` (the part of `pane` no bar covers — see
    /// [`fit_within`](Self::fit_within)). A fit is a one-off: the next
    /// placement is at actual size again.
    #[cfg(test)]
    pub fn place_within(&mut self, img: [usize; 2], pane: Rect, inner: Rect) {
        self.place_bounds_within(image_bounds(img), pane, inner);
    }

    /// [`place_within`](Self::place_within) for an image-space `bounds`.
    pub fn place_bounds_within(&mut self, bounds: Rect, pane: Rect, inner: Rect) {
        match self.place {
            Place::Fit => self.fit_bounds_within(bounds, pane, inner),
            Place::Actual => self.actual_bounds_within(bounds, pane, inner),
        }
        self.place = Place::Actual;
    }

    /// Zoom x1 with `bounds` centred in `inner`, a sub-rect of the view
    /// reference `pane`, as [`fit_within`](Self::fit_within) centres it.
    pub fn actual_bounds_within(&mut self, bounds: Rect, pane: Rect, inner: Rect) {
        let inner = if inner.is_positive() { inner } else { pane };
        self.zoom = 1.0;
        self.center = bounds.center().to_vec2() + (pane.center() - inner.center());
        self.needs_fit = false;
    }

    pub fn actual_size(&mut self, img: [usize; 2]) {
        self.zoom = 1.0;
        self.center = Vec2::new(img[0] as f32 / 2.0, img[1] as f32 / 2.0);
        self.needs_fit = false;
    }

    /// Where image pixel `p` lands on screen, given a pane.
    pub fn img_to_screen(&self, p: Vec2, pane: Rect) -> Pos2 {
        pane.center() + (p - self.center) * self.zoom
    }

    /// Which image pixel is under screen position `s`.
    pub fn screen_to_img(&self, s: Pos2, pane: Rect) -> Vec2 {
        self.center + (s - pane.center()) / self.zoom
    }

    /// The on-screen rect covering the whole image inside `pane`.
    pub fn image_rect(&self, img: [usize; 2], pane: Rect) -> Rect {
        let top_left = self.img_to_screen(Vec2::ZERO, pane);
        let size = Vec2::new(img[0] as f32, img[1] as f32) * self.zoom;
        Rect::from_min_size(top_left, size)
    }

    /// Zoom by `factor`, keeping the image point under `anchor` fixed.
    pub fn zoom_at(&mut self, factor: f32, anchor: Pos2, pane: Rect) {
        let before = self.screen_to_img(anchor, pane);
        self.zoom = (self.zoom * factor).clamp(1e-4, 512.0);
        let after = self.screen_to_img(anchor, pane);
        // Shift centre so `before` stays under the cursor.
        self.center += before - after;
    }

    /// Pan by a screen-space delta.
    pub fn pan(&mut self, screen_delta: Vec2) {
        self.center -= screen_delta / self.zoom;
    }
}

/// The zoom as a magnification factor, as the toolbar shows it: `x2`, `x1.5`,
/// `x1`, and below 1 a decimal to two significant digits — `x0.8`, `x0.33`,
/// `x0.04` — rather than a percentage.
pub fn fmt_zoom(zoom: f32) -> String {
    fn short(v: f32) -> String {
        let r = (v * 100.0).round() / 100.0;
        if r.fract() == 0.0 {
            format!("{}", r as i64)
        } else {
            format!("{r}")
        }
    }
    if zoom >= 0.995 {
        format!("x{}", short(zoom))
    } else {
        // Two significant digits however small: 0.8 → 1 decimal place's worth
        // of leading zeros + 1, 0.04 → 3 decimals.
        let decimals = (1 - zoom.log10().floor() as i32).max(1) as usize;
        let s = format!("{zoom:.decimals$}");
        let s = s.trim_end_matches('0');
        format!("x{}", s.strip_suffix('.').unwrap_or(s))
    }
}

/// Parse a typed zoom: `x2`, `2`, `x1/4`, `1/4`, `0.25` or `25%`. `None` for
/// anything else or a non-positive value; the result is clamped to the view's
/// zoom range.
pub fn parse_zoom(s: &str) -> Option<f32> {
    let s = s.trim();
    let s = s.strip_prefix(['x', 'X', '×']).unwrap_or(s).trim();
    let z = if let Some(p) = s.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else if let Some((n, d)) = s.split_once('/') {
        n.trim().parse::<f32>().ok()? / d.trim().parse::<f32>().ok()?
    } else {
        s.parse::<f32>().ok()?
    };
    (z.is_finite() && z > 0.0).then(|| z.clamp(1e-4, 512.0))
}

/// A pane's display orientation: a mirror about the image centre (`flip`:
/// `[horizontal, vertical]`, i.e. negate x / y), **then** a rotation by
/// `theta` radians about the same centre. Because the view is a similarity
/// with a positive scale, both act identically in image space and in screen
/// space about the image centre's screen position (the pivot).
///
/// The one statement of a pane's orientation: the live drawing, the zones
/// every scan walks (`media::Zone`) and the export's sampler all map through
/// it, so the three can't disagree by a rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Orient {
    pub theta: f32,
    pub flip: [bool; 2],
}

impl Orient {
    /// A plain rotation, no flip.
    #[cfg(test)]
    pub fn rot(theta: f32) -> Self {
        Self {
            theta,
            flip: [false; 2],
        }
    }

    /// The orientation a pane is drawn with, from its `flip`, the user's angle
    /// and the DAI camera angle (radians). The DAI angle levels the *raw*
    /// image, so it belongs before the flip: `R(user)·F·R(dai)`. A mirror
    /// reverses a rotation's sense (`F·R(a) = R(-a)·F` for one mirrored axis;
    /// two mirrored axes are a 180° turn, which commutes), so that is
    /// `R(user ∓ dai)·F` — the flip first, then one rotation.
    pub fn compose(flip: [bool; 2], user: f32, dai: f32) -> Self {
        let dai = if flip[0] != flip[1] { -dai } else { dai };
        Self {
            theta: user + dai,
            flip,
        }
    }

    pub fn is_identity(self) -> bool {
        self.theta == 0.0 && self.flip == [false; 2]
    }

    /// Map `p` through this orientation about `pivot`.
    pub fn apply(self, p: Pos2, pivot: Pos2) -> Pos2 {
        let (s, c) = self.theta.sin_cos();
        pivot + turn(mirror(p - pivot, self.flip), s, c)
    }

    /// Inverse of [`apply`](Self::apply).
    pub fn invert(self, p: Pos2, pivot: Pos2) -> Pos2 {
        self.inverse().map(p, pivot)
    }

    /// The inverse map with its sine and cosine taken once, for mapping many
    /// points (the export samples every output pixel through it).
    pub fn inverse(self) -> Unorient {
        let (s, c) = (-self.theta).sin_cos();
        Unorient {
            turn: (self.theta != 0.0).then_some((s, c)),
            flip: self.flip,
        }
    }
}

/// [`Orient::inverse`]: turn back, then undo the mirror.
#[derive(Clone, Copy, Debug)]
pub struct Unorient {
    turn: Option<(f32, f32)>,
    flip: [bool; 2],
}

impl Unorient {
    pub fn is_identity(&self) -> bool {
        self.turn.is_none() && self.flip == [false; 2]
    }

    /// The point `p` shows, about `pivot`.
    #[inline]
    pub fn map(&self, p: Pos2, pivot: Pos2) -> Pos2 {
        let mut d = p - pivot;
        if let Some((s, c)) = self.turn {
            d = turn(d, s, c);
        }
        pivot + mirror(d, self.flip)
    }
}

/// `d` turned by the angle whose sine and cosine are `s`, `c` (screen y is
/// down, so a positive angle turns clockwise on screen).
#[inline]
fn turn(d: Vec2, s: f32, c: f32) -> Vec2 {
    Vec2::new(d.x * c - d.y * s, d.x * s + d.y * c)
}

/// `d` mirrored: `flip[0]` negates x, `flip[1]` y.
#[inline]
fn mirror(d: Vec2, flip: [bool; 2]) -> Vec2 {
    Vec2::new(
        if flip[0] { -d.x } else { d.x },
        if flip[1] { -d.y } else { d.y },
    )
}

/// Rotate `p` about `pivot` by `theta` radians (screen y is down, so a
/// positive angle turns clockwise on screen).
#[cfg(test)]
pub fn rotate_around(p: Pos2, pivot: Pos2, theta: f32) -> Pos2 {
    if theta == 0.0 {
        return p;
    }
    let (s, c) = theta.sin_cos();
    pivot + turn(p - pivot, s, c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fit inside a bar-trimmed sub-rect shows the whole image within it, even
    /// though the view still maps through the full pane.
    #[test]
    fn fit_within_keeps_the_image_clear_of_the_bars() {
        let pane = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let inner = Rect::from_min_max(Pos2::new(0.0, 40.0), Pos2::new(800.0, 600.0));
        let mut v = ViewTransform::default();
        v.fit_within([400, 400], pane, inner);
        let r = v.image_rect([400, 400], pane);
        assert!((r.height() - inner.height()).abs() < 1e-3);
        assert!((r.min.y - inner.min.y).abs() < 1e-3, "{r:?}");
        assert!((r.max.y - inner.max.y).abs() < 1e-3, "{r:?}");
        assert!((r.center().x - pane.center().x).abs() < 1e-3);
        assert!(!v.needs_fit);
        // An unobscured fit is the plain one.
        let mut plain = ViewTransform::default();
        plain.fit([400, 400], pane);
        let mut same = ViewTransform::default();
        same.fit_within([400, 400], pane, pane);
        assert_eq!((plain.zoom, plain.center), (same.zoom, same.center));
    }

    /// Media opens at zoom x1, centred clear of the bars; only the Fit command
    /// fits, once — the next placement is at x1 again.
    #[test]
    fn media_opens_at_x1_and_fits_only_when_asked() {
        let pane = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let inner = Rect::from_min_max(Pos2::new(0.0, 40.0), Pos2::new(800.0, 600.0));
        let mut v = ViewTransform::default();
        v.place_within([2000, 1000], pane, inner);
        assert_eq!(v.zoom, 1.0);
        assert!(!v.needs_fit);
        let r = v.image_rect([2000, 1000], pane);
        assert!((r.center() - inner.center()).length() < 1e-3, "{r:?}");
        v.request_fit();
        v.place_within([2000, 1000], pane, inner);
        assert!((v.zoom - 0.4).abs() < 1e-6, "{}", v.zoom);
        v.needs_fit = true; // e.g. the media changed size
        v.place_within([2000, 1000], pane, inner);
        assert_eq!(v.zoom, 1.0);
    }

    #[test]
    fn zoom_reads_as_a_factor_and_parses_back() {
        assert_eq!(fmt_zoom(1.0), "x1");
        assert_eq!(fmt_zoom(2.0), "x2");
        assert_eq!(fmt_zoom(1.5), "x1.5");
        assert_eq!(fmt_zoom(0.25), "x0.25");
        assert_eq!(fmt_zoom(0.4), "x0.4");
        assert_eq!(fmt_zoom(0.8), "x0.8");
        assert_eq!(fmt_zoom(1.0 / 3.0), "x0.33");
        assert_eq!(fmt_zoom(0.04), "x0.04");
        assert_eq!(fmt_zoom(0.00417), "x0.0042");
        for z in [1.0, 2.0, 1.5, 0.25, 0.4, 8.0] {
            assert_eq!(parse_zoom(&fmt_zoom(z)), Some(z));
        }
        assert_eq!(parse_zoom("4"), Some(4.0));
        assert_eq!(parse_zoom(" X 3 "), Some(3.0));
        assert_eq!(parse_zoom("1/8"), Some(0.125));
        assert_eq!(parse_zoom("50%"), Some(0.5));
        assert_eq!(parse_zoom("0"), None);
        assert_eq!(parse_zoom("-2"), None);
        assert_eq!(parse_zoom("1/0"), None);
        assert_eq!(parse_zoom("abc"), None);
        assert_eq!(parse_zoom("1e9"), Some(512.0));
    }
}
