//! The **DAI filter**: a condition per selected column of the DAI window
//! ([`super::dai_panel`]), and the frames that pass them all — the only ones
//! playback and the next / previous steps stop on.
//!
//! The conditions are kept by column **name**, like the selection: they carry
//! to another media with the same columns, and one whose column is deselected
//! rests until it is selected again. They apply to the timeline through one
//! pane's DAI ([`CimApp::dai_filter_pane`]).
//!
//! Reading the columns and testing every frame runs on a worker
//! (`Workers::dai_filter`): [`CimApp::refresh_dai_filter`] asks again whenever
//! the conditions, the DAI or the sequence's known length changed, and the last
//! answer stays in use meanwhile.

use super::*;
use crate::dai::categories;
use crate::dai::{ColType, Dai};
use crate::timeline::TimeMap;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The most distinct values an int or text column may have to be filtered by
/// picking them; past it an int takes limits and a text a search.
const MAX_VALUES: usize = 8;

/// What a range condition keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Mode {
    /// Every value: no condition.
    #[default]
    Any,
    /// From the lower limit to the upper one, either of them optional.
    Inside,
    /// Up to the lower limit, or from the upper one on.
    Outside,
}

/// A column's condition. What applies depends on the column ([`Kind`]): the
/// limits, the picked values or the text.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Cond {
    pub mode: Mode,
    /// The limits as typed; one that isn't a number is no limit.
    pub lo: String,
    pub hi: String,
    /// The values kept (as displayed); none picked = all of them.
    pub values: BTreeSet<String>,
    /// The text a value must contain, case aside.
    pub text: String,
}

/// A typed limit, a decimal comma accepted.
pub(super) fn number(s: &str) -> Option<f64> {
    let v: f64 = s.trim().replace(',', ".").parse().ok()?;
    v.is_finite().then_some(v)
}

impl Cond {
    fn limits(&self) -> (Option<f64>, Option<f64>) {
        (number(&self.lo), number(&self.hi))
    }

    /// Whether it keeps anything out, in a column of `kind`.
    pub fn active(&self, kind: Kind) -> bool {
        match kind {
            Kind::Range => self.mode != Mode::Any && self.limits() != (None, None),
            Kind::Values => !self.values.is_empty(),
            Kind::Text => !self.text.is_empty(),
        }
    }

    /// Whether it may be active in some column: worth asking the worker about.
    fn any_set(&self) -> bool {
        [Kind::Range, Kind::Values, Kind::Text]
            .into_iter()
            .any(|k| self.active(k))
    }

    /// Whether the number `v` passes the limits; a missing value never does.
    fn keeps(&self, v: f64) -> bool {
        let (lo, hi) = self.limits();
        match self.mode {
            _ if v.is_nan() => false,
            Mode::Any => true,
            Mode::Inside => lo.is_none_or(|l| v >= l) && hi.is_none_or(|h| v <= h),
            Mode::Outside => lo.is_some_and(|l| v <= l) || hi.is_some_and(|h| v >= h),
        }
    }

    /// Switch to **Outside**: with one limit typed, the pair around zero it
    /// makes (`0.2` → up to -0.2 or from 0.2), the usual way to ask for a large
    /// value of either sign.
    pub fn set_outside(&mut self) {
        self.mode = Mode::Outside;
        if let (Some(v), None) | (None, Some(v)) = self.limits() {
            if v != 0.0 {
                self.lo = format!("{}", -v.abs());
                self.hi = format!("{}", v.abs());
            }
        }
    }
}

/// How a column is filtered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    /// Between limits: a float, or an int of many values.
    Range,
    /// By picking values: an int or a text of few.
    Values,
    /// By a text to contain.
    Text,
}

/// What the worker found in one column.
#[derive(Clone, Debug)]
pub(super) struct ColInfo {
    pub kind: Kind,
    /// Its finite values' smallest and largest.
    pub range: Option<(f64, f64)>,
    /// For [`Kind::Values`]: each value and how many frames have it.
    pub values: Vec<(String, usize)>,
    /// How many frames its own condition keeps; `None` without one.
    pub kept: Option<usize>,
}

