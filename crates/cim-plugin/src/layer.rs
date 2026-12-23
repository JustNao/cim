//! A new kind of information drawn over the images.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use crate::abi::{self, LayerApi, Str, TextOut};
pub use crate::abi::{Dot, Line};
use crate::{guard, Result};

/// How cim is to run a layer ([`Layer::info`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct LayerInfo {
    /// Playback waits for each frame of this layer, which then always shows with
    /// its image. Otherwise the image shows at once and the layer follows when
    /// it can — never over another frame's image either way.
    pub waits: bool,
    /// Load every frame with one instance (a stream, or an index costly to read
    /// twice). Otherwise cim opens several to load frames side by side.
    pub serial: bool,
}

/// The frame to load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Its rank in the media, from 0.
    pub index: usize,
    /// The image or sequence file it is in, and its rank within that file: what
    /// data stored per image is found by.
    pub image: Option<PathBuf>,
    pub page: usize,
}

/// An option of the layer, shown in cim's Layers window. Its values are shared
/// by every layer of the plugin, so that they compare.
#[derive(Clone, Copy, Debug)]
pub struct Opt {
    /// How the command line names it: letters, digits, `-` and `_`.
    pub key: &'static str,
    pub label: &'static str,
    /// Its tooltip; may be empty.
    pub hover: &'static str,
    pub kind: OptKind,
}

#[derive(Clone, Copy, Debug)]
pub enum OptKind {
    Toggle(bool),
    Number {
        default: f64,
        min: f64,
        max: f64,
    },
    Choice {
        default: usize,
        labels: &'static [&'static str],
    },
}

impl Opt {
    pub const fn toggle(key: &'static str, label: &'static str, on: bool) -> Opt {
        Opt::new(key, label, OptKind::Toggle(on))
    }

    pub const fn number(
        key: &'static str,
        label: &'static str,
        default: f64,
        min: f64,
        max: f64,
    ) -> Opt {
        Opt::new(key, label, OptKind::Number { default, min, max })
    }

    /// One of `labels`; its value is the rank picked.
    pub const fn choice(
        key: &'static str,
        label: &'static str,
        default: usize,
        labels: &'static [&'static str],
    ) -> Opt {
        Opt::new(key, label, OptKind::Choice { default, labels })
    }

    const fn new(key: &'static str, label: &'static str, kind: OptKind) -> Opt {
        Opt {
            key,
            label,
            hover: "",
            kind,
        }
    }

    pub const fn hover(mut self, text: &'static str) -> Opt {
        self.hover = text;
        self
    }

    fn default(&self) -> f64 {
        match self.kind {
            OptKind::Toggle(on) => on as u8 as f64,
            OptKind::Number { default, .. } => default,
            OptKind::Choice { default, .. } => default as f64,
        }
    }
}

/// The options' current values, by key.
#[derive(Clone, Debug)]
pub struct Options {
    specs: &'static [Opt],
    values: Vec<f64>,
}

impl Options {
    /// Their defaults (for a test).
    pub fn defaults(specs: &'static [Opt]) -> Options {
        Options {
            specs,
            values: Vec::new(),
        }
    }

    /// Option `key`'s value.
    ///
    /// # Panics
    /// When no option has that key: a mistake in the plugin.
    pub fn number(&self, key: &str) -> f64 {
        let at = self.specs.iter().position(|o| o.key == key);
        let at = at.unwrap_or_else(|| panic!("no option {key:?}"));
        self.values
            .get(at)
            .copied()
            .unwrap_or_else(|| self.specs[at].default())
    }

    pub fn on(&self, key: &str) -> bool {
        self.number(key) != 0.0
    }

    /// The rank picked.
    pub fn choice(&self, key: &str) -> usize {
        self.number(key).max(0.0) as usize
    }
}

/// How the layer is seen. Every coordinate is the image's, in pixels, x to the
/// right and y down; the first pixel's **centre** is at `0.5, 0.5`.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// What to draw: left, top, right, bottom. A little more than is visible,
    /// and never outside the image.
    pub area: [f32; 4],
    /// Screen points per image pixel (the zoom): a mark every `24.0 / scale`
    /// pixels stays 24 points from the next whatever the zoom.
    pub scale: f32,
    /// Physical pixels per screen point.
    pub pixels: f32,
}

