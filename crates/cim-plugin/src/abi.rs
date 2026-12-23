//! The C interface between cim and a plugin library: what crosses the boundary,
//! shared by both sides so they can't drift. A plugin's author never needs it
//! (the traits of this crate hide it); a plugin in another language does.
//!
//! **Rules**
//! - Only pointers, lengths and numbers cross. Neither side frees the other's
//!   memory: text and variable-sized results go through callbacks ([`TextOut`]).
//! - Every struct starts with its own `size`. The side reading one built by the
//!   other copies no more than that and zeroes the rest ([`read`]); the side
//!   filling one writes no more than the `size` it finds there ([`write()`]). So
//!   fields may be **appended**, never changed, and an older plugin keeps
//!   working. All-zero is a valid value of every field, and means "absent".
//! - A function returns [`OK`], [`END`] or [`ERR`] (its reason put in `err`).
//! - Nothing unwinds across the boundary.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

/// The version both sides must share. It moves only if a struct's existing
/// fields change, which would leave every plugin already built behind: append.
pub const ABI_VERSION: u32 = 1;

/// The one symbol a plugin exports ([`EntryFn`]).
pub const ENTRY: &[u8] = b"cim_plugin_entry\0";

pub const OK: i32 = 0;
/// Past the last frame.
pub const END: i32 = 1;
pub const ERR: i32 = -1;

/// Borrowed bytes, valid for the call they are passed to: UTF-8 text, or a path
/// ([`Str::path`]).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Str {
    pub ptr: *const u8,
    pub len: usize,
}

impl Str {
    pub fn new(s: &str) -> Str {
        Str {
            ptr: s.as_ptr(),
            len: s.len(),
        }
    }

    /// A path: its raw bytes on Unix, UTF-8 elsewhere.
    pub fn path(p: &Path) -> Str {
        let b = p.as_os_str().as_encoded_bytes();
        Str {
            ptr: b.as_ptr(),
            len: b.len(),
        }
    }

    /// # Safety
    /// `ptr` holds `len` bytes, alive as long as the result is used.
    pub unsafe fn bytes<'a>(self) -> &'a [u8] {
        if self.ptr.is_null() || self.len == 0 {
            return &[];
        }
        std::slice::from_raw_parts(self.ptr, self.len)
    }

    /// # Safety
    /// As [`Str::bytes`].
    pub unsafe fn text(self) -> String {
        String::from_utf8_lossy(self.bytes()).into_owned()
    }

    /// # Safety
    /// As [`Str::bytes`].
    pub unsafe fn to_path(self) -> PathBuf {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(self.bytes()))
        }
        #[cfg(not(unix))]
        PathBuf::from(self.text())
    }
}

/// Where a text result goes: `put` copies it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TextOut {
    pub ctx: *mut c_void,
    pub put: Option<unsafe extern "C" fn(*mut c_void, Str)>,
}

impl TextOut {
    /// Collect into `to` (replacing what it holds).
    pub fn into(to: &mut String) -> TextOut {
        unsafe extern "C" fn put(ctx: *mut c_void, s: Str) {
            // SAFETY: `ctx` is the `&mut String` below, borrowed for the call.
            unsafe { *(ctx as *mut String) = s.text() }
        }
        TextOut {
            ctx: to as *mut String as *mut c_void,
            put: Some(put),
        }
    }

    /// # Safety
    /// `ctx` is still what `put` expects.
    pub unsafe fn put(self, s: &str) {
        if let Some(put) = self.put {
            put(self.ctx, Str::new(s));
        }
    }
}

/// A struct that may cross in an older or newer form.
///
/// # Safety
/// `repr(C)`, its first field a `usize` holding the size of the struct as built
/// by whoever filled it, and all-zero a valid value.
pub unsafe trait Sized_: Copy {}

