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
/// fields change; `0` = still being designed, no promise yet.
pub const ABI_VERSION: u32 = 0;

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
