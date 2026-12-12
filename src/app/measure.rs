//! The **Measure** window: a metric of each media's statistics zone — or of
//! its whole frame while there is none — plotted along the shared timeline on
//! the comparison line plot (`canvas::draw_line_plot`), one line per media in
//! its colour. A row of buttons under the plot picks the metric (mean, std,
//! min, max), the comparison table underneath sums each line up, and a click
//! on the plot seeks the timeline there.
//!
//! Only frames **in memory** are measured, like Compute: a frame that is not
//! resident breaks the line, and fills in once playback or a scrub brings it
//! in. Each frame is measured once per zone, off the UI thread, on one keyed
//! worker; what a frame measured outlives its eviction.

use std::sync::{Arc, Weak};

use super::canvas::{
    draw_line_plot, media_table, media_table_height, media_table_hovered, MediaColumns, MediaRow,
    XAxis, XUnit,
};
use super::profile::line_cells;
use super::*;
use crate::media::{FrameData, Zone};

/// The statistic plotted over time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Metric {
    #[default]
    Mean,
    Std,
    Min,
    Max,
}

impl Metric {
    const ALL: [Metric; 4] = [Metric::Mean, Metric::Std, Metric::Min, Metric::Max];

    fn of(self, z: &ZoneStats) -> f32 {
        match self {
            Metric::Mean => z.mean as f32,
            Metric::Std => z.std as f32,
            Metric::Min => z.min,
            Metric::Max => z.max,
        }
    }

    fn label(self) -> String {
        match self {
            Metric::Mean => t!("measure.mean"),
            Metric::Std => t!("measure.std"),
            Metric::Min => t!("measure.min"),
            Metric::Max => t!("measure.max"),
        }
        .into_owned()
    }
}

/// A zone of one pixel (the Pipette's pin): its mean, min and max are its
/// value and its std is 0, so Measure plots the value and offers no metric.
fn one_pixel(zone: Option<Rect>) -> bool {
    zone.is_some_and(|r| r.width().round() == 1.0 && r.height().round() == 1.0)
}

/// One frame to measure: the frame itself and the zone as its pane shows it
/// on that frame (`zone_at`; `None` = the whole frame).
pub(super) struct MeasureJob {
    frame: Arc<FrameData>,
    zone: Option<Zone>,
    /// The pane's zone key it was asked for, handed back with the result.
    key: ZoneKey,
}

/// What the worker (`Workers::measure`) hands back: the frame it measured (see [`Measured`]), the
/// zone's statistics (`None` when it covers no finite pixel of the frame) and
/// the zone key they are for.
/// The thread measuring frames, by `(pane id, frame)`.
pub(super) type MeasureWorker = crate::worker::KeyedWorker<MeasureJob, MeasureDone, (u64, usize)>;

pub(super) type MeasureDone = (Weak<FrameData>, Option<ZoneStats>, ZoneKey);

/// The most measurements queued per pane at once. A zone being dragged asks
/// for its whole series again on every move; capping the queue keeps each
/// move's requeue cheap and lets the frames nearest the playhead land first.
const MAX_QUEUED: usize = 256;

pub(super) fn run_measure(job: MeasureJob) -> MeasureDone {
    let src = Arc::downgrade(&job.frame);
    let [w, h] = job.frame.size;
    let zone = job.zone.unwrap_or_else(|| {
        Zone::plain(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(w as f32, h as f32),
        ))
    });
    let stats = crate::cpu::install(|| job.frame.zone_stats(&zone));
    (src, stats, job.key)
}

/// A pane's zone as a cache key, `None` for the whole frame: its exact bits
/// under the pane's own orientation, and whether the DAI angle (which varies
/// by frame, and so is each frame's own business) is added, and from which
/// column (a hash of its name, 0 for the default).
type ZoneKey = Option<([u32; 6], bool, u64)>;

/// What one frame measured, and which decoded frame it was measured on: a
/// frame decoded again (a reload, a Compute pane's new result) is another
/// allocation, so the value is redone. `Weak` so the cache never holds a frame
/// in memory (only its small header, which also keeps the address from being
/// reused while the entry lives).
struct Measured {
    src: Weak<FrameData>,
    stats: Option<ZoneStats>,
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
}

