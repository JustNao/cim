//! The timeline by time (docs/arch/plugins.md, §20.7): when each frame of a media
//! was taken, and which of them another media's timeline shows. Pure.
//!
//! Times are whole **nanoseconds**: a fraction of a second loses its precision on
//! a clock that counts from 1970.

/// When each frame of a media was taken, never decreasing.
#[derive(Debug, PartialEq)]
pub struct Clock {
    pub times: Vec<i64>,
    /// The usual time from a frame to the next, at least 1.
    pub interval: i64,
}

/// Why times can't be a media's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoClock {
    /// Fewer than two frames have one, or they are all the same.
    None,
    /// They go backwards, first at this frame.
    Backwards(usize),
}

impl Clock {
    /// From each frame's time, `None` where it has none: it then goes with the
    /// frame before it (the first ones, with the first that has).
    pub fn new(times: impl IntoIterator<Item = Option<i64>>) -> Result<Clock, NoClock> {
        let mut out: Vec<i64> = Vec::new();
        let mut unknown = 0;
        for t in times {
            match (t, out.last()) {
                (None, None) => unknown += 1,
                (None, Some(&last)) => out.push(last),
                (Some(t), None) => out.resize(unknown + 1, t),
                (Some(t), Some(&last)) if t < last => return Err(NoClock::Backwards(out.len())),
                (Some(t), Some(_)) => out.push(t),
            }
        }
        // The median: a pause in the recording doesn't count.
        let mut steps: Vec<i64> = out
            .windows(2)
            .map(|w| w[1].saturating_sub(w[0]))
            .filter(|d| *d > 0)
            .collect();
        if steps.is_empty() {
            return Err(NoClock::None);
        }
        let mid = steps.len() / 2;
        let interval = *steps.select_nth_unstable(mid).1;
        Ok(Clock {
            times: out,
            interval,
        })
    }

    pub fn first(&self) -> i64 {
        self.times[0]
    }

    /// When its last frame stops being shown: its own interval after it.
    pub fn end(&self) -> i64 {
        self.times[self.times.len() - 1].saturating_add(self.interval)
    }

    /// Frame `f`'s time; the last one's past the end.
    pub fn at(&self, f: usize) -> i64 {
        self.times[f.min(self.times.len() - 1)]
    }

    /// Seconds between frames `a` and `b`.
    pub fn between(&self, a: usize, b: usize) -> f64 {
        self.at(a).abs_diff(self.at(b)) as f64 / 1e9
    }
}

/// What a media shows at each position of a timeline made of another's frames.
#[derive(Debug, Default, PartialEq)]
pub struct TimeMap {
    /// Position by position: its frame, with [`BLANK`] set where it had none yet
    /// or none any more (the frame is then the nearest).
    at: Vec<u32>,
}

const BLANK: u32 = 1 << 31;

impl TimeMap {
    /// `clock`'s media, its times moved by `offset`, beside `reference` moved by
    /// `reference_offset`: at each position, its last frame at or before that
    /// time. After its last frame it shows it for its own interval.
    pub fn new(reference: &Clock, reference_offset: i64, clock: &Clock, offset: i64) -> TimeMap {
        // Times written in decimals rarely come out equal to the nanosecond: a
        // frame counts from a thousandth of an interval early.
        let early = clock.interval.min(reference.interval) / 1000;
        let shift = reference_offset as i128 - offset as i128 + early as i128;
        let last = clock.times.len() - 1;
        let mut k = 0;
        let at = reference
            .times
            .iter()
            .map(|&t| {
                let t = t as i128 + shift;
                while k < last && clock.times[k + 1] as i128 <= t {
                    k += 1;
                }
                let blank = t < clock.times[0] as i128 || t >= clock.end() as i128;
                k as u32 | if blank { BLANK } else { 0 }
            })
            .collect();
        TimeMap { at }
    }

    /// How many positions it has: the frames of the reference.
    pub fn len(&self) -> usize {
        self.at.len()
    }

    /// The frame shown at position `t` (past the end, at the last one).
    pub fn frame(&self, t: usize) -> usize {
        self.entry(t).0
    }

    /// Whether nothing is shown there.
    pub fn blank(&self, t: usize) -> bool {
        self.entry(t).1
    }

    fn entry(&self, t: usize) -> (usize, bool) {
        let e = self.at.get(t).or(self.at.last()).copied().unwrap_or(BLANK);
        ((e & !BLANK) as usize, e & BLANK != 0)
    }

    /// Whether it is shown anywhere.
    pub fn any(&self) -> bool {
        self.at.iter().any(|e| e & BLANK == 0)
    }

