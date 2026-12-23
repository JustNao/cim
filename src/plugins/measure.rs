//! What a plugin measures of the pixels under a probe (§20.5).

use std::ffi::c_void;

use cim_plugin::abi;
use rust_i18n::t;

use super::{all, answer, PluginId};
use crate::media::{FrameData, Pixels, Samples, Zone};

/// A plugin's measurement, as it describes itself.
pub struct PluginMeasure {
    pub id: PluginId,
    api: abi::MeasureApi,
    /// The probes it can be taken on (`abi::PROBE_*`, added together).
    probes: u32,
    /// Its values, as `(name, explanation)`.
    pub values: Vec<(String, String)>,
    /// Its curve, as `(name, unit along x)`.
    pub curve: Option<(String, String)>,
}

/// Values evenly spaced from 0 to `end`.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub values: Vec<f32>,
    pub end: f32,
}

/// What a frame is measured over.
#[derive(Clone, Copy)]
pub enum Over {
    /// A zone (`None` = the whole frame); one of a single pixel is a pixel.
    Zone(Option<Zone>),
    /// A line's ends, and the samples along it.
    Line([[f32; 2]; 2], usize),
}

/// The plugins in use that measure, by their manifests.
pub fn measuring() -> Vec<PluginId> {
    let all = all().into_iter().enumerate();
    all.filter(|(_, p)| p.usable() && p.manifest.measure)
        .map(|(k, _)| PluginId(k as u16))
        .collect()
}

/// Every plugin's measurement, the libraries loaded, and why those that failed
/// did.
pub fn measures() -> (Vec<PluginMeasure>, Vec<String>) {
    let (mut found, mut errors) = (Vec::new(), Vec::new());
    for id in measuring() {
        let p = id.get();
        match describe(id) {
            Ok(m) => found.push(m),
            Err(why) => {
                errors.push(t!("plugins.failed", plugin = p.name(), why = why).into_owned())
            }
        }
    }
    (found, errors)
}

/// What the plugin says of itself, as it comes.
#[derive(Default)]
struct Said {
    probes: u32,
    curve: Option<(String, String)>,
    values: Vec<(String, String)>,
}

/// Plugin `id`'s measurement.
pub(super) fn describe(id: PluginId) -> Result<PluginMeasure, String> {
    let missing = || t!("plugins.no_measure").into_owned();
    let api = id.get().api()?.measure.ok_or_else(missing)?;
    let (Some(ask), Some(_)) = (api.describe, api.measure) else {
        return Err(missing());
    };
    let mut said = Said::default();
    let out = abi::MeasureOut {
        size: std::mem::size_of::<abi::MeasureOut>(),
        ctx: &mut said as *mut Said as *mut c_void,
        info: Some(put_info),
        value: Some(put_value),
    };
    let mut why = String::new();
    // SAFETY: the ABI's call, its arguments alive until it returns.
    let code = unsafe { ask(&out, abi::TextOut::into(&mut why)) };
    answer(code, (), why)?;
    if said.values.is_empty() {
        return Err(t!("plugins.no_values").into_owned());
    }
    Ok(PluginMeasure {
        id,
        api,
        probes: said.probes,
        values: said.values,
        curve: said.curve.filter(|_| api.curve.is_some()),
    })
}

unsafe extern "C" fn put_info(ctx: *mut c_void, info: *const abi::MeasureInfo) {
    // SAFETY: `ctx` is the `Said` of the running call; the rest is the plugin's,
    // valid for this one.
    unsafe {
        let (said, Some(i)) = (&mut *(ctx as *mut Said), abi::read(info)) else {
            return;
        };
        said.probes = i.probes;
        let name = i.curve.text();
        said.curve = (!name.is_empty()).then(|| (name, i.unit.text()));
    }
}

unsafe extern "C" fn put_value(ctx: *mut c_void, value: *const abi::ValueSpec) {
    // SAFETY: as in `put_info`.
    unsafe {
        if let Some(v) = abi::read(value) {
            let said = &mut *(ctx as *mut Said);
            said.values.push((v.label.text(), v.hover.text()));
        }
    }
}

unsafe extern "C" fn put_curve(ctx: *mut c_void, v: *const f32, n: usize, end: f64) {
    // SAFETY: `ctx` is the `Option<Curve>` of the running call, `v` the plugin's.
    unsafe {
        let values = match v.is_null() || n == 0 {
            true => Vec::new(),
            false => std::slice::from_raw_parts(v, n).to_vec(),
        };
        let end = end as f32;
        *(ctx as *mut Option<Curve>) = Some(Curve { values, end });
    }
}

impl PluginMeasure {
    pub fn name(&self) -> &'static str {
        self.id.get().name()
    }

    /// Whether it can be taken on `probe` (`abi::PROBE_*`).
    pub fn takes(&self, probe: u32) -> bool {
        self.probes & probe != 0
    }

    /// Its values on what `over` covers of `frame`, one per [`values`](Self::values);
    /// NaN where it has none.
    pub fn measure(&self, frame: &FrameData, over: &Over) -> Result<Vec<f64>, String> {
        let mut out = vec![f64::NAN; self.values.len()];
        let Some(area) = Area::of(frame, over) else {
            return Ok(out);
        };
        if let (Some(f), true) = (self.api.measure, self.takes(area.api.probe)) {
            let mut why = String::new();
            // SAFETY: as in `describe`; `out` has the room said.
            let code = unsafe {
                f(
                    &area.api,
                    out.as_mut_ptr(),
                    out.len(),
                    abi::TextOut::into(&mut why),
                )
            };
            answer(code, (), why)?;
        }
        Ok(out)
    }

    /// Its curve there, `None` when it draws none.
    pub fn curve(&self, frame: &FrameData, over: &Over) -> Result<Option<Curve>, String> {
        let (Some(f), true, Some(area)) = (
            self.api.curve,
            self.curve.is_some(),
            Area::of(frame, over).filter(|a| self.takes(a.api.probe)),
        ) else {
            return Ok(None);
        };
        let mut curve: Option<Curve> = None;
        let out = abi::CurveOut {
            ctx: &mut curve as *mut Option<Curve> as *mut c_void,
            put: Some(put_curve),
        };
        let mut why = String::new();
        // SAFETY: as in `describe`.
        let code = unsafe { f(&area.api, out, abi::TextOut::into(&mut why)) };
        answer(code, (), why)?;
        Ok(curve.filter(|c| c.values.len() > 1 && c.end.is_finite() && c.end > 0.0))
    }
}

