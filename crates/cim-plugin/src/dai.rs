//! Auxiliary per-image information (DAI): a table with a row per frame, found and
//! put together by the plugin.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::abi::{self, DaiApi, Str, TextOut};
use crate::{guard, Result};

/// The media whose DAI is asked for.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// Its files, in order: one file, one per frame of a numbered run, or several
    /// sequences end to end.
    pub files: Vec<PathBuf>,
    /// What the user named for it (`--dai`), in order: files or folders. Empty
    /// when cim is looking by itself.
    pub named: Vec<PathBuf>,
    /// Several frames, rather than a single image.
    pub sequence: bool,
}

/// Finds and reads a media's DAI, before cim looks for it itself.
pub trait Dai: 'static {
    /// `Ok(None)` when this media isn't the plugin's business: cim then looks as it
    /// would without it. **Asked for every media opened**, so decline early: on the
    /// files' names, without reading them.
    ///
    /// Called from several threads at once, for different media.
    fn load(request: &Request) -> Result<Option<Table>>;
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Empty,
    Int(i64),
    Float(f64),
    Text(String),
}

impl Value {
    /// `text` as a csv holds it: a whole number, a number (`0.5`, or `0,5` when
    /// `decimal_comma`), else text.
    pub fn parse(text: &str, decimal_comma: bool) -> Value {
        let s = text.trim();
        if s.is_empty() {
            return Value::Empty;
        }
        if let Ok(i) = s.parse() {
            return Value::Int(i);
        }
        if let Ok(f) = s.parse() {
            return Value::Float(f);
        }
        if decimal_comma && s.matches(',').count() == 1 && !s.contains('.') {
            if let Ok(f) = s.replace(',', ".").parse() {
                return Value::Float(f);
            }
        }
        Value::Text(s.to_string())
    }

    pub fn number(&self) -> Option<f64> {
        match *self {
            Value::Int(i) => Some(i as f64),
            Value::Float(f) => Some(f),
            _ => None,
        }
    }
}

/// A value, and whether it was recorded for its row or worked out from the rows
/// around it ([`Join`] says so by itself). cim shows the second kind apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub value: Value,
    pub filled: bool,
}

impl From<Value> for Cell {
    fn from(value: Value) -> Cell {
        Cell {
            value,
            filled: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub cells: Vec<Cell>,
}

/// The unit a time column counts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Seconds,
    Milliseconds,
    Microseconds,
    Nanoseconds,
}

impl Unit {
    /// `s`, `ms`, `us` or `ns`.
    pub fn parse(text: &str) -> Option<Unit> {
        Some(match text.trim() {
            "s" => Unit::Seconds,
            "ms" => Unit::Milliseconds,
            "us" => Unit::Microseconds,
            "ns" => Unit::Nanoseconds,
            _ => return None,
        })
    }

    pub fn nanoseconds(self) -> f64 {
        match self {
            Unit::Seconds => 1e9,
            Unit::Milliseconds => 1e6,
            Unit::Microseconds => 1e3,
            Unit::Nanoseconds => 1.0,
        }
    }
}

/// Named columns, their cells row by row. What [`Dai::load`] gives has **a row per
/// frame**, from the media's first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub columns: Vec<Column>,
    /// The column holding each frame's time, by name.
    pub time: Option<(String, Unit)>,
}

impl Table {
    /// Read a csv: the first line holding `separator` names the columns, what is
    /// before it is skipped, and every later line that isn't blank is a row.
    /// `"quoted"` fields may hold the separator. A decimal comma is read when the
    /// separator is another character.
    pub fn parse_csv(text: &str, separator: char) -> Result<Table> {
        let mut lines = text.trim_start_matches('\u{feff}').lines();
        let header = lines
            .find(|l| l.contains(separator))
            .ok_or_else(|| format!("no line with a {separator:?}"))?;
        let mut columns: Vec<Column> = fields(header, separator)
            .into_iter()
            .map(|name| Column {
                name: name.trim().to_string(),
                cells: Vec::new(),
            })
            .collect();
        for line in lines.filter(|l| !l.trim().is_empty()) {
            let mut row = fields(line, separator).into_iter();
            for c in &mut columns {
                let text = row.next().unwrap_or_default();
                c.cells.push(Value::parse(&text, separator != ',').into());
            }
        }
        // A separator ending the line makes a column without a name.
        columns.retain(|c| !c.name.is_empty());
        Ok(Table {
            columns,
            time: None,
        })
    }

