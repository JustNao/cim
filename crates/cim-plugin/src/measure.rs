//! A measurement of what a probe covers: named values, and a curve if it has one.

use std::ffi::c_void;

use crate::abi::{self, MeasureApi, Str, TextOut};
use crate::{guard, Result};

/// What the pixels are under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    /// One pixel.
    Pixel,
    /// A rectangle, square to the image or turned; the whole frame when nothing
    /// is probed.
    Zone,
    /// A line, a sample a pixel along it.
    Line,
}

impl Probe {
    fn bit(self) -> u32 {
        match self {
            Probe::Pixel => abi::PROBE_PIXEL,
            Probe::Zone => abi::PROBE_ZONE,
            Probe::Line => abi::PROBE_LINE,
        }
    }
}

/// What a measurement gives ([`Measure::info`]).
#[derive(Clone, Debug, Default)]
pub struct MeasureInfo {
    /// The probes it can be taken on.
    pub probes: Vec<Probe>,
    /// Its values, as `(name, explanation)`, in the order [`Measure::measure`] gives
    /// them. The name heads a column: keep it short.
    pub values: Vec<(String, String)>,
    /// Its curve, as `(name, unit along the x axis)`.
    pub curve: Option<(String, String)>,
}

/// Values evenly spaced along an axis from 0 to `end`. NaN breaks the line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curve {
    pub values: Vec<f32>,
    pub end: f64,
}

/// Measures what a probe covers. Called from several threads at once, for the
/// frame shown and for every frame in memory along the timeline.
pub trait Measure: 'static {
    fn info() -> MeasureInfo;

    /// The values [`info`](Self::info) names, NaN for one there is nothing to say
    /// of (the area is too small, say).
    fn measure(area: &Area) -> Result<Vec<f64>>;

    /// The curve [`info`](Self::info) names, asked only when it is on screen.
    fn curve(_area: &Area) -> Result<Option<Curve>> {
        Ok(None)
    }
}

/// An area's samples, the first being its first pixel's: see [`Area::stride`].
#[derive(Clone, Copy, Debug)]
pub enum Samples<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
    F32(&'a [f32]),
}

impl Samples<'_> {
    fn at(&self, k: usize) -> f32 {
        match self {
            Samples::U8(v) => v[k] as f32,
            Samples::U16(v) => v[k] as f32,
            Samples::F32(v) => v[k],
        }
    }

    fn len(&self) -> usize {
        match self {
            Samples::U8(v) => v.len(),
            Samples::U16(v) => v.len(),
            Samples::F32(v) => v.len(),
        }
    }
}

/// The pixels under a probe: `width` x `height` of them, a line's being one row. A
/// turned zone is given as the rectangle around it, [`contains`](Self::contains)
/// telling its pixels from the corners.
#[derive(Clone, Copy, Debug)]
pub struct Area<'a> {
    pub probe: Probe,
    pub width: usize,
    pub height: usize,
    /// 1 (grey), 3 (RGB) or 4 (RGBA), interleaved.
    pub channels: usize,
    /// Where its first pixel is in the image.
    pub origin: [usize; 2],
    /// A line's ends, in image pixels.
    pub line: Option<[[f32; 2]; 2]>,
    /// The values as the image holds them, without a copy: channel `c` of pixel
    /// `x, y` is at `y * stride + x * channels + c`.
    pub samples: Samples<'a>,
    pub stride: usize,
    mask: Option<&'a [u8]>,
}

