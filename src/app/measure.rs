//! The Probe panel's **Over time** tab: a metric of each media's probe — the
//! stats zone (or its whole frame while there is none), the Pipette's pixel or
//! square, or the samples along the line — plotted along the shared timeline
//! on the comparison line plot (`canvas::draw_line_plot`), one line per media
//! in its colour. Buttons beside the tabs pick the metric (mean, std, min,
//! max), the comparison table underneath sums each line up, and a click on
//! the plot seeks the timeline there.
//!
//! Only frames **in memory** are measured, like Compute: a frame that is not
//! resident breaks the line, and fills in once playback or a scrub brings it
//! in. Each frame is measured once per zone, off the UI thread, on one keyed
//! worker; what a frame measured outlives its eviction. A plugin's value (§20.5) is
//! one more metric, on a worker of its own.

use std::sync::{Arc, Weak};

use super::canvas::{draw_line_plot_styled, LineStyle, MediaColumns, MediaRow, XAxis, XUnit};
use super::profile::line_cells;
use super::workers::Workers;
use super::*;
use crate::media::{FrameData, Zone};
use crate::plugins::{PluginId, PluginMeasure};

/// The statistic plotted over time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum Metric {
    #[default]
    Mean,
    Std,
    Min,
    Max,
    /// A plugin's value, by its rank.
    Plugin(PluginId, usize),
}

impl Metric {
    fn of(self, m: &Values) -> f32 {
        match (self, m) {
            (Metric::Plugin(_, k), Values::Plugin(_, Ok(v))) => {
                v.get(k).map_or(f32::NAN, |&v| v as f32)
            }
            (Metric::Mean, Values::Stats(Some(z))) => z.mean as f32,
            (Metric::Std, Values::Stats(Some(z))) => z.std as f32,
            (Metric::Min, Values::Stats(Some(z))) => z.min,
            (Metric::Max, Values::Stats(Some(z))) => z.max,
            _ => f32::NAN,
        }
    }

    /// The plugin it is a value of.
    fn plugin(self) -> Option<PluginId> {
        match self {
            Metric::Plugin(id, _) => Some(id),
            _ => None,
        }
    }
}

/// A zone of one pixel (the Pipette's pin): its mean, min and max are its
/// value and its std is 0, so Measure plots the value and offers no metric.
pub(super) fn one_pixel(zone: Option<Rect>) -> bool {
    zone.is_some_and(|r| r.width().round() == 1.0 && r.height().round() == 1.0)
}

/// What one frame is measured over.
#[derive(Clone, Copy)]
pub(super) enum Over {
    /// The zone as its pane shows it on that frame (`zone_at`; `None` = the
    /// whole frame).
    Zone(Option<Zone>),
    /// The samples along a line, at this many points.
    Line(LineProfile, usize),
}

/// What a pane's series is measured over: the source of the job, kept apart
/// from it so the plot knows what it shows.
#[derive(Clone, Copy)]
pub(super) enum Source {
    /// The view-frame zone (`None` = the whole frame).
    Zone(Option<Rect>),
    Line(LineProfile),
}

/// One frame to measure: the frame itself and what over.
pub(super) struct MeasureJob {
    frame: Arc<FrameData>,
    over: Over,
    /// The plugin measuring it, cim's own statistics without one.
    plugin: Option<Arc<PluginMeasure>>,
    /// The pane's zone key it was asked for, handed back with the result.
    key: ZoneKey,
}

/// What the worker (`Workers::measure`) hands back: the frame it measured (see [`Measured`]), the
/// zone's statistics (`None` when it covers no finite pixel of the frame) and
/// the zone key they are for.
/// The thread measuring frames, by `(pane id, probe slot, frame)` — the
/// slot a kept probe's number, 0 for the panel's own probe (the cursor's,
/// the whole frame).
pub(super) type MeasureWorker =
    crate::worker::KeyedWorker<MeasureJob, MeasureDone, (u64, u32, usize)>;

pub(super) type MeasureDone = (Weak<FrameData>, Values, ZoneKey);

