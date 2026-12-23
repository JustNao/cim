//! A layer a plugin draws (§20.4): one open file, its frames' data cached, and
//! the drawing of one as plain data the view paints and the export burns in.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cim_plugin::abi;
pub use cim_plugin::abi::{Dot, Line};
use eframe::egui::{Color32, ColorImage};
use rust_i18n::t;

use super::{answer, PluginId};

/// The memory one layer's loaded frames may take; the last one always stays.
const CACHE_BYTES: u64 = 256 << 20;

/// A layer file opened by a plugin. Shared by the workers and the export:
/// everything it does is behind its own locks.
pub struct PluginLayer {
    /// Tells it from any other, a re-read of the same file included.
    pub uid: u64,
    plugin: PluginId,
    path: PathBuf,
    api: abi::LayerApi,
    pub options: Vec<OptionSpec>,
    /// Playback waits for its frames.
    pub waits: bool,
    serial: bool,
    /// The instances no thread is using: at most one ever for a `serial` layer,
    /// whose lock is then held while it works.
    idle: Mutex<Vec<Instance>>,
    /// The frames loaded, the last used last.
    cache: Mutex<Vec<(usize, Loaded)>>,
}

/// One of the layer's options, as the plugin declares it.
#[derive(Clone, Debug)]
pub struct OptionSpec {
    pub kind: OptionKind,
    pub key: String,
    pub label: String,
    pub hover: String,
    pub default: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OptionKind {
    Toggle,
    Number(f64, f64),
    Choice(Vec<String>),
}

impl OptionSpec {
    /// `v` within what the option takes.
    pub fn clamp(&self, v: f64) -> f64 {
        match &self.kind {
            OptionKind::Toggle => (v != 0.0) as u8 as f64,
            OptionKind::Number(lo, hi) => v.max(*lo).min(*hi),
            OptionKind::Choice(c) => v.round().max(0.0).min(c.len().saturating_sub(1) as f64),
        }
    }
}

/// A frame of the media, as a layer's data is found by.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameAt {
    pub frame: usize,
    /// The file it is in, and its rank there.
    pub image: Option<(PathBuf, usize)>,
}

/// What a frame is drawn for: see [`abi::LayerView`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub area: [f32; 4],
    pub scale: f32,
    pub pixels: f32,
}

/// What a layer drew of a frame, in image coordinates.
#[derive(Default, PartialEq)]
pub struct Drawing {
    /// Under the marks, in order.
    pub images: Vec<Picture>,
    pub marks: Vec<Mark>,
}

impl Drawing {
    /// How many marks it has.
    pub fn len(&self) -> usize {
        let of = |m: &Mark| match m {
            Mark::Lines(l) => l.len(),
            Mark::Dots(d) => d.len(),
            Mark::Polygon { .. } => 1,
        };
        self.marks.iter().map(of).sum()
    }
}

#[derive(PartialEq)]
pub struct Picture {
    /// Left, top, right, bottom.
    pub rect: [f32; 4],
    pub image: Arc<ColorImage>,
}

#[derive(PartialEq)]
pub enum Mark {
    Lines(Vec<Line>),
    Dots(Vec<Dot>),
    Polygon {
        points: Vec<[f32; 2]>,
        width: f32,
        color: [u8; 4],
        fill: [u8; 4],
    },
}

struct Instance(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>);
// SAFETY: the ABI lets an instance move between threads, never be shared.
unsafe impl Send for Instance {}
impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(close) = self.1 {
            // SAFETY: the instance is not used again.
            unsafe { close(self.0) }
        }
    }
}

struct Data(*mut c_void, Option<unsafe extern "C" fn(*mut c_void)>, u64);
// SAFETY: the ABI has a frame's data used by several threads at once.
unsafe impl Send for Data {}
unsafe impl Sync for Data {}
impl Drop for Data {
    fn drop(&mut self) {
        if let Some(unload) = self.1 {
            // SAFETY: the last `Arc` of it is gone.
            unsafe { unload(self.0) }
        }
    }
}
/// `None` for a frame without data.
type Loaded = Option<Arc<Data>>;

impl std::fmt::Debug for PluginLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PluginLayer({}, {:?})",
            self.plugin.get().name(),
            self.path
        )
    }
}

impl PluginLayer {
    /// Open `path` with `plugin`, whatever kind of path it takes.
    pub fn open(plugin: PluginId, path: &Path) -> Result<PluginLayer, String> {
        let p = plugin.get();
        let missing = || t!("plugins.no_layer").into_owned();
        let fail = |why: String| t!("plugins.failed", plugin = p.name(), why = why).into_owned();
        let api = p
            .api()
            .map_err(fail)?
            .layer
            .ok_or_else(|| fail(missing()))?;
        if api.load.is_none() || api.draw.is_none() {
            return Err(fail(missing()));
        }
        static UIDS: AtomicU64 = AtomicU64::new(1);
        let mut layer = PluginLayer {
            uid: UIDS.fetch_add(1, Ordering::Relaxed),
            plugin,
            path: path.to_path_buf(),
            api,
            options: options(&api).map_err(fail)?,
            waits: false,
            serial: false,
            idle: Mutex::default(),
            cache: Mutex::default(),
        };
        let (first, flags) = layer.instance()?;
        layer.waits = flags & abi::LAYER_WAITS != 0;
        layer.serial = flags & abi::LAYER_SERIAL != 0;
        layer.idle.get_mut().unwrap().push(first);
        Ok(layer)
    }

