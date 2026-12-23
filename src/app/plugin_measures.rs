//! What plugins measure of the probes (§20.5, [`crate::plugins::PluginMeasure`]),
//! for the Probe panel: which there are, and on the **Frame** tab each probe's
//! values and curve on the frame shown, kept up until the next land. The **Over
//! time** tab plots one of the values through `measure.rs`, on a worker of its own.
//! Both are apart from cim's own statistics, which a slow plugin never delays.

use std::sync::Arc;

use super::*;
use crate::media::FrameData;
use crate::plugins::{Curve, Over, PluginId, PluginMeasure};
use probes::Shape;

/// What the worker (`Workers::plugin_readings`) is asked.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Key {
    /// The plugins' measurements, their libraries loaded.
    List,
    /// Pane `.0`'s probe `.1` on the frame shown.
    Reading(u64, u32),
}

pub(super) enum Job {
    List,
    Reading(Arc<PluginMeasure>, Arc<FrameData>, Over, u64),
}

pub(super) enum Done {
    List(Vec<PluginMeasure>, Vec<String>),
    Reading(Reading),
}

pub(super) type Worker = crate::worker::KeyedWorker<Job, Done, Key>;

/// What a plugin gave for a probe.
pub(super) struct Reading {
    plugin: PluginId,
    /// The frame and the pixels it is of, hashed.
    key: u64,
    pub got: Result<(Vec<f64>, Option<Curve>), String>,
}

pub(super) fn run(job: Job) -> Done {
    match job {
        Job::List => {
            let (list, errors) = crate::plugins::measures();
            Done::List(list, errors)
        }
        Job::Reading(m, frame, over, key) => {
            let values = m.measure(&frame, &over);
            Done::Reading(Reading {
                plugin: m.id,
                key,
                got: values.and_then(|v| Ok((v, m.curve(&frame, &over)?))),
            })
        }
    }
}

#[derive(Default)]
pub(super) struct Measures {
    /// The plugins the list was asked for.
    of: Vec<PluginId>,
    list: Vec<Arc<PluginMeasure>>,
    /// Why those missing from the list are.
    errors: Vec<String>,
    /// The one the Frame tab shows, `None` for cim's own statistics.
    pub frame: Option<PluginId>,
    /// The readings landed, by pane id and probe, and what was asked last.
    readings: HashMap<(u64, u32), Reading>,
    asked: HashMap<(u64, u32), u64>,
    /// The curves' x-axis zoom.
    pub zoom: plot_zoom::PlotZoom,
}

impl Measures {
    pub fn get(&self, id: PluginId) -> Option<&Arc<PluginMeasure>> {
        self.list.iter().find(|m| m.id == id)
    }

    /// The Frame tab's picker: cim's statistics, or a plugin's measurement.
    /// Nothing without any.
    pub fn frame_picker(&mut self, ui: &mut egui::Ui) {
        let own = t!("measure.own");
        let picked = self.frame.and_then(|id| self.get(id));
        let text = picked.map_or(own.as_ref(), |m| m.name()).to_owned();
        let mut frame = self.frame;
        let r = egui::ComboBox::from_id_salt("probe_measure")
            .selected_text(text)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut frame, None, own);
                for m in &self.list {
                    ui.selectable_value(&mut frame, Some(m.id), m.name())
                        .on_hover_text(&m.id.get().manifest.description);
                }
            });
        r.response.on_hover_text(t!("measure.plugin_hover"));
        if frame != self.frame {
            self.frame = frame;
            self.zoom = Default::default();
        }
    }

    /// The Over time tab's: a value of a plugin's, as `(plugin, rank)`.
    pub fn value_picker(&self, ui: &mut egui::Ui, picked: &mut Option<(PluginId, usize)>) {
        let name = picked.and_then(|(id, k)| Some(self.get(id)?.values.get(k)?.0.clone()));
        let text = name.unwrap_or_else(|| t!("measure.plugins").into_owned());
        let r = egui::ComboBox::from_id_salt("probe_value")
            .selected_text(text)
            .show_ui(ui, |ui| {
                for m in &self.list {
                    ui.label(egui::RichText::new(m.name()).size(11.0).color(MUTED));
                    for (k, (name, hover)) in m.values.iter().enumerate() {
                        ui.selectable_value(picked, Some((m.id, k)), name)
                            .on_hover_text(hover);
                    }
                }
            });
        r.response.on_hover_text(t!("measure.plugin_hover"));
    }

    /// Whether there is any to pick.
    pub fn any(&self) -> bool {
        !self.list.is_empty()
    }

    /// Why a plugin's measurement can't be used.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }
}

