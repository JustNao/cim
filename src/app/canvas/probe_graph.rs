//! The Probe panel's **Frame** graph — every shown probe of the selected
//! probe's kind, on one graph: the pins' values on one value axis, the zones'
//! histograms, the lines' profiles — and the **legend** every graph of the
//! panel shares (the Over time one too, `measure.rs`): one row per media, the
//! selected probe's numbers on it. A click on a row hides or shows that
//! media's lines; **All** shows them all again.
//!
//! A line's style is its probe's outline on the images (`probe_style`): under
//! **Colour: Media** the media's colour and the probe's dash, under **Colour:
//! Probe** the probe's colour and the media's dash — which the legend's
//! swatches then show.

use super::hist_lut::{draw_zone_plot, value_labels};
use super::{
    draw_line_plot_styled, media_table, media_table_height, LineStyle, MediaColumns, MediaRow,
    XAxis, XUnit,
};
use crate::app::measure::one_pixel;
use crate::app::probes::{ColourBy, Dash, Shape};
use crate::app::profile::{line_cells, line_points};
use crate::app::*;
use crate::histo::{fmt_delta, fmt_value, ZoneAxis};
use crate::plugins::Curve;

/// The legend of a Probe graph: its columns and one row per media.
pub(in crate::app) struct Legend {
    pub cols: MediaColumns,
    pub rows: Vec<MediaRow>,
}

/// The height of a legend of `rows` rows, its **All** row included.
pub(in crate::app) fn legend_height(rows: usize) -> f32 {
    ALL_ROW_H + media_table_height(rows)
}

/// The legend's **All** row.
const ALL_ROW_H: f32 = 24.0;
/// The value axis's height.
const VALUES_H: f32 = 86.0;
/// The least height of a graph.
const GRAPH_MIN_H: f32 = 120.0;

/// What the Frame tab plots, by the kind of the selected probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum FrameGraph {
    /// Pins of one pixel: their values on one axis.
    Values,
    /// Zones (pins of a square too): their histograms.
    Histograms,
    /// Lines: their profiles.
    Profiles,
}

impl FrameGraph {
    /// The graph a probe of `shape` is on.
    fn of(shape: Shape) -> Self {
        match shape {
            Shape::Line(_) => FrameGraph::Profiles,
            Shape::Pixel(r, _) | Shape::Zone(r) if one_pixel(Some(r)) => FrameGraph::Values,
            _ => FrameGraph::Histograms,
        }
    }
}

/// The statistics of a probe's zone, as the media rows read them: per media
/// pane, `None` before they land, `Some(None)` when the zone covers no
/// finite pixel there.
type ZoneReadings = Vec<(usize, Option<Option<ZoneStats>>)>;

impl CimApp {
    /// The Frame graph the selected probe is on (`None`: no probe).
    pub(in crate::app) fn frame_graph(&self) -> Option<FrameGraph> {
        let n = self.probes.selected?;
        let k = self.probes.get(n)?;
        Some(FrameGraph::of(self.live_shape(k)))
    }

    /// The shown probes graph `g` plots, as they are shown now.
    fn graph_probes(&self, g: FrameGraph) -> Vec<(u32, Shape)> {
        self.probes
            .items
            .iter()
            .filter(|k| !k.hidden)
            .map(|k| (k.n, self.live_shape(k)))
            .filter(|&(_, s)| FrameGraph::of(s) == g)
            .collect()
    }

    /// Whether pane `idx`'s lines are on the panel's graphs (not hidden from
    /// the legend).
    pub(in crate::app) fn graph_shows(&self, idx: usize) -> bool {
        !self.probe.hidden.contains(&self.panes[idx].id)
    }

    /// A line of pane `idx` in `col`, faded while another media's legend row
    /// is under the pointer.
    pub(in crate::app) fn graph_tint(&self, idx: usize, col: Color32) -> Color32 {
        match self.probe.legend_hover {
            Some(h) if h != idx => col.gamma_multiply(0.25),
            _ => col,
        }
    }