/// The frames that pass every condition, in order.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Pass {
    pub frames: Vec<usize>,
    /// The same as inclusive runs of contiguous frames.
    pub runs: Vec<(usize, usize)>,
}

impl Pass {
    fn new(ok: &[bool]) -> Pass {
        let frames: Vec<usize> = (0..ok.len()).filter(|&f| ok[f]).collect();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for &f in &frames {
            match runs.last_mut() {
                Some((_, b)) if *b + 1 == f => *b = f,
                _ => runs.push((f, f)),
            }
        }
        Pass { frames, runs }
    }

    pub fn contains(&self, f: usize) -> bool {
        self.frames.binary_search(&f).is_ok()
    }

    /// How many passing frames lie before `f`.
    pub fn before(&self, f: usize) -> usize {
        self.frames.partition_point(|&p| p < f)
    }

    /// The passing frames within `lo..=hi`.
    pub fn within(&self, lo: usize, hi: usize) -> &[usize] {
        &self.frames[self.before(lo)..self.before(hi.saturating_add(1)).max(self.before(lo))]
    }

    /// The runs as `(left, right, first, last)` on an axis where frame `f` is at
    /// `x_of(f)`, each reaching half a frame past its ends. One is at least a
    /// pixel wide, and those less than a pixel apart are one: a lone frame of
    /// a long sequence stays visible, and thousands of runs cost no more than
    /// the axis has pixels.
    pub fn spans(
        &self,
        (lo, hi): (f64, f64),
        x_of: impl Fn(f64) -> f32,
    ) -> Vec<(f32, f32, usize, usize)> {
        let from = self.runs.partition_point(|r| (r.1 as f64) + 0.5 < lo);
        let mut out: Vec<(f32, f32, usize, usize)> = Vec::new();
        for &(a, b) in &self.runs[from..] {
            if a as f64 - 0.5 > hi {
                break;
            }
            let x0 = x_of((a as f64 - 0.5).max(lo));
            let x1 = x_of((b as f64 + 0.5).min(hi)).max(x0 + 1.0);
            match out.last_mut() {
                Some(last) if x0 < last.1 + 1.0 => {
                    last.1 = last.1.max(x1);
                    last.3 = b;
                }
                _ => out.push((x0, x1, a, b)),
            }
        }
        out
    }
}

/// What an answer is for: asked again when any of it changes.
#[derive(Clone, Debug, PartialEq)]
struct Ask {
    dai: u64, // `Dai::uid`
    span: usize,
    /// The selected columns the DAI has, and their conditions.
    columns: Vec<(String, Cond)>,
}

/// Where each frame's values are: the DAI's table and row for it.
type Rows = Vec<Option<(usize, usize)>>;

pub(super) struct Job {
    ask: Ask,
    dai: Arc<Dai>,
    rows: Arc<Rows>,
}

pub(super) struct Done {
    ask: Ask,
    columns: Vec<(String, ColInfo)>,
    /// `None` when no condition is active.
    pass: Option<Arc<Pass>>,
}

