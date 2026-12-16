//! The statistics a pane shows of its frame — the zone chip's μ ± σ, the Zone
//! statistics histogram, the Transformations histogram and the Bits section's
//! scan — computed **off the UI thread** (§17), on one worker
//! (`Workers::stats`), keyed by pane and [`Kind`]: only the newest request of
//! each lands. Each is cached on the pane under the decoded frame's `uid` (and
//! what else it depends on); until a new one lands the last stays up, so a
//! zone being dragged or a frame stepping never blanks the chip or the plot.

use std::sync::Arc;

use super::*;
use crate::histo::{LevelHist, ZoneAxis};
use crate::media::{FrameData, PixelsKey, Zone};

/// Which of a pane's statistics a job computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    /// A probe's zone statistics, and its zone histogram, by its number.
    Zone(u32),
    ZoneHist(u32),
    Hist,
    Bits,
}

/// A zone statistic's identity: the decoded frame and the pixels the zone
/// covers on it.
pub(super) type ZoneKey = (u64, PixelsKey);

/// A zone histogram's: the zone's and the shared axis it is binned on.
pub(super) type ZoneHistKey = (u64, PixelsKey, (u32, u32, usize));

pub(super) enum Job {
    Zone(u32, Arc<FrameData>, Zone, ZoneKey),
    ZoneHist(u32, Arc<FrameData>, Zone, ZoneAxis, ZoneHistKey),
    Hist(Arc<FrameData>),
    Bits(Arc<FrameData>),
}

pub(super) enum Done {
    Zone(u32, ZoneKey, Option<ZoneStats>),
    ZoneHist(u32, ZoneHistKey, Vec<u64>),
    Hist(u64, Option<Arc<LevelHist>>),
    Bits(u64, Option<u16>),
}

/// Run a [`Job`] (on the worker, inside the CPU pool: the scans split across
/// cores for a large frame).
pub(super) fn run(job: Job) -> Done {
    crate::cpu::install(|| match job {
        Job::Zone(n, f, zone, key) => Done::Zone(n, key, f.zone_stats(&zone)),
        Job::ZoneHist(n, f, zone, axis, key) => Done::ZoneHist(n, key, f.zone_hist(&zone, &axis)),
        Job::Hist(f) => Done::Hist(f.uid(), f.level_histogram().map(Arc::new)),
        Job::Bits(f) => Done::Bits(f.uid(), f.bits_used()),
    })
}

impl CimApp {
    /// Install the statistics that landed, on the panes they were asked for.
    pub(super) fn pump_stats(&mut self) {
        for ((id, _), done) in self.work.stats.drain() {
            let Some(p) = self.panes.iter_mut().find(|p| p.id == id) else {
                continue;
            };
            match done {
                Done::Zone(n, key, data) => {
                    p.probe_stats.insert(n, RegionStatsCache { key, data });
                }
                Done::ZoneHist(n, key, bins) => {
                    p.probe_hist.insert(n, ZoneHistCache { key, bins });
                }
                Done::Hist(key, data) => {
                    p.hist = Some(HistCache {
                        key,
                        data,
                        output: Default::default(),
                    })
                }
                Done::Bits(uid, used) => p.bits_used = Some((uid, used)),
            }
        }
    }

    /// Ask for pane `idx`'s `kind` unless what is asked is already on its way
    /// (`key` hashes what the job depends on).
    pub(super) fn ask_stats(
        &mut self,
        idx: usize,
        kind: Kind,
        key: u64,
        job: impl FnOnce() -> Job,
    ) {
        let id = self.panes[idx].id;
        let asked = self.panes[idx].stats_asked.get(&kind) == Some(&key);
        if asked && self.work.stats.in_flight((id, kind)) {
            return;
        }
        self.panes[idx].stats_asked.insert(kind, key);
        self.work.stats.request((id, kind), job());
    }

    /// Pane `idx`'s statistics of probe `n`'s zone `reg` **as shown** (the
    /// live edit while the active zone is dragged), cached per probe, frame
    /// and pixels covered: asked of the worker when they move, the last ones
    /// kept meanwhile — so switching probes or moving one never blanks the
    /// graph. `None` before any landed; `Some(None)` when the zone covers no
    /// finite pixel.
    pub(super) fn probe_zone_stats(
        &mut self,
        idx: usize,
        n: u32,
        reg: Rect,
    ) -> Option<Option<ZoneStats>> {
        let f = self.frame_disp(idx);
        if let Some(frame) = self.panes[idx].media.resident(f) {
            // The pixels the zone outlines on this pane as it is oriented.
            let zone = self.zone_at(idx, reg, f);
            let key = (frame.uid(), zone.pixels_key(frame.size));
            if self.panes[idx].probe_stats.get(&n).map(|s| s.key) != Some(key) {
                let hash = hash_of(&key);
                self.ask_stats(idx, Kind::Zone(n), hash, || Job::Zone(n, frame, zone, key));
            }
        }
        self.panes[idx].probe_stats.get(&n).map(|s| s.data)
    }

    /// Pane `idx`'s levels in probe `n`'s zone `reg`, binned on the shared
    /// `axis`, as [`probe_zone_stats`](Self::probe_zone_stats) keeps its
    /// statistics: the bins once landed on this very axis (the last kept
    /// meanwhile, but not handed back). Only the open panel asks, so a closed
    /// one costs nothing.
    pub(super) fn probe_zone_hist(
        &mut self,
        idx: usize,
        n: u32,
        reg: Rect,
        axis: &ZoneAxis,
    ) -> Option<Vec<u64>> {
        let f = self.frame_disp(idx);
        let frame = self.panes[idx].media.resident(f)?;
        let zone = self.zone_at(idx, reg, f);
        let pixels = zone.pixels_key(frame.size);
        if pixels.0.is_none() {
            self.panes[idx].probe_hist.remove(&n);
            return None;
        }
        let key = (frame.uid(), pixels, axis.key());
        match self.panes[idx].probe_hist.get(&n) {
            Some(h) if h.key == key => return Some(h.bins.clone()),
            _ => {}
        }
        let (hash, axis) = (hash_of(&key), *axis);
        self.ask_stats(idx, Kind::ZoneHist(n), hash, || {
            Job::ZoneHist(n, frame, zone, axis, key)
        });
        None
    }

    /// Pane `idx`'s shown frame's level histogram (the Transformations
    /// panel's), per decoded frame.
    pub(super) fn ensure_pane_histogram(&mut self, idx: usize) {
        let Some(frame) = self.panes[idx].media.resident(self.frame_disp(idx)) else {
            return;
        };
        let uid = frame.uid();
        if self.panes[idx].hist.as_ref().map(|h| h.key) == Some(uid) {
            return;
        }
        self.ask_stats(idx, Kind::Hist, uid, || Job::Hist(frame));
    }

    /// The bits any sample of pane `idx`'s `frame` sets: the last scan landed
    /// — of this frame, or the one before while this one's is on its way — or,
    /// before any, every bit, so nothing shows disabled that may be in use.
    pub(super) fn frame_bits_used(&mut self, idx: usize, frame: &Arc<FrameData>) -> Option<u16> {
        let uid = frame.uid();
        match self.panes[idx].bits_used {
            Some((u, used)) if u == uid => return used,
            _ => {
                let f = Arc::clone(frame);
                self.ask_stats(idx, Kind::Bits, uid, || Job::Bits(f));
            }
        }
        match self.panes[idx].bits_used {
            Some((_, used)) => used,
            None => Some(u16::MAX),
        }
    }
}

pub(super) fn hash_of(v: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}
