//! A file format cim doesn't read by itself.

use std::ffi::c_void;
use std::path::Path;

use crate::abi::{self, FormatApi, Str, TextOut};
use crate::{guard, Result};

/// What a file holds ([`Format::info`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct MediaInfo {
    /// Must be known at opening. When it is only an estimate, give the upper
    /// bound: [`Format::frame_info`] may still answer `None` past the end.
    pub frames: usize,
    pub fps: Option<f64>,
    /// Frames are best read in order (a stream): cim then uses one instance per
    /// media. Otherwise it opens several to decode side by side.
    pub serial: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    U8,
    U16,
    F32,
}

/// One frame's shape: samples are interleaved, row by row, `channels` being 1
/// (grey), 3 (RGB) or 4 (RGBA).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub sample: Sample,
}

/// The frame to fill: `width * height * channels` samples of the type
/// [`Format::frame_info`] said, all zero.
#[derive(Debug)]
pub enum Pixels<'a> {
    U8(&'a mut [u8]),
    U16(&'a mut [u16]),
    F32(&'a mut [f32]),
}

/// An open file. One thread uses it at a time.
pub trait Format: Sized + Send + 'static {
    /// Open `path`, reading no more than its header if possible.
    fn open(path: &Path) -> Result<Self>;

    fn info(&self) -> MediaInfo;

    /// Frame `idx`'s shape (frames may differ), `None` past the last one.
    fn frame_info(&mut self, idx: usize) -> Result<Option<FrameInfo>>;

    /// Decode frame `idx`, whose [`frame_info`](Self::frame_info) was just asked.
    fn decode(&mut self, idx: usize, out: Pixels<'_>) -> Result<()>;

    /// Every frame's time in **nanoseconds**, never decreasing, from any origin:
    /// what cim lines media up by. `None` when the file has none.
    fn times(&self) -> Option<Vec<i64>> {
        None
    }
}

unsafe extern "C" fn open<T: Format>(
    path: Str,
    info: *mut abi::MediaInfo,
    err: TextOut,
) -> *mut c_void {
    let mut handle = std::ptr::null_mut();
    guard(err, || {
        let t = T::open(&unsafe { path.to_path() })?;
        let i = t.info();
        let mut flags = 0;
        if t.times().is_some() {
            flags |= abi::MEDIA_TIMES;
        }
        if i.serial {
            flags |= abi::MEDIA_SERIAL;
        }
        let i = abi::MediaInfo {
            size: 0,
            frames: i.frames as u64,
            fps: i.fps.unwrap_or(0.0),
            flags,
            reserved: 0,
        };
        // SAFETY: cim passes a struct with its `size` set.
        unsafe { abi::write(info, &i) };
        handle = Box::into_raw(Box::new(t)) as *mut c_void;
        Ok(abi::OK)
    });
    handle
}

unsafe extern "C" fn frame_info<T: Format>(
    h: *mut c_void,
    idx: u64,
    out: *mut abi::FrameInfo,
    err: TextOut,
) -> i32 {
    // SAFETY: `h` came from `open` and is used by one thread at a time.
    let t = unsafe { &mut *(h as *mut T) };
    guard(err, || {
        let Some(f) = t.frame_info(idx as usize)? else {
            return Ok(abi::END);
        };
        let f = abi::FrameInfo {
            size: 0,
            width: u32::try_from(f.width)?,
            height: u32::try_from(f.height)?,
            channels: f.channels as u32,
            sample: match f.sample {
                Sample::U8 => abi::SAMPLE_U8,
                Sample::U16 => abi::SAMPLE_U16,
                Sample::F32 => abi::SAMPLE_F32,
            },
        };
        // SAFETY: as in `open`.
        unsafe { abi::write(out, &f) };
        Ok(abi::OK)
    })
}

unsafe extern "C" fn decode<T: Format>(
    h: *mut c_void,
    idx: u64,
    buf: *mut c_void,
    len: usize,
    err: TextOut,
) -> i32 {
    // SAFETY: as in `frame_info`.
    let t = unsafe { &mut *(h as *mut T) };
    guard(err, || {
        let Some(f) = t.frame_info(idx as usize)? else {
            return Ok(abi::END);
        };
        let n = f.width * f.height * f.channels;
        let width = match f.sample {
            Sample::U8 => 1,
            Sample::U16 => 2,
            Sample::F32 => 4,
        };
        if n * width != len {
            return Err("the frame's shape changed between two calls".into());
        }
        // SAFETY: `buf` holds `len` initialised bytes, aligned for the sample
        // type `frame_info` gave, for this call.
        let out = unsafe {
            match f.sample {
                Sample::U8 => Pixels::U8(slice(buf as *mut u8, n)),
                Sample::U16 => Pixels::U16(slice(buf as *mut u16, n)),
                Sample::F32 => Pixels::F32(slice(buf as *mut f32, n)),
            }
        };
        t.decode(idx as usize, out)?;
        Ok(abi::OK)
    })
}

/// A slice that may be empty, whatever its pointer.
unsafe fn slice<'a, S>(p: *mut S, n: usize) -> &'a mut [S] {
    if n == 0 {
        return &mut [];
    }
    std::slice::from_raw_parts_mut(p, n)
}

unsafe extern "C" fn times<T: Format>(
    h: *mut c_void,
    out: *mut i64,
    n: usize,
    err: TextOut,
) -> i32 {
    // SAFETY: as in `frame_info`.
    let t = unsafe { &mut *(h as *mut T) };
    guard(err, || {
        let Some(times) = t.times() else {
            return Ok(abi::END);
        };
        if times.len() != n {
            return Err(format!("{} times for {n} frames", times.len()).into());
        }
        // SAFETY: `out` has room for `n` times.
        unsafe { slice(out, n) }.copy_from_slice(&times);
        Ok(abi::OK)
    })
}

unsafe extern "C" fn close<T: Format>(h: *mut c_void) {
    // SAFETY: `h` came from `open`, and is not used again.
    let t = unsafe { Box::from_raw(h as *mut T) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(t)));
}

/// `T`'s functions, for [`export_plugin!`](crate::export_plugin).
pub const fn table<T: Format>() -> FormatApi {
    FormatApi {
        size: std::mem::size_of::<FormatApi>(),
        open: Some(open::<T>),
        frame_info: Some(frame_info::<T>),
        decode: Some(decode::<T>),
        times: Some(times::<T>),
        close: Some(close::<T>),
    }
}