    /// How many positions are covered once `known` of its frames are: all of them
    /// (`usize::MAX`) when none needs a later one.
    pub fn reach(&self, known: usize) -> usize {
        let n = self.at.partition_point(|e| ((e & !BLANK) as usize) < known);
        match n == self.at.len() {
            true => usize::MAX,
            false => n,
        }
    }

    /// The first position showing `frame` or, when none does, a later one; the
    /// last position past them all.
    pub fn position(&self, frame: usize) -> usize {
        let n = self
            .at
            .partition_point(|e| ((e & !BLANK) as usize) < frame || self.before(*e, frame));
        n.min(self.at.len().saturating_sub(1))
    }

    /// Entry `e` is a blank one before the media starts, where `frame` 0 isn't
    /// shown yet.
    fn before(&self, e: u32, frame: usize) -> bool {
        frame == 0 && e == BLANK && self.any()
    }
}

/// The frame rate's rank: the shortest interval within a percent of the best, as
/// two clocks at one rate never measure quite the same.
pub fn fastest(intervals: &[i64]) -> Vec<usize> {
    let Some(&best) = intervals.iter().min() else {
        return Vec::new();
    };
    (0..intervals.len())
        .filter(|&i| intervals[i] - best <= best / 100)
        .collect()
}

/// A unit a time is counted in.
pub const UNITS: [(&str, f64); 4] = [("s", 1e9), ("ms", 1e6), ("us", 1e3), ("ns", 1.0)];

/// The nanoseconds in the unit named `s`, `ms`, `us` or `ns`.
pub fn unit(name: &str) -> Option<f64> {
    let name = name.trim();
    UNITS.iter().find(|(n, _)| *n == name).map(|(_, ns)| *ns)
}

/// `v` seconds, in nanoseconds.
pub fn seconds(v: f64) -> i64 {
    (v * 1e9).round() as i64
}

/// A date and time (`2026-12-23 14:05:06.25`, `T` or a space between, `/` for `-`,
/// a comma for the point, an ending `Z` or `+01:00`), or a time alone
/// (`14:05:06.25`), in nanoseconds since 1970 or midnight.
pub fn parse_date(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, time) = match text.split_once(['T', ' ', '_']) {
        Some((d, t)) => (Some(d), t.trim()),
        None => (None, text),
    };
    let days = match date {
        Some(d) => {
            let mut it = d.split(['-', '/']);
            let mut next = || it.next()?.parse::<i64>().ok();
            let (y, m, d) = (next()?, next()?, next()?);
            if it.next().is_some() || y < 1000 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                return None;
            }
            days_since_1970(y, m, d)
        }
        None => 0,
    };
    // A zone is after the seconds, a sign the time itself never holds.
    let (time, zone) = match time.find(['Z', '+', '-']) {
        Some(k) => (&time[..k], &time[k..]),
        None => (time, ""),
    };
    let zone = match zone {
        "" | "Z" => 0,
        z => {
            let digits: String = z[1..].chars().filter(|c| *c != ':').collect();
            let hhmm: i64 = digits.parse().ok()?;
            let minutes = match digits.len() {
                2 => hhmm * 60,
                4 => hhmm / 100 * 60 + hhmm % 100,
                _ => return None,
            };
            minutes * 60 * if z.starts_with('-') { -1 } else { 1 }
        }
    };
    let mut it = time.split(':');
    let (h, m, s) = (it.next()?, it.next()?, it.next().unwrap_or("0"));
    if it.next().is_some() {
        return None;
    }
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    let (s, fraction) = s.split_once(['.', ',']).unwrap_or((s, ""));
    let s: i64 = s.parse().ok()?;
    if !fraction.bytes().all(|b| b.is_ascii_digit())
        || !(0..24).contains(&h)
        || !(0..60).contains(&m)
        || !(0..=60).contains(&s)
    {
        return None;
    }
    let nanos: i64 = format!("{fraction:0<9}")[..9].parse().ok()?;
    let secs = days * 86_400 + h * 3600 + m * 60 + s - zone;
    secs.checked_mul(1_000_000_000)?.checked_add(nanos)
}