impl<'a> Area<'a> {
    /// A whole image as a zone: for a plugin's own tests.
    pub fn whole(width: usize, height: usize, channels: usize, samples: Samples<'a>) -> Area<'a> {
        assert_eq!(samples.len(), width * height * channels);
        Area {
            probe: Probe::Zone,
            width,
            height,
            channels,
            origin: [0, 0],
            line: None,
            samples,
            stride: width * channels,
            mask: None,
        }
    }

    /// Whether pixel `x, y` of the rectangle is under the probe.
    pub fn contains(&self, x: usize, y: usize) -> bool {
        self.mask.is_none_or(|m| m[y * self.width + x] != 0)
    }

    /// Pixel `x, y` as one number, as cim's own statistics have it: its value when
    /// grey, its Rec. 709 luminance in colour. `None` outside the probe, and for a
    /// value that isn't finite.
    pub fn intensity(&self, x: usize, y: usize) -> Option<f32> {
        if !self.contains(x, y) {
            return None;
        }
        let k = y * self.stride + x * self.channels;
        let at = |c| self.samples.at(k + c);
        let v = match self.channels {
            1 | 2 => at(0),
            _ => 0.2126 * at(0) + 0.7152 * at(1) + 0.0722 * at(2),
        };
        v.is_finite().then_some(v)
    }

    /// Every [`intensity`](Self::intensity), row by row, NaN where there is none:
    /// `width * height` of them.
    pub fn intensities(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.width * self.height);
        for y in 0..self.height {
            out.extend((0..self.width).map(|x| self.intensity(x, y).unwrap_or(f32::NAN)));
        }
        out
    }

    /// # Safety
    /// `a` follows the ABI's rules, its pointers valid for `'a`.
    unsafe fn from_abi(a: &abi::Area) -> Result<Area<'a>> {
        let (width, height, channels) = (a.width as usize, a.height as usize, a.channels as usize);
        // The last row ends with its last pixel, wherever the next would start.
        let n = match height {
            0 => 0,
            h => (h - 1) * a.stride + width * channels,
        };
        unsafe fn slice<'a, T>(p: *const c_void, n: usize) -> &'a [T] {
            match n {
                0 => &[],
                _ => std::slice::from_raw_parts(p as *const T, n),
            }
        }
        Ok(Area {
            probe: match a.probe {
                abi::PROBE_PIXEL => Probe::Pixel,
                abi::PROBE_ZONE => Probe::Zone,
                abi::PROBE_LINE => Probe::Line,
                p => return Err(format!("unknown probe {p}").into()),
            },
            width,
            height,
            channels,
            origin: [a.x as usize, a.y as usize],
            line: (a.probe == abi::PROBE_LINE).then_some({
                let [x0, y0, x1, y1] = a.ends;
                [[x0, y0], [x1, y1]]
            }),
            samples: match a.sample {
                abi::SAMPLE_U8 => Samples::U8(slice(a.data, n)),
                abi::SAMPLE_U16 => Samples::U16(slice(a.data, n)),
                abi::SAMPLE_F32 => Samples::F32(slice(a.data, n)),
                s => return Err(format!("unknown sample type {s}").into()),
            },
            stride: a.stride,
            mask: (!a.mask.is_null()).then(|| slice(a.mask as *const c_void, width * height)),
        })
    }
}

unsafe extern "C" fn describe<T: Measure>(out: *const abi::MeasureOut, err: TextOut) -> i32 {
    guard(err, || {
        // SAFETY: cim's, valid for this call.
        let out = unsafe { abi::read(out) }.ok_or("nowhere to describe itself")?;
        let i = T::info();
        let (curve, unit) = match &i.curve {
            Some((name, unit)) => (name.as_str(), unit.as_str()),
            None => ("", ""),
        };
        let info = abi::MeasureInfo {
            size: std::mem::size_of::<abi::MeasureInfo>(),
            probes: i.probes.iter().fold(0, |b, p| b | p.bit()),
            reserved: 0,
            curve: Str::new(curve),
            unit: Str::new(unit),
        };
        // SAFETY: as above; what is passed outlives each call.
        unsafe {
            if let Some(put) = out.info {
                put(out.ctx, &info);
            }
            if let Some(put) = out.value {
                for (label, hover) in &i.values {
                    let v = abi::ValueSpec {
                        size: std::mem::size_of::<abi::ValueSpec>(),
                        label: Str::new(label),
                        hover: Str::new(hover),
                    };
                    put(out.ctx, &v);
                }
            }
        }
        Ok(abi::OK)
    })
}

