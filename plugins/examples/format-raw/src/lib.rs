//! Example **format** plugin: `.cimraw`, an uncompressed sequence.
//!
//! One line of text, then the frames one after the other, then — when `times=1` —
//! a little-endian `i64` of nanoseconds per frame:
//!
//! ```text
//! CIMRAW width=640 height=480 channels=1 sample=u16 frames=100 fps=25 times=1\n
//! ```
//!
//! Samples are little-endian, interleaved, row by row.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use cim_plugin::{Format, FrameInfo, MediaInfo, Pixels, Result, Sample};

struct Raw {
    file: File,
    /// Where the first frame starts.
    data: u64,
    frame: FrameInfo,
    info: MediaInfo,
    times: Option<Vec<i64>>,
}

impl Raw {
    fn frame_bytes(&self) -> u64 {
        let f = &self.frame;
        let sample = match f.sample {
            Sample::U8 => 1,
            Sample::U16 => 2,
            Sample::F32 => 4,
        };
        (f.width * f.height * f.channels * sample) as u64
    }
}

impl Format for Raw {
    fn open(path: &Path) -> Result<Self> {
        let mut head = String::new();
        let mut r = BufReader::new(File::open(path)?);
        // Bounded: a file that isn't one may have no line end for gigabytes.
        let data = r.by_ref().take(4096).read_line(&mut head)? as u64;
        let mut words = head.split_whitespace();
        if words.next() != Some("CIMRAW") || !head.ends_with('\n') {
            return Err("not a CIMRAW file".into());
        }
        let fields: Vec<(&str, &str)> = words.filter_map(|w| w.split_once('=')).collect();
        let get = |k: &str| fields.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
        let need = |k: &str| get(k).ok_or_else(|| format!("no {k} in the header"));

        let frame = FrameInfo {
            width: need("width")?.parse()?,
            height: need("height")?.parse()?,
            channels: get("channels").unwrap_or("1").parse()?,
            sample: match need("sample")? {
                "u8" => Sample::U8,
                "u16" => Sample::U16,
                "f32" => Sample::F32,
                other => return Err(format!("unknown sample type {other}").into()),
            },
        };
        let info = MediaInfo {
            frames: need("frames")?.parse()?,
            fps: get("fps").map(str::parse).transpose()?,
            serial: false,
        };
        let mut raw = Raw {
            file: r.into_inner(),
            data,
            frame,
            info,
            times: None,
        };
        if get("times") == Some("1") {
            raw.file.seek(SeekFrom::Start(
                data + raw.frame_bytes() * info.frames as u64,
            ))?;
            let mut b = vec![0u8; info.frames * 8];
            raw.file.read_exact(&mut b)?;
            raw.times = Some(
                b.chunks_exact(8)
                    .map(|c| i64::from_le_bytes(c.try_into().unwrap()))
                    .collect(),
            );
        }
        Ok(raw)
    }

    fn info(&self) -> MediaInfo {
        self.info
    }

    fn frame_info(&mut self, idx: usize) -> Result<Option<FrameInfo>> {
        Ok((idx < self.info.frames).then_some(self.frame))
    }

    fn decode(&mut self, idx: usize, out: Pixels<'_>) -> Result<()> {
        self.file
            .seek(SeekFrom::Start(self.data + self.frame_bytes() * idx as u64))?;
        match out {
            Pixels::U8(px) => self.file.read_exact(px)?,
            Pixels::U16(px) => {
                self.file.read_exact(bytes_of(px))?;
                px.iter_mut().for_each(|v| *v = u16::from_le(*v));
            }
            Pixels::F32(px) => {
                self.file.read_exact(bytes_of(px))?;
                px.iter_mut()
                    .for_each(|v| *v = f32::from_bits(u32::from_le(v.to_bits())));
            }
        }
        Ok(())
    }

    fn times(&self) -> Option<Vec<i64>> {
        self.times.clone()
    }
}

/// The samples as the bytes they are read into, sparing a second buffer.
fn bytes_of<T: Copy>(px: &mut [T]) -> &mut [u8] {
    // SAFETY: called with `u16` and `f32` only, for which any bytes are a value.
    unsafe { std::slice::from_raw_parts_mut(px.as_mut_ptr().cast(), std::mem::size_of_val(px)) }
}

cim_plugin::export_plugin! { format: Raw }