    /// Pane `idx`'s legend swatch: its colour, or under **Colour: Probe** its
    /// dash.
    pub(in crate::app) fn legend_dash(&self, idx: usize) -> Option<Dash> {
        match self.probes.colour_by {
            ColourBy::Media => None,
            ColourBy::Probe => {
                let k = self
                    .visible_indices()
                    .iter()
                    .position(|&i| i == idx)
                    .unwrap_or(0);
                Some(Dash::nth(k))
            }
        }
    }

    /// A line's style on a graph: probe `n`'s outline on pane `idx`, named
    /// for its tooltip (the media too when several are measured).
    pub(in crate::app) fn graph_style(&self, n: u32, idx: usize, media: usize) -> LineStyle {
        let (_, dash) = self.probe_style(n, idx);
        let name = self.probes.label(n);
        LineStyle {
            dash,
            group: n as usize,
            label: Some(if media > 1 {
                format!("{name} \u{b7} {}", self.pane_name(idx))
            } else {
                name
            }),
        }
    }

    /// Pane `idx`'s name in the legend: its index (as the pane's header and
    /// the value axis's dots give it), then its name.
    pub(in crate::app) fn legend_name(&self, idx: usize) -> String {
        format!("{}  {}", idx + 1, self.pane_name(idx))
    }

    /// Pane `idx` shows a mask (no statistics of its own: no row).
    fn shows_mask(&self, idx: usize) -> bool {
        let p = &self.panes[idx];
        p.media.is_mask()
            || p.media
                .resident(self.frame_disp(idx))
                .is_some_and(|f| f.is_mask())
    }

    /// The media the Frame graphs read: the shown ones with values (no mask,
    /// no Surface).
    fn frame_media(&self) -> Vec<usize> {
        self.visible_indices()
            .into_iter()
            .filter(|&i| !self.is_surface(i) && !self.shows_mask(i))
            .collect()
    }

    /// Each read media's statistics of probe `n`'s zone `reg`.
    fn zone_readings(&mut self, n: u32, reg: Rect, media: &[usize]) -> ZoneReadings {
        media
            .iter()
            .map(|&i| (i, self.probe_zone_stats(i, n, reg)))
            .collect()
    }

    /// The Frame tab's graph, `size` at most, and its legend (`None` with no
    /// probe to show).
    pub(in crate::app) fn probe_frame_graph(
        &mut self,
        ui: &mut egui::Ui,
        size: Vec2,
    ) -> Option<Legend> {
        // Re-set below only while the pointer is over a line's profile, so a
        // cursor that left clears the green marker on the images.
        let prev_hover = self.line_hover;
        self.line_hover = None;
        let mut size = size;
        let measured = self.plugin_graph(ui, &mut size);
        let legend = match self.frame_graph() {
            _ if matches!(measured, Some((_, true))) => None,
            None => {
                ui.label(egui::RichText::new(t!("probe.empty")).color(MUTED));
                None
            }
            Some(FrameGraph::Values) => self.values_graph(ui, size),
            Some(FrameGraph::Histograms) => self.histograms_graph(ui, size),
            Some(FrameGraph::Profiles) => self.profiles_graph(ui, size),
        };
        // The panes draw before this window, so a hover change reaches their
        // green marker only on the next pass: ask for one.
        if self.line_hover != prev_hover {
            ui.ctx().request_repaint();
        }
        measured.map(|(l, _)| l).or(legend)
    }