impl View {
    /// The samples of a grid to draw, along x and y: `cols * rows` samples, each
    /// covering `cell` image pixels, thinned out so that they are at least
    /// `spacing` points apart. The samples kept don't depend on the area, so they
    /// stay in place while panning. For the arrows of a vector map:
    ///
    /// ```ignore
    /// let (xs, ys) = view.grid([map.cols, map.rows], map.cell, 24.0);
    /// for y in ys { for x in xs.clone() { … } }
    /// ```
    pub fn grid(
        &self,
        [cols, rows]: [usize; 2],
        cell: f32,
        spacing: f32,
    ) -> (
        std::iter::StepBy<std::ops::Range<usize>>,
        std::iter::StepBy<std::ops::Range<usize>>,
    ) {
        let step = (spacing / (cell * self.scale).max(1e-9)).ceil().max(1.0) as usize;
        let along = |lo: f32, hi: f32, n: usize| {
            let step = step.min(n.max(1));
            // The middle sample of each group of `step`.
            let half = (step - 1) / 2;
            let first = ((lo / cell).floor().max(0.0) as usize) / step * step + half;
            let end = ((hi / cell).ceil().max(0.0) as usize).min(n);
            (first..end.max(first)).step_by(step)
        };
        let [x0, y0, x1, y1] = self.area;
        (along(x0, x1, cols), along(y0, y1, rows))
    }
}

/// What a layer draws on. Images go under everything else.
pub struct Canvas<'a> {
    api: abi::Canvas,
    _cim: std::marker::PhantomData<&'a ()>,
}

impl Canvas<'_> {
    pub fn lines(&mut self, lines: &[Line]) {
        if let Some(f) = self.api.lines {
            // SAFETY: cim's function, copying the slice.
            unsafe { f(self.api.ctx, lines.as_ptr(), lines.len()) }
        }
    }

    pub fn dots(&mut self, dots: &[Dot]) {
        if let Some(f) = self.api.dots {
            // SAFETY: as above.
            unsafe { f(self.api.ctx, dots.as_ptr(), dots.len()) }
        }
    }

    /// A closed outline: its stroke's width in points and colour, and its fill
    /// (alpha 0 = none), right only when the outline is convex.
    pub fn polygon(&mut self, points: &[[f32; 2]], width: f32, color: [u8; 4], fill: [u8; 4]) {
        if let Some(f) = self.api.polygon {
            let p = abi::Polygon {
                points: points.as_ptr(),
                n: points.len(),
                width,
                color,
                fill,
            };
            // SAFETY: as above.
            unsafe { f(self.api.ctx, &p) }
        }
    }

    /// `rgba`, `width` pixels a row, stretched over `rect` (left, top, right,
    /// bottom).
    pub fn image(&mut self, rect: [f32; 4], width: usize, rgba: &[[u8; 4]]) {
        let height = rgba.len() / width.max(1);
        if height == 0 || width * height != rgba.len() {
            return;
        }
        if let Some(f) = self.api.image {
            let i = abi::Image {
                rect,
                width: width as u32,
                height: height as u32,
                rgba: rgba.as_ptr(),
            };
            // SAFETY: as above.
            unsafe { f(self.api.ctx, &i) }
        }
    }

    /// The colour `color(x, y)` of each sample of a grid of `cols * rows`
    /// samples, each covering `cell` image pixels: only those in the view, and
    /// no more of them than the screen has pixels.
    pub fn map(
        &mut self,
        view: &View,
        [cols, rows]: [usize; 2],
        cell: f32,
        mut color: impl FnMut(usize, usize) -> [u8; 4],
    ) {
        let step = (1.0 / (cell * view.scale * view.pixels).max(1e-9)).max(1.0) as usize;
        let step = step.min(cols.max(rows).max(1));
        // Whole groups of `step` samples, counted from the first, so panning
        // doesn't change which are picked.
        let along = |lo: f32, hi: f32, n: usize| {
            let first = ((lo / cell).floor().max(0.0) as usize) / step;
            let end = ((hi / cell).ceil().max(0.0) as usize).min(n).div_ceil(step);
            first..end.max(first)
        };
        let [x0, y0, x1, y1] = view.area;
        let (xs, ys) = (along(x0, x1, cols), along(y0, y1, rows));
        if xs.is_empty() || ys.is_empty() {
            return;
        }
        let mut rgba = Vec::with_capacity(xs.len() * ys.len());
        for y in ys.clone() {
            for x in xs.clone() {
                rgba.push(color(x * step, y * step));
            }
        }
        let side = cell * step as f32;
        let rect = [xs.start, ys.start, xs.end, ys.end].map(|v| v as f32 * side);
        self.image(rect, xs.len(), &rgba);
    }
}

