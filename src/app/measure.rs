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
//! worker; what a frame measured outlives its eviction.

use std::sync::{Arc, Weak};

use super::canvas::{
    draw_line_plot, draw_line_plot_styled, media_table, media_table_height, media_table_hovered,
    LineStyle, MediaColumns, MediaRow, XAxis, XUnit,
};
use super::probe::ProbeKind;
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
pub(super) fn one_pixel(zone: Option<Rect>) -> bool {
    zone.is_some_and(|r| r.width().round() == 1.0 && r.height().round() == 1.0)
}

/// What one frame is measured over.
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

pub(super) type MeasureDone = (Weak<FrameData>, Option<ZoneStats>, ZoneKey);

/// The most measurements queued per pane at once. A zone being dragged asks
/// for its whole series again on every move; capping the queue keeps each
/// move's requeue cheap and lets the frames nearest the playhead land first.
const MAX_QUEUED: usize = 256;

pub(super) fn run_measure(job: MeasureJob) -> MeasureDone {
    let src = Arc::downgrade(&job.frame);
    let [w, h] = job.frame.size;
    let stats = match job.over {
        Over::Zone(zone) => {
            let zone = zone.unwrap_or_else(|| {
                Zone::plain(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(w as f32, h as f32),
                ))
            });
            crate::cpu::install(|| job.frame.zone_stats(&zone))
        }
        Over::Line(lp, npts) => {
            let vals = super::profile::samples_on(&job.frame, lp, npts);
            stats_of(&vals, !job.frame.is_float())
        }
    };
    (src, stats, job.key)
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
    metric: Metric,
    /// The plot's x-axis zoom, in timeline frames.
    zoom: super::plot_zoom::PlotZoom,
    /// Each pane's series, by probe slot.
    series: HashMap<(u64, u32), PaneSeries>,
}

impl Measure {
    pub fn new() -> Self {
        Self {
            metric: Metric::default(),
            zoom: Default::default(),
            series: HashMap::new(),
        }
    }

    /// The **Whole axis** button over the plot.
    pub fn whole_button(&mut self, ui: &mut egui::Ui) {
        self.zoom.whole_button(ui);
    }

    /// The metric's buttons.
    pub fn metric_buttons(&mut self, ui: &mut egui::Ui) {
        let opts: Vec<(Metric, String)> = Metric::ALL.iter().map(|&m| (m, m.label())).collect();
        segmented(ui, &mut self.metric, &opts);
    }

    /// The plot shows a part of the timeline only.
    #[cfg(test)]
    pub fn zoomed(&self) -> bool {
        self.zoom.zoomed()
    }

    /// The (pane id, probe slot) series measured so far.
    #[cfg(test)]
    pub fn measured_slots(&self) -> Vec<(u64, u32)> {
        let mut v: Vec<_> = self.series.keys().copied().collect();
        v.sort_unstable();
        v
    }

    /// Drop pane `id`'s measurements and the jobs queued for it on `worker`
    /// (closed, or its frames changed).
    pub fn forget_pane(&mut self, worker: &mut MeasureWorker, id: u64) {
        self.series.retain(|&(p, _), _| p != id);
        worker.cancel_where(|&(p, _, _)| p == id);
    }