    pub fn plugin_name(&self) -> &'static str {
        self.plugin.get().name()
    }

    fn fail(&self, why: String) -> String {
        t!("plugins.failed", plugin = self.plugin_name(), why = why).into_owned()
    }

    /// A new instance, and its `LAYER_*` flags.
    fn instance(&self) -> Result<(Instance, u32), String> {
        let open = self
            .api
            .open
            .ok_or_else(|| self.fail(t!("plugins.no_layer").into_owned()))?;
        let mut info = abi::LayerInfo {
            size: std::mem::size_of::<abi::LayerInfo>(),
            flags: 0,
            reserved: 0,
        };
        let mut why = String::new();
        // SAFETY: the ABI's call, its arguments alive until it returns.
        let h = unsafe {
            open(
                abi::Str::path(&self.path),
                &mut info,
                abi::TextOut::into(&mut why),
            )
        };
        if h.is_null() {
            answer(abi::ERR, (), why).map_err(|e| self.fail(e))?;
        }
        Ok((Instance(h, self.api.close), info.flags))
    }

    /// `at`'s data, from the cache or loaded now; `None` when it has none.
    fn data(&self, at: &FrameAt) -> Result<Loaded, String> {
        if let Some(d) = self.cached(at.frame) {
            return Ok(d);
        }
        let d = if self.serial {
            let mut idle = self.idle.lock().unwrap();
            // Another thread may have loaded it while this one waited.
            if let Some(d) = self.cached(at.frame) {
                return Ok(d);
            }
            self.load(idle.first_mut().expect("opened with one"), at)?
        } else {
            let taken = self.idle.lock().unwrap().pop();
            let mut i = match taken {
                Some(i) => i,
                None => self.instance()?.0,
            };
            let d = self.load(&mut i, at);
            self.idle.lock().unwrap().push(i);
            d?
        };
        let mut cache = self.cache.lock().unwrap();
        cache.retain(|(f, _)| *f != at.frame);
        cache.push((at.frame, d.clone()));
        let bytes = |d: &Loaded| d.as_ref().map_or(0, |d| d.2);
        let mut total: u64 = cache.iter().map(|(_, d)| bytes(d)).sum();
        while total > CACHE_BYTES && cache.len() > 1 {
            total -= bytes(&cache.remove(0).1);
        }
        Ok(d)
    }

    fn cached(&self, frame: usize) -> Option<Loaded> {
        let mut cache = self.cache.lock().unwrap();
        let k = cache.iter().position(|(f, _)| *f == frame)?;
        let hit = cache.remove(k);
        let d = hit.1.clone();
        cache.push(hit);
        Some(d)
    }

    fn load(&self, i: &mut Instance, at: &FrameAt) -> Result<Loaded, String> {
        let load = self.api.load.expect("checked at opening");
        let f = abi::FrameRef {
            size: std::mem::size_of::<abi::FrameRef>(),
            frame: at.frame as u64,
            image: match &at.image {
                Some((path, _)) => abi::Str::path(path),
                None => abi::Str::new(""),
            },
            page: at.image.as_ref().map_or(0, |(_, page)| *page as u64),
        };
        let (mut data, mut bytes, mut why) = (std::ptr::null_mut(), 0, String::new());
        // SAFETY: the ABI's call; `&mut Instance` keeps it to one thread.
        let code = unsafe { load(i.0, &f, &mut data, &mut bytes, abi::TextOut::into(&mut why)) };
        let got = answer(code, (), why).map_err(|e| self.fail(e))?;
        Ok(got.map(|()| Arc::new(Data(data, self.api.unload, bytes))))
    }

    /// Draw frame `at` as `view` shows it, with the options' values in their
    /// order; `None` when the frame has no data. Loads it first if need be: for
    /// a worker or the export's thread.
    pub fn draw(
        &self,
        at: &FrameAt,
        view: &View,
        values: &[f64],
    ) -> Result<Option<Drawing>, String> {
        let Some(data) = self.data(at)? else {
            return Ok(None);
        };
        let draw = self.api.draw.expect("checked at opening");
        let view = abi::LayerView {
            size: std::mem::size_of::<abi::LayerView>(),
            area: view.area,
            scale: view.scale,
            pixels: view.pixels,
        };
        let mut out = Drawing::default();
        let canvas = canvas(&mut out);
        let mut why = String::new();
        // SAFETY: the ABI's call; `out`, which the canvas points to, is only
        // touched through it meanwhile.
        let code = unsafe {
            draw(
                data.0,
                &view,
                values.as_ptr(),
                values.len(),
                &canvas,
                abi::TextOut::into(&mut why),
            )
        };
        answer(code, out, why).map_err(|e| self.fail(e))
    }

    /// What the plugin says of image point `x, y` on frame `at`.
    pub fn value(
        &self,
        at: &FrameAt,
        [x, y]: [f32; 2],
        values: &[f64],
    ) -> Result<Option<String>, String> {
        let (Some(value), Some(data)) = (self.api.value, self.data(at)?) else {
            return Ok(None);
        };
        let (mut text, mut why) = (String::new(), String::new());
        // SAFETY: the ABI's call.
        let code = unsafe {
            value(
                data.0,
                x,
                y,
                values.as_ptr(),
                values.len(),
                abi::TextOut::into(&mut text),
                abi::TextOut::into(&mut why),
            )
        };
        answer(code, text, why).map_err(|e| self.fail(e))
    }
}

