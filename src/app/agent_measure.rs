//! An agent's `measure` (§19.4): the numbers under a region, a probe or a
//! line of the images — one frame's, or a series over the timeline — from the
//! source samples, whatever the tone shows. The panes' sources are
//! snapshotted here as an export's are; the decodes and the scans run on a
//! thread of their own, so neither the view, the cache nor the UI waits.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};

use super::measure::{stats_over, Over};
use super::*;
use crate::channel::Reply;
use crate::export::SourceInput;
use crate::histo::ZoneAxis;
use crate::media::{FrameData, Zone};

/// How long a measure works before answering with what it has and the frame
/// to go on from: within what an MCP client waits for a tool.
const MEASURE_TIME: Duration = Duration::from_secs(45);

/// The most values a series answers with (frames x panes).
const MEASURE_ROWS: usize = 5000;

/// What is measured, in the images' space.
#[derive(Clone, Copy)]
enum Target {
    Whole,
    /// Plain image pixels, whatever the panes' orientation.
    Region(Rect),
    Probe(probes::Shape),
    Line(LineProfile),
}

/// One pane to measure.
struct PaneJob {
    pane: usize,
    name: String,
    input: SourceInput,
    /// The frames in memory, spared a decode while they stay there.
    held: HashMap<usize, Weak<FrameData>>,
    /// Per timeline frame asked: the pane's own frame, and what of it.
    over: Vec<(usize, Over)>,
}

/// `v` to seven significant digits: a series reads shorter, and as exact as
/// the samples are.
fn short(v: f64) -> f64 {
    format!("{v:.6e}").parse().unwrap_or(v)
}

/// The `n` numbers of `body[key]`; `None` when it isn't given.
fn numbers<const N: usize>(body: &Json, key: &str) -> Result<Option<[f32; N]>, String> {
    let Some(v) = body.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let read: Option<Vec<f32>> = v
        .as_array()
        .and_then(|a| a.iter().map(|v| v.as_f64().map(|v| v as f32)).collect());
    read.and_then(|v| v.try_into().ok())
        .map(Some)
        .ok_or_else(|| format!("{key} {v} isn't {N} numbers, in image pixels"))
}

/// A frame's `stats` as the answer's fields.
fn put_stats(out: &mut Json, stats: Option<ZoneStats>) {
    out["count"] = json!(stats.map_or(0, |s| s.count));
    if let Some(s) = stats {
        out["mean"] = json!(short(s.mean));
        out["std"] = json!(short(s.std));
        out["min"] = json!(s.min);
        out["max"] = json!(s.max);
    }
}

impl PaneJob {
    /// The pane's own frame `f` shown at timeline frame `t`, from memory
    /// while it is there.
    fn frame(&mut self, t: usize, f: usize) -> Option<Arc<FrameData>> {
        if self.input.blank_at(t) {
            return None;
        }
        let held = self.held.get(&f).and_then(Weak::upgrade);
        held.or_else(|| self.input.frame_at(t))
    }

    /// One frame's numbers: the statistics, and the samples along a line,
    /// the histogram of a zone (`histogram`), the channels of a lone pixel.
    fn one(&mut self, t: usize, histogram: bool) -> Json {
        let (f, over) = self.over[0];
        let mut out = json!({"pane": self.pane, "name": self.name, "frame": f});
        let Some(frame) = self.frame(t, f) else {
            out["error"] = json!(match self.input.blank_at(t) {
                true => "this media has no frame at this time",
                false => "this frame couldn't be decoded",
            });
            return out;
        };
        out["dtype"] = json!(frame.kind_label());
        out["size"] = json!(frame.size);
        let stats = stats_over(&frame, &over);
        put_stats(&mut out, stats);
        let Some(stats) = stats else {
            out["error"] = json!("it covers no finite pixel of this image");
            return out;
        };
        let zone = match over {
            Over::Line(lp, n) => {
                let vals = super::profile::samples_on(&frame, lp, n);
                // JSON has no NaN: off the image, null.
                out["values"] = json!(vals);
                return out;
            }
            Over::Zone(z) => z.unwrap_or_else(|| whole(&frame)),
        };
        if let Some((x0, y0, x1, y1)) = zone.bounds(frame.size) {
            if (x1 - x0, y1 - y0) == (1, 1) {
                out["pixel"] = json!({"at": [x0, y0], "samples": frame.pixel_string(x0, y0)});
            }
        }
        if histogram {
            if let Some(axis) = ZoneAxis::union([(stats.min, stats.max)], stats.integer) {
                let counts = crate::cpu::install(|| frame.zone_hist(&zone, &axis));
                let step = match axis.n {
                    0 | 1 => 0.0,
                    n => short((axis.max as f64 - axis.min as f64) / (n - 1) as f64),
                };
                out["histogram"] = json!({"first": axis.min, "step": step, "counts": counts});
            }
        }
        out
    }
}