    /// The picked plugin's measurement (§20.5) of the probes on the graph: its
    /// curves, when it draws any, and the legend of the selected probe's values;
    /// whether the curves are the graph, cim's own staying otherwise. `None` with
    /// no plugin picked, or one that isn't for this probe: said on a line, taken
    /// from `size` as any here is.
    fn plugin_graph(&mut self, ui: &mut egui::Ui, size: &mut Vec2) -> Option<(Legend, bool)> {
        let mut note = |ui: &mut egui::Ui, text: &str, ink| {
            let text = egui::RichText::new(text).size(11.0).color(ink);
            let r = ui.add(egui::Label::new(text).truncate());
            size.y -= r.rect.height() + ui.spacing().item_spacing.y;
        };
        for why in self.measures.errors() {
            note(ui, why, WARN);
        }
        let m = match self.frame_measure()? {
            Ok(m) => m,
            Err(why) => {
                note(ui, &why, MUTED);
                return None;
            }
        };
        let probes = self.graph_probes(self.frame_graph()?);
        let media = self.frame_media();
        let sel = self.probes.selected;
        let mut curves: Vec<(Color32, Curve)> = Vec::new();
        let mut styles: Vec<LineStyle> = Vec::new();
        let mut legend = Vec::new();
        let mut failed = None;
        for (n, shape) in &probes {
            for &i in &media {
                let mut values = Vec::new();
                match self.plugin_reading(i, *n, shape, &m).map(|r| &r.got) {
                    None => {}
                    Some(Err(why)) => {
                        failed = Some(t!("plugins.failed", plugin = m.name(), why = why))
                    }
                    Some(Ok((v, curve))) => {
                        values = v.clone();
                        if let Some(c) = curve.clone().filter(|_| self.graph_shows(i)) {
                            curves.push((self.graph_tint(i, self.probe_style(*n, i).0), c));
                            styles.push(self.graph_style(*n, i, media.len()));
                        }
                    }
                }
                if Some(*n) == sel {
                    values.resize(m.values.len(), f64::NAN);
                    let cells = values.iter().map(|&v| fmt_value(v as f32, false));
                    legend.push(MediaRow {
                        idx: i,
                        name: self.legend_name(i),
                        color: media_color(i),
                        cells: cells.collect(),
                        selected: i == self.current,
                        dash: self.legend_dash(i),
                        dimmed: !self.graph_shows(i),
                    });
                }
            }
        }
        if let Some(why) = failed {
            note(ui, &why, WARN);
        }
        if let Some((name, unit)) = &m.curve {
            note(ui, name, MUTED);
            let (series, end) = on_one_axis(&curves);
            let series: Vec<(Color32, &[f32])> = (curves.iter().zip(&series))
                .map(|((c, _), v)| (*c, v.as_slice()))
                .collect();
            let mut zoom = self.measures.zoom;
            let (_, hit) = draw_line_plot_styled(
                ui,
                Vec2::new(size.x, size.y.max(GRAPH_MIN_H)),
                &series,
                &styles,
                sel.map(|n| n as usize),
                self.probes.hovered.map(|n| n as usize),
                XAxis {
                    max: end,
                    unit: XUnit::Named(unit),
                    marker: None,
                },
                &mut zoom,
            );
            self.measures.zoom = zoom;
            if let Some(s) = hit {
                self.probes.hover_now = Some(styles[s].group as u32);
                if ui.input(|i| i.pointer.primary_clicked()) {
                    self.activate_probe(styles[s].group as u32);
                }
            }
        }
        let n = m.values.len();
        let legend = Legend {
            cols: MediaColumns {
                heads: m.values.iter().map(|v| v.0.clone()).collect(),
                widths: vec![46.0; n],
                muted_from: n,
            },
            rows: legend,
        };
        Some((legend, m.curve.is_some()))
    }