/// `T` as its builder made it: no more bytes than it says it has, the fields it
/// doesn't know left zero (absent).
///
/// # Safety
/// `p` is null or points to a struct following [`Sized_`]'s rules.
pub unsafe fn read<T: Sized_>(p: *const T) -> Option<T> {
    if p.is_null() {
        return None;
    }
    let size = *(p as *const usize);
    if size < std::mem::size_of::<usize>() {
        return None;
    }
    let mut out = std::mem::MaybeUninit::<T>::zeroed();
    std::ptr::copy_nonoverlapping(
        p as *const u8,
        out.as_mut_ptr() as *mut u8,
        size.min(std::mem::size_of::<T>()),
    );
    Some(out.assume_init())
}

/// Fill the struct at `p`, whose `size` its owner has set, with `v`: no more
/// bytes than it has room for, its `size` left alone.
///
/// # Safety
/// `p` points to a struct following [`Sized_`]'s rules.
pub unsafe fn write<T: Sized_>(p: *mut T, v: &T) {
    let head = std::mem::size_of::<usize>();
    let size = (*(p as *const usize)).min(std::mem::size_of::<T>());
    if size > head {
        std::ptr::copy_nonoverlapping(
            (v as *const T as *const u8).add(head),
            (p as *mut u8).add(head),
            size - head,
        );
    }
}

/// What cim gives a plugin, once, at loading. Valid until the program ends.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApi {
    pub size: usize,
    pub abi: u32,
    /// Threads the plugin may keep busy at once.
    pub threads: u32,
    pub ctx: *const c_void,
    /// A setting of this plugin, by key: [`OK`] with its text (a list's items
    /// one per line), [`END`] when there is none.
    pub setting: Option<unsafe extern "C" fn(*const c_void, Str, TextOut) -> i32>,
    pub log: Option<unsafe extern "C" fn(*const c_void, Str)>,
}
unsafe impl Sized_ for HostApi {}

/// What a plugin library provides: a table per kind, null for those it doesn't.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginApi {
    pub size: usize,
    pub abi: u32,
    pub reserved: u32,
    pub format: *const FormatApi,
    pub layer: *const LayerApi,
    pub dai: *const DaiApi,
    pub measure: *const MeasureApi,
}
unsafe impl Sized_ for PluginApi {}
// SAFETY: it only points to tables that never change.
unsafe impl Sync for PluginApi {}

impl PluginApi {
    pub const EMPTY: PluginApi = PluginApi {
        size: std::mem::size_of::<PluginApi>(),
        abi: ABI_VERSION,
        reserved: 0,
        format: std::ptr::null(),
        layer: std::ptr::null(),
        dai: std::ptr::null(),
        measure: std::ptr::null(),
    };
}

pub type EntryFn = unsafe extern "C" fn(*const HostApi) -> *const PluginApi;

// ---- formats ----

/// The media has a time per frame ([`FormatApi::times`]).
pub const MEDIA_TIMES: u32 = 1;
/// Frames are best read in order, by one reader at a time (a stream): cim
/// queues them on one instance instead of opening several.
pub const MEDIA_SERIAL: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MediaInfo {
    pub size: usize,
    pub frames: u64,
    /// 0 = unknown.
    pub fps: f64,
    /// `MEDIA_*`.
    pub flags: u32,
    pub reserved: u32,
}
unsafe impl Sized_ for MediaInfo {}

/// [`FrameInfo::sample`].
pub const SAMPLE_U8: u32 = 1;
pub const SAMPLE_U16: u32 = 2;
pub const SAMPLE_F32: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameInfo {
    pub size: usize,
    pub width: u32,
    pub height: u32,
    /// 1 (grey), 3 (RGB) or 4 (RGBA), interleaved.
    pub channels: u32,
    /// `SAMPLE_*`, in the machine's byte order.
    pub sample: u32,
}
unsafe impl Sized_ for FrameInfo {}

