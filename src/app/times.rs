//! The timeline by time (docs/arch/plugins.md, §20.7): each pane's clock, the
//! media whose frames the timeline counts, and which frame of the others it shows.
//!
//! The clocks and the maps are made on a worker. The last ones stay up while new
//! ones are, so nothing moves back to frame numbers in between.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui;
use rust_i18n::t;

use super::*;
use crate::dai::Dai;
use crate::media::Pages;
use crate::timeline::{fastest, seconds, Clock, NoClock, TimeMap};
use crate::worker::KeyedWorker;

/// The recorded steps longer than this are counted down, in seconds.
const LONG_STEP: f32 = 1.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    /// A pane's clock, by pane id.
    Clock(u64),
    Maps,
}

enum Job {
    Clock {
        dai: Arc<Dai>,
        ask: ClockAsk,
        pages: Pages,
    },
    Maps(MapsAsk),
}

enum Done {
    Clock(Option<Result<Arc<Clock>, NoClock>>),
    Maps(Maps),
}

/// What a pane's clock is read from; asked again when any of it changes.
#[derive(Clone, PartialEq)]
struct ClockAsk {
    dai: u64, // `Dai::uid`
    column: Option<String>,
    unit: Option<&'static str>,
    /// The media's length, once known.
    len: Option<usize>,
}

/// What the maps are made from.
#[derive(Clone)]
struct MapsAsk {
    /// A media whose times never meet the reference's shows nothing, rather
    /// than going on by frame number: the user asked for the time.
    forced: bool,
    reference: u64,
    /// Each media's clock and offset, by pane id.
    clocks: Vec<(u64, Arc<Clock>, i64)>,
}

impl MapsAsk {
    fn same(&self, o: &MapsAsk) -> bool {
        (self.forced, self.reference, self.clocks.len()) == (o.forced, o.reference, o.clocks.len())
            && (self.clocks.iter().zip(&o.clocks))
                .all(|(a, b)| a.0 == b.0 && a.2 == b.2 && Arc::ptr_eq(&a.1, &b.1))
    }
}

#[derive(Default)]
struct Maps {
    /// The media whose frames the timeline counts, by pane id; `None`: it isn't
    /// followed by time.
    driver: Option<u64>,
    by_pane: HashMap<u64, Arc<TimeMap>>,
    /// The media left to follow by number, their times never meeting its own.
    apart: Vec<u64>,
}

struct PaneClock {
    ask: Option<ClockAsk>,
    found: Option<Result<Arc<Clock>, NoClock>>,
}

pub(super) struct Times {
    /// Follow the times: the user's choice, else whenever two media have some.
    pub on: Option<bool>,
    /// The reference the user picked, by pane id, else the highest rate.
    pub reference: Option<u64>,
    /// Play at the pace the frames were recorded at.
    pub recorded: bool,
    /// The position a view command opened at, on the timeline by time that is
    /// still to come; a seek of the user's drops it.
    pub restored: Option<usize>,
    clocks: HashMap<u64, PaneClock>,
    asked: Option<MapsAsk>,
    maps: Maps,
    /// Bumped with every change of `maps`.
    pub rev: u64,
    worker: KeyedWorker<Job, Done, Key>,
}

impl Times {
    pub fn new(ctx: egui::Context) -> Times {
        Times {
            on: None,
            reference: None,
            recorded: false,
            restored: None,
            clocks: HashMap::new(),
            asked: None,
            maps: Maps::default(),
            rev: 0,
            worker: KeyedWorker::new(ctx, run),
        }
    }

    /// Whether the timeline follows the times now.
    pub fn active(&self) -> bool {
        self.maps.driver.is_some()
    }

    /// The media whose frames the timeline counts, by pane id.
    pub fn driver(&self) -> Option<u64> {
        self.maps.driver
    }

    pub fn map(&self, pane: u64) -> Option<&Arc<TimeMap>> {
        self.maps.by_pane.get(&pane)
    }