/// Which kind of probe `shape` is to a plugin.
pub(super) fn probe_kind(shape: &Shape) -> u32 {
    use cim_plugin::abi::{PROBE_LINE, PROBE_PIXEL, PROBE_ZONE};
    match *shape {
        Shape::Line(_) => PROBE_LINE,
        Shape::Pixel(r, _) | Shape::Zone(r) if measure::one_pixel(Some(r)) => PROBE_PIXEL,
        _ => PROBE_ZONE,
    }
}

/// `lp`, as a plugin measures it: a sample a pixel.
pub(super) fn over_line(lp: LineProfile) -> Over {
    let ends = [[lp.a.x, lp.a.y], [lp.b.x, lp.b.y]];
    Over::Line(ends, profile::line_points(lp))
}

impl CimApp {
    /// Install what landed, and ask for the list when the plugins in use change
    /// (the panel is open).
    pub(super) fn pump_plugin_measures(&mut self) {
        for (key, done) in self.work.plugin_readings.drain() {
            match (key, done) {
                (_, Done::List(list, errors)) => {
                    self.measures.list = list.into_iter().map(Arc::new).collect();
                    self.measures.errors = errors;
                }
                (Key::Reading(pane, n), Done::Reading(r)) => {
                    self.measures.readings.insert((pane, n), r);
                }
                _ => {}
            }
        }
        let of = crate::plugins::measuring();
        if of != self.measures.of {
            self.measures.list.retain(|m| of.contains(&m.id));
            self.measures.of = of;
            self.work.plugin_readings.request(Key::List, Job::List);
        }
        let open: HashSet<u64> = self.panes.iter().map(|p| p.id).collect();
        self.measures.readings.retain(|(p, _), _| open.contains(p));
        self.measures.asked.retain(|(p, _), _| open.contains(p));
    }

    /// The plugin's measurement the Frame tab shows of the selected probe:
    /// `Err` when that one isn't for this kind of probe.
    pub(super) fn frame_measure(&self) -> Option<Result<Arc<PluginMeasure>, String>> {
        let m = self.measures.get(self.measures.frame?)?;
        let k = self.probes.get(self.probes.selected?)?;
        Some(match m.takes(probe_kind(&self.live_shape(k))) {
            true => Ok(Arc::clone(m)),
            false => Err(t!("measure.not_taken", name = m.name()).into_owned()),
        })
    }

    /// What `m` gives of probe `n`, of shape `shape`, on pane `idx`'s shown frame:
    /// the last landed while the next is worked out, `None` before any and while
    /// the pane shows nothing.
    pub(super) fn plugin_reading(
        &mut self,
        idx: usize,
        n: u32,
        shape: &Shape,
        m: &Arc<PluginMeasure>,
    ) -> Option<&Reading> {
        if self.blank(idx) {
            return None;
        }
        let id = (self.panes[idx].id, n);
        if let Some(frame) = self.shown_frame(idx) {
            let (over, key) = match *shape {
                Shape::Line(l) => {
                    let ends = [l.a.x, l.a.y, l.b.x, l.b.y].map(f32::to_bits);
                    (over_line(l), stats::hash_of(&(m.id, frame.uid(), ends)))
                }
                Shape::Pixel(r, _) | Shape::Zone(r) => {
                    let zone = self.zone_at(idx, r, self.frame_disp(idx));
                    let key = (m.id, frame.uid(), zone.pixels_key(frame.size));
                    (Over::Zone(Some(zone)), stats::hash_of(&key))
                }
            };
            let landed = self.measures.readings.get(&id).map(|r| r.key) == Some(key);
            let asked = self.measures.asked.get(&id) == Some(&key);
            let worker = &mut self.work.plugin_readings;
            let what = Key::Reading(id.0, n);
            if !landed && !(asked && worker.in_flight(what)) {
                self.measures.asked.insert(id, key);
                worker.request(what, Job::Reading(Arc::clone(m), frame, over, key));
            }
        }
        let r = self.measures.readings.get(&id);
        r.filter(|r| r.plugin == m.id)
    }
}