/// The zone holding the whole of `frame`.
fn whole(frame: &FrameData) -> Zone {
    let [w, h] = frame.size;
    Zone::plain(Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(w as f32, h as f32),
    ))
}

/// Measure `jobs` over the timeline frames `frames`: columns, a row a frame.
/// Out of time, what was measured and `next`, the frame to go on from.
fn series(jobs: &mut [PaneJob], frames: &[usize]) -> Json {
    let from = Instant::now();
    let mut columns: Vec<[Vec<Json>; 4]> = jobs.iter().map(|_| Default::default()).collect();
    let mut done = 0;
    for (k, &t) in frames.iter().enumerate() {
        if k > 0 && from.elapsed() > MEASURE_TIME {
            break;
        }
        for (job, cols) in jobs.iter_mut().zip(&mut columns) {
            let (f, over) = job.over[k];
            let stats = job.frame(t, f).and_then(|frame| stats_over(&frame, &over));
            let row = match stats {
                Some(s) => [
                    json!(short(s.mean)),
                    json!(short(s.std)),
                    json!(s.min),
                    json!(s.max),
                ],
                None => std::array::from_fn(|_| Json::Null),
            };
            for (col, v) in cols.iter_mut().zip(row) {
                col.push(v);
            }
        }
        done = k + 1;
    }
    let panes: Vec<Json> = jobs
        .iter()
        .zip(columns)
        .map(|(job, [mean, std, min, max])| {
            let mut out = json!({
                "pane": job.pane, "name": job.name,
                "mean": mean, "std": std, "min": min, "max": max,
            });
            // Its own frames, where they aren't the timeline's (a shorter
            // sequence holding its last, a pane not synced).
            let own: Vec<usize> = job.over[..done].iter().map(|(f, _)| *f).collect();
            if own != frames[..done] {
                out["own_frames"] = json!(own);
            }
            out
        })
        .collect();
    let mut out = json!({"frames": &frames[..done], "panes": panes});
    if let Some(next) = frames.get(done) {
        out["next"] = json!(next);
    }
    out
}

impl CimApp {
    /// `measure`: the statistics of `region` (`[x, y, w, h]`), `line`
    /// (`[x1, y1, x2, y2]`), probe `probe` — else of the whole image — on
    /// pane `pane` or on every one, at `frame` (else the one shown) or over
    /// `frames` (`[from, to]` or `"all"`, one in `every`).
    pub(super) fn agent_measure(&self, body: &Json, reply: Reply) {
        match self.measure_jobs(body) {
            Err(e) => reply.fail(e),
            Ok((mut jobs, frames, is_series)) => {
                let histogram = body.get("histogram").and_then(Json::as_bool) == Some(true);
                // Without a thread, the reply goes with the closure: the
                // connection hears that cim did not answer.
                let _ = std::thread::Builder::new()
                    .name("cim-agent-measure".into())
                    .spawn(move || {
                        reply.ok(match is_series {
                            true => series(&mut jobs, &frames),
                            false => {
                                let t = frames[0];
                                let panes: Vec<Json> =
                                    jobs.iter_mut().map(|j| j.one(t, histogram)).collect();
                                json!({"frame": t, "panes": panes})
                            }
                        })
                    });
            }
        }
    }