    pub fn clock(&self, pane: u64) -> Option<&Arc<Clock>> {
        self.clocks.get(&pane)?.found.as_ref()?.as_ref().ok()
    }

    /// Why pane `pane`'s times aren't used, when it has some.
    pub fn refused(&self, pane: u64) -> Option<NoClock> {
        self.clocks
            .get(&pane)?
            .found
            .as_ref()?
            .as_ref()
            .err()
            .copied()
    }

    /// Whether its times never meet the reference's.
    pub fn apart(&self, pane: u64) -> bool {
        self.maps.apart.contains(&pane)
    }

    /// Whether everything asked has landed.
    pub fn idle(&self) -> bool {
        self.worker.idle()
    }
}

fn run(job: Job) -> Done {
    match job {
        Job::Clock { dai, ask, pages } => {
            let unit = ask.unit.and_then(crate::timeline::unit);
            let times = dai.times(ask.column.as_deref(), unit, &pages, ask.len);
            Done::Clock(times.map(|t| Clock::new(t).map(Arc::new)))
        }
        Job::Maps(ask) => {
            let of = |id| ask.clocks.iter().find(|c| c.0 == id);
            let Some((_, reference, at)) = of(ask.reference) else {
                return Done::Maps(Maps::default());
            };
            let mut maps = Maps {
                driver: Some(ask.reference),
                ..Maps::default()
            };
            for (id, clock, offset) in &ask.clocks {
                if *id == ask.reference {
                    continue;
                }
                let map = TimeMap::new(reference, *at, clock, *offset);
                if !map.any() {
                    maps.apart.push(*id);
                }
                if map.any() || ask.forced {
                    maps.by_pane.insert(*id, Arc::new(map));
                }
            }
            if maps.by_pane.is_empty() && !ask.forced {
                maps.driver = None;
            }
            Done::Maps(maps)
        }
    }
}

impl CimApp {
    /// Take what the worker made, and ask for what changed.
    pub(super) fn refresh_times(&mut self) {
        for (key, done) in self.times.worker.drain() {
            match (key, done) {
                (Key::Clock(id), Done::Clock(found)) => {
                    if let Some(c) = self.times.clocks.get_mut(&id) {
                        c.found = found;
                    }
                }
                (_, Done::Maps(maps)) => self.install_maps(maps),
                _ => {}
            }
        }
        self.ask_clocks();
        self.ask_maps();
    }

    fn ask_clocks(&mut self) {
        let open: Vec<u64> = self.panes.iter().map(|p| p.id).collect();
        let times = &mut self.times;
        times.clocks.retain(|id, _| open.contains(id));
        for p in &self.panes {
            // A column the user picked comes before the file's own times.
            let picked = match (&p.dai, &p.time_column) {
                (Some(d), Some(c)) => d.time_name(Some(c)) == Some(c),
                _ => false,
            };
            if let Some(clock) = p.media.clock().filter(|_| !picked) {
                let c = PaneClock {
                    ask: None,
                    found: Some(Ok(Arc::clone(clock))),
                };
                times.worker.cancel(Key::Clock(p.id));
                times.clocks.insert(p.id, c);
                continue;
            }
            let dai = p.dai.as_ref().filter(|d| {
                d.pending == 0 && p.media.is_sequence() && d.time_name(None).is_some() | picked
            });
            let Some(dai) = dai else {
                // Read again: the clock before stays meanwhile.
                let coming =
                    self.work.dai.in_flight(p.id) || p.dai.as_ref().is_some_and(|d| d.pending > 0);
                if !coming && times.clocks.remove(&p.id).is_some() {
                    times.worker.cancel(Key::Clock(p.id));
                }
                continue;
            };
            let ask = ClockAsk {
                dai: dai.uid,
                column: p.time_column.clone(),
                unit: p.time_unit,
                len: p.media.at_end().then(|| p.media.frame_count()),
            };
            let c = times.clocks.entry(p.id).or_insert(PaneClock {
                ask: None,
                found: None,
            });
            if c.ask.as_ref() != Some(&ask) {
                c.ask = Some(ask.clone());
                let job = Job::Clock {
                    dai: Arc::clone(dai),
                    ask,
                    pages: p.media.pages(),
                };
                times.worker.request(Key::Clock(p.id), job);
            }
        }
    }