/// Read the columns and test every frame (on the worker).
pub(super) fn run(job: Job) -> Done {
    let Job { ask, dai, rows } = job;
    let mut ok = vec![true; ask.span];
    let mut any = false;
    let mut columns = Vec::new();
    for (name, cond) in &ask.columns {
        let Some(k) = dai.columns.iter().position(|c| c.name == *name) else {
            continue;
        };
        let cell = |f: usize| {
            let at = (*rows.get(f)?)?;
            dai.cell(at, k)
                .filter(|v| !matches!(v, crate::dai::Value::Empty))
        };
        let ty = dai.columns[k].ty;
        // The distinct values, until there are too many to pick from.
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut range: Option<(f64, f64)> = None;
        let mut few = ty != ColType::Float;
        for v in (0..ask.span).filter_map(&cell) {
            if let Some(x) = v.as_f64().filter(|x| x.is_finite()) {
                range = Some(range.map_or((x, x), |(a, b)| (a.min(x), b.max(x))));
            }
            if few {
                *counts.entry(v.display()).or_default() += 1;
                few = counts.len() <= MAX_VALUES;
            } else if !ty.numeric() {
                break;
            }
        }
        let kind = match (few, ty) {
            (true, _) => Kind::Values,
            (false, ColType::Text) => Kind::Text,
            (false, _) => Kind::Range,
        };
        let values = match kind {
            Kind::Values => {
                let mut order = categories(counts.keys().map(String::as_str));
                if ty == ColType::Int {
                    order.sort_by_key(|v| v.parse::<i64>().unwrap_or(i64::MAX));
                }
                order
                    .into_iter()
                    .map(|v| {
                        let n = counts[&v];
                        (v, n)
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        let kept = cond.active(kind).then(|| {
            any = true;
            let text = cond.text.to_lowercase();
            let mut kept = 0;
            for (f, ok) in ok.iter_mut().enumerate() {
                let keep = cell(f).is_some_and(|v| match kind {
                    Kind::Range => cond.keeps(v.as_f64().unwrap_or(f64::NAN)),
                    Kind::Values => cond.values.contains(&v.display()),
                    Kind::Text => v.display().to_lowercase().contains(&text),
                });
                kept += keep as usize;
                *ok &= keep;
            }
            kept
        });
        columns.push((
            name.clone(),
            ColInfo {
                kind,
                range,
                values,
                kept,
            },
        ));
    }
    let pass = any.then(|| Arc::new(Pass::new(&ok)));
    Done { ask, columns, pass }
}

/// The filter's state: the conditions and the worker's last answers.
#[derive(Default)]
pub(super) struct DaiFilter {
    /// Switched off by the **Filter** toggle, the conditions kept.
    pub off: bool,
    /// Each column's condition, by name.
    pub conds: BTreeMap<String, Cond>,
    /// The last answer for the pane the filter plays by and the one the DAI
    /// window shows, by pane id.
    done: HashMap<u64, Done>,
    /// Their frames' rows, by pane id, read from a `Dai::uid` — extended as the
    /// sequence is discovered.
    rows: HashMap<u64, (u64, Arc<Rows>)>,
    /// The pane playback follows the filter of, as of the last refresh.
    pane: Option<u64>,
    /// On a timeline by time, the positions showing the frames that pass, with
    /// the answer and the map they were made from.
    placed: Option<(Arc<Pass>, Arc<TimeMap>, Arc<Pass>)>,
    /// When each pane's last answer landed: a sequence still being discovered
    /// grows the span every update, and re-testing every frame each time is
    /// O(span²) over a discovery — so growth alone asks again at most every
    /// [`GROW_EVERY`].
    landed: HashMap<u64, std::time::Instant>,
}

/// How often a growing span alone re-asks the filter (see `DaiFilter::landed`).
const GROW_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

impl DaiFilter {
    pub fn column(&self, pane: u64, name: &str) -> Option<&ColInfo> {
        let done = self.done.get(&pane)?;
        done.columns.iter().find(|(n, _)| n == name).map(|(_, c)| c)
    }

    /// How many columns of pane `pane` have an active condition.
    pub fn active(&self, pane: u64) -> usize {
        self.done.get(&pane).map_or(0, |d| {
            d.columns.iter().filter(|(_, c)| c.kept.is_some()).count()
        })
    }

    /// The frames passing pane `pane`'s conditions, on or off, and how many
    /// were tested; `None` without an active condition.
    pub fn pass(&self, pane: u64) -> Option<(&Arc<Pass>, usize)> {
        let done = self.done.get(&pane)?;
        Some((done.pass.as_ref()?, done.ask.span))
    }

    /// [`Self::pass`] while the filter is on.
    pub fn live(&self, pane: u64) -> Option<Arc<Pass>> {
        (!self.off).then(|| self.pass(pane).map(|(p, _)| Arc::clone(p)))?
    }
}

impl CimApp {
    /// The pane whose DAI filters the timeline the transport drives: an
    /// unsynced one driving its own, else the focused pane — what the DAI
    /// window shows is what plays — else the Control, else another pane on
    /// the shared timeline. `None` when none is a sequence with DAI.
    fn dai_filter_pane(&self) -> Option<usize> {
        let t = self.transport();
        let has = |i: usize| {
            self.panes.get(i).is_some_and(|p| {
                p.dai.is_some() && (p.media.frame_count() > 1 || !p.media.at_end())
            })
        };
        if self.transport_own() {
            return has(t).then_some(t);
        }
        [self.current, t]
            .into_iter()
            .chain(self.displayed_indices())
            .find(|&i| has(i) && self.panes[i].sync_temporal)
    }

    /// The frames the filter lets playback and the steps stop on; `None` while
    /// it is off or keeps nothing out.
    pub(super) fn timeline_pass(&self) -> Option<Arc<Pass>> {
        let id = self.dai_filter.pane?;
        let pass = self.dai_filter.live(id)?;
        match &self.dai_filter.placed {
            Some(p) if self.times.map(id).is_some() => Some(Arc::clone(&p.2)),
            _ => Some(pass),
        }
    }

    /// Turn the frames that pass into the positions showing them, when they
    /// aren't the same.
    fn place_pass(&mut self) {
        let f = &mut self.dai_filter;
        let of = f
            .pane
            .and_then(|id| Some((f.live(id)?, self.times.map(id)?)));
        let Some((pass, map)) = of else {
            f.placed = None;
            return;
        };
        let made =
            |p: &(Arc<Pass>, Arc<TimeMap>, _)| Arc::ptr_eq(&p.0, &pass) && Arc::ptr_eq(&p.1, map);
        if !f.placed.as_ref().is_some_and(made) {
            let ok: Vec<bool> = (0..map.len())
                .map(|t| !map.blank(t) && pass.contains(map.frame(t)))
                .collect();
            f.placed = Some((pass, Arc::clone(map), Arc::new(Pass::new(&ok))));
        }
    }

    /// The pane whose filter the timeline follows, once it has an active
    /// condition (the filter itself may be off).
    pub(super) fn timeline_filter_pane(&self) -> Option<u64> {
        let pane = self.dai_filter.pane?;
        self.dai_filter.pass(pane).map(|_| pane)
    }

    /// Take the worker's answers, and ask again for what changed: the
    /// conditions, the selected columns, the DAI, the known length. One job a
    /// pane at a time, so answers keep landing while a limit is dragged.
    pub(super) fn refresh_dai_filter(&mut self) {
        for (id, done) in self.work.dai_filter.drain() {
            self.dai_filter.done.insert(id, done);
            self.dai_filter.landed.insert(id, std::time::Instant::now());
        }
        let plays = self.dai_filter_pane();
        self.dai_filter.pane = plays.map(|i| self.panes[i].id);
        let shown = (self.dai_panel.show && self.dai_panel.filter_open)
            .then_some(self.current)
            .filter(|&i| i < self.panes.len());
        let mut asked: Vec<u64> = Vec::new();
        for i in [plays, shown].into_iter().flatten() {
            let p = &self.panes[i];
            let Some(dai) = p.dai.as_ref().filter(|_| !asked.contains(&p.id)) else {
                continue;
            };
            let columns: Vec<(String, Cond)> = self
                .dai_panel
                .columns
                .iter()
                .filter(|name| dai.columns.iter().any(|c| c.name == **name))
                .map(|name| {
                    let cond = self.dai_filter.conds.get(name).cloned();
                    (name.clone(), cond.unwrap_or_default())
                })
                .collect();
            if shown != Some(i) && !columns.iter().any(|(_, c)| c.any_set()) {
                continue; // nothing to filter by, and nobody looking
            }
            let id = p.id;
            asked.push(id);
            let ask = Ask {
                dai: dai.uid,
                span: dai.span(&p.media),
                columns,
            };
            let grown_only = self.dai_filter.done.get(&id).is_some_and(|d| {
                d.ask.dai == ask.dai && d.ask.columns == ask.columns && d.ask.span < ask.span
            });
            let recent = self
                .dai_filter
                .landed
                .get(&id)
                .is_some_and(|at| at.elapsed() < GROW_EVERY);
            if self.dai_filter.done.get(&id).is_some_and(|d| d.ask == ask)
                || (grown_only && recent)
                || self.work.dai_filter.in_flight(id)
            {
                continue;
            }
            // Only the media knows which file a frame is in, and it stays on
            // this thread: find each newly discovered frame's row here.
            let rows = self
                .dai_filter
                .rows
                .entry(id)
                .or_insert_with(|| (ask.dai, Arc::default()));
            if rows.0 != ask.dai || rows.1.len() > ask.span {
                *rows = (ask.dai, Arc::default());
            }
            if rows.1.len() < ask.span {
                let from = rows.1.len();
                Arc::make_mut(&mut rows.1)
                    .extend((from..ask.span).map(|f| dai.locate(&p.media, f)));
            }
            let job = Job {
                ask,
                dai: Arc::clone(dai),
                rows: Arc::clone(&rows.1),
            };
            self.work.dai_filter.request_urgent(id, job);
        }
        self.dai_filter.done.retain(|id, _| asked.contains(id));
        self.dai_filter.landed.retain(|id, _| asked.contains(id));
        self.dai_filter.rows.retain(|id, _| asked.contains(id));
        self.place_pass();
        // A playback step under way to a frame the filter now keeps out.
        if let (Some(f), Some(pass)) = (self.playback.prefetch, self.timeline_pass()) {
            if !pass.contains(f) {
                self.playback.prefetch = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cond(mode: Mode, lo: &str, hi: &str) -> Cond {
        Cond {
            mode,
            lo: lo.into(),
            hi: hi.into(),
            ..Default::default()
        }
    }

    #[test]
    fn limits_keep_inside_or_outside() {
        let above = cond(Mode::Inside, "0,2", "");
        assert!(above.active(Kind::Range));
        assert!(above.keeps(0.2) && above.keeps(3.0) && !above.keeps(0.1999));
        assert!(!above.keeps(f64::NAN), "a missing value never passes");
        let mut either = above.clone();
        either.set_outside();
        assert_eq!((either.lo.as_str(), either.hi.as_str()), ("-0.2", "0.2"));
        assert!(either.keeps(-0.3) && either.keeps(0.2) && !either.keeps(0.0));
        // Both limits typed: kept as they are.
        let mut both = cond(Mode::Inside, "1", "2");
        both.set_outside();
        assert_eq!((both.lo.as_str(), both.hi.as_str()), ("1", "2"));
        // Half typed, it is no condition yet.
        assert!(!cond(Mode::Inside, "-", "").active(Kind::Range));
        assert!(!cond(Mode::Any, "1", "").active(Kind::Range));
    }

    #[test]
    fn passing_frames_group_into_runs_and_spans() {
        let ok: Vec<bool> = [0, 1, 1, 0, 0, 1, 0, 1].iter().map(|&b| b == 1).collect();
        let p = Pass::new(&ok);
        assert_eq!(p.frames, [1, 2, 5, 7]);
        assert_eq!(p.runs, [(1, 2), (5, 5), (7, 7)]);
        assert_eq!(p.within(2, 6), [2, 5]);
        assert!(p.within(3, 4).is_empty() && p.within(9, 20).is_empty());
        assert!(p.contains(5) && !p.contains(6));
        // 10 px a frame: a run each, half a frame past its ends.
        let s = p.spans((-0.5, 7.5), |f| f as f32 * 10.0);
        assert_eq!(s[0], (5.0, 25.0, 1, 2));
        assert_eq!(s.len(), 3);
        // A tenth of a pixel a frame: one mark, still a pixel wide.
        let s = p.spans((-0.5, 7.5), |f| f as f32 * 0.1);
        assert_eq!(s.len(), 1);
        assert!(s[0].1 - s[0].0 >= 1.0 && (s[0].2, s[0].3) == (1, 7));
        // Only what is in view.
        assert_eq!(p.spans((4.0, 6.0), |f| f as f32 * 10.0).len(), 1);
    }
}