pub(super) struct Measure {
    /// The window is open (the toolbar's **Measure** toggle). Not persisted.
    pub show: bool,
    metric: Metric,
    /// The plot's x-axis zoom, in timeline frames.
    zoom: super::plot_zoom::PlotZoom,
    series: HashMap<u64, PaneSeries>,
}

impl Measure {
    pub fn new() -> Self {
        Self {
            show: false,
            metric: Metric::default(),
            zoom: Default::default(),
            series: HashMap::new(),
        }
    }

    /// The plot shows a part of the timeline only.
    #[cfg(test)]
    pub fn zoomed(&self) -> bool {
        self.zoom.zoomed()
    }

    /// Drop pane `id`'s measurements and the jobs queued for it on `worker`
    /// (closed, or its frames changed).
    pub fn forget_pane(&mut self, worker: &mut MeasureWorker, id: u64) {
        self.series.remove(&id);
        worker.cancel_where(|&(p, _)| p == id);
    }

    /// File every landed measurement under its pane, with the zone it was
    /// measured over (an earlier zone's is still worth showing until the
    /// current one's lands).
    pub(super) fn drain(&mut self, worker: &mut MeasureWorker) {
        for ((id, f), (src, stats, zone)) in worker.drain() {
            if let Some(s) = self.series.get_mut(&id) {
                if zone == s.zone {
                    s.asked.remove(&f);
                }
                s.frames.insert(f, Measured { src, stats, zone });
                s.rev += 1;
            }
        }
    }
}

impl CimApp {
    /// The media the window measures: the shown ones that have intensities to
    /// measure (not a mask, not a Surface).
    fn measured_panes(&self) -> Vec<usize> {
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
        zone: Option<Rect>,
        len: usize,
    ) -> (Vec<f32>, usize) {
        let id = self.panes[idx].id;
        let key = zone.map(|r| {
            let own = Zone::composed(
                r,
                self.flip_of(idx),
                self.rotation_of(idx).to_radians(),
                0.0,
            );
            let p = &self.panes[idx];
            let column = super::dai::dai_column(p).map_or(0, |c| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                c.hash(&mut h);
                h.finish() | 1
            });
            (own.key(), p.dai_rotate, column)
        });
        let metric = if one_pixel(zone) {
            Metric::Mean
        } else {
            self.measure.metric
        };
        let shown = self.frame_disp(idx);
        match self.measure.series.get_mut(&id) {
            Some(s) if s.zone != key => {
                // What is queued is for a zone gone by: drop it, keep the
                // values until the new zone's land.
                self.work.measure.cancel_where(|&(p, _)| p == id);
                s.zone = key;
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
            (key, metric as u8, len, p.render_gen, p.media.residency()).hash(&mut h);
            (p.media.frame_count(), p.sync_temporal, p.frame).hash(&mut h);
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
            let f = self.frame_at_timeline(idx, t);
            let resident = self.panes[idx].media.resident(f);
            let series = &self.measure.series[&id];
            let known = series.frames.get(&f).filter(|m| match &resident {
                // Measured on this very decode, or on one since evicted (which
                // nothing says changed: a change forgets the pane).
                Some(fr) => m.src.ptr_eq(&Arc::downgrade(fr)),
                None => true,
            });
            out.push(
                known
                    .and_then(|m| m.stats.as_ref())
                    .map_or(f32::NAN, |z| metric.of(z)),
            );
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
            let job = MeasureJob {
                frame,
                zone: zone.map(|r| self.zone_at(idx, r, f)),
                key,
            };
            if f == shown {
                self.work.measure.request_urgent((id, f), job);
            } else {
                self.work.measure.request((id, f), job);
            }
            self.measure.series.get_mut(&id).unwrap().asked.insert(f);
        }
        let s = self.measure.series.get_mut(&id).unwrap();
        s.memo = Some((memo_key, out.clone(), fresh));
        (out, fresh)
    }