    pub fn rows(&self) -> usize {
        self.columns
            .iter()
            .map(|c| c.cells.len())
            .max()
            .unwrap_or(0)
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    pub fn column_mut(&mut self, name: &str) -> Option<&mut Column> {
        self.columns.iter_mut().find(|c| c.name == name)
    }
}

/// A csv line's fields, `"a;b"` being one and `""` in it a quote.
fn fields(line: &str, separator: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let field = out.last_mut().unwrap();
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted || field.trim().is_empty() => quoted = !quoted,
            c if c == separator && !quoted => out.push(String::new()),
            c => field.push(c),
        }
    }
    out
}

/// How a column gets a value between two of its rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    /// On the line between them: a measure.
    Linear,
    /// The closer one's.
    Nearest,
    /// The one before: a flag, a counter, a text.
    Previous,
    /// As `Linear`, by the shorter way round, for an angle whose full turn is
    /// this (360.0, or 2 pi): half-way from 179 to -179 is 180, not 0.
    Angle(f64),
    /// Leave the column out.
    Skip,
}

/// Joins a table onto another whose rows are at other times, or at another rate:
///
/// ```
/// # use cim_plugin::{Join, Rule, Table};
/// # fn main() -> cim_plugin::Result<()> {
/// let mut video = Table::parse_csv("t;exposure\n0,00;5\n0,02;5\n0,04;6", ';')?;
/// let gps = Table::parse_csv("time;speed;fix\n10,00;1,0;yes\n10,04;2,0;no", ';')?;
/// Join::by_key("t", "time")
///     .offset(-10.0) // the GPS clock is 10 s ahead
///     .gap(0.1)
///     .rule("fix", Rule::Nearest)
///     .onto(&mut video, &gps)?;
/// let speed = &video.column("speed").unwrap().cells[1];
/// assert!((speed.value.number().unwrap() - 1.5).abs() < 1e-9 && speed.filled);
/// # Ok(())
/// # }
/// ```
///
/// Nothing is made up: before the first row, after the last one and across a gap
/// longer than [`gap`](Self::gap), cells are empty. A value taken anywhere but on
/// its own row is marked [`filled`](Cell::filled).
#[derive(Clone, Debug)]
pub struct Join {
    keys: Option<(String, String)>,
    every: f64,
    offset: f64,
    gap: f64,
    prefix: String,
    default: Option<Rule>,
    rules: Vec<(String, Rule)>,
}

impl Join {
    fn new(keys: Option<(String, String)>, every: f64) -> Join {
        Join {
            keys,
            every,
            offset: 0.0,
            gap: f64::INFINITY,
            prefix: String::new(),
            default: None,
            rules: Vec::new(),
        }
    }

    /// Match rows by a number both tables have, a time usually: column `base` of
    /// the table joined onto, column `other` of the one joined, in the same unit.
    /// The other's rows may be in any order.
    pub fn by_key(base: &str, other: &str) -> Join {
        Join::new(Some((base.into(), other.into())), 1.0)
    }

    /// Match rows by rank, one of the other table for `every` of the base:
    /// 1.0 for row on row, 2.0 to join 25 rows a second onto 50.
    pub fn by_row(every: f64) -> Join {
        Join::new(None, every)
    }

    /// Added to the other table's keys (or, by row, to the base row its rows are
    /// at) before matching: what its clock is behind by.
    pub fn offset(mut self, offset: f64) -> Join {
        self.offset = offset;
        self
    }

    /// The longest stretch between two rows to fill, in the key's unit.
    pub fn gap(mut self, longest: f64) -> Join {
        self.gap = longest;
        self
    }