    /// The pins of one pixel: each one's value in each media on one value
    /// axis; the legend the selected pin's value and its Δ to the selected
    /// media.
    fn values_graph(&mut self, ui: &mut egui::Ui, size: Vec2) -> Option<Legend> {
        let probes = self.graph_probes(FrameGraph::Values);
        let media = self.frame_media();
        let sel = self.probes.selected;
        let mut dots = Vec::new();
        let mut legend: ZoneReadings = Vec::new();
        for &(n, shape) in &probes {
            let (Shape::Pixel(r, _) | Shape::Zone(r)) = shape else {
                continue;
            };
            let readings = self.zone_readings(n, r, &media);
            for &(i, z) in &readings {
                if let (Some(Some(z)), true) = (z, self.graph_shows(i)) {
                    let (col, _) = self.probe_style(n, i);
                    let label = if probes.len() > 1 {
                        n.to_string()
                    } else {
                        format!("{}", i + 1)
                    };
                    let on = self.probe.legend_hover == Some(i) || self.probes.hovered == Some(n);
                    dots.push((self.graph_tint(i, col), label, on, z.mean as f32));
                }
            }
            if Some(n) == sel {
                legend = readings;
            }
        }
        let integer = dots.is_empty()
            || legend
                .iter()
                .filter_map(|(_, z)| z.flatten())
                .all(|z| z.integer);
        draw_value_axis(ui, size.x, &dots, integer);
        ui.label(
            egui::RichText::new(t!("pipette.copy_hint"))
                .size(11.0)
                .color(MUTED),
        );
        let dash = || "—".to_string();
        let reference = legend
            .iter()
            .find(|(i, _)| *i == self.current)
            .or(legend.first())
            .and_then(|(i, z)| z.flatten().map(|z| (*i, z.mean)));
        let rows = legend
            .iter()
            .map(|&(i, z)| MediaRow {
                idx: i,
                name: self.legend_name(i),
                color: media_color(i),
                cells: vec![
                    z.flatten()
                        .map_or_else(dash, |z| fmt_value(z.mean as f32, z.integer)),
                    match (z.flatten(), reference) {
                        (Some(z), Some((r, m))) if r != i => fmt_delta(z.mean - m, z.integer),
                        _ => dash(),
                    },
                ],
                selected: i == self.current,
                dash: self.legend_dash(i),
                dimmed: !self.graph_shows(i),
            })
            .collect();
        let cols = MediaColumns {
            heads: vec![
                t!("pipette.value").into_owned(),
                t!("pipette.delta").into_owned(),
            ],
            widths: vec![64.0, 56.0],
            muted_from: 1,
        };
        Some(Legend { cols, rows })
    }

    /// The zones (and the pins of a square): each one's histogram in each
    /// media, all on one axis; the legend the selected zone's μ / σ and their
    /// Δ to the selected media. Until every histogram on the axis has landed
    /// (the next frame's, playing), the last whole set stays up.
    fn histograms_graph(&mut self, ui: &mut egui::Ui, size: Vec2) -> Option<Legend> {
        let probes = self.graph_probes(FrameGraph::Histograms);
        let media = self.frame_media();
        let sel = self.probes.selected;
        // Every probe's statistics in every media, for the shared axis.
        let mut ready: Vec<(u32, Rect, usize, ZoneStats)> = Vec::new();
        let mut legend: ZoneReadings = Vec::new();
        for &(n, shape) in &probes {
            let (Shape::Pixel(r, _) | Shape::Zone(r)) = shape else {
                continue;
            };
            let readings = self.zone_readings(n, r, &media);
            for &(i, z) in &readings {
                if let (Some(Some(z)), true) = (z, self.graph_shows(i)) {
                    ready.push((n, r, i, z));
                }
            }
            if Some(n) == sel {
                legend = readings;
            }
        }
        let integer = ready.iter().all(|r| r.3.integer);
        let axis = ZoneAxis::union(ready.iter().map(|r| (r.3.min, r.3.max)), integer);
        // Zoomed, the plot is cut from finer bins, counted once: zooming and
        // panning further scan nothing.
        let mut zoom = self.zone_zoom;
        let axis = axis.map(|a| if zoom.zoomed() { a.fine(integer) } else { a });
        let mut series: Vec<(u32, usize, Vec<u64>)> = Vec::new();
        if let Some(axis) = &axis {
            for &(n, r, i, _) in &ready {
                if let Some(bins) = self.probe_zone_hist(i, n, r, axis) {
                    series.push((n, i, bins));
                }
            }
        }
        let (axis, series) = match (&axis, &self.zone_plot_held) {
            (Some(a), _) if !ready.is_empty() && series.len() == ready.len() => {
                self.zone_plot_held = Some((*a, series.clone()));
                (axis, series)
            }
            (_, Some((a, held))) if !ready.is_empty() => {
                let held = held
                    .iter()
                    .filter(|(n, i, _)| ready.iter().any(|r| (r.0, r.2) == (*n, *i)))
                    .cloned()
                    .collect();
                (Some(*a), held)
            }
            _ => (axis, series),
        };

        match &axis {
            Some(axis) => {
                let refs: Vec<(Color32, &[u64])> = series
                    .iter()
                    .map(|(n, i, b)| {
                        (
                            self.graph_tint(*i, self.probe_style(*n, *i).0),
                            b.as_slice(),
                        )
                    })
                    .collect();
                let styles: Vec<LineStyle> = series
                    .iter()
                    .map(|(n, i, _)| self.graph_style(*n, *i, media.len()))
                    .collect();
                ui.spacing_mut().item_spacing.y = 4.0;
                // Labels (13 + 4).
                let plot_h = (size.y - 17.0).max(GRAPH_MIN_H);
                let (dax, hit) = draw_zone_plot(
                    ui,
                    Vec2::new(size.x, plot_h),
                    axis,
                    &refs,
                    &styles,
                    sel.map(|n| n as usize),
                    self.probes.hovered.map(|n| n as usize),
                    self.zone_log,
                    integer,
                    &mut zoom,
                );
                if let Some(s) = hit {
                    self.probes.hover_now = Some(styles[s].group as u32);
                    if ui.input(|i| i.pointer.primary_clicked()) {
                        self.activate_probe(styles[s].group as u32);
                    }
                }
                // Zoomed close, whole labels would repeat.
                let whole = integer && (!zoom.zoomed() || dax.max - dax.min >= 16.0);
                value_labels(ui, size.x, dax, 5, |v| fmt_value(v, whole));
            }
            None => {
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    t!("lut.no_data"),
                    FontId::proportional(13.0),
                    MUTED,
                );
            }
        }
        self.zone_zoom = zoom;