unsafe extern "C" fn measure<T: Measure>(
    area: *const abi::Area,
    out: *mut f64,
    n: usize,
    err: TextOut,
) -> i32 {
    guard(err, || {
        // SAFETY: cim's, valid for this call.
        let area = unsafe { abi::read(area) }.ok_or("no area")?;
        let values = T::measure(&unsafe { Area::from_abi(&area) }?)?;
        if values.len() != n {
            return Err(format!("{} values given, {n} named", values.len()).into());
        }
        if n > 0 {
            // SAFETY: `out` has room for `n` values.
            unsafe { std::slice::from_raw_parts_mut(out, n) }.copy_from_slice(&values);
        }
        Ok(abi::OK)
    })
}

unsafe extern "C" fn curve<T: Measure>(
    area: *const abi::Area,
    out: abi::CurveOut,
    err: TextOut,
) -> i32 {
    guard(err, || {
        // SAFETY: cim's, valid for this call.
        let area = unsafe { abi::read(area) }.ok_or("no area")?;
        let Some(c) = T::curve(&unsafe { Area::from_abi(&area) }?)? else {
            return Ok(abi::END);
        };
        if let Some(put) = out.put {
            // SAFETY: as above.
            unsafe { put(out.ctx, c.values.as_ptr(), c.values.len(), c.end) };
        }
        Ok(abi::OK)
    })
}

/// `T`'s functions, for [`export_plugin!`](crate::export_plugin).
pub const fn table<T: Measure>() -> MeasureApi {
    MeasureApi {
        size: std::mem::size_of::<MeasureApi>(),
        describe: Some(describe::<T>),
        measure: Some(measure::<T>),
        curve: Some(curve::<T>),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zone is read in place in a larger frame, its mask and colour followed.
    #[test]
    fn an_area_reads_the_frame_through_its_stride_and_mask() {
        // A 4 x 3 RGB frame, its pixels 10, 20...; the zone is 2 x 2 at 1, 1.
        let frame: Vec<u16> = (0..12).flat_map(|k| [k * 10; 3]).collect();
        let mask = [1u8, 0, 1, 1];
        let a = abi::Area {
            size: std::mem::size_of::<abi::Area>(),
            probe: abi::PROBE_ZONE,
            sample: abi::SAMPLE_U16,
            width: 2,
            height: 2,
            channels: 3,
            reserved: 0,
            x: 1,
            y: 1,
            ends: [0.0; 4],
            data: frame[5 * 3..].as_ptr() as *const c_void,
            stride: 12,
            mask: mask.as_ptr(),
        };
        let a = unsafe { Area::from_abi(&a) }.unwrap();
        assert_eq!((a.probe, a.origin, a.line), (Probe::Zone, [1, 1], None));
        let v = a.intensities();
        assert!((v[0] - 50.0).abs() < 1e-3 && v[1].is_nan());
        assert!((v[2] - 90.0).abs() < 1e-3 && (v[3] - 100.0).abs() < 1e-3);
    }

    struct Two;
    impl Measure for Two {
        fn info() -> MeasureInfo {
            MeasureInfo::default()
        }
        fn measure(area: &Area) -> Result<Vec<f64>> {
            Ok(vec![area.width as f64, area.height as f64])
        }
    }

    /// As many values as named, or an error: never past the room given.
    #[test]
    fn values_fill_the_room_given_or_none_of_it() {
        let v = [1.0f32; 6];
        let a = abi::Area {
            size: std::mem::size_of::<abi::Area>(),
            probe: abi::PROBE_LINE,
            sample: abi::SAMPLE_F32,
            width: 6,
            height: 1,
            channels: 1,
            reserved: 0,
            x: 0,
            y: 0,
            ends: [0.0, 0.0, 5.0, 0.0],
            data: v.as_ptr() as *const c_void,
            stride: 6,
            mask: std::ptr::null(),
        };
        let (mut out, mut why) = ([f64::NAN; 2], String::new());
        let f = table::<Two>().measure.unwrap();
        let r = unsafe { f(&a, out.as_mut_ptr(), 2, TextOut::into(&mut why)) };
        assert_eq!((r, out), (abi::OK, [6.0, 1.0]));
        let r = unsafe { f(&a, out.as_mut_ptr(), 1, TextOut::into(&mut why)) };
        assert_eq!((r, why.as_str()), (abi::ERR, "2 values given, 1 named"));
    }
}