    /// Put `prefix` before the joined columns' names. A name already taken gets a
    /// number either way.
    pub fn prefix(mut self, prefix: &str) -> Join {
        self.prefix = prefix.into();
        self
    }

    /// The rule for `column`. Without one: [`default_rule`](Self::default_rule)'s.
    pub fn rule(mut self, column: &str, rule: Rule) -> Join {
        self.rules.push((column.into(), rule));
        self
    }

    /// The rule for every column not given one. Without it: [`Rule::Linear`] for a
    /// column of numbers with decimals, [`Rule::Previous`] for whole numbers and
    /// texts, which are often a state or a count.
    pub fn default_rule(mut self, rule: Rule) -> Join {
        self.default = Some(rule);
        self
    }

    /// Add `other`'s columns to `base`, which keeps its rows. Its key column isn't
    /// added.
    pub fn onto(&self, base: &mut Table, other: &Table) -> Result<()> {
        let rows = base.rows();
        let (at, from) = match &self.keys {
            None => (
                (0..rows).map(|k| Some(k as f64)).collect(),
                (0..other.rows())
                    .map(|k| Some(k as f64 * self.every))
                    .collect(),
            ),
            Some((b, o)) => {
                let find = |t: &Table, name: &str| {
                    t.column(name)
                        .cloned()
                        .ok_or_else(|| format!("no column {name:?} to join by"))
                };
                let (b, o) = (find(base, b)?, find(other, o)?);
                // Counted from one of them, whole numbers as such: a clock's
                // nanoseconds don't fit in a float.
                let origin = b
                    .cells
                    .iter()
                    .map(|c| &c.value)
                    .find(|v| v.number().is_some_and(f64::is_finite));
                let origin = origin.cloned().unwrap_or(Value::Int(0));
                let keys = |c: &Column| c.cells.iter().map(|c| since(&c.value, &origin)).collect();
                (keys(&b), keys(&o))
            }
        };
        let (at, from): (Vec<Option<f64>>, Vec<Option<f64>>) = (at, from);
        // The other's rows that have a key, in its order.
        let mut from: Vec<(f64, usize)> = from
            .iter()
            .enumerate()
            .filter_map(|(row, k)| Some(((*k)? + self.offset, row)))
            .collect();
        from.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
        let places: Vec<Place> = at.iter().map(|k| self.place(*k, &from)).collect();

        let key = self.keys.as_ref().map(|(_, o)| o.as_str());
        for c in &other.columns {
            let named = self.rules.iter().rev().find(|(n, _)| *n == c.name);
            if named.is_none() && Some(c.name.as_str()) == key {
                continue;
            }
            let rule = named
                .map(|(_, r)| *r)
                .or(self.default)
                .unwrap_or_else(|| usual_rule(c));
            if rule == Rule::Skip {
                continue;
            }
            let cells = places.iter().map(|p| p.cell(c, rule)).collect();
            let name = free_name(base, format!("{}{}", self.prefix, c.name));
            base.columns.push(Column { name, cells });
        }
        Ok(())
    }

    /// Where `key` falls among the other table's sorted rows.
    fn place(&self, key: Option<f64>, from: &[(f64, usize)]) -> Place {
        let Some(key) = key else {
            return Place::Nowhere;
        };
        // The first row after `key`, and the last at or before it.
        let after = from.partition_point(|(k, _)| *k <= key);
        let before = after.checked_sub(1).map(|b| from[b]);
        let after = from.get(after).copied();
        // As good as equal: keys worked out in floats rarely are exactly.
        let near = |a: f64, b: f64, step: f64| (a - b).abs() <= step.abs() * 1e-6;
        match (before, after) {
            (Some((a, row)), _) if a == key => Place::On(row),
            (Some((a, i)), Some((b, j))) => {
                if near(a, key, b - a) {
                    Place::On(i)
                } else if near(b, key, b - a) {
                    Place::On(j)
                } else if b - a > self.gap * (1.0 + 1e-6) {
                    Place::Nowhere
                } else {
                    Place::Between(i, j, (key - a) / (b - a))
                }
            }
            // Past an end: on it, but for the rounding.
            (Some((a, row)), None) if near(a, key, step(from, true)) => Place::On(row),
            (None, Some((b, row))) if near(b, key, step(from, false)) => Place::On(row),
            _ => Place::Nowhere,
        }
    }
}