    /// File every landed measurement under its pane, with the zone it was
    /// measured over (an earlier zone's is still worth showing until the
    /// current one's lands).
    pub(super) fn drain(&mut self, worker: &mut MeasureWorker) {
        for ((id, slot, f), (src, stats, zone)) in worker.drain() {
            if let Some(s) = self.series.get_mut(&(id, slot)) {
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
        slot: u32,
        src: Source,
        len: usize,
    ) -> (Vec<f32>, usize) {
        let pane = self.panes[idx].id;
        let id = (pane, slot);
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
                self.work.measure.cancel_where(|&(p, s, _)| (p, s) == id);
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
            let over = match src {
                Source::Zone(z) => Over::Zone(z.map(|r| self.zone_at(idx, r, f))),
                Source::Line(lp) => Over::Line(lp, super::profile::line_points(lp)),
            };
            let job = MeasureJob { frame, over, key };
            if f == shown {
                self.work.measure.request_urgent((pane, slot, f), job);
            } else {
                self.work.measure.request((pane, slot, f), job);
            }
            self.measure.series.get_mut(&id).unwrap().asked.insert(f);
        }
        let s = self.measure.series.get_mut(&id).unwrap();
        s.memo = Some((memo_key, out.clone(), fresh));
        (out, fresh)
    }

    /// What the Over time tab measures for probe `kind`, and its heading
    /// (`None`: nothing to measure yet, with the hint to say so).
    fn time_source(&mut self, kind: ProbeKind) -> Result<(Source, String), String> {
        match kind {
            ProbeKind::Line => match self.line_profile {
                Some(lp) => Ok((
                    Source::Line(lp),
                    t!("measure.line", len = (lp.b - lp.a).length().round() as i64).into_owned(),
                )),
                None => Err(t!("probe.draw_line").into_owned()),
            },
            ProbeKind::Pixel => {
                let (Some(reg), Some(([x, y], _))) =
                    (self.edit_shown(canvas::EditTarget::Stats), self.pinned())
                else {
                    return Err(t!("pipette.empty_pinned").into_owned());
                };
                Ok((
                    Source::Zone(Some(reg)),
                    t!("measure.pixel", x = x, y = y).into_owned(),
                ))
            }
            ProbeKind::Zone => {
                let zone = self.edit_shown(canvas::EditTarget::Stats);
                let head = match zone {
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
                Ok((Source::Zone(zone), head.into_owned()))
            }
        }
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

    /// The Probe panel's **Over time** tab: every kept probe on one graph,
    /// or — with none — the panel's own probe (the cursor's, the whole frame).
    pub(super) fn time_body(&mut self, ui: &mut egui::Ui, kind: ProbeKind) {
        self.measure.drain(&mut self.work.measure);
        let kept = self.kept_sources();
        if kept.is_empty() {
            self.single_time_body(ui, kind);
        } else {
            self.probes_time_body(ui, &kept);
        }
    }

    /// The Over time options over the graph of every probe, each a caption
    /// over its buttons, split by a vertical rule: what the lines are
    /// **Coloured** by, the **Statistic**.
    fn time_options(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let group = |ui: &mut egui::Ui, caption: String, add: &mut dyn FnMut(&mut egui::Ui)| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(egui::RichText::new(caption).size(11.0).color(MUTED));
                    ui.horizontal(|ui| add(ui));
                });
            };
            let mut by = self.probes.colour_by;
            group(ui, t!("probe.opt_colour").into_owned(), &mut |ui| {
                let opts = [
                    (probes::ColourBy::Media, t!("probe.by_media").into_owned()),
                    (probes::ColourBy::Probe, t!("probe.by_probe").into_owned()),
                ];
                segmented(ui, &mut by, &opts);
            });
            self.probes.colour_by = by;
            ui.separator();
            let measure = &mut self.measure;
            group(ui, t!("probe.opt_statistic").into_owned(), &mut |ui| {
                measure.metric_buttons(ui);
            });
        });
    }

    /// Every shown kept probe of every media measured, on one graph in raw
    /// values: each probe's line in each media styled as its outline is on
    /// that media's pane (`probe_style`), a probe's lines singled out
    /// together while its row, tag or a line of it is hovered.
    fn probes_time_body(&mut self, ui: &mut egui::Ui, kept: &[(u32, Source)]) {
        self.time_options(ui);
        let panes = self.measured_panes();
        let len = self.timeline_len();
        let shown = self.shared_frame;

        let mut done = 0;
        let mut series: Vec<(Color32, Vec<f32>)> = Vec::new();
        let mut styles: Vec<LineStyle> = Vec::new();
        for &(n, src) in kept {
            for &i in &panes {
                let (vals, fresh) = self.measure_series(i, n, src, len);
                done += fresh;
                let (col, dash) = self.probe_style(n, i);
                series.push((col, vals));
                styles.push(LineStyle {
                    dash,
                    group: n as usize,
                    label: Some(if panes.len() > 1 {
                        format!("{} \u{b7} {}", self.probes.label(n), self.pane_name(i))
                    } else {
                        self.probes.label(n)
                    }),
                });
            }
        }
        let total = series.len() * len;
        let status = if self.work.measure.in_flight_where(|_| true) > 0 {
            t!("measure.measuring", done = done, total = total)
        } else {
            t!("measure.measured", done = done, total = total)
        };
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(status)
                        .monospace()
                        .size(11.0)
                        .color(MUTED),
                )
                .truncate(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.measure.whole_button(ui);
            });
        });

        let key_h = if panes.len() > 1 { 18.0 } else { 0.0 };
        let w = ui.available_width();
        let plot_h = (ui.available_height() - key_h - 8.0).max(120.0);
        let refs: Vec<(Color32, &[f32])> = series.iter().map(|(c, v)| (*c, v.as_slice())).collect();
        let mut zoom = self.measure.zoom;
        let (hover, line_hit) = draw_line_plot_styled(
            ui,
            Vec2::new(w, plot_h),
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
        if let Some(s) = line_hit {
            self.probes.hover_now = Some(styles[s].group as u32);
        }
        if let Some(x) = hover.filter(|_| ui.input(|i| i.pointer.primary_clicked())) {
            if let Some(s) = line_hit {
                self.activate_probe(styles[s].group as u32);
            }
            self.seek_to(x.round().max(0.0) as usize);
        }
        if panes.len() > 1 {
            self.media_key(ui, &panes);
        }
    }

    /// Under the graph, what tells the media apart: their colours, or (lines
    /// coloured by probe) their dashes.
    fn media_key(&self, ui: &mut egui::Ui, panes: &[usize]) {
        ui.horizontal_wrapped(|ui| {
            for (k, &i) in panes.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(22.0, 12.0), Sense::hover());
                let painter = ui.painter_at(rect);
                match self.probes.colour_by {
                    probes::ColourBy::Media => {
                        painter.rect_filled(
                            Rect::from_center_size(rect.center(), Vec2::splat(9.0)),
                            0.0,
                            media_color(i),
                        );
                    }
                    probes::ColourBy::Probe => probes::add_dashed(
                        &painter,
                        vec![rect.left_center(), rect.right_center()],
                        false,
                        Stroke::new(1.5_f32, TEXT_DEFAULT),
                        probes::Dash::nth(k),
                    ),
                }
                ui.label(egui::RichText::new(self.pane_name(i)).size(11.0));
                ui.add_space(8.0);
            }
        });
    }

    /// The panel's own probe over time (no probe kept): the cursor's, or the
    /// whole frame.
    fn single_time_body(&mut self, ui: &mut egui::Ui, kind: ProbeKind) {
        let (src, head) = match self.time_source(kind) {
            Ok(s) => s,
            Err(hint) => {
                ui.label(egui::RichText::new(hint).color(MUTED));
                return;
            }
        };
        let len = self.timeline_len();
        let panes = self.measured_panes();
        let mut done = 0;
        let series: Vec<(usize, Vec<f32>)> = panes
            .iter()
            .map(|&i| {
                let (vals, fresh) = self.measure_series(i, 0, src, len);
                done += fresh;
                (i, vals)
            })
            .collect();
        // Every frame queued is one the window waits on: say how far it got.
        let total = series.len() * len;
        let pending = self.work.measure.in_flight_where(|_| true);
        let single = matches!(src, Source::Zone(z) if one_pixel(z));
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
        let mut zoom = self.measure.zoom;

        let w = ui.available_width();
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("{head} · {status}"))
                    .monospace()
                    .size(11.0)
                    .color(MUTED),
            )
            .truncate(),
        );
        // The plot takes the height the table leaves.
        let plot_h = (ui.available_height() - table_h - 10.0).max(160.0);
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
        let seek = hover
            .filter(|_| ui.input(|i| i.pointer.primary_clicked()))
            .map(|x| x.round().max(0.0) as usize);
        let pick = media_table(ui, w, &cols, &table);
        self.measure.zoom = zoom;
        if let Some(i) = pick {
            self.focus_media(i);
        }
        if let Some(t) = seek {
            self.seek_to(t);
        }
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