/// A file format. An instance (what `open` returns) is used by one thread at a
/// time; cim may open several of one file to decode its frames side by side.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FormatApi {
    pub size: usize,
    /// Null with a reason in the last argument when the file can't be opened.
    pub open: Option<unsafe extern "C" fn(Str, *mut MediaInfo, TextOut) -> *mut c_void>,
    pub frame_info: Option<unsafe extern "C" fn(*mut c_void, u64, *mut FrameInfo, TextOut) -> i32>,
    /// Decode a frame into `len` bytes at the pointer: exactly what its
    /// `frame_info` just said, zeroed, aligned for its sample type.
    pub decode: Option<unsafe extern "C" fn(*mut c_void, u64, *mut c_void, usize, TextOut) -> i32>,
    /// Fill every frame's time, in nanoseconds.
    pub times: Option<unsafe extern "C" fn(*mut c_void, *mut i64, usize, TextOut) -> i32>,
    pub close: Option<unsafe extern "C" fn(*mut c_void)>,
}
unsafe impl Sized_ for FormatApi {}

// ---- layers ----

/// Playback waits for this layer's frame, shown together with the image's.
/// Without it the image shows at once and the layer follows.
pub const LAYER_WAITS: u32 = 1;
/// One instance per layer; otherwise cim opens several to load frames side by
/// side.
pub const LAYER_SERIAL: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LayerInfo {
    pub size: usize,
    /// `LAYER_*`.
    pub flags: u32,
    pub reserved: u32,
}
unsafe impl Sized_ for LayerInfo {}

/// The frame a layer is loaded for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameRef {
    pub size: usize,
    /// Its rank in the media, from 0.
    pub frame: u64,
    /// The image or sequence file it is in (empty when it is in none), and its
    /// rank within that file.
    pub image: Str,
    pub page: u64,
}
unsafe impl Sized_ for FrameRef {}

/// How a layer is seen. Coordinates are the image's, in pixels, x to the right
/// and y down: the image covers `0..width`, `0..height`, so its first pixel's
/// centre is at 0.5, 0.5.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LayerView {
    pub size: usize,
    /// What to draw: left, top, right, bottom. A little more than is visible.
    pub area: [f32; 4],
    /// Screen points per image pixel (the zoom).
    pub scale: f32,
    /// Physical pixels per screen point.
    pub pixels: f32,
}
unsafe impl Sized_ for LayerView {}

/// A line, or an arrow whose head is at `b`. Positions are in image pixels;
/// `width` and `head` (0 = none) are lengths on screen, in points.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub width: f32,
    pub head: f32,
    /// Red, green, blue, alpha (not premultiplied), as every colour here.
    pub color: [u8; 4],
}

/// A disc, or a circle `width` points wide (0 = filled); `radius` in points.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub at: [f32; 2],
    pub radius: f32,
    pub width: f32,
    pub color: [u8; 4],
}

/// A closed outline of `n` points.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Polygon {
    pub points: *const [f32; 2],
    pub n: usize,
    /// Its stroke's, in points.
    pub width: f32,
    pub color: [u8; 4],
    /// Alpha 0 = none; right only when the outline is convex.
    pub fill: [u8; 4],
}

/// `width * height` RGBA pixels, row by row, stretched over `rect` (left, top,
/// right, bottom).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Image {
    pub rect: [f32; 4],
    pub width: u32,
    pub height: u32,
    pub rgba: *const [u8; 4],
}

/// What a layer draws with. The images go under everything else, in the order
/// given; the rest is painted in the order given. All data is copied.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Canvas {
    pub size: usize,
    pub ctx: *mut c_void,
    pub lines: Option<unsafe extern "C" fn(*mut c_void, *const Line, usize)>,
    pub dots: Option<unsafe extern "C" fn(*mut c_void, *const Dot, usize)>,
    pub polygon: Option<unsafe extern "C" fn(*mut c_void, *const Polygon)>,
    pub image: Option<unsafe extern "C" fn(*mut c_void, *const Image)>,
}
unsafe impl Sized_ for Canvas {}