/// The distance between the last two rows, or the first two.
fn step(from: &[(f64, usize)], last: bool) -> f64 {
    let n = from.len();
    match (n, last) {
        (0 | 1, _) => 0.0,
        (_, true) => from[n - 1].0 - from[n - 2].0,
        (_, false) => from[1].0 - from[0].0,
    }
}

/// `v - origin`, `None` when it isn't a finite number.
fn since(v: &Value, origin: &Value) -> Option<f64> {
    let d = match (v, origin) {
        (Value::Int(a), Value::Int(b)) => (*a as i128 - *b as i128) as f64,
        _ => v.number()? - origin.number()?,
    };
    d.is_finite().then_some(d)
}

fn usual_rule(c: &Column) -> Rule {
    let mut decimals = false;
    for cell in &c.cells {
        match cell.value {
            Value::Text(_) => return Rule::Previous,
            Value::Float(_) => decimals = true,
            _ => {}
        }
    }
    match decimals {
        true => Rule::Linear,
        false => Rule::Previous,
    }
}

/// `name`, or with the first number that makes it `base`'s only one.
fn free_name(base: &Table, name: String) -> String {
    if base.column(&name).is_none() {
        return name;
    }
    (2..)
        .map(|k| format!("{name} ({k})"))
        .find(|n| base.column(n).is_none())
        .unwrap()
}

enum Place {
    Nowhere,
    On(usize),
    /// Between two rows, this far along (0 to 1).
    Between(usize, usize, f64),
}

impl Place {
    fn cell(&self, c: &Column, rule: Rule) -> Cell {
        let get = |row: usize| c.cells.get(row).cloned().unwrap_or_default();
        let (i, j, t) = match *self {
            Place::Nowhere => return Cell::default(),
            Place::On(row) => return get(row),
            Place::Between(i, j, t) => (i, j, t),
        };
        let blend = |turn: Option<f64>| match (get(i).value.number(), get(j).value.number()) {
            (Some(a), Some(b)) => Value::Float(match turn {
                None => a + (b - a) * t,
                Some(turn) => angle(a, b, t, turn),
            }),
            _ => Value::Empty,
        };
        let value = match rule {
            Rule::Skip => Value::Empty,
            Rule::Previous => get(i).value,
            Rule::Nearest => get(if t <= 0.5 { i } else { j }).value,
            Rule::Linear => blend(None),
            Rule::Angle(turn) => blend(Some(turn)),
        };
        Cell {
            filled: value != Value::Empty,
            value,
        }
    }
}

/// From `a` to `b` by the shorter way, kept in the range they are written in.
fn angle(a: f64, b: f64, t: f64, turn: f64) -> f64 {
    let mut d = (b - a).rem_euclid(turn);
    if d > turn / 2.0 {
        d -= turn;
    }
    let v = a + d * t;
    let within = |lo: f64, hi: f64| [a, b].iter().all(|x| (lo..=hi).contains(x));
    if within(0.0, turn) {
        v.rem_euclid(turn)
    } else if within(-turn / 2.0, turn / 2.0) {
        (v + turn / 2.0).rem_euclid(turn) - turn / 2.0
    } else {
        v
    }
}