/// Days from 1970-01-01 to a date of the Gregorian calendar.
fn days_since_1970(y: i64, m: i64, d: i64) -> i64 {
    // Years counted from March, so that a leap day ends one.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let of_era = y.rem_euclid(400);
    let of_year = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(times: &[i64]) -> Clock {
        Clock::new(times.iter().map(|t| Some(*t))).unwrap()
    }

    fn every(step: i64, n: i64) -> Clock {
        clock(&(0..n).map(|k| k * step).collect::<Vec<_>>())
    }

    /// Each position's frame, `None` where nothing is shown.
    fn shown(m: &TimeMap, n: usize) -> Vec<Option<usize>> {
        (0..n).map(|t| (!m.blank(t)).then(|| m.frame(t))).collect()
    }

    #[test]
    fn half_the_rate_holds_each_frame_twice() {
        let (fast, slow) = (every(20_000, 8), every(40_000, 3));
        let m = TimeMap::new(&fast, 0, &slow, 0);
        let want = [0, 0, 1, 1, 2, 2].map(Some);
        assert_eq!(shown(&m, 6), want);
        // Its last frame lasts its own interval, then nothing.
        assert_eq!(shown(&m, 8)[6..], [None, None]);
        assert_eq!((m.frame(7), m.frame(100)), (2, 2), "a frame all the same");
        assert_eq!(
            shown(&TimeMap::new(&fast, 0, &fast, 0), 8),
            (0..8).map(Some).collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_offset_moves_a_media() {
        let r = every(10_000, 6);
        let m = TimeMap::new(&r, 0, &every(10_000, 3), 20_000);
        let want = [None, None, Some(0), Some(1), Some(2), None];
        assert_eq!(shown(&m, 6), want);
        assert_eq!((m.position(0), m.position(1), m.position(9)), (2, 3, 5));
        // Both moved alike: as neither.
        let both = TimeMap::new(&r, 5, &every(10_000, 3), 20_005);
        assert_eq!(both, m);
        let never = TimeMap::new(&r, 0, &every(10_000, 3), 1_000_000);
        assert!(!never.any() && m.any());
    }

    /// Times that should be equal but for their last digit are.
    #[test]
    fn a_rounding_shows_no_older_frame() {
        let r = clock(&[0, 20_000_000, 40_000_000, 60_000_000]);
        let c = clock(&[1, 40_000_001, 80_000_001]);
        let want = [0, 0, 1, 1].map(Some);
        assert_eq!(shown(&TimeMap::new(&r, 0, &c, 0), 4), want);
    }

    /// Across a pause a media holds the frame before it.
    #[test]
    fn a_gap_holds_and_repeats_are_passed() {
        let r = every(10_000, 8);
        let c = clock(&[0, 10_000, 10_000, 20_000, 60_000]);
        assert_eq!(c.interval, 10_000);
        let want = [0, 2, 3, 3, 3, 3, 4].map(Some);
        assert_eq!(shown(&TimeMap::new(&r, 0, &c, 0), 7), want);
    }

    #[test]
    fn what_is_known_reaches_so_far() {
        let m = TimeMap::new(&every(20_000, 6), 0, &every(40_000, 3), 0);
        assert_eq!([0, 1, 2].map(|k| m.reach(k)), [0, 2, 4]);
        assert_eq!(m.reach(3), usize::MAX);
        assert_eq!([0, 1, 2, 3].map(|f| m.position(f)), [0, 2, 4, 5]);
    }

    #[test]
    fn a_clock_never_goes_back() {
        let back = Clock::new([Some(1), Some(3), Some(2)]);
        assert_eq!(back, Err(NoClock::Backwards(2)));
        assert_eq!(Clock::new([None, None]), Err(NoClock::None));
        assert_eq!(Clock::new([Some(4), Some(4)]), Err(NoClock::None));
        let c = Clock::new([None, Some(5), None, Some(9)]).unwrap();
        assert_eq!(c.times, [5, 5, 5, 9]);
        assert_eq!((c.first(), c.end(), c.at(10)), (5, 13, 9));
        assert_eq!(fastest(&[40, 1000, 1005, 40]), [0, 3]);
        assert_eq!(fastest(&[1000, 1005]), [0, 1]);
    }

    #[test]
    fn dates_read() {
        assert_eq!(
            parse_date("1970-01-02 00:00:01.5"),
            Some(86_401_500_000_000)
        );
        let t = parse_date("2024-02-29T12:30:00Z").unwrap();
        assert_eq!(t, 1_709_209_800_000_000_000);
        assert_eq!(parse_date("2024/02/29 13:30:00+01:00"), Some(t));
        assert_eq!(parse_date("2024-02-29 07:00:00-0530"), Some(t));
        assert_eq!(parse_date("12:30:00,000001"), Some(45_000_000_001_000));
        for bad in [
            "",
            "12",
            "yes",
            "2024-13-01 00:00",
            "25:00:00",
            "1:2:3:4",
            "a b",
        ] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }
}