    fn ask_maps(&mut self) {
        let forced = self.times.on == Some(true);
        let clocks: Vec<(u64, Arc<Clock>, i64)> = (self.panes.iter())
            .filter(|p| p.sync_temporal)
            .filter_map(|p| {
                let clock = self.times.clock(p.id)?;
                Some((p.id, Arc::clone(clock), seconds(p.time_offset)))
            })
            .collect();
        let enough = clocks.len() >= if forced { 1 } else { 2 };
        if self.times.on == Some(false) || !enough {
            self.times.worker.cancel(Key::Maps);
            self.times.asked = None;
            self.install_maps(Maps::default());
            return;
        }
        // Its driver closed or no longer synced: by number until the new maps land.
        let has = |id: u64| clocks.iter().any(|c| c.0 == id);
        if self.times.driver().is_some_and(|d| !has(d)) {
            self.install_maps(Maps::default());
        }
        let picked = self.times.reference.filter(|&id| has(id));
        let reference = picked.unwrap_or_else(|| {
            let intervals: Vec<i64> = clocks.iter().map(|c| c.1.interval).collect();
            let best = fastest(&intervals);
            let control = self.panes.get(self.control).map(|p| p.id);
            let k = best.iter().find(|&&k| Some(clocks[k].0) == control);
            clocks[*k.unwrap_or(&best[0])].0
        });
        let ask = MapsAsk {
            forced,
            reference,
            clocks,
        };
        if self.times.asked.as_ref().is_some_and(|a| a.same(&ask)) {
            return;
        }
        self.times.asked = Some(ask.clone());
        self.times.worker.request(Key::Maps, Job::Maps(ask));
    }

    /// Follow `maps` from now on. The timeline counts other frames after it: it
    /// goes to where the media that drove it shows the same one.
    fn install_maps(&mut self, maps: Maps) {
        let was = &self.times.maps;
        if maps.apart != was.apart {
            let apart = maps.apart.iter().find(|id| !was.apart.contains(id));
            if let Some(i) = apart.and_then(|&id| self.pane_idx(id)) {
                let name = self.pane_name(i);
                self.status.set(t!("times.apart", name = name));
            }
        }
        if maps.driver == was.driver && maps.by_pane == was.by_pane {
            self.times.maps.apart = maps.apart;
            return;
        }
        let old = self.loop_control();
        let on_shared = self.panes.get(old).is_some_and(|p| p.sync_temporal);
        let frame = |app: &CimApp, t: usize| match on_shared && t != usize::MAX {
            true => app.timeline_frame(old, t),
            false => t,
        };
        let shown = frame(self, self.shared_frame);
        let seek = self.pending_seek.map(|t| frame(self, t));
        let range = (self.playback.loop_range).map(|(a, b)| (frame(self, a), frame(self, b)));
        self.times.maps = maps;
        self.times.rev += 1;
        self.playback.prefetch = None;
        if self.times.active() {
            if let Some(t) = self.times.restored.take() {
                self.seek_to(t);
                return;
            }
        }
        let place = |app: &CimApp, f: usize| match on_shared && f != usize::MAX {
            true => app.timeline_position(old, f),
            false => f,
        };
        self.shared_frame = place(self, shown);
        self.pending_seek = seek.map(|f| place(self, f));
        self.playback.loop_range = range.map(|(a, b)| (place(self, a), place(self, b)));
    }

    /// The position of the shared timeline at which synced pane `i` shows
    /// `frame` ([`timeline_frame`](Self::timeline_frame)'s inverse).
    pub(super) fn timeline_position(&self, i: usize, frame: usize) -> usize {
        match self.time_map(i) {
            Some(m) => m.position(frame),
            None => frame,
        }
    }