/// [`OptionSpec::kind`]: a switch (0 or 1), a number, a choice (its rank).
pub const OPTION_TOGGLE: u32 = 0;
pub const OPTION_NUMBER: u32 = 1;
pub const OPTION_CHOICE: u32 = 2;

/// An option shown in cim's Layers window. Its value is a number whatever its
/// kind; `draw` and `value` get them all, in the order declared.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OptionSpec {
    pub size: usize,
    /// `OPTION_*`.
    pub kind: u32,
    pub reserved: u32,
    /// How the command line names it: letters, digits, `-` and `_`.
    pub key: Str,
    pub label: Str,
    pub hover: Str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    /// The choices' labels, one per line.
    pub choices: Str,
}
unsafe impl Sized_ for OptionSpec {}

/// Where the options go: `put` copies one.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OptionOut {
    pub ctx: *mut c_void,
    pub put: Option<unsafe extern "C" fn(*mut c_void, *const OptionSpec)>,
}

/// A layer drawn over the images. An instance (what `open` returns) is used by
/// one thread at a time; a frame's data (what `load` gives) by several at once.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LayerApi {
    pub size: usize,
    pub options: Option<unsafe extern "C" fn(OptionOut, TextOut) -> i32>,
    /// Null with a reason in the last argument when the file can't be opened.
    pub open: Option<unsafe extern "C" fn(Str, *mut LayerInfo, TextOut) -> *mut c_void>,
    /// A frame's data and the bytes it takes; [`END`] when it has none.
    pub load: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *const FrameRef,
            *mut *mut c_void,
            *mut u64,
            TextOut,
        ) -> i32,
    >,
    /// Free what `load` gave.
    pub unload: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Draw a frame's data, with the options' values.
    pub draw: Option<
        unsafe extern "C" fn(
            *const c_void,
            *const LayerView,
            *const f64,
            usize,
            *const Canvas,
            TextOut,
        ) -> i32,
    >,
    /// The text shown for a point of the image, given the options' values;
    /// [`END`] when there is nothing there.
    pub value: Option<
        unsafe extern "C" fn(*const c_void, f32, f32, *const f64, usize, TextOut, TextOut) -> i32,
    >,
    pub close: Option<unsafe extern "C" fn(*mut c_void)>,
}
unsafe impl Sized_ for LayerApi {}

// ---- DAI (auxiliary per-image information) ----

/// Several frames, one file each or all in a few; otherwise a single image.
pub const DAI_SEQUENCE: u32 = 1;

/// The media whose DAI is asked for.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DaiRequest {
    pub size: usize,
    /// Its files, in order: one file, or one per frame of a numbered run, or
    /// several sequences end to end.
    pub files: *const Str,
    pub n_files: usize,
    /// What the user named for it (`--dai`), in order: files or folders. Empty
    /// when cim is looking by itself.
    pub named: *const Str,
    pub n_named: usize,
    /// `DAI_*`.
    pub flags: u32,
    pub reserved: u32,
}
unsafe impl Sized_ for DaiRequest {}

/// [`Cell::kind`]: which field holds the value.
pub const CELL_EMPTY: u32 = 0;
pub const CELL_INT: u32 = 1;
pub const CELL_FLOAT: u32 = 2;
pub const CELL_TEXT: u32 = 3;
/// [`Cell::flags`]: worked out from the values around it, not recorded for this
/// frame. cim shows it as such.
pub const CELL_FILLED: u32 = 1;

/// One value of a column.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Cell {
    /// `CELL_EMPTY`...
    pub kind: u32,
    /// `CELL_FILLED`.
    pub flags: u32,
    pub int: i64,
    pub float: f64,
    pub text: Str,
}