    /// What a `measure` asks for: the panes with their sources, the timeline
    /// frames, and whether they are a series (a range asked, even of one).
    fn measure_jobs(&self, body: &Json) -> Result<(Vec<PaneJob>, Vec<usize>, bool), String> {
        let target = self.measure_target(body)?;
        let (frames, is_series) = self.measure_frames(body)?;
        if is_series && body.get("histogram").and_then(Json::as_bool) == Some(true) {
            return Err("histogram is of one frame: give frame, not frames".into());
        }
        let unmeasured = |i: usize| -> Option<&'static str> {
            let pending = self.panes[i].compute.as_ref().is_some_and(|c| !c.computed);
            match () {
                _ if self.is_surface(i) => Some("a Surface has no samples: measure its source"),
                _ if pending => Some("its Compute result isn't there yet"),
                _ => None,
            }
        };
        let panes: Vec<usize> = match body.get("pane").filter(|v| !v.is_null()) {
            Some(v) => {
                let i = v
                    .as_u64()
                    .map(|i| i as usize)
                    .filter(|&i| i < self.panes.len())
                    .ok_or_else(|| format!("no pane {v} ({} open)", self.panes.len()))?;
                if let Some(why) = unmeasured(i) {
                    return Err(format!("pane {i}: {why}"));
                }
                vec![i]
            }
            None => (0..self.panes.len())
                .filter(|&i| unmeasured(i).is_none())
                .collect(),
        };
        if panes.is_empty() {
            return Err("no media to measure".into());
        }
        if frames.len() * panes.len() > MEASURE_ROWS {
            return Err(format!(
                "{} frames on {} pane(s) is more than {MEASURE_ROWS} values: ask fewer, name a \
                 pane, or give every",
                frames.len(),
                panes.len()
            ));
        }
        let jobs = panes
            .into_iter()
            .filter_map(|i| {
                let p = &self.panes[i];
                let input = self.export_input(p.id)?;
                let over: Vec<(usize, Over)> = frames
                    .iter()
                    .map(|&t| {
                        let f = input.index_at(t);
                        (f, self.measure_over(i, f, target))
                    })
                    .collect();
                // A Compute pane's own frames aren't its inputs' timeline.
                let held = match p.compute {
                    Some(_) => HashMap::new(),
                    None => over
                        .iter()
                        .filter_map(|&(f, _)| Some((f, Arc::downgrade(&p.media.resident(f)?))))
                        .collect(),
                };
                Some(PaneJob {
                    pane: i,
                    name: self.pane_name(i),
                    input,
                    held,
                    over,
                })
            })
            .collect();
        Ok((jobs, frames, is_series))
    }

    /// What pane `i`'s frame `f` is measured over. A zone probe is square to
    /// the screen: on a turned pane, the pixels its outline covers.
    fn measure_over(&self, i: usize, f: usize, target: Target) -> Over {
        use probes::Shape;
        let line = |l| Over::Line(l, super::profile::line_points(l));
        match target {
            Target::Whole => Over::Zone(None),
            Target::Region(r) => Over::Zone(Some(Zone::plain(r))),
            Target::Line(l) | Target::Probe(Shape::Line(l)) => line(l),
            Target::Probe(Shape::Zone(r) | Shape::Pixel(r, _)) => {
                Over::Zone(Some(self.zone_at(i, r, f)))
            }
        }
    }

    fn measure_target(&self, body: &Json) -> Result<Target, String> {
        let region = numbers::<4>(body, "region")?;
        let line = numbers::<4>(body, "line")?;
        let probe = body.get("probe").filter(|v| !v.is_null());
        if [region.is_some(), line.is_some(), probe.is_some()]
            .iter()
            .filter(|g| **g)
            .count()
            > 1
        {
            return Err("give one of region, line and probe".into());
        }
        if let Some([x, y, w, h]) = region {
            if !(w > 0.0 && h > 0.0) {
                return Err(format!("region {x},{y},{w},{h} has no area"));
            }
            let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
            return Ok(Target::Region(r));
        }
        if let Some([x1, y1, x2, y2]) = line {
            return Ok(Target::Line(LineProfile {
                a: Pos2::new(x1, y1),
                b: Pos2::new(x2, y2),
            }));
        }
        match probe {
            Some(n) => Ok(Target::Probe(self.probe_named(n)?)),
            None => Ok(Target::Whole),
        }
    }

    /// The timeline frames asked, and whether as a series.
    fn measure_frames(&self, body: &Json) -> Result<(Vec<usize>, bool), String> {
        let len = self.timeline_len();
        let known = self
            .panes
            .get(self.loop_control())
            .is_none_or(|p| p.media.at_end());
        let within = |f: u64| -> Result<usize, String> {
            let f = usize::try_from(f).unwrap_or(usize::MAX);
            if f < len {
                return Ok(f);
            }
            Err(format!(
                "no frame {f}: the timeline has {len}{}",
                match known {
                    true => "",
                    false => " so far (open with discover to find them all)",
                }
            ))
        };
        let given = |key: &str| body.get(key).filter(|v| !v.is_null());
        let every = match given("every") {
            None => 1,
            Some(v) => v
                .as_u64()
                .filter(|&n| n > 0)
                .ok_or_else(|| format!("every {v} isn't a whole number from 1"))?
                as usize,
        };
        let (from, to) = match (given("frame"), given("frames")) {
            (Some(_), Some(_)) => return Err("give frame or frames, not both".into()),
            (None, None) => return Ok((vec![self.shared_frame], false)),
            (Some(f), None) => {
                let f = f
                    .as_u64()
                    .ok_or_else(|| format!("frame {f} isn't a whole number from 0"))?;
                return Ok((vec![within(f)?], false));
            }
            (None, Some(v)) if v == "all" && known => (0, len - 1),
            (None, Some(v)) if v == "all" => {
                return Err(format!(
                    "not all frames are known ({len} so far): open with discover, or wait for \
                     state's frames_known"
                ))
            }
            (None, Some(v)) => match (
                v.get(0).and_then(Json::as_u64),
                v.get(1).and_then(Json::as_u64),
            ) {
                (Some(a), Some(b)) if a <= b => (within(a)?, within(b)?),
                _ => {
                    return Err(format!(
                        "frames {v} isn't [FROM, TO] with FROM <= TO, or \"all\""
                    ))
                }
            },
        };
        Ok(((from..=to).step_by(every).collect(), true))
    }
}
