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
    draw_line_plot, media_table, media_table_height, media_table_hovered, segmented, MediaColumns,
    MediaRow, XAxis, XUnit,
};
use super::profile::line_cells;
use super::*;
use crate::media::{FrameData, Zone};
use crate::worker::KeyedWorker;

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

/// One frame to measure: the frame itself and the zone as its pane shows it
/// on that frame (`zone_at`; `None` = the whole frame).
pub(super) struct MeasureJob {
    frame: Arc<FrameData>,
    zone: Option<Zone>,
}

/// What the worker hands back: the frame it measured (see [`Measured`]) and
/// the zone's statistics, `None` when it covers no finite pixel of the frame.
type MeasureDone = (Weak<FrameData>, Option<ZoneStats>);

fn run_measure(job: MeasureJob) -> MeasureDone {
    let src = Arc::downgrade(&job.frame);
    let [w, h] = job.frame.size;
    let zone = job.zone.unwrap_or_else(|| {
        Zone::plain(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(w as f32, h as f32),
        ))
    });
    let stats = crate::cpu::install(|| job.frame.zone_stats(&zone));
    (src, stats)
}

/// A pane's zone as a cache key, `None` for the whole frame: its exact bits
/// under the pane's own orientation, and whether the DAI angle (which varies
/// by frame, and so is each frame's own business) is added.
type ZoneKey = Option<([u32; 6], bool)>;

/// What one frame measured, and which decoded frame it was measured on: a
/// frame decoded again (a reload, a Compute pane's new result) is another
/// allocation, so the value is redone. `Weak` so the cache never holds a frame
/// in memory (only its small header, which also keeps the address from being
/// reused while the entry lives).
struct Measured {
    src: Weak<FrameData>,
    stats: Option<ZoneStats>,
}

/// One pane's measured frames, for one zone.
#[derive(Default)]
struct PaneSeries {
    zone: ZoneKey,
    frames: HashMap<usize, Measured>,
}

pub(super) struct Measure {
    /// The window is open (the toolbar's **Measure** toggle). Not persisted.
    pub show: bool,
    metric: Metric,
    series: HashMap<u64, PaneSeries>,
    worker: KeyedWorker<MeasureJob, MeasureDone, (u64, usize)>,
}

impl Measure {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            show: false,
            metric: Metric::default(),
            series: HashMap::new(),
            worker: KeyedWorker::new(ctx.clone(), run_measure),
        }
    }

    /// Drop pane `id`'s measurements and queued work (closed, or its frames
    /// changed).
    pub fn forget_pane(&mut self, id: u64) {
        self.series.remove(&id);
        self.worker.cancel_where(|&(p, _)| p == id);
    }

    /// File every landed measurement under its pane — unless the pane's zone
    /// has moved on since (its series was reset, so the entry is gone).
    fn drain(&mut self) {
        for ((id, f), (src, stats)) in self.worker.drain() {
            if let Some(s) = self.series.get_mut(&id) {
                s.frames.insert(f, Measured { src, stats });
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
    /// measured yet), queueing every resident frame not measured for `zone`.
    /// The shown frame jumps the queue.
    fn measure_series(&mut self, idx: usize, zone: Option<Rect>, len: usize) -> Vec<f32> {
        let id = self.panes[idx].id;
        let key = zone.map(|r| {
            let own = Zone::new(r, self.rotation_of(idx).to_radians(), self.flip_of(idx));
            (own.key(), self.panes[idx].dai_rotate)
        });
        let metric = self.measure.metric;
        let shown = self.frame_disp(idx);
        if self.measure.series.get(&id).is_some_and(|s| s.zone != key) {
            self.measure.forget_pane(id);
        }
        self.measure.series.entry(id).or_insert_with(|| PaneSeries {
            zone: key,
            frames: HashMap::new(),
        });
        let mut out = Vec::with_capacity(len);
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
            match known {
                Some(m) => out.push(m.stats.as_ref().map_or(f32::NAN, |z| metric.of(z))),
                None => {
                    out.push(f32::NAN);
                    if let Some(frame) = resident {
                        let k = (id, f);
                        if !self.measure.worker.in_flight(k) {
                            let zone = zone.map(|r| self.zone_at(idx, r, f));
                            let job = MeasureJob { frame, zone };
                            if f == shown {
                                self.measure.worker.request_urgent(k, job);
                            } else {
                                self.measure.worker.request(k, job);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// The **Measure** window.
    pub(super) fn draw_measure(&mut self, ctx: &egui::Context) {
        self.measure.drain();
        let zone = self.edit_shown(canvas::EditTarget::Stats);
        let len = self.timeline_len();
        let panes = self.measured_panes();
        let series: Vec<(usize, Vec<f32>)> = panes
            .iter()
            .map(|&i| (i, self.measure_series(i, zone, len)))
            .collect();
        // Every frame queued is one the window waits on: say how far it got.
        let total = series.len() * len;
        let done = series
            .iter()
            .map(|(_, v)| v.iter().filter(|v| !v.is_nan()).count())
            .sum::<usize>();
        let pending = self.measure.worker.in_flight_where(|_| true);

        let extent = match zone {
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
                let integer = integer && matches!(self.measure.metric, Metric::Min | Metric::Max);
                MediaRow {
                    idx: *i,
                    name: self.pane_name(*i),
                    color: media_color(*i),
                    cells: line_cells(vals, integer),
                    selected: *i == self.current,
                }
            })
            .collect();
        let cols = MediaColumns {
            heads: [
                t!("zone.mu").into_owned(),
                t!("zone.sigma").into_owned(),
                t!("stats.min").into_owned(),
                t!("stats.max").into_owned(),
            ],
            widths: [46.0, 42.0, 46.0, 46.0],
            muted_from: 4,
        };
        let table_h = media_table_height(table.len());
        let current = self.current;
        let shown = self.shared_frame;

        let mut open = true;
        let mut pick = None;
        let mut seek = None;
        let mut metric = self.measure.metric;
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
            .show_closable(ctx, &mut open, |ui| {
                let w = ui.available_width();
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.label(
                    egui::RichText::new(format!("{extent} · {status}"))
                        .monospace()
                        .size(11.0)
                        .color(canvas::MUTED),
                );
                // The plot takes the height the metric row and the table leave.
                let below = table_h + ui.spacing().interact_size.y + 20.0;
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
                );
                if let Some(x) = hover {
                    if ui.input(|i| i.pointer.primary_clicked()) {
                        seek = Some(x.round().max(0.0) as usize);
                    }
                }
                ui.horizontal(|ui| {
                    let opts: Vec<(Metric, String)> =
                        Metric::ALL.iter().map(|&m| (m, m.label())).collect();
                    segmented(ui, &mut metric, &opts);
                });
                pick = media_table(ui, w, &cols, &table);
            });
        self.measure.metric = metric;
        if !open {
            self.measure.show = false;
            // Nothing waits on the queued frames any more.
            self.measure.worker.cancel_where(|_| true);
        }
        if let Some(i) = pick {
            self.focus_media(i);
        }
        if let Some(t) = seek {
            self.seek_to(t);
        }
    }
}