/// Where a media's DAI goes. All data is copied.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DaiOut {
    pub size: usize,
    pub ctx: *mut c_void,
    /// Add a column: its name, then a cell per frame, from the media's first. A
    /// column shorter than the others ends with empty cells.
    pub column: Option<unsafe extern "C" fn(*mut c_void, Str, *const Cell, usize)>,
    /// Name the column holding each frame's time, and how many nanoseconds its
    /// unit is.
    pub time: Option<unsafe extern "C" fn(*mut c_void, Str, f64)>,
}
unsafe impl Sized_ for DaiOut {}

/// Finds and reads the DAI of a media, before cim looks for it itself. Called
/// from several threads at once, for different media.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DaiApi {
    pub size: usize,
    /// [`END`] when this media isn't its business: the next plugin is asked,
    /// then cim looks.
    pub load: Option<unsafe extern "C" fn(*const DaiRequest, *const DaiOut, TextOut) -> i32>,
}
unsafe impl Sized_ for DaiApi {}

// ---- measurements ----

/// What a probe is, as [`Area::probe`] and, added together, as
/// [`MeasureInfo::probes`]: one pixel; a rectangle, square to the image or turned
/// (the whole frame too); a line.
pub const PROBE_PIXEL: u32 = 1;
pub const PROBE_ZONE: u32 = 2;
pub const PROBE_LINE: u32 = 4;

/// What a measurement is, beside its values.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeasureInfo {
    pub size: usize,
    /// The probes it can be taken on (`PROBE_*`).
    pub probes: u32,
    pub reserved: u32,
    /// Its curve's name, empty when it draws none, and the unit along its x axis.
    pub curve: Str,
    pub unit: Str,
}
unsafe impl Sized_ for MeasureInfo {}

/// One value a measurement gives.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ValueSpec {
    pub size: usize,
    /// Short: it heads a column.
    pub label: Str,
    pub hover: Str,
}
unsafe impl Sized_ for ValueSpec {}

/// Where a measurement describes itself: `info` once, `value` for each value, in
/// the order [`MeasureApi::measure`] gives them. All data is copied.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeasureOut {
    pub size: usize,
    pub ctx: *mut c_void,
    pub info: Option<unsafe extern "C" fn(*mut c_void, *const MeasureInfo)>,
    pub value: Option<unsafe extern "C" fn(*mut c_void, *const ValueSpec)>,
}
unsafe impl Sized_ for MeasureOut {}

/// The pixels under a probe, for the call they are passed to. A zone's are read in
/// the frame itself: its bounding rectangle, cut at the image's edges. A line's are
/// one row, a sample a pixel along it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Area {
    pub size: usize,
    /// `PROBE_*`: one of them.
    pub probe: u32,
    /// `SAMPLE_*`.
    pub sample: u32,
    pub width: u32,
    pub height: u32,
    /// 1 (grey), 3 (RGB) or 4 (RGBA), interleaved.
    pub channels: u32,
    pub reserved: u32,
    /// Where the first pixel is in the image (0, 0 for a line).
    pub x: u32,
    pub y: u32,
    /// A line's ends, x then y, in image pixels.
    pub ends: [f32; 4],
    /// The first sample, and how many there are from a row to the next.
    pub data: *const c_void,
    pub stride: usize,
    /// `width * height` bytes, 0 for a pixel outside the probe (a turned zone's
    /// corners, a line's end off the image). Null when all are inside.
    pub mask: *const u8,
}
unsafe impl Sized_ for Area {}

/// Where a curve goes: `put` copies its values, evenly spaced from 0 to the last
/// argument. NaN breaks it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CurveOut {
    pub ctx: *mut c_void,
    pub put: Option<unsafe extern "C" fn(*mut c_void, *const f32, usize, f64)>,
}