    /// The **Measure** window.
    pub(super) fn draw_measure(&mut self, ctx: &egui::Context) {
        self.measure.drain(&mut self.work.measure);
        let zone = self.edit_shown(canvas::EditTarget::Stats);
        let len = self.timeline_len();
        let panes = self.measured_panes();
        let mut done = 0;
        let series: Vec<(usize, Vec<f32>)> = panes
            .iter()
            .map(|&i| {
                let (vals, fresh) = self.measure_series(i, zone, len);
                done += fresh;
                (i, vals)
            })
            .collect();
        // Every frame queued is one the window waits on: say how far it got.
        let total = series.len() * len;
        let pending = self.work.measure.in_flight_where(|_| true);

        let single = one_pixel(zone);
        let extent = match zone {
            Some(reg) if single => {
                let idx = self.current.min(self.panes.len().saturating_sub(1));
                let [x, y] = self.probe_centre(idx, reg);
                t!("measure.pixel", x = x, y = y)
            }
            Some(reg) => {
                let (x, y) = (reg.min.x.floor(), reg.min.y.floor());
                let (w, h) = (reg.max.x.ceil() - x, reg.max.y.ceil() - y);
                t!(
                    "measure.zone",
                    w = w as i64,
                    h = h as i64,
                    x = x as i64,
                    y = y as i64
                )
            }
            None => t!("measure.whole"),
        };
        let status = if pending > 0 {
            t!("measure.measuring", done = done, total = total)
        } else {
            t!("measure.measured", done = done, total = total)
        };

        let table: Vec<MediaRow> = series
            .iter()
            .map(|(i, vals)| {
                let integer = self.panes[*i]
                    .media
                    .resident(self.frame_disp(*i))
                    .is_some_and(|f| !f.is_float());
                // A std or a mean is fractional whatever the samples are.
                let integer =
                    integer && (single || matches!(self.measure.metric, Metric::Min | Metric::Max));
                MediaRow {
                    idx: *i,
                    name: self.pane_name(*i),
                    color: media_color(*i),
                    cells: line_cells(vals, integer),
                    selected: *i == self.current,
                }
            })
            .collect();
        let cols = MediaColumns::series_stats();
        let table_h = media_table_height(table.len());
        let current = self.current;
        let shown = self.shared_frame;

        let mut open = true;
        let mut pick = None;
        let mut seek = None;
        let mut metric = self.measure.metric;
        let mut zoom = self.measure.zoom;
        let mut dock = self.dock(ctx, PanelKind::Measure, t!("measure.title"));
        egui::Window::new(t!("measure.title"))
            .fade_in(false)
            .fade_out(false)
            .id(Id::unique("measure"))
            .default_pos(window_pos(ctx, 560.0))
            .scroll(false)
            .resizable(true)
            .default_width(560.0)
            .default_height(380.0 + table_h)
            .min_width(320.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                let w = ui.available_width();
                ui.spacing_mut().item_spacing.y = 10.0;
                zoom.top_row(
                    ui,
                    egui::RichText::new(format!("{extent} · {status}"))
                        .monospace()
                        .size(11.0)
                        .color(MUTED),
                );
                // The plot takes the height the metric row and the table leave.
                let row_h = if single {
                    0.0
                } else {
                    ui.spacing().interact_size.y + 10.0
                };
                let below = table_h + row_h + 10.0;
                let plot_h = (ui.available_height() - below).max(160.0);
                let refs: Vec<(Color32, &[f32])> = series
                    .iter()
                    .map(|(i, v)| (media_color(*i), v.as_slice()))
                    .collect();
                let selected = series.iter().position(|(i, _)| *i == current);
                let hovered = media_table_hovered(ui);
                let focus = series.iter().position(|(i, _)| Some(*i) == hovered);
                let hover = draw_line_plot(
                    ui,
                    Vec2::new(w, plot_h),
                    &refs,
                    selected,
                    focus,
                    XAxis {
                        max: len.saturating_sub(1) as f32,
                        unit: XUnit::Frame,
                        marker: Some(shown as f32),
                    },
                    &mut zoom,
                );
                if let Some(x) = hover {
                    if ui.input(|i| i.pointer.primary_clicked()) {
                        seek = Some(x.round().max(0.0) as usize);
                    }
                }
                if !single {
                    ui.horizontal(|ui| {
                        let opts: Vec<(Metric, String)> =
                            Metric::ALL.iter().map(|&m| (m, m.label())).collect();
                        segmented(ui, &mut metric, &opts);
                    });
                }
                pick = media_table(ui, w, &cols, &table);
            });
        self.measure.metric = metric;
        self.measure.zoom = zoom;
        self.apply_dock(dock);
        if !open {
            self.measure.show = false;
            // Nothing waits on the queued frames any more.
            self.work.measure.cancel_where(|_| true);
        }
        if let Some(i) = pick {
            self.focus_media(i);
        }
        if let Some(t) = seek {
            self.seek_to(t);
        }
    }
}