        let reference = legend
            .iter()
            .filter(|(_, z)| *z != Some(None))
            .find(|(i, _)| *i == self.current)
            .or(legend.first())
            .map(|(i, _)| *i);
        let ref_stats = legend
            .iter()
            .find(|(i, _)| Some(*i) == reference)
            .and_then(|(_, z)| z.flatten());
        let rows = legend
            .iter()
            // A zone covering no finite pixel of a media has no row there.
            .filter(|(_, z)| *z != Some(None))
            .map(|&(i, z)| {
                let selected = Some(i) == reference;
                MediaRow {
                    idx: i,
                    name: self.legend_name(i),
                    color: media_color(i),
                    cells: zone_cells(z.flatten(), selected, ref_stats),
                    selected,
                    dash: self.legend_dash(i),
                    dimmed: !self.graph_shows(i),
                }
            })
            .collect();
        let cols = MediaColumns {
            heads: vec![
                t!("zone.mu").into_owned(),
                t!("zone.sigma").into_owned(),
                t!("zone.dmu").into_owned(),
                t!("zone.dsigma").into_owned(),
            ],
            widths: vec![46.0, 42.0, 42.0, 42.0],
            muted_from: 2,
        };
        Some(Legend { cols, rows })
    }

    /// The lines: each one's profile in each media (x the distance along
    /// it, in pixels); the legend the selected line's μ / σ / min / max.
    fn profiles_graph(&mut self, ui: &mut egui::Ui, size: Vec2) -> Option<Legend> {
        let probes: Vec<(u32, LineProfile)> = self
            .graph_probes(FrameGraph::Profiles)
            .into_iter()
            .filter_map(|(n, s)| match s {
                Shape::Line(l) => Some((n, l)),
                _ => None,
            })
            .collect();
        let media = self.visible_indices();
        let sel = self.probes.selected;
        let longest = probes
            .iter()
            .map(|(_, l)| line_points(*l))
            .max()
            .unwrap_or(2);
        let mut series: Vec<(Color32, Vec<f32>)> = Vec::new();
        let mut styles: Vec<LineStyle> = Vec::new();
        let mut legend: Vec<(usize, Vec<f32>)> = Vec::new();
        for &(n, lp) in &probes {
            let npts = line_points(lp);
            for &i in &media {
                let mut vals = self.line_samples(i, lp, npts);
                if Some(n) == sel {
                    legend.push((i, vals.clone()));
                }
                if !self.graph_shows(i) {
                    continue;
                }
                // Every line on one axis, a sample a pixel: a shorter line's
                // profile ends where it does.
                vals.resize(longest, f32::NAN);
                series.push((self.graph_tint(i, self.probe_style(n, i).0), vals));
                styles.push(self.graph_style(n, i, media.len()));
            }
        }
        let refs: Vec<(Color32, &[f32])> = series.iter().map(|(c, v)| (*c, v.as_slice())).collect();
        let mut zoom = self.line_zoom;
        // A sample a pixel along each line.
        let x_max = (longest - 1) as f32;
        let (hover, hit) = draw_line_plot_styled(
            ui,
            Vec2::new(size.x, size.y.max(GRAPH_MIN_H)),
            &refs,
            &styles,
            sel.map(|n| n as usize),
            self.probes.hovered.map(|n| n as usize),
            XAxis {
                max: x_max,
                unit: XUnit::Px,
                marker: None,
            },
            &mut zoom,
        );
        self.line_zoom = zoom;
        self.line_hover = hover;
        if let Some(s) = hit {
            self.probes.hover_now = Some(styles[s].group as u32);
            if ui.input(|i| i.pointer.primary_clicked()) {
                self.activate_probe(styles[s].group as u32);
            }
        }
        let rows = legend
            .iter()
            .map(|(i, vals)| {
                let integer = self.shown_frame(*i).is_some_and(|f| !f.is_float());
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
        Some(Legend {
            cols: MediaColumns::series_stats(),
            rows,
        })
    }

    /// The legend, `w` wide and at most `max_h` tall (it scrolls past
    /// that): **All** (shows every media's lines again), then the media
    /// table. A click on a row hides or shows that media's lines.
    pub(in crate::app) fn draw_legend(&mut self, ui: &mut egui::Ui, legend: Legend, max_h: f32) {
        let w = ui.available_width();
        let any_hidden = !self.probe.hidden.is_empty();
        ui.allocate_ui_with_layout(
            Vec2::new(w, ALL_ROW_H),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                if ui
                    .add_enabled(any_hidden, egui::Button::new(t!("probe.all")).small())
                    .on_hover_text(t!("probe.all_hover"))
                    .clicked()
                {
                    self.probe.hidden.clear();
                }
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(t!("probe.legend_hint"))
                            .size(11.0)
                            .color(MUTED),
                    )
                    .truncate(),
                );
            },
        );
        let table_h = media_table_height(legend.rows.len());
        let (clicked, hovered) = egui::ScrollArea::vertical()
            .id_salt("probe_legend")
            .max_height((max_h - ALL_ROW_H).max(media_table_height(1)))
            .min_scrolled_height(table_h.min(max_h - ALL_ROW_H))
            .auto_shrink([false, true])
            .show(ui, |ui| media_table(ui, w, &legend.cols, &legend.rows))
            .inner;
        if let Some(i) = clicked {
            let id = self.panes[i].id;
            if !self.probe.hidden.remove(&id) {
                self.probe.hidden.insert(id);
            }
        }
        // The graph above reads it on the next pass: ask for it now.
        if hovered != self.probe.legend_hover {
            self.probe.legend_hover = hovered;
            ui.ctx().request_repaint();
        }
    }
}