/// An open layer: one file (or folder) named by the user with `--layer`, or
/// added in the Layers window.
pub trait Layer: Sized + Send + 'static {
    /// One frame's data. Loaded once, kept by cim while it has room, and drawn
    /// again at each zoom: hold what drawing needs, ready to use.
    type Data: Send + Sync + 'static;

    /// The options, the same for every layer of the plugin.
    const OPTIONS: &'static [Opt] = &[];

    /// Open `path`: a file with one of the extensions `plugin.json` lists in
    /// `layers`, or a folder of such files (data stored per image).
    fn open(path: &Path) -> Result<Self>;

    fn info(&self) -> LayerInfo {
        LayerInfo::default()
    }

    /// The data of `frame`, `None` when it has none.
    fn load(&mut self, frame: &Frame) -> Result<Option<Self::Data>>;

    /// The memory `data` takes, for cim's cache.
    fn bytes(data: &Self::Data) -> usize;

    /// Draw `data`, for the export too. Called at each change of zoom.
    fn draw(
        data: &Self::Data,
        view: &View,
        options: &Options,
        canvas: &mut Canvas<'_>,
    ) -> Result<()>;

    /// The text shown under the cursor at image point `x, y`.
    fn value(_data: &Self::Data, _x: f32, _y: f32, _options: &Options) -> Option<String> {
        None
    }
}

unsafe extern "C" fn options<T: Layer>(out: abi::OptionOut, err: TextOut) -> i32 {
    guard(err, || {
        let Some(put) = out.put else {
            return Ok(abi::OK);
        };
        for o in T::OPTIONS {
            let (kind, min, max, choices) = match o.kind {
                OptKind::Toggle(_) => (abi::OPTION_TOGGLE, 0.0, 1.0, String::new()),
                OptKind::Number { min, max, .. } => (abi::OPTION_NUMBER, min, max, String::new()),
                OptKind::Choice { labels, .. } => (
                    abi::OPTION_CHOICE,
                    0.0,
                    labels.len().saturating_sub(1) as f64,
                    labels.join("\n"),
                ),
            };
            let spec = abi::OptionSpec {
                size: std::mem::size_of::<abi::OptionSpec>(),
                kind,
                reserved: 0,
                key: Str::new(o.key),
                label: Str::new(o.label),
                hover: Str::new(o.hover),
                default: o.default(),
                min,
                max,
                choices: Str::new(&choices),
            };
            // SAFETY: cim's function, copying the option.
            unsafe { put(out.ctx, &spec) };
        }
        Ok(abi::OK)
    })
}

unsafe extern "C" fn open<T: Layer>(
    path: Str,
    info: *mut abi::LayerInfo,
    err: TextOut,
) -> *mut c_void {
    let mut handle = std::ptr::null_mut();
    guard(err, || {
        let t = T::open(&unsafe { path.to_path() })?;
        let i = t.info();
        let flag = |on: bool, f: u32| if on { f } else { 0 };
        let i = abi::LayerInfo {
            size: 0,
            flags: flag(i.waits, abi::LAYER_WAITS) | flag(i.serial, abi::LAYER_SERIAL),
            reserved: 0,
        };
        // SAFETY: cim passes a struct with its `size` set.
        unsafe { abi::write(info, &i) };
        handle = Box::into_raw(Box::new(t)) as *mut c_void;
        Ok(abi::OK)
    });
    handle
}

unsafe extern "C" fn load<T: Layer>(
    h: *mut c_void,
    frame: *const abi::FrameRef,
    out: *mut *mut c_void,
    bytes: *mut u64,
    err: TextOut,
) -> i32 {
    // SAFETY: `h` came from `open` and is used by one thread at a time.
    let t = unsafe { &mut *(h as *mut T) };
    guard(err, || {
        // SAFETY: cim's struct, its path alive for the call.
        let frame = unsafe {
            let f = abi::read(frame).ok_or("no frame")?;
            Frame {
                index: f.frame as usize,
                image: (f.image.len > 0).then(|| f.image.to_path()),
                page: f.page as usize,
            }
        };
        let Some(data) = t.load(&frame)? else {
            return Ok(abi::END);
        };
        // SAFETY: cim's own variables.
        unsafe {
            *bytes = T::bytes(&data) as u64;
            *out = Box::into_raw(Box::new(data)) as *mut c_void;
        }
        Ok(abi::OK)
    })
}