unsafe extern "C" fn load<T: Dai>(
    request: *const abi::DaiRequest,
    out: *const abi::DaiOut,
    err: TextOut,
) -> i32 {
    guard(err, || {
        // SAFETY: cim's own, for this call.
        let (request, out) = unsafe {
            let r = abi::read(request).ok_or("no request")?;
            let paths = |p: *const Str, n: usize| -> Vec<PathBuf> {
                match p.is_null() || n == 0 {
                    true => Vec::new(),
                    false => std::slice::from_raw_parts(p, n)
                        .iter()
                        .map(|s| s.to_path())
                        .collect(),
                }
            };
            let request = Request {
                files: paths(r.files, r.n_files),
                named: paths(r.named, r.n_named),
                sequence: r.flags & abi::DAI_SEQUENCE != 0,
            };
            (request, abi::read(out).ok_or("nowhere to put it")?)
        };
        let Some(table) = T::load(&request)? else {
            return Ok(abi::END);
        };
        let put = out.column.ok_or("nowhere to put it")?;
        let mut seen: HashMap<&str, ()> = HashMap::new();
        for c in &table.columns {
            if seen.insert(&c.name, ()).is_some() {
                return Err(format!("two columns named {:?}", c.name).into());
            }
            let cells: Vec<abi::Cell> = c.cells.iter().map(raw).collect();
            // SAFETY: valid for the call, which copies them.
            unsafe { put(out.ctx, Str::new(&c.name), cells.as_ptr(), cells.len()) };
        }
        if let (Some((name, unit)), Some(time)) = (&table.time, out.time) {
            if table.column(name).is_none() {
                return Err(format!("no column {name:?}, given as the time").into());
            }
            // SAFETY: as above.
            unsafe { time(out.ctx, Str::new(name), unit.nanoseconds()) };
        }
        Ok(abi::OK)
    })
}

fn raw(c: &Cell) -> abi::Cell {
    let mut r = abi::Cell {
        kind: abi::CELL_EMPTY,
        flags: if c.filled { abi::CELL_FILLED } else { 0 },
        int: 0,
        float: 0.0,
        text: Str::new(""),
    };
    match &c.value {
        Value::Empty => {}
        Value::Int(i) => (r.kind, r.int) = (abi::CELL_INT, *i),
        Value::Float(f) => (r.kind, r.float) = (abi::CELL_FLOAT, *f),
        Value::Text(t) => (r.kind, r.text) = (abi::CELL_TEXT, Str::new(t)),
    }
    r
}