/// What a frame measured.
pub(super) enum Values {
    Stats(Option<ZoneStats>),
    Plugin(PluginId, Result<Vec<f64>, String>),
}

impl Values {
    /// The plugin that measured it.
    fn plugin(&self) -> Option<PluginId> {
        match self {
            Values::Stats(_) => None,
            Values::Plugin(id, _) => Some(*id),
        }
    }
}

/// The most measurements queued per pane at once. A zone being dragged asks
/// for its whole series again on every move; capping the queue keeps each
/// move's requeue cheap and lets the frames nearest the playhead land first.
const MAX_QUEUED: usize = 256;

pub(super) fn run_measure(job: MeasureJob) -> MeasureDone {
    let src = Arc::downgrade(&job.frame);
    let values = match &job.plugin {
        None => Values::Stats(stats_over(&job.frame, &job.over)),
        Some(m) => {
            let over = match job.over {
                Over::Zone(z) => crate::plugins::Over::Zone(z),
                Over::Line(lp, _) => plugin_measures::over_line(lp),
            };
            Values::Plugin(m.id, m.measure(&job.frame, &over))
        }
    };
    (src, values, job.key)
}

/// `frame`'s statistics over `over` (`None` when it covers no finite pixel).
pub(super) fn stats_over(frame: &FrameData, over: &Over) -> Option<ZoneStats> {
    let [w, h] = frame.size;
    match *over {
        Over::Zone(zone) => {
            let zone = zone.unwrap_or_else(|| {
                Zone::plain(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(w as f32, h as f32),
                ))
            });
            crate::cpu::install(|| frame.zone_stats(&zone))
        }
        Over::Line(lp, npts) => {
            let vals = super::profile::samples_on(frame, lp, npts);
            stats_of(&vals, !frame.is_float())
        }
    }
}

/// The statistics of a line's finite samples (`None` when it misses the
/// frame).
fn stats_of(vals: &[f32], integer: bool) -> Option<ZoneStats> {
    let finite = vals.iter().filter(|v| v.is_finite());
    let (mut n, mut sum, mut sumsq) = (0u64, 0.0f64, 0.0f64);
    let (mut min, mut max) = (f32::INFINITY, f32::NEG_INFINITY);
    for &v in finite {
        n += 1;
        sum += v as f64;
        sumsq += v as f64 * v as f64;
        min = min.min(v);
        max = max.max(v);
    }
    (n > 0).then(|| {
        let mean = sum / n as f64;
        ZoneStats {
            mean,
            std: (sumsq / n as f64 - mean * mean).max(0.0).sqrt(),
            min,
            max,
            count: n,
            integer,
        }
    })
}

/// What a pane's series measures, as a cache key: the whole frame; a zone's
/// exact bits under the pane's own orientation, whether the DAI angle (which
/// varies by frame, and so is each frame's own business) is added, and from
/// which column (a hash of its name, 0 for the default); or a line's ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(super) enum ZoneKey {
    #[default]
    Whole,
    Zone([u32; 6], bool, u64),
    Line([u32; 4]),
}

/// What one frame measured, and which decoded frame it was measured on: a
/// frame decoded again (a reload, a Compute pane's new result) is another
/// allocation, so the value is redone. `Weak` so the cache never holds a frame
/// in memory (only its small header, which also keeps the address from being
/// reused while the entry lives).
struct Measured {
    src: Weak<FrameData>,
    values: Values,
    /// The zone it was measured over. One measured over an earlier zone stays
    /// shown until the current zone's lands, so a zone being dragged updates
    /// the plot as it goes instead of blanking it.
    zone: ZoneKey,
}

/// One pane's measured frames, and the zone it is measuring now.
#[derive(Default)]
struct PaneSeries {
    zone: ZoneKey,
    frames: HashMap<usize, Measured>,
    /// The frames whose measurement (for `zone`) is on its way.
    asked: std::collections::HashSet<usize>,
    /// Bumped when a measurement lands or the zone changes.
    rev: u64,
    /// The last series walked, under the key of everything it read: an
    /// update that changed none of it (a still view, nothing landing) reuses
    /// it instead of walking the whole timeline again.
    memo: Option<(u64, Vec<f32>, usize)>,
    /// Why the plugin failed on a frame.
    failed: Option<String>,
}