/// `curves` as series the line plot takes, their values spread evenly over the same
/// axis, whose end is returned: as they are when they all have the same points, else
/// read between them, a curve stopping where it ends.
fn on_one_axis(curves: &[(Color32, Curve)]) -> (Vec<Vec<f32>>, f32) {
    let end = curves.iter().map(|(_, c)| c.end).fold(0.0, f32::max);
    // The points the finest one needs over the whole axis.
    let n = curves
        .iter()
        .map(|(_, c)| ((c.values.len() - 1) as f32 * end / c.end).ceil() as usize + 1)
        .max()
        .map_or(0, |n| n.min(4096));
    let spread = |c: &Curve| -> Vec<f32> {
        if c.end == end && c.values.len() == n {
            return c.values.clone();
        }
        let last = c.values.len() - 1;
        (0..n)
            .map(|k| {
                let x = k as f32 / (n - 1) as f32 * end / c.end * last as f32;
                let (a, t) = (x.floor() as usize, x.fract());
                match a {
                    _ if x > last as f32 + 1e-3 => f32::NAN,
                    a if a >= last => c.values[last],
                    a if t == 0.0 => c.values[a],
                    a => c.values[a] * (1.0 - t) + c.values[a + 1] * t,
                }
            })
            .collect()
    };
    (curves.iter().map(|(_, c)| spread(c)).collect(), end)
}