/// A measurement of what a probe covers. Called from several threads at once.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeasureApi {
    pub size: usize,
    pub describe: Option<unsafe extern "C" fn(*const MeasureOut, TextOut) -> i32>,
    /// Fill as many values as `describe` named; NaN, which they hold already, for
    /// one there is nothing to say of. [`END`] when that is all of them.
    pub measure: Option<unsafe extern "C" fn(*const Area, *mut f64, usize, TextOut) -> i32>,
    /// [`END`] when this area has none.
    pub curve: Option<unsafe extern "C" fn(*const Area, CurveOut, TextOut) -> i32>,
}
unsafe impl Sized_ for MeasureApi {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Version 1 as it was frozen: where each struct's fields are, and its size.
    /// Plugins already built rely on it, so **no line here is ever changed**. A
    /// struct starting with its `size` may grow after the fields listed.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn version_1_never_moves() {
        macro_rules! at {
            ($t:ident $($f:ident)+) => {
                [$(std::mem::offset_of!($t, $f)),+]
            };
        }
        macro_rules! grows {
            ($t:ident { $($f:ident)+ } $at:tt $size:literal) => {
                assert_eq!(at!($t $($f)+), $at, stringify!($t));
                assert!(std::mem::size_of::<$t>() >= $size, stringify!($t));
            };
        }
        macro_rules! fixed {
            ($t:ident { $($f:ident)+ } $at:tt $size:literal) => {
                assert_eq!(at!($t $($f)+), $at, stringify!($t));
                assert_eq!(std::mem::size_of::<$t>(), $size, stringify!($t));
            };
        }
        assert_eq!(ABI_VERSION, 1);
        fixed!(Str { ptr len } [0, 8] 16);
        fixed!(TextOut { ctx put } [0, 8] 16);
        grows!(HostApi { size abi threads ctx setting log } [0, 8, 12, 16, 24, 32] 40);
        grows!(PluginApi { size abi reserved format layer dai measure } [0, 8, 12, 16, 24, 32, 40] 48);
        grows!(MediaInfo { size frames fps flags reserved } [0, 8, 16, 24, 28] 32);
        grows!(FrameInfo { size width height channels sample } [0, 8, 12, 16, 20] 24);
        grows!(FormatApi { size open frame_info decode times close } [0, 8, 16, 24, 32, 40] 48);
        grows!(LayerInfo { size flags reserved } [0, 8, 12] 16);
        grows!(FrameRef { size frame image page } [0, 8, 16, 32] 40);
        grows!(LayerView { size area scale pixels } [0, 8, 24, 28] 32);
        fixed!(Line { a b width head color } [0, 8, 16, 20, 24] 28);
        fixed!(Dot { at radius width color } [0, 8, 12, 16] 20);
        fixed!(Polygon { points n width color fill } [0, 8, 16, 20, 24] 32);
        fixed!(Image { rect width height rgba } [0, 16, 20, 24] 32);
        grows!(Canvas { size ctx lines dots polygon image } [0, 8, 16, 24, 32, 40] 48);
        grows!(OptionSpec { size kind reserved key label hover default min max choices } [0, 8, 12, 16, 32, 48, 64, 72, 80, 88] 104);
        fixed!(OptionOut { ctx put } [0, 8] 16);
        grows!(LayerApi { size options open load unload draw value close } [0, 8, 16, 24, 32, 40, 48, 56] 64);
        grows!(DaiRequest { size files n_files named n_named flags reserved } [0, 8, 16, 24, 32, 40, 44] 48);
        fixed!(Cell { kind flags int float text } [0, 4, 8, 16, 24] 40);
        grows!(DaiOut { size ctx column time } [0, 8, 16, 24] 32);
        grows!(DaiApi { size load } [0, 8] 16);
        grows!(MeasureInfo { size probes reserved curve unit } [0, 8, 12, 16, 32] 48);
        grows!(ValueSpec { size label hover } [0, 8, 24] 40);
        grows!(MeasureOut { size ctx info value } [0, 8, 16, 24] 32);
        grows!(Area { size probe sample width height channels reserved x y ends data stride mask } [0, 8, 12, 16, 20, 24, 28, 32, 36, 40, 56, 64, 72] 80);
        fixed!(CurveOut { ctx put } [0, 8] 16);
        grows!(MeasureApi { size describe measure curve } [0, 8, 16, 24] 32);
    }
}