pub(super) struct Measure {
    metric: Metric,
    /// The plot's x-axis zoom, in timeline frames.
    zoom: super::plot_zoom::PlotZoom,
    /// Each pane's series, by probe slot and the plugin measuring it.
    series: HashMap<SeriesId, PaneSeries>,
}

type SeriesId = (u64, u32, Option<PluginId>);

impl Measure {
    pub fn new() -> Self {
        Self {
            metric: Metric::default(),
            zoom: Default::default(),
            series: HashMap::new(),
        }
    }

    /// The **Reset graph** button over the plot.
    pub fn whole_button(&mut self, ui: &mut egui::Ui) {
        self.zoom.whole_button(ui);
    }

    /// The metric's buttons, and the plugins' values when there are any.
    pub fn metric_buttons(
        &mut self,
        ui: &mut egui::Ui,
        plugins: &plugin_measures::Measures,
        work: &mut Workers,
    ) {
        let opts = [
            (Metric::Mean, t!("measure.mean").into_owned()),
            (Metric::Std, t!("measure.std").into_owned()),
            (Metric::Min, t!("measure.min").into_owned()),
            (Metric::Max, t!("measure.max").into_owned()),
        ];
        let mut metric = self.metric;
        segmented(ui, &mut metric, &opts);
        if plugins.any() {
            let before = match metric {
                Metric::Plugin(id, k) => Some((id, k)),
                _ => None,
            };
            let mut picked = before;
            plugins.value_picker(ui, &mut picked);
            if let Some((id, k)) = picked.filter(|_| picked != before) {
                metric = Metric::Plugin(id, k);
            }
        }
        self.set_metric(metric, work);
    }

    pub fn set_metric(&mut self, metric: Metric, work: &mut Workers) {
        if metric.plugin() != self.metric.plugin() {
            self.stop(work);
        }
        self.metric = metric;
    }

    /// Drop every measurement queued: nothing waits for them any more.
    pub fn stop(&mut self, work: &mut Workers) {
        work.measure.cancel_where(|_| true);
        work.plugin_measure.cancel_where(|_| true);
        for s in self.series.values_mut() {
            s.asked.clear();
            s.memo = None; // or what isn't measured is never asked again
        }
    }

    /// The plot shows a part of the timeline only.
    #[cfg(test)]
    pub fn zoomed(&self) -> bool {
        self.zoom.zoomed()
    }

    /// The (pane id, probe slot) series measured so far.
    #[cfg(test)]
    pub fn measured_slots(&self) -> Vec<(u64, u32)> {
        let mut v: Vec<_> = self.series.keys().map(|&(p, n, _)| (p, n)).collect();
        v.sort_unstable();
        v
    }

    /// Drop pane `id`'s measurements and the jobs queued for it (closed, or its
    /// frames changed).
    pub fn forget_pane(&mut self, work: &mut Workers, id: u64) {
        self.series.retain(|&(p, _, _), _| p != id);
        work.measure.cancel_where(|&(p, _, _)| p == id);
        work.plugin_measure.cancel_where(|&(p, _, _)| p == id);
    }

    /// File every landed measurement under its pane, with the zone it was
    /// measured over (an earlier zone's is still worth showing until the
    /// current one's lands).
    pub(super) fn drain(&mut self, worker: &mut MeasureWorker) {
        for ((id, slot, f), (src, values, zone)) in worker.drain() {
            if let Some(s) = self.series.get_mut(&(id, slot, values.plugin())) {
                if zone == s.zone {
                    s.asked.remove(&f);
                    if let Values::Plugin(_, Err(why)) = &values {
                        s.failed = Some(why.clone());
                    }
                }
                s.frames.insert(f, Measured { src, values, zone });
                s.rev += 1;
            }
        }
    }
}

/// The worker of cim's own statistics, or the plugins'.
fn worker_of(work: &mut Workers, plugin: Option<PluginId>) -> &mut MeasureWorker {
    match plugin {
        None => &mut work.measure,
        Some(_) => &mut work.plugin_measure,
    }
}