/// `T`'s functions, for [`export_plugin!`](crate::export_plugin).
pub const fn table<T: Dai>() -> DaiApi {
    DaiApi {
        size: std::mem::size_of::<DaiApi>(),
        load: Some(load::<T>),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn csv(text: &str) -> Table {
        Table::parse_csv(text, ';').unwrap()
    }

    fn numbers(t: &Table, name: &str) -> Vec<Option<f64>> {
        let c = t.column(name).unwrap();
        let v = |c: &Cell| c.value.number().map(|v| (v * 1e6).round() / 1e6);
        c.cells.iter().map(v).collect()
    }

    fn filled(t: &Table, name: &str) -> Vec<bool> {
        let c = t.column(name).unwrap();
        c.cells.iter().map(|c| c.filled).collect()
    }

    #[test]
    fn a_csv_reads() {
        let t = csv("some report\n\na;b ;\n1;\"x;\"\"y\"\"\";\n0,5\n");
        let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(t.columns[0].cells[0].value, Value::Int(1));
        assert_eq!(t.columns[0].cells[1].value, Value::Float(0.5));
        assert_eq!(t.columns[1].cells[0].value, Value::Text("x;\"y\"".into()));
        assert_eq!(t.columns[1].cells[1].value, Value::Empty);
        assert!(Table::parse_csv("nothing", ';').is_err());
    }

    /// 25 rows a second onto 50, by time: every other row is worked out, by the
    /// rule its column's values call for, and nothing past either end.
    #[test]
    fn half_the_rate_is_filled_in_between() {
        let mut base = csv("t;n\n0,00;0\n0,02;1\n0,04;2\n0,06;3\n0,08;4\n0,10;5\n");
        let other = csv("time;speed;count;mode\n0,08;4,0;9;b\n0,02;1,0;7;a\n0,04;2,0;8;a\n");
        Join::by_key("t", "time").onto(&mut base, &other).unwrap();
        assert_eq!(
            numbers(&base, "speed"),
            [None, Some(1.0), Some(2.0), Some(3.0), Some(4.0), None]
        );
        let f = [false, false, false, true, false, false];
        assert_eq!(filled(&base, "speed"), f);
        assert_eq!(numbers(&base, "count")[3], Some(8.0), "whole: the previous");
        let mode = &base.column("mode").unwrap().cells;
        assert_eq!(mode[3].value, Value::Text("a".into()));
        assert!(base.column("time").is_none(), "its key says nothing new");
    }

    #[test]
    fn rows_join_by_rank() {
        let mut base = csv("n;\n0;\n1;\n2;\n3;\n");
        let other = csv("v;\n0,5;\n1,5;\n");
        Join::by_row(2.0).onto(&mut base, &other).unwrap();
        assert_eq!(numbers(&base, "v"), [Some(0.5), Some(1.0), Some(1.5), None]);
        Join::by_row(1.0)
            .prefix("raw ")
            .onto(&mut base, &other)
            .unwrap();
        assert_eq!(numbers(&base, "raw v"), [Some(0.5), Some(1.5), None, None]);
        Join::by_row(1.0).onto(&mut base, &other).unwrap();
        assert!(base.column("v (2)").is_some());
    }

    #[test]
    fn a_long_gap_stays_empty() {
        let mut base = csv("t;\n0;\n1;\n2;\n5;\n8;\n");
        let other = csv("t;v\n0;0,0\n2;2,0\n8;8,0\n");
        Join::by_key("t", "t")
            .gap(2.0)
            .onto(&mut base, &other)
            .unwrap();
        let want = [Some(0.0), Some(1.0), Some(2.0), None, Some(8.0)];
        assert_eq!(numbers(&base, "v"), want);
    }

    #[test]
    fn rules_are_the_column_s_own() {
        let mut base = csv("t;\n0;\n1;\n3;\n4;\n");
        let other = csv("t;near;turn;out;whole\n0;1,5;179;1;10\n4;2,5;-179;2;20\n");
        Join::by_key("t", "t")
            .rule("near", Rule::Nearest)
            .rule("turn", Rule::Angle(360.0))
            .rule("out", Rule::Skip)
            .rule("whole", Rule::Linear)
            .onto(&mut base, &other)
            .unwrap();
        let near = [Some(1.5), Some(1.5), Some(2.5), Some(2.5)];
        assert_eq!(numbers(&base, "near"), near);
        let turn = [Some(179.0), Some(179.5), Some(-179.5), Some(-179.0)];
        assert_eq!(numbers(&base, "turn"), turn);
        assert_eq!(numbers(&base, "whole")[1], Some(12.5));
        assert!(base.column("out").is_none());
        assert_eq!(angle(350.0, 10.0, 0.75, 360.0), 5.0);
        assert_eq!(angle(10.0, 350.0, 0.75, 360.0), 355.0);
    }

    /// Clocks in nanoseconds since 1970 don't fit in a float: they are compared as
    /// whole numbers, whatever the offset.
    #[test]
    fn absolute_clocks_keep_their_precision() {
        let t0 = 1_766_000_000_000_000_000_i64;
        let mut base = csv(&format!("t;\n{};\n{};\n", t0 + 1, t0 + 2));
        let other = csv(&format!("t;v\n{};1,0\n{};3,0\n", t0 + 10, t0 + 12));
        Join::by_key("t", "t")
            .offset(-9.0)
            .onto(&mut base, &other)
            .unwrap();
        assert_eq!(numbers(&base, "v"), [Some(1.0), Some(2.0)]);
        let missing = Join::by_key("t", "clock").onto(&mut base, &other);
        assert!(missing.unwrap_err().to_string().contains("clock"));
    }

    /// Rows without a key join nothing, and hold up nothing.
    #[test]
    fn rows_without_a_key_are_left_alone() {
        let mut base = csv("t;n\n0;1\n;2\n2;3\n");
        let other = csv("t;v\n0;0,0\n;9,0\nnan;9,0\n2;2,0\n");
        Join::by_key("t", "t").onto(&mut base, &other).unwrap();
        assert_eq!(numbers(&base, "v"), [Some(0.0), None, Some(2.0)]);
    }
}