/// The pixels handed to a plugin: a zone's where they are in the frame, a line's
/// gathered.
struct Area<'a> {
    api: abi::Area,
    /// What `api` points to besides the frame: a mask, a line's samples.
    _mask: Vec<u8>,
    _line: Option<Samples>,
    _frame: std::marker::PhantomData<&'a FrameData>,
}

impl<'a> Area<'a> {
    /// `None` when `over` covers no pixel of `frame`.
    fn of(frame: &'a FrameData, over: &Over) -> Option<Area<'a>> {
        match *over {
            Over::Zone(zone) => Self::zone(frame, zone.as_ref()),
            Over::Line(ends, n) => Self::line(frame, ends, n),
        }
    }

    fn zone(frame: &'a FrameData, zone: Option<&Zone>) -> Option<Area<'a>> {
        let [w, h] = frame.size;
        let px = match zone {
            Some(z) => Pixels::of(z, frame.size)?,
            None => Pixels::rect(0, 0, w, h),
        };
        let (width, height) = (px.x1 - px.x0, px.y1 - px.y0);
        if width == 0 || height == 0 {
            return None;
        }
        // Only a turned zone leaves some of its rectangle out.
        let mut mask = Vec::new();
        if (px.y0..px.y1).any(|y| px.row(y) != (px.x0, px.x1)) {
            mask = vec![0; width * height];
            for (row, y) in mask.chunks_exact_mut(width).zip(px.y0..px.y1) {
                let (a, b) = px.row(y);
                if a < b {
                    row[a - px.x0..b - px.x0].fill(1);
                }
            }
            if !mask.contains(&1) {
                return None;
            }
        }
        let probe = match (width, height) {
            (1, 1) if zone.is_some() => abi::PROBE_PIXEL,
            _ => abi::PROBE_ZONE,
        };
        let first = (px.y0 * w + px.x0) * frame.channels;
        let mut area = Self::new(frame, &frame.samples, first, mask);
        area.api.probe = probe;
        (area.api.width, area.api.height) = (width as u32, height as u32);
        (area.api.x, area.api.y) = (px.x0 as u32, px.y0 as u32);
        area.api.stride = w * frame.channels;
        Some(area)
    }

    fn line(frame: &'a FrameData, [a, b]: [[f32; 2]; 2], n: usize) -> Option<Area<'a>> {
        let ch = frame.channels;
        let mut mask = vec![0u8; n];
        // Where each sample's pixel starts in the frame, the first one's when off it.
        let mut at = vec![0; n];
        for k in 0..n {
            let t = k as f32 / (n - 1).max(1) as f32;
            let p = [0, 1].map(|c| (a[c] + (b[c] - a[c]) * t).floor());
            if (0..2).all(|c| p[c] >= 0.0 && p[c] < frame.size[c] as f32) {
                mask[k] = 1;
                at[k] = (p[1] as usize * frame.size[0] + p[0] as usize) * ch;
            }
        }
        if !mask.contains(&1) {
            return None;
        }
        fn gather<T: Copy>(v: &[T], at: &[usize], ch: usize) -> Vec<T> {
            at.iter().flat_map(|&k| v[k..k + ch].to_vec()).collect()
        }
        let line = match &frame.samples {
            Samples::U8(v) => Samples::U8(gather(v, &at, ch)),
            Samples::U16(v) => Samples::U16(gather(v, &at, ch)),
            Samples::F32(v) => Samples::F32(gather(v, &at, ch)),
        };
        if !mask.contains(&0) {
            mask.clear();
        }
        let mut area = Self::new(frame, &line, 0, mask);
        area._line = Some(line); // moved: its heap buffer, pointed to, stays
        area.api.probe = abi::PROBE_LINE;
        (area.api.width, area.api.height) = (n as u32, 1);
        area.api.ends = [a[0], a[1], b[0], b[1]];
        area.api.stride = n * ch;
        Some(area)
    }

    /// The parts of one all share: `samples` from sample `first` on.
    fn new(frame: &'a FrameData, samples: &Samples, first: usize, mask: Vec<u8>) -> Area<'a> {
        let (sample, data) = match samples {
            Samples::U8(v) => (abi::SAMPLE_U8, v[first..].as_ptr() as *const c_void),
            Samples::U16(v) => (abi::SAMPLE_U16, v[first..].as_ptr() as *const c_void),
            Samples::F32(v) => (abi::SAMPLE_F32, v[first..].as_ptr() as *const c_void),
        };
        Area {
            api: abi::Area {
                size: std::mem::size_of::<abi::Area>(),
                probe: 0,
                sample,
                width: 0,
                height: 0,
                channels: frame.channels as u32,
                reserved: 0,
                x: 0,
                y: 0,
                ends: [0.0; 4],
                data,
                stride: 0,
                mask: match mask.is_empty() {
                    true => std::ptr::null(),
                    false => mask.as_ptr(),
                },
            },
            _mask: mask,
            _line: None,
            _frame: std::marker::PhantomData,
        }
    }
}
