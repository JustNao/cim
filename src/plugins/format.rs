//! A file read through a plugin's format.

use std::ffi::c_void;
use std::path::Path;

use anyhow::{anyhow, Result};
use cim_plugin::abi;
use rust_i18n::t;

use super::{answer, PluginId};
use crate::media::{FrameData, Samples};

/// One open file: an instance of the plugin's, used by one thread at a time.
pub struct FormatReader {
    plugin: PluginId,
    api: abi::FormatApi,
    handle: *mut c_void,
    pub info: abi::MediaInfo,
}

// SAFETY: the ABI lets an instance move between threads, never be shared.
unsafe impl Send for FormatReader {}

/// The most samples a frame may have: a wrong header must fail, not exhaust the
/// memory.
const MAX_SAMPLES: u64 = 1 << 34;

impl FormatReader {
    pub fn open(plugin: PluginId, path: &Path) -> Result<FormatReader> {
        let p = plugin.get();
        let fail =
            |why: String| anyhow!(t!("plugins.failed", plugin = p.name(), why = why).into_owned());
        let api = p
            .api()
            .and_then(|a| a.format.ok_or_else(|| t!("plugins.no_format").into_owned()))
            .map_err(fail)?;
        let open = api
            .open
            .ok_or_else(|| fail(t!("plugins.no_format").into_owned()))?;
        let mut info = abi::MediaInfo {
            size: std::mem::size_of::<abi::MediaInfo>(),
            frames: 0,
            fps: 0.0,
            flags: 0,
            reserved: 0,
        };
        let mut why = String::new();
        // SAFETY: the ABI's call, its arguments alive until it returns.
        let handle = unsafe {
            open(
                abi::Str::path(path),
                &mut info,
                abi::TextOut::into(&mut why),
            )
        };
        if handle.is_null() {
            answer(abi::ERR, (), why).map_err(fail)?;
        }
        let reader = FormatReader {
            plugin,
            api,
            handle,
            info,
        };
        if info.frames == 0 {
            return Err(fail(t!("plugins.no_frames").into_owned()));
        }
        Ok(reader)
    }

    fn fail(&self, why: String) -> anyhow::Error {
        anyhow!(t!(
            "plugins.failed",
            plugin = self.plugin.get().name(),
            why = why
        )
        .into_owned())
    }

    /// Whether frames are to be read in order by this one instance.
    pub fn serial(&self) -> bool {
        self.info.flags & abi::MEDIA_SERIAL != 0
    }

    /// Frame `idx`'s shape, checked; `None` past the end.
    pub fn frame_info(&mut self, idx: usize) -> Result<Option<abi::FrameInfo>> {
        let Some(get) = self.api.frame_info else {
            return Err(self.fail(t!("plugins.no_format").into_owned()));
        };
        let mut f = abi::FrameInfo {
            size: std::mem::size_of::<abi::FrameInfo>(),
            width: 0,
            height: 0,
            channels: 0,
            sample: 0,
        };
        let mut why = String::new();
        // SAFETY: as in `open`; `&mut self` keeps the instance to one thread.
        let code = unsafe {
            get(
                self.handle,
                idx as u64,
                &mut f,
                abi::TextOut::into(&mut why),
            )
        };
        let Some(f) = answer(code, f, why).map_err(|e| self.fail(e))? else {
            return Ok(None);
        };
        let samples = (f.width as u64)
            .checked_mul(f.height as u64)
            .and_then(|n| n.checked_mul(f.channels as u64));
        let known = [abi::SAMPLE_U8, abi::SAMPLE_U16, abi::SAMPLE_F32].contains(&f.sample);
        if !known
            || !matches!(f.channels, 1 | 3 | 4)
            || !samples.is_some_and(|n| (1..=MAX_SAMPLES).contains(&n))
        {
            return Err(self.fail(
                t!(
                    "plugins.bad_frame",
                    frame = idx,
                    shape = format!(
                        "{} x {} x {}, sample type {}",
                        f.width, f.height, f.channels, f.sample
                    )
                )
                .into_owned(),
            ));
        }
        Ok(Some(f))
    }

    /// Frame `idx`, decoded straight into the buffer the frame keeps; `None`
    /// past the end.
    pub fn decode(&mut self, idx: usize) -> Result<Option<FrameData>> {
        let Some(f) = self.frame_info(idx)? else {
            return Ok(None);
        };
        let size = [f.width as usize, f.height as usize];
        let channels = f.channels as usize;
        let n = size[0] * size[1] * channels;
        let mut samples = match f.sample {
            abi::SAMPLE_U8 => Samples::U8(vec![0; n]),
            abi::SAMPLE_U16 => Samples::U16(vec![0; n]),
            _ => Samples::F32(vec![0.0; n]),
        };
        let (buf, bytes) = match &mut samples {
            Samples::U8(v) => (v.as_mut_ptr() as *mut c_void, n),
            Samples::U16(v) => (v.as_mut_ptr() as *mut c_void, n * 2),
            Samples::F32(v) => (v.as_mut_ptr() as *mut c_void, n * 4),
        };
        let Some(decode) = self.api.decode else {
            return Err(self.fail(t!("plugins.no_format").into_owned()));
        };
        let mut why = String::new();
        // SAFETY: as in `frame_info`; `buf` holds `bytes` bytes.
        let code = unsafe {
            decode(
                self.handle,
                idx as u64,
                buf,
                bytes,
                abi::TextOut::into(&mut why),
            )
        };
        let done = answer(code, (), why).map_err(|e| self.fail(e))?;
        Ok(done.map(|()| FrameData::new(size, channels, samples)))
    }

    /// Every frame's time in nanoseconds, when the file has them.
    pub fn times(&mut self) -> Result<Option<Vec<i64>>> {
        if self.info.flags & abi::MEDIA_TIMES == 0 {
            return Ok(None);
        }
        let Some(get) = self.api.times else {
            return Ok(None);
        };
        let mut out = vec![0i64; self.info.frames as usize];
        let mut why = String::new();
        // SAFETY: as in `frame_info`; `out` has room for every frame.
        let code = unsafe {
            get(
                self.handle,
                out.as_mut_ptr(),
                out.len(),
                abi::TextOut::into(&mut why),
            )
        };
        answer(code, out, why).map_err(|e| self.fail(e))
    }
}

impl Drop for FormatReader {
    fn drop(&mut self) {
        if let Some(close) = self.api.close {
            // SAFETY: the instance is not used again.
            unsafe { close(self.handle) }
        }
    }
}