    /// Which frame of pane `i` each position of the timeline shows, when it
    /// isn't the one of that number.
    pub(super) fn time_map(&self, i: usize) -> Option<&Arc<TimeMap>> {
        self.times.map(self.panes[i].id)
    }

    /// Whether pane `i` shows nothing at position `t` of the shared timeline: it
    /// had no frame yet, or none any more. A computed one, as soon as one of its
    /// inputs doesn't.
    pub(super) fn blank_at(&self, i: usize, t: usize) -> bool {
        self.times.active() && self.blank_in(i, t, 0)
    }

    fn blank_in(&self, i: usize, t: usize, depth: usize) -> bool {
        let p = &self.panes[i];
        let own = !p.sync_temporal;
        if let Some(c) = p.compute.as_ref() {
            if !c.kind.is_generated() && !c.kind.is_surface() || depth > self.panes.len() {
                return false;
            }
            let t = if own { p.frame } else { t };
            let b = c.source_b.filter(|_| c.kind.is_binary());
            return [c.source_id, b]
                .into_iter()
                .flatten()
                .filter_map(|id| self.pane_idx(id))
                .any(|j| self.blank_in(j, t, depth + 1));
        }
        !own && self.time_map(i).is_some_and(|m| m.blank(t))
    }

    /// [`blank_at`](Self::blank_at) now.
    pub(super) fn blank(&self, i: usize) -> bool {
        self.blank_at(i, self.shared_frame)
    }

    /// The time at position `t`, in nanoseconds on the reference's clock.
    pub(super) fn time_at(&self, t: usize) -> Option<i64> {
        let i = self.pane_idx(self.times.driver()?)?;
        let clock = self.times.clock(self.panes[i].id)?;
        Some(
            clock
                .at(t)
                .saturating_add(seconds(self.panes[i].time_offset)),
        )
    }

    /// Whether no media's times are still on their way.
    pub(super) fn times_settled(&self) -> bool {
        self.times.idle() && self.panes.iter().all(|p| !self.work.dai.in_flight(p.id))
    }