unsafe extern "C" fn unload<T: Layer>(data: *mut c_void) {
    // SAFETY: `data` came from `load`, and is not used again.
    let data = unsafe { Box::from_raw(data as *mut T::Data) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(data)));
}

/// The options' values as cim gives them.
unsafe fn values<T: Layer>(values: *const f64, n: usize) -> Options {
    let values = match values.is_null() || n == 0 {
        true => Vec::new(),
        false => std::slice::from_raw_parts(values, n).to_vec(),
    };
    Options {
        specs: T::OPTIONS,
        values,
    }
}

unsafe extern "C" fn draw<T: Layer>(
    data: *const c_void,
    view: *const abi::LayerView,
    opts: *const f64,
    n: usize,
    canvas: *const abi::Canvas,
    err: TextOut,
) -> i32 {
    guard(err, || {
        // SAFETY: `data` came from `load`, and `T::Data` is `Sync`; the rest is
        // cim's, for this call.
        let (data, view, options, api) = unsafe {
            (
                &*(data as *const T::Data),
                abi::read(view).ok_or("no view")?,
                values::<T>(opts, n),
                abi::read(canvas).ok_or("no canvas")?,
            )
        };
        let view = View {
            area: view.area,
            scale: view.scale,
            pixels: view.pixels,
        };
        let mut canvas = Canvas {
            api,
            _cim: std::marker::PhantomData,
        };
        T::draw(data, &view, &options, &mut canvas)?;
        Ok(abi::OK)
    })
}

unsafe extern "C" fn value<T: Layer>(
    data: *const c_void,
    x: f32,
    y: f32,
    opts: *const f64,
    n: usize,
    out: TextOut,
    err: TextOut,
) -> i32 {
    guard(err, || {
        // SAFETY: as in `draw`.
        let (data, options) = unsafe { (&*(data as *const T::Data), values::<T>(opts, n)) };
        let Some(text) = T::value(data, x, y, &options) else {
            return Ok(abi::END);
        };
        unsafe { out.put(&text) };
        Ok(abi::OK)
    })
}

unsafe extern "C" fn close<T: Layer>(h: *mut c_void) {
    // SAFETY: `h` came from `open`, and is not used again.
    let t = unsafe { Box::from_raw(h as *mut T) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(t)));
}

/// `T`'s functions, for [`export_plugin!`](crate::export_plugin).
pub const fn table<T: Layer>() -> LayerApi {
    LayerApi {
        size: std::mem::size_of::<LayerApi>(),
        options: Some(options::<T>),
        open: Some(open::<T>),
        load: Some(load::<T>),
        unload: Some(unload::<T>),
        draw: Some(draw::<T>),
        value: Some(value::<T>),
        close: Some(close::<T>),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The samples kept are the same wherever the view is, and as far apart as
    /// asked.
    #[test]
    fn a_grid_stays_in_place_while_panning() {
        let view = |x0: f32, x1: f32, scale: f32| View {
            area: [x0, 0.0, x1, 8.0],
            scale,
            pixels: 1.0,
        };
        let xs = |v: View| v.grid([100, 8], 2.0, 24.0).0.collect::<Vec<_>>();
        // 2 pixels a sample at zoom 3: 6 points, so one in four.
        let all = xs(view(0.0, 200.0, 3.0));
        assert!(all.windows(2).all(|w| w[1] - w[0] == 4));
        let some = xs(view(37.0, 90.0, 3.0));
        assert!(!some.is_empty() && some.iter().all(|x| all.contains(x)));
        // Zoomed in enough: every sample.
        assert_eq!(xs(view(0.0, 10.0, 50.0)), [0, 1, 2, 3, 4]);
        // Far out: at least one, never a step of nothing.
        assert_eq!(xs(view(0.0, 200.0, 1e-6)).len(), 1);
    }

    #[test]
    fn options_fall_back_on_their_defaults() {
        const OPTS: &[Opt] = &[
            Opt::toggle("on", "On", true),
            Opt::choice("by", "By", 1, &["a", "b"]),
        ];
        let o = Options::defaults(OPTS);
        assert!(o.on("on"));
        assert_eq!(o.choice("by"), 1);
        let o = Options {
            specs: OPTS,
            values: vec![0.0],
        };
        assert!(!o.on("on") && o.choice("by") == 1);
    }
}