impl CimApp {
    /// The media the window measures: the shown ones that have intensities to
    /// measure (not a mask, not a Surface).
    pub(super) fn measured_panes(&self) -> Vec<usize> {
        self.visible_indices()
            .into_iter()
            .filter(|&i| !self.panes[i].media.is_mask() && !self.is_surface(i))
            .collect()
    }

    /// Pane `idx`'s metric along the timeline (`NaN` where a frame is not
    /// measured yet), queueing every resident frame not measured for `zone`,
    /// and how many are measured for it. While a zone moves, the values of the
    /// zone before stay up until the new ones land; the shown frame jumps the
    /// queue, then the frames nearest it.
    pub(super) fn measure_series(
        &mut self,
        idx: usize,
        slot: u32,
        src: Source,
        len: usize,
    ) -> (Vec<f32>, usize) {
        let pane = self.panes[idx].id;
        let plugin = self.measure.metric.plugin();
        if let Some(p) = plugin {
            use cim_plugin::abi::{PROBE_LINE, PROBE_PIXEL, PROBE_ZONE};
            let kind = match src {
                Source::Line(_) => PROBE_LINE,
                Source::Zone(z) if one_pixel(z) => PROBE_PIXEL,
                Source::Zone(_) => PROBE_ZONE,
            };
            if self.measures.get(p).is_none_or(|m| !m.takes(kind)) {
                return (vec![f32::NAN; len], len);
            }
        }
        let id = (pane, slot, plugin);
        let zone = match src {
            Source::Zone(z) => z,
            Source::Line(_) => None,
        };
        let zone_key = zone.map(|r| {
            let mut own = Zone::composed(
                r,
                self.flip_of(idx),
                self.rotation_of(idx).to_radians(),
                0.0,
            );
            own.block = self.pin_of(r);
            let p = &self.panes[idx];
            let column = super::dai::dai_column(p).map_or(0, |c| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                c.hash(&mut h);
                h.finish() | 1
            });
            ZoneKey::Zone(own.key(), p.dai_rotate, column)
        });
        let key = match src {
            Source::Line(lp) => ZoneKey::Line([lp.a.x, lp.a.y, lp.b.x, lp.b.y].map(f32::to_bits)),
            Source::Zone(_) => zone_key.unwrap_or(ZoneKey::Whole),
        };
        let metric = if one_pixel(zone) && plugin.is_none() {
            Metric::Mean
        } else {
            self.measure.metric
        };
        let shown = self.frame_disp(idx);
        match self.measure.series.get_mut(&id) {
            Some(s) if s.zone != key => {
                // What is queued is for a zone gone by: drop it, keep the
                // values until the new zone's land.
                worker_of(&mut self.work, plugin).cancel_where(|&(p, s, _)| (p, s) == (pane, slot));
                s.zone = key;
                s.failed = None;
                s.asked.clear();
                s.rev += 1;
            }
            Some(_) => {}
            None => {
                self.measure.series.insert(
                    id,
                    PaneSeries {
                        zone: key,
                        ..Default::default()
                    },
                );
            }
        }
        let p = &self.panes[idx];
        let memo_key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (key, metric, len, p.render_gen, p.media.residency()).hash(&mut h);
            (p.media.frame_count(), p.sync_temporal, p.frame).hash(&mut h);
            self.times.rev.hash(&mut h);
            (self.transport_own() && idx == self.transport()).hash(&mut h);
            self.measure.series[&id].rev.hash(&mut h);
            h.finish()
        };
        if let Some((k, out, fresh)) = &self.measure.series[&id].memo {
            if *k == memo_key {
                return (out.clone(), *fresh);
            }
        }
        let mut out = Vec::with_capacity(len);
        let mut fresh = 0;
        // Frames to ask for: (distance from the shown frame, frame, the frame).
        let mut wanted = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for t in 0..len {
            if self.blank_at(idx, t) {
                out.push(f32::NAN);
                fresh += 1;
                continue;
            }
            let f = self.frame_at_timeline(idx, t);
            let resident = self.panes[idx].media.resident(f);
            let series = &self.measure.series[&id];
            let known = series.frames.get(&f).filter(|m| match &resident {
                // Measured on this very decode, or on one since evicted (which
                // nothing says changed: a change forgets the pane).
                Some(fr) => m.src.ptr_eq(&Arc::downgrade(fr)),
                None => true,
            });
            out.push(known.map_or(f32::NAN, |m| metric.of(&m.values)));
            let current = known.is_some_and(|m| m.zone == key);
            if current {
                fresh += 1;
            } else if let Some(frame) = resident {
                if !series.asked.contains(&f) && seen.insert(f) {
                    wanted.push((f.abs_diff(shown), f, frame));
                }
            }
        }
        // Only the nearest the queue has room for: picked, not sorted whole.
        let room = MAX_QUEUED.saturating_sub(self.measure.series[&id].asked.len());
        if wanted.len() > room {
            if room > 0 {
                wanted.select_nth_unstable_by_key(room - 1, |w| (w.0, w.1));
            }
            wanted.truncate(room);
        }
        wanted.sort_by_key(|w| (w.0, w.1));
        for (_, f, frame) in wanted {
            let series = &self.measure.series[&id];
            if series.asked.len() >= MAX_QUEUED {
                break;
            }
            let over = match src {
                Source::Zone(z) => Over::Zone(z.map(|r| self.zone_at(idx, r, f))),
                Source::Line(lp) => Over::Line(lp, super::profile::line_points(lp)),
            };
            let job = MeasureJob {
                frame,
                over,
                plugin: plugin.and_then(|p| self.measures.get(p).cloned()),
                key,
            };
            let worker = worker_of(&mut self.work, plugin);
            if f == shown {
                worker.request_urgent((pane, slot, f), job);
            } else {
                worker.request((pane, slot, f), job);
            }
            self.measure.series.get_mut(&id).unwrap().asked.insert(f);
        }
        let s = self.measure.series.get_mut(&id).unwrap();
        s.memo = Some((memo_key, out.clone(), fresh));
        (out, fresh)
    }

    /// What every shown kept probe measures, by its number.
    pub(super) fn kept_sources(&self) -> Vec<(u32, Source)> {
        self.probes
            .items
            .iter()
            .filter(|k| !k.hidden)
            .map(|k| {
                let src = match k.shape {
                    probes::Shape::Pixel(r, _) | probes::Shape::Zone(r) => Source::Zone(Some(r)),
                    probes::Shape::Line(l) => Source::Line(l),
                };
                (k.n, src)
            })
            .collect()
    }

    /// The Probe panel's **Over time** graph, `size` at most: every shown
    /// kept probe of every measured media on one graph, in raw values, each
    /// line styled as its probe's outline is on that media's pane
    /// (`probe_style`) — or, with no probe kept, the whole frame of each. A
    /// click on a line makes its probe the active one, and seeks there. The
    /// legend sums the selected probe's line in each media up.
    pub(super) fn probe_time_graph(
        &mut self,
        ui: &mut egui::Ui,
        size: Vec2,
    ) -> Option<canvas::Legend> {
        self.measure.drain(&mut self.work.measure);
        self.measure.drain(&mut self.work.plugin_measure);
        let plugin = self.measure.metric.plugin();
        let kept = self.kept_sources();
        let whole = kept.is_empty();
        let sources = if whole {
            vec![(0, Source::Zone(None))]
        } else {
            kept
        };
        let panes = self.measured_panes();
        let len = self.timeline_len();
        let shown = self.shared_frame;
        // The line the legend sums up: the selected probe's, else the first.
        let summed = self
            .probes
            .selected
            .filter(|n| sources.iter().any(|(m, _)| m == n))
            .unwrap_or(sources[0].0);

        let mut done = 0;
        let mut series: Vec<(Color32, Vec<f32>)> = Vec::new();
        let mut styles: Vec<LineStyle> = Vec::new();
        let mut legend: Vec<(usize, Vec<f32>, bool)> = Vec::new();
        for &(n, src) in &sources {
            let single = plugin.is_none() && matches!(src, Source::Zone(z) if one_pixel(z));
            for &i in &panes {
                let (vals, fresh) = self.measure_series(i, n, src, len);
                done += fresh;
                if n == summed {
                    legend.push((i, vals.clone(), single));
                }
                if !self.graph_shows(i) {
                    continue;
                }
                let (col, style) = if whole {
                    (media_color(i), LineStyle::plain(0))
                } else {
                    (
                        self.probe_style(n, i).0,
                        self.graph_style(n, i, panes.len()),
                    )
                };
                series.push((self.graph_tint(i, col), vals));
                styles.push(style);
            }
        }
        let total = sources.len() * panes.len() * len;
        let status = if !worker_of(&mut self.work, plugin).idle() {
            t!("measure.measuring", done = done, total = total)
        } else {
            t!("measure.measured", done = done, total = total)
        };
        let status = if whole {
            format!("{} \u{b7} {status}", t!("measure.whole"))
        } else {
            status.into_owned()
        };
        let failed = |(k, s): (&SeriesId, &PaneSeries)| {
            let why = s.failed.as_ref().filter(|_| k.2 == plugin)?;
            Some(t!("plugins.failed", plugin = k.2?.get().name(), why = why).into_owned())
        };
        let failed = plugin.and_then(|_| self.measure.series.iter().find_map(failed));
        let (status, ink) = match failed {
            Some(why) => (why, WARN),
            None => (status, MUTED),
        };
        ui.add(
            egui::Label::new(
                egui::RichText::new(status)
                    .monospace()
                    .size(11.0)
                    .color(ink),
            )
            .truncate(),
        );

        let refs: Vec<(Color32, &[f32])> = series.iter().map(|(c, v)| (*c, v.as_slice())).collect();
        let mut zoom = self.measure.zoom;
        let plot_h = (size.y - 22.0).max(120.0);
        let (hover, line_hit) = draw_line_plot_styled(
            ui,
            Vec2::new(size.x, plot_h),
            &refs,
            &styles,
            self.probes.selected.map(|n| n as usize),
            self.probes.hovered.map(|n| n as usize),
            XAxis {
                max: len.saturating_sub(1) as f32,
                unit: XUnit::Frame,
                marker: Some(shown as f32),
            },
            &mut zoom,
        );
        self.measure.zoom = zoom;
        if let Some(s) = line_hit.filter(|_| !whole) {
            self.probes.hover_now = Some(styles[s].group as u32);
        }
        if let Some(x) = hover.filter(|_| ui.input(|i| i.pointer.primary_clicked())) {
            if let Some(s) = line_hit.filter(|_| !whole) {
                self.activate_probe(styles[s].group as u32);
            }
            self.seek_to(x.round().max(0.0) as usize);
        }

        let rows = legend
            .iter()
            .map(|(i, vals, single)| {
                let integer = self.shown_frame(*i).is_some_and(|f| !f.is_float());
                // A std or a mean is fractional whatever the samples are.
                let integer = integer
                    && (*single || matches!(self.measure.metric, Metric::Min | Metric::Max));
                MediaRow {
                    idx: *i,
                    name: self.legend_name(*i),
                    color: media_color(*i),
                    cells: line_cells(vals, integer),
                    selected: *i == self.current,
                    dash: self.legend_dash(*i),
                    dimmed: !self.graph_shows(*i),
                }
            })
            .collect();
        Some(canvas::Legend {
            cols: MediaColumns::series_stats(),
            rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::stats_of;

    /// A line's samples measure like a zone's pixels, its misses left out.
    #[test]
    fn a_line_measures_its_finite_samples() {
        let z = stats_of(&[1.0, f32::NAN, 3.0, 5.0], true).expect("samples");
        assert_eq!((z.mean, z.min, z.max, z.count), (3.0, 1.0, 5.0, 3));
        assert!((z.std - (8.0f64 / 3.0).sqrt()).abs() < 1e-9);
        assert!(stats_of(&[f32::NAN], true).is_none(), "off the frame");
    }
}