/// The options `api` declares.
fn options(api: &abi::LayerApi) -> Result<Vec<OptionSpec>, String> {
    unsafe extern "C" fn put(ctx: *mut c_void, o: *const abi::OptionSpec) {
        // SAFETY: `ctx` is the list below; the option is the plugin's, for this
        // call.
        let (out, o) = unsafe { (&mut *(ctx as *mut Vec<OptionSpec>), abi::read(o)) };
        let Some(o) = o else { return };
        let (key, label, hover, choices) = unsafe {
            (
                o.key.text(),
                o.label.text(),
                o.hover.text(),
                o.choices.text(),
            )
        };
        let spec = OptionSpec {
            kind: match o.kind {
                abi::OPTION_NUMBER => OptionKind::Number(o.min, o.max.max(o.min)),
                abi::OPTION_CHOICE => {
                    OptionKind::Choice(choices.lines().map(str::to_string).collect())
                }
                _ => OptionKind::Toggle,
            },
            key,
            label,
            hover,
            default: o.default,
        };
        out.push(spec);
    }
    let Some(get) = api.options else {
        return Ok(Vec::new());
    };
    let (mut out, mut why) = (Vec::new(), String::new());
    let to = abi::OptionOut {
        ctx: &mut out as *mut Vec<OptionSpec> as *mut c_void,
        put: Some(put),
    };
    // SAFETY: the ABI's call.
    let code = unsafe { get(to, abi::TextOut::into(&mut why)) };
    answer(code, (), why)?;
    Ok(out)
}

fn color([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// A canvas filling `out`.
fn canvas(out: &mut Drawing) -> abi::Canvas {
    /// # Safety
    /// `p` holds `n` values.
    unsafe fn copy<T: Copy>(p: *const T, n: usize) -> Vec<T> {
        match p.is_null() || n == 0 {
            true => Vec::new(),
            false => std::slice::from_raw_parts(p, n).to_vec(),
        }
    }
    unsafe extern "C" fn lines(ctx: *mut c_void, p: *const Line, n: usize) {
        // SAFETY: `ctx` is `out`; the rest is the plugin's, as the ABI says.
        let (out, mut v) = unsafe { (&mut *(ctx as *mut Drawing), copy(p, n)) };
        v.retain(|l| [l.a, l.b].iter().flatten().all(|c| c.is_finite()));
        out.marks.push(Mark::Lines(v));
    }
    unsafe extern "C" fn dots(ctx: *mut c_void, p: *const Dot, n: usize) {
        // SAFETY: as above.
        let (out, mut v) = unsafe { (&mut *(ctx as *mut Drawing), copy(p, n)) };
        v.retain(|d| d.at.iter().all(|c| c.is_finite()));
        out.marks.push(Mark::Dots(v));
    }
    unsafe extern "C" fn polygon(ctx: *mut c_void, p: *const abi::Polygon) {
        // SAFETY: as above.
        let (out, p) = unsafe { (&mut *(ctx as *mut Drawing), &*p) };
        let points = unsafe { copy(p.points, p.n) };
        if points.len() >= 2 && points.iter().flatten().all(|c| c.is_finite()) {
            out.marks.push(Mark::Polygon {
                points,
                width: p.width,
                color: p.color,
                fill: p.fill,
            });
        }
    }
    unsafe extern "C" fn image(ctx: *mut c_void, i: *const abi::Image) {
        // SAFETY: as above.
        let (out, i) = unsafe { (&mut *(ctx as *mut Drawing), &*i) };
        let (w, h) = (i.width as usize, i.height as usize);
        if w * h == 0 || i.rgba.is_null() || !i.rect.iter().all(|c| c.is_finite()) {
            return;
        }
        let px = unsafe { std::slice::from_raw_parts(i.rgba, w * h) };
        let px = px.iter().map(|c| color(*c)).collect();
        out.images.push(Picture {
            rect: i.rect,
            image: Arc::new(ColorImage::new([w, h], px)),
        });
    }
    abi::Canvas {
        size: std::mem::size_of::<abi::Canvas>(),
        ctx: out as *mut Drawing as *mut c_void,
        lines: Some(lines),
        dots: Some(dots),
        polygon: Some(polygon),
        image: Some(image),
    }
}