    /// The frame bar's part of it: play at the recorded pace, follow the times,
    /// which media counts the timeline, and the time now — each while it can do
    /// something.
    pub(super) fn time_controls(&mut self, ui: &mut egui::Ui) {
        let driven = self.panes.get(self.transport()).map(|p| p.id);
        if driven.is_some_and(|id| self.times.clock(id).is_some()) {
            toggle::toggle(ui, &mut self.times.recorded, t!("times.recorded"))
                .on_hover_text(t!("times.recorded_hover"));
            // A pause long enough to look like a stall says how long it is.
            let step = self.step_secs();
            if self.playback.playing && self.times.recorded && step > LONG_STEP {
                let left = (step - self.playback.accum).max(0.0);
                ui.weak(t!("times.next_in", secs = format!("{left:.1}")));
            }
        }
        let timed: Vec<usize> = (0..self.panes.len())
            .filter(|&i| self.panes[i].sync_temporal)
            .filter(|&i| self.times.clock(self.panes[i].id).is_some())
            .collect();
        let active = self.times.active();
        if timed.len() < 2 && !active {
            return;
        }
        let hover = t!("times.toggle_hover");
        let button = ui.add(toggle::Toggle::new(active, t!("times.toggle")));
        if button.on_hover_text(hover).clicked() {
            self.times.on = match self.times.on {
                _ if active => Some(false),
                Some(false) => None,
                // On by itself it isn't: the times never meet.
                _ => Some(true),
            };
        }
        if !active {
            return;
        }
        let name = |app: &CimApp, i: usize| format!("{}  {}", i + 1, app.pane_name(i));
        let driver = self.loop_control();
        let mut pick = self.times.reference;
        egui::ComboBox::from_id_salt("time_reference")
            .width(110.0)
            .selected_text(util::ellipsize(&name(self, driver), 16))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut pick, None, t!("times.reference_auto"));
                for &i in &timed {
                    let id = self.panes[i].id;
                    ui.selectable_value(&mut pick, Some(id), name(self, i));
                }
            })
            .response
            .on_hover_text(t!("times.reference_hover"));
        self.times.reference = pick;
        if let Some(t) = self.time_at(self.shared_frame) {
            ui.monospace(time_text(t))
                .on_hover_text(t!("times.now_hover"));
        }
    }

    /// The view command's arguments for it.
    pub(super) fn time_args(&self) -> Vec<String> {
        let mut out = Vec::new();
        let index = |id: u64| self.pane_idx(id);
        match self.times.on {
            Some(on) => out.push(format!("--sync-time {}", on as u8)),
            None if self.times.active() => out.push("--sync-time auto".into()),
            None => {}
        }
        if let Some(i) = self.times.reference.and_then(index) {
            out.push(format!("--time-ref {i}"));
        }
        for (i, p) in self.panes.iter().enumerate() {
            let column = crate::cli::TimeColumn {
                name: p.time_column.clone(),
                unit: p.time_unit,
            };
            if column != Default::default() {
                let arg = format!("{i}={}", column.token()).replace('"', "\\\"");
                out.push(format!("--time-column \"{arg}\""));
            }
            if p.time_offset != 0.0 {
                out.push(format!("--time-offset {i}={}", p.time_offset));
            }
        }
        if self.times.recorded {
            out.push("--recorded-timing 1".into());
        }
        out
    }

    /// Why pane `i` shows nothing now: when it starts, or how long ago it ended.
    pub(super) fn blank_why(&self, i: usize) -> String {
        let p = &self.panes[i];
        let around = || {
            let now = self.time_at(self.shared_frame)?;
            let clock = self.times.clock(p.id)?;
            let offset = seconds(p.time_offset);
            Some((
                clock.first().saturating_add(offset).saturating_sub(now),
                now.saturating_sub(clock.end().saturating_add(offset)),
            ))
        };
        match around().filter(|_| p.compute.is_none()) {
            Some((before, _)) if before > 0 => {
                t!("times.starts_in", secs = span_text(before)).into_owned()
            }
            Some((_, after)) => t!("times.ended", secs = span_text(after)).into_owned(),
            None => t!("times.no_input").into_owned(),
        }
    }
}

/// A length of time, short: `40 ms`, `2.4 s`, `3 min 20 s`, `2 h 05 min`.
pub(super) fn span_text(ns: i64) -> String {
    let s = ns.max(0) as f64 / 1e9;
    match s {
        _ if s < 1.0 => format!("{:.0} ms", s * 1e3),
        _ if s < 60.0 => format!("{s:.1} s"),
        _ if s < 3600.0 => format!("{:.0} min {:.0} s", (s / 60.0).floor(), (s % 60.0).floor()),
        _ => format!(
            "{:.0} h {:02.0} min",
            (s / 3600.0).floor(),
            (s % 3600.0 / 60.0).floor()
        ),
    }
}

/// A time of the timeline: seconds from its clock's zero or, for a clock that
/// counts from 1970 (one past 1980), the time of day it is there.
pub(super) fn time_text(ns: i64) -> String {
    const DAY: i64 = 86_400 * 1_000_000_000;
    if ns < 3_652 * DAY {
        return format!("{:.3} s", ns as f64 / 1e9);
    }
    let ms = ns.rem_euclid(DAY) / 1_000_000;
    let (h, m, s) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60);
    format!("{h:02}:{m:02}:{s:02}.{:03}", ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_short() {
        let s = 1_000_000_000;
        assert_eq!(span_text(40_000_000), "40 ms");
        assert_eq!(span_text(2 * s + 400_000_000), "2.4 s");
        assert_eq!(span_text(200 * s), "3 min 20 s");
        assert_eq!(span_text(7500 * s), "2 h 05 min");
        assert_eq!(time_text(12 * s + 340_000_000), "12.340 s");
        assert_eq!(time_text(1_709_209_800 * s + 5_000_000), "12:30:00.005");
    }
}