/// A row's four numbers: μ, σ, then Δμ, Δσ against the reference (dashes on
/// the reference itself, and wherever a side has no statistics yet).
fn zone_cells(z: Option<ZoneStats>, is_ref: bool, r: Option<ZoneStats>) -> Vec<String> {
    let dash = || "—".to_owned();
    let Some(z) = z else {
        return vec![dash(); 4];
    };
    let (dm, ds) = match r.filter(|_| !is_ref) {
        Some(r) => (
            fmt_delta(z.mean - r.mean, z.integer),
            fmt_delta(z.std - r.std, z.integer),
        ),
        None => (dash(), dash()),
    };
    vec![
        fmt_value(z.mean as f32, z.integer),
        fmt_value(z.std as f32, z.integer),
        dm,
        ds,
    ]
}

/// Each value as a dot on one horizontal value axis — `(colour, label,
/// emphasised, value)` — its label over it (staggered in three rows so close
/// values stay readable), an emphasised one drawn larger. `whole` prints the
/// axis's ends whole.
fn draw_value_axis(ui: &mut egui::Ui, w: f32, dots: &[(Color32, String, bool, f32)], whole: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, VALUES_H), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, PLOT_BG);
    if dots.is_empty() {
        return;
    }
    let (lo, hi) = dots
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), d| {
            (a.min(d.3), b.max(d.3))
        });
    let pad = ((hi - lo) * 0.12).max(if whole { 2.0 } else { 1e-3 });
    let (lo, hi) = (lo - pad, hi + pad);
    let inner = rect.shrink2(Vec2::new(14.0, 0.0));
    let x_of = |v: f32| inner.left() + (v - lo) / (hi - lo) * inner.width();
    let base = rect.bottom() - 22.0;
    p.line_segment(
        [
            Pos2::new(inner.left(), base),
            Pos2::new(inner.right(), base),
        ],
        Stroke::new(1.0_f32, MUTED),
    );
    let font = egui::FontId::monospace(10.0);
    for (k, (col, label, on, v)) in dots.iter().enumerate() {
        let x = x_of(*v);
        let top = base - 14.0 - (k % 3) as f32 * 14.0;
        p.line_segment(
            [Pos2::new(x, top + 4.0), Pos2::new(x, base)],
            Stroke::new(if *on { 2.0 } else { 1.0 }, *col),
        );
        p.circle_filled(Pos2::new(x, base), if *on { 5.0 } else { 3.5 }, *col);
        p.text(
            Pos2::new(x, top),
            egui::Align2::CENTER_BOTTOM,
            label,
            font.clone(),
            *col,
        );
    }
    for (v, align) in [(lo, egui::Align2::LEFT_TOP), (hi, egui::Align2::RIGHT_TOP)] {
        let x = if align == egui::Align2::LEFT_TOP {
            inner.left()
        } else {
            inner.right()
        };
        p.text(
            Pos2::new(x, base + 5.0),
            align,
            fmt_value(v, whole),
            font.clone(),
            MUTED,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Curves of different lengths and spacings meet on one axis.
    #[test]
    fn curves_share_an_axis() {
        let c = |values: &[f32], end| {
            let values = values.to_vec();
            (Color32::WHITE, Curve { values, end })
        };
        let (same, end) = on_one_axis(&[c(&[1.0, 2.0, 3.0], 2.0), c(&[0.0; 3], 2.0)]);
        assert_eq!((same[0].as_slice(), end), (&[1.0, 2.0, 3.0][..], 2.0));
        let (v, end) = on_one_axis(&[c(&[0.0, 4.0], 4.0), c(&[0.0, 1.0, 2.0], 2.0)]);
        assert_eq!(end, 4.0);
        assert_eq!(v[0], [0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(v[1][..3], [0.0, 1.0, 2.0]);
        assert!(v[1][3].is_nan() && v[1][4].is_nan(), "past its end");
        assert_eq!(on_one_axis(&[]).0.len(), 0);
    }
}
