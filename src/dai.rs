//! Auxiliary per-image information (**DAI**) found next to a media's files.
//!
//! Some acquisitions ship metadata beside the pixels: a **`.csv`** for a
//! sequence (one row per image, after a free-form header of variable length —
//! the column names are the first `;`-separated line as wide as the data rows,
//! see [`Table::parse_csv`]), or a
//! **`.yaml`/`.yml`** — or **`.dai`/`.dai2`**, yaml under another extension —
//! for a single image (one flat-or-nested dictionary). The file is matched by
//! name: the same stem (`seqA.tif` → `seqA.csv`, or `seqA_dai.csv`), or one
//! whose name components are a prefix of the other's (`seqA_variation.tif` →
//! `seqA.csv`). Failing that, an image named `img_<name>` reads its DAI from
//! a `DAI` folder beside its own: `shots/img_car.tif` → `DAI/dai_car.csv`.
//!
//! DAI is an **opportunity, never a requirement**: a media without one is not
//! an error, and nothing here reports a missing file. Only a file that *was*
//! matched but couldn't be read surfaces, as a transient status note.
//!
//! The data is kept whole and typed ([`Table`] of [`Value`]s, every column, every
//! row) rather than reduced to the one field cim uses today — the camera
//! **rotation** (radians), which the pane's display rotation adds by default —
//! and the DAI window graphs any column over the sequence. The rotation
//! column's *name* is not in this source: it comes from `proprietary.yaml`
//! ([`crate::proprietary`]), as a list of csv columns and yaml keys to try.
//!
//! Loading lists directories and parses files, which is real I/O on a shared
//! mount, so it runs on a dedicated thread ([`DaiLoader`]) mirroring
//! `crate::offsets`: results are keyed by pane id **and a generation**, so a
//! load that lands after a reload is recognised as stale and dropped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::worker::KeyedWorker;

use crate::media::{Media, Pages};

/// One DAI cell. Cells are typed one by one (a numeric column may hold an
/// empty cell or a `NaN`, a text column a number); a column's [`ColType`] is
/// derived from its cells. **No booleans:** some columns flag with 0/1 and
/// others are ordinary integers that happen to hold only 0 and 1, which can't be
/// told apart — so `0`/`1` are ints and `true`/`false` text.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Empty,
    Int(i64),
    Float(f64),
    Text(String),
}

impl Value {
    /// Parse one scalar. `decimal_comma` also reads `0,5` as a float — the csv
    /// is `;`-separated precisely so a French-locale export can use the comma.
    pub fn parse(raw: &str, decimal_comma: bool) -> Value {
        let s = raw.trim();
        if s.is_empty() {
            return Value::Empty;
        }
        match s.to_ascii_lowercase().as_str() {
            "nan" | ".nan" => return Value::Float(f64::NAN),
            "inf" | ".inf" | "+inf" | "+.inf" | "infinity" => return Value::Float(f64::INFINITY),
            "-inf" | "-.inf" | "-infinity" => return Value::Float(f64::NEG_INFINITY),
            _ => {}
        }
        if let Ok(i) = s.parse::<i64>() {
            return Value::Int(i);
        }
        if let Ok(f) = s.parse::<f64>() {
            return Value::Float(f);
        }
        if decimal_comma && s.matches(',').count() == 1 && !s.contains('.') {
            if let Ok(f) = s.replace(',', ".").parse::<f64>() {
                return Value::Float(f);
            }
        }
        Value::Text(s.to_string())
    }

    /// The cell as a number, for plotting / numeric use: ints and floats (NaN
    /// included); `None` for empty and text cells.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Int(i) => Some(i as f64),
            Value::Float(f) => Some(f),
            Value::Empty | Value::Text(_) => None,
        }
    }

    /// The cell as the DAI panel shows it (`—` for empty).
    pub fn display(&self) -> String {
        match self {
            Value::Empty => "—".into(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => fmt_float(*f),
            Value::Text(t) => t.clone(),
        }
    }

    fn col_type(&self) -> ColType {
        match self {
            Value::Empty => ColType::Empty,
            Value::Int(_) => ColType::Int,
            Value::Float(_) => ColType::Float,
            Value::Text(_) => ColType::Text,
        }
    }
}

/// A float for display: plain with up to 6 decimals in the everyday range,
/// scientific outside it.
pub fn fmt_float(f: f64) -> String {
    if !f.is_finite() {
        return format!("{f}");
    }
    let a = f.abs();
    if a != 0.0 && !(1e-4..1e7).contains(&a) {
        format!("{f:.4e}")
    } else {
        let s = format!("{f:.6}");
        let s = s.trim_end_matches('0');
        s.strip_suffix('.').unwrap_or(s).to_string()
    }
}

/// What a whole column holds: the widest of its cells' types — ints only →
/// `Int`, any float among them → `Float`, any text → `Text`; empty cells don't
/// count, so an all-empty column is `Empty`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ColType {
    Empty,
    Int,
    Float,
    Text,
}

impl ColType {
    fn widen(self, other: ColType) -> ColType {
        self.max(other)
    }

    /// Plotable: an int or a float column.
    pub fn numeric(self) -> bool {
        matches!(self, ColType::Int | ColType::Float)
    }
}

/// Which kind of DAI file a table came from — it decides how its rows map to
/// frames: a csv has one row per image, a yaml describes every page of its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Csv,
    Yaml,
}

impl Kind {
    fn of(path: &Path) -> Option<Kind> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "csv" => Some(Kind::Csv),
            // `.dai` / `.dai2` are yaml inside, under their own extension.
            "yaml" | "yml" | "dai" | "dai2" => Some(Kind::Yaml),
            _ => None,
        }
    }
}

/// One parsed DAI file: named columns and rows of cells (a yaml is one row,
/// nested keys flattened as `parent.child`). Every row has `columns.len()` cells.
#[derive(Clone, Debug)]
pub struct Table {
    pub path: PathBuf,
    pub kind: Kind,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// The column of each row's time and how many nanoseconds its unit is, when
    /// a plugin's table says so.
    pub time: Option<(usize, f64)>,
    /// Cell by cell, row after row: worked out from the rows around it, not
    /// recorded ([`Self::filled`]). Empty when all were recorded.
    filled: Vec<bool>,
    /// Index of the rotation column, resolved once (it is read every paint).
    rotation_col: Option<usize>,
}

impl Table {
    fn new(path: PathBuf, kind: Kind, columns: Vec<String>, rows: Vec<Vec<Value>>) -> Table {
        // The first of `proprietary.yaml`'s names the file has, compared
        // trimmed and case-insensitively (exports differ in both).
        let names = crate::proprietary::get();
        let keys = match kind {
            Kind::Csv => &names.csv_rotation,
            Kind::Yaml => &names.yaml_rotation,
        };
        let rotation_col = keys.iter().find_map(|key| {
            columns
                .iter()
                .position(|c| c.trim().eq_ignore_ascii_case(key.trim()))
        });
        Table {
            path,
            kind,
            columns,
            rows,
            time: None,
            filled: Vec::new(),
            rotation_col,
        }
    }

    /// A plugin's table, a row per frame: from any kind of file, so its rotation
    /// goes by either's names.
    pub fn joined(
        path: PathBuf,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
        filled: Vec<bool>,
    ) -> Table {
        let yaml = Table::new(PathBuf::new(), Kind::Yaml, columns.clone(), Vec::new());
        let mut t = Table::new(path, Kind::Csv, columns, rows);
        t.rotation_col = t.rotation_col.or(yaml.rotation_col);
        t.filled = filled;
        t
    }

    /// Whether cell `(row, col)` was worked out from the rows around it.
    pub fn filled(&self, row: usize, col: usize) -> bool {
        let at = row * self.columns.len() + col;
        self.filled.get(at).copied().unwrap_or(false)
    }

    /// Cell `(row, col)`, if the table has it.
    pub fn get(&self, row: usize, col: usize) -> Option<&Value> {
        self.rows.get(row)?.get(col)
    }

    /// Parse a csv: skip the free-form header up to the first line holding a
    /// `;`, which names the columns; every later non-blank line is a row.
    ///
    /// The header is the first `;` line **as wide as the data**: a free-form
    /// preamble may hold `;` too (`Date;2024-05-01`), so "the first line with a
    /// `;`" would take that for the column names. Width is the field count
    /// without trailing empty fields, and the data's is the most common width
    /// among the `;` lines (the rows far outnumber the preamble).
    pub fn parse_csv(path: PathBuf, text: &str) -> Result<Table, String> {
        let (at, header) =
            csv_header(text).ok_or_else(|| "no ';'-separated header line".to_string())?;
        let lines = text.lines().skip(at + 1);
        let columns: Vec<String> = split_csv_line(header)
            .into_iter()
            .map(|c| c.trim().to_string())
            .collect();
        let rows = lines
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let mut cells: Vec<Value> = split_csv_line(l)
                    .iter()
                    .map(|c| Value::parse(c, true))
                    .collect();
                cells.resize(columns.len(), Value::Empty);
                cells
            })
            .collect();
        Ok(Table::new(path, Kind::Csv, columns, rows))
    }

    /// Parse a yaml dictionary into a one-row table. A deliberately small
    /// subset — block mappings (nested by indentation, flattened `a.b`),
    /// scalars, comments, quoted strings; sequences and flow collections are
    /// kept as their raw text — which is all a per-image record needs, without
    /// a YAML dependency.
    pub fn parse_yaml(path: PathBuf, text: &str) -> Result<Table, String> {
        let (columns, row): (Vec<String>, Vec<Value>) = yaml_entries(text)?
            .into_iter()
            .map(|(k, e)| {
                let v = match e {
                    YamlEntry::Value(v) => v,
                    YamlEntry::List(items) => Value::Text(format!("[{}]", items.join(", "))),
                };
                (k, v)
            })
            .unzip();
        let rows = if columns.is_empty() {
            Vec::new()
        } else {
            vec![row]
        };
        Ok(Table::new(path, Kind::Yaml, columns, rows))
    }
}

/// One flattened yaml entry: a scalar, or a list of scalars (a block sequence
/// or a `[a, b]` flow list) kept as their text.
#[derive(Clone, Debug, PartialEq)]
pub enum YamlEntry {
    Value(Value),
    List(Vec<String>),
}

/// Read a yaml dictionary as `(flattened.key, entry)` pairs, in file order. A
/// deliberately small subset — block mappings (nested by indentation, keys
/// joined with `.`), scalars, comments, quoted strings, block and flow lists —
/// which is all a per-image record or `proprietary.yaml` needs, without a YAML
/// dependency. A key with nothing under it is an empty value.
pub fn yaml_entries(text: &str) -> Result<Vec<(String, YamlEntry)>, String> {
    let mut out: Vec<(String, YamlEntry)> = Vec::new();
    // (indent, key) of the open parent mappings.
    let mut stack: Vec<(usize, String)> = Vec::new();
    // The entry a block sequence may follow: (index in `out`, items, indent).
    let mut list: Option<(usize, Vec<String>, usize)> = None;
    // The first line that isn't `key: value`, for the error when nothing is.
    let mut skipped: Option<usize> = None;
    let flush = |list: &mut Option<(usize, Vec<String>, usize)>,
                 out: &mut Vec<(String, YamlEntry)>| {
        // An item-less "list" was a nested mapping's parent: it stays empty.
        if let Some((c, items, _)) = list.take().filter(|(_, items, _)| !items.is_empty()) {
            out[c].1 = YamlEntry::List(items);
        }
    };
    for (n, raw) in text.lines().enumerate() {
        let line = strip_yaml_comment(raw);
        let body = line.trim_start();
        let trimmed = body.trim_end();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "..." || trimmed.starts_with('%') {
            continue;
        }
        let indent = line.len() - body.len();
        if let Some(item) = trimmed
            .strip_prefix('-')
            .filter(|r| r.is_empty() || r.starts_with(' '))
        {
            if let Some((_, items, li)) = &mut list {
                if indent >= *li {
                    items.push(unquote(item.trim()).to_string());
                }
            }
            // A list item anywhere else (an item of a list of mappings, after
            // its first key) is past this subset: skipped, not fatal — one
            // unusual record must not cost a whole file its other keys.
            continue;
        }
        let Some((key, value)) = split_yaml_key(trimmed) else {
            // A continuation line, a multi-line scalar, …: skipped likewise.
            skipped.get_or_insert(n + 1);
            continue;
        };
        flush(&mut list, &mut out);
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            stack.pop();
        }
        let full = stack
            .iter()
            .map(|(_, k)| k.as_str())
            .chain(std::iter::once(key.as_str()))
            .collect::<Vec<_>>()
            .join(".");
        if value.is_empty() {
            // A nested mapping or a block sequence follows (or nothing).
            out.push((full, YamlEntry::Value(Value::Empty)));
            list = Some((out.len() - 1, Vec::new(), indent));
            stack.push((indent, key));
            continue;
        }
        let entry = if is_quoted(value) {
            YamlEntry::Value(Value::Text(unquote(value).to_string()))
        } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            YamlEntry::List(
                inner
                    .split(',')
                    .map(|i| unquote(i.trim()).to_string())
                    .filter(|i| !i.is_empty())
                    .collect(),
            )
        } else if matches!(value, "~" | "null" | "Null" | "NULL") {
            YamlEntry::Value(Value::Empty)
        } else {
            YamlEntry::Value(Value::parse(value, false))
        };
        out.push((full, entry));
    }
    flush(&mut list, &mut out);
    match (out.is_empty(), skipped) {
        (true, Some(n)) => Err(format!("line {n}: expected 'key: value'")),
        _ => Ok(out),
    }
}

/// The csv's header line and its index (see [`Table::parse_csv`]).
pub fn csv_header(text: &str) -> Option<(usize, &str)> {
    let width = |l: &str| {
        let cells = split_csv_line(l);
        cells.len()
            - cells
                .iter()
                .rev()
                .take_while(|c| c.trim().is_empty())
                .count()
    };
    let semi: Vec<(usize, &str, usize)> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains(';'))
        .map(|(i, l)| (i, l, width(l)))
        .collect();
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for &(_, _, w) in &semi {
        *counts.entry(w).or_default() += 1;
    }
    // The most common width; a tie goes to the wider one.
    let data = counts.into_iter().max_by_key(|&(w, n)| (n, w))?.0;
    semi.iter()
        .find(|&&(_, _, w)| w >= data)
        .or(semi.first())
        .map(|&(i, l, _)| (i, l))
}

/// Text of a DAI file whatever its encoding: UTF-16 (with a byte-order mark, or
/// detected from its NUL bytes — what Windows tools write for "Unicode"), UTF-8
/// (BOM dropped), else Latin-1, the usual 8-bit encoding of older exports —
/// rather than mangling every accented byte.
pub fn decode_text(b: &[u8]) -> String {
    let utf16 = |b: &[u8], le: bool| {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| {
                if le {
                    u16::from_le_bytes(c)
                } else {
                    u16::from_be_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match b {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [a, 0, c, 0, ..] if *a != 0 && *c != 0 => utf16(b, true),
        [0, a, 0, c, ..] if *a != 0 && *c != 0 => utf16(b, false),
        _ => match std::str::from_utf8(b) {
            Ok(s) => s.strip_prefix('\u{feff}').unwrap_or(s).to_string(),
            Err(_) => b.iter().map(|&c| c as char).collect(),
        },
    }
}

/// Split one `;`-separated line, honouring double quotes (`""` is a literal
/// quote inside a quoted cell).
fn split_csv_line(line: &str) -> Vec<String> {
    split_csv(line, ';')
}

/// Split one line on `sep`, honouring double quotes (`""` is a literal quote
/// inside a quoted cell). Also the layer reader's (`layers`, §19).
pub fn split_csv(line: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            _ if c == sep && !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// A yaml line without its `# comment` (a `#` inside quotes, or not preceded by
/// whitespace, is content).
fn strip_yaml_comment(line: &str) -> &str {
    let (mut single, mut double) = (false, false);
    let mut prev = ' ';
    for (i, c) in line.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '#' if !single && !double && prev.is_whitespace() => return &line[..i],
            _ => {}
        }
        prev = c;
    }
    line
}

/// `key: value` → `(key, value)`; the key may be quoted.
fn split_yaml_key(s: &str) -> Option<(String, &str)> {
    let (key, value) = if is_quoted_prefix(s) {
        let q = s.chars().next()?;
        let end = s[1..].find(q)? + 1;
        let rest = s[end + 1..].trim_start().strip_prefix(':')?;
        (s[1..end].to_string(), rest)
    } else {
        let at = s
            .find(": ")
            .or_else(|| s.strip_suffix(':').map(|k| k.len()))?;
        (s[..at].trim().to_string(), &s[at + 1..])
    };
    Some((key, value.trim()))
}

fn is_quoted_prefix(s: &str) -> bool {
    s.starts_with('"') || s.starts_with('\'')
}

fn is_quoted(s: &str) -> bool {
    s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
}

fn unquote(s: &str) -> &str {
    if is_quoted(s) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// How one of the media's files maps onto a DAI table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// No DAI for this file.
    None,
    /// A yaml record: describes every page of the file.
    Record(usize),
    /// A csv: one row per frame, counted from page 0 of `first_file` — the first
    /// of the media's files bound to the same table, so one csv beside a
    /// numbered run covers the whole run, and a csv per file covers its own.
    Rows { table: usize, first_file: usize },
}

/// One column of a media's DAI, merged across its tables by name (a numbered
/// run may have one csv per file, or a yaml per image).
#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    pub ty: ColType,
    /// The column's index in each table (`None` where that table lacks it).
    in_table: Vec<Option<usize>>,
}

/// A media's DAI: its parsed tables and how each of its files maps onto them.
///
/// Built a table at a time ([`Self::bind`]): a lookup over many files hands the
/// app a [`Self::snapshot`] of what it has read so far, so the first rows apply
/// (the rotation) while the rest are still being read.
#[derive(Clone, Debug)]
pub struct Dai {
    /// The media's files, in its own order (`paths[k]` ↔ `files[k]`).
    pub paths: Arc<[PathBuf]>,
    /// A file not read yet is `Binding::None`, as one without DAI.
    pub files: Vec<Binding>,
    /// Shared between snapshots: a table, once read, never changes.
    pub tables: Vec<Arc<Table>>,
    /// Every column of every table, in first-seen order.
    pub columns: Vec<Column>,
    /// `columns` by name.
    by_name: HashMap<String, usize>,
    /// `paths` indexed by path: a frame's lookup (`row_of`) runs per frame over
    /// whole sequences (the graph's series, the export's rotation track), so a
    /// linear search there made those passes quadratic in the file count.
    file_of: Arc<HashMap<PathBuf, usize>>,
    /// Files still to be read: 0 once the lookup is complete.
    pub pending: usize,
    /// Unique to this snapshot, for caches of what is derived from it — an
    /// `Arc` address can be reused by the next snapshot once this one drops.
    pub uid: u64,
}

/// A fresh [`Dai::uid`].
fn next_uid() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Dai {
    /// No table yet for the media made of `paths`; every file pending.
    fn empty(paths: &[PathBuf]) -> Dai {
        let file_of = paths
            .iter()
            .enumerate()
            .map(|(k, p)| (p.clone(), k))
            .collect();
        Dai {
            paths: paths.into(),
            files: vec![Binding::None; paths.len()],
            tables: Vec::new(),
            columns: Vec::new(),
            by_name: HashMap::new(),
            file_of: Arc::new(file_of),
            pending: paths.len(),
            uid: next_uid(),
        }
    }

    fn new(paths: Vec<PathBuf>, files: Vec<Binding>, tables: Vec<Table>) -> Dai {
        let mut dai = Dai::empty(&paths);
        for t in tables {
            dai.push_table(Arc::new(t));
        }
        dai.files = files;
        dai.pending = 0;
        dai
    }

    /// One table for the whole media: a csv's rows are its frames from the first,
    /// a yaml describes them all.
    fn of_table(paths: &[PathBuf], table: Table) -> Dai {
        let binding = match table.kind {
            Kind::Yaml => Binding::Record(0),
            Kind::Csv => Binding::Rows {
                table: 0,
                first_file: 0,
            },
        };
        Dai::new(
            paths.to_vec(),
            vec![binding; paths.len().max(1)],
            vec![table],
        )
    }

    /// Add `table`, merging its columns into [`Self::columns`]; its index.
    fn push_table(&mut self, table: Arc<Table>) -> usize {
        let t = self.tables.len();
        for col in &mut self.columns {
            col.in_table.push(None);
        }
        for (c, name) in table.columns.iter().enumerate() {
            if name.is_empty() {
                continue; // a trailing `;` makes an unnamed, empty column
            }
            let k = *self.by_name.entry(name.clone()).or_insert_with(|| {
                self.columns.push(Column {
                    name: name.clone(),
                    ty: ColType::Empty,
                    in_table: vec![None; t + 1],
                });
                self.columns.len() - 1
            });
            let col = &mut self.columns[k];
            col.in_table[t] = Some(c);
            col.ty = table
                .rows
                .iter()
                .filter_map(|r| r.get(c))
                .fold(col.ty, |ty, v| ty.widen(v.col_type()));
        }
        self.tables.push(table);
        t
    }

    /// File `k` has been looked at: bound as `binding`.
    fn bind(&mut self, k: usize, binding: Binding) {
        self.files[k] = binding;
        self.pending = self.pending.saturating_sub(1);
    }

    /// A copy of what is read so far, under a uid of its own.
    pub fn snapshot(&self) -> Dai {
        Dai {
            uid: next_uid(),
            ..self.clone()
        }
    }

    /// Cell of merged column `col` for global frame `frame` of `media`.
    pub fn value(&self, media: &Media, frame: usize, col: usize) -> Option<&Value> {
        self.cell(self.locate(media, frame)?, col)
    }

    /// Cell of merged column `col` at `(table, row)`, as [`Self::locate`] gives
    /// them.
    pub fn cell(&self, (t, row): (usize, usize), col: usize) -> Option<&Value> {
        self.tables[t].get(row, self.columns.get(col)?.in_table[t]?)
    }

    /// Whether that cell was worked out from the rows around it rather than
    /// recorded for `frame` (a plugin joining data of another rate).
    pub fn filled(&self, media: &Media, frame: usize, col: usize) -> bool {
        self.locate(media, frame).is_some_and(|(t, row)| {
            let c = self.columns.get(col).and_then(|c| c.in_table[t]);
            c.is_some_and(|c| self.tables[t].filled(row, c))
        })
    }

    /// Whether any cell is ([`Self::filled`]).
    pub fn any_filled(&self) -> bool {
        self.tables.iter().any(|t| !t.filled.is_empty())
    }

    /// How many frames the DAI panel spans: the media's known length — or, for a
    /// single file with a csv, the csv's row count when that is longer, since a
    /// lazily discovered sequence knows its first pages only (each row is still
    /// its page, so a row past the frontier is a frame to seek to).
    ///
    /// A media of several files whose layout the csvs tell ([`Self::predict`])
    /// spans their rows, discovered or not, the same way.
    pub fn span(&self, media: &Media) -> usize {
        let known = media.frame_count();
        match (self.paths.len(), self.files.first()) {
            (1, Some(&Binding::Rows { table, .. })) if media.local_file(0).is_none() => {
                known.max(self.tables[table].rows.len())
            }
            (1, _) => known,
            _ if media.at_end() => known,
            _ => known.max(self.predicted_len().unwrap_or(0)),
        }
    }

    /// Where global frame `frame` of a media of several files sits in its DAI
    /// **as the csvs tell it**, for a frame the media hasn't discovered yet
    /// (a concatenation knows a file's pages only once it has reached them):
    /// each csv's rows are the frames of the files it covers, in order — a csv
    /// per file gives that file's page count, one csv for the whole run gives
    /// every frame. `None` past what the csvs cover, or at the first file
    /// bound otherwise (no DAI, a yaml, not read yet), whose length nothing
    /// tells.
    fn predict(&self, frame: usize) -> Option<(usize, usize)> {
        let mut start = 0;
        let mut k = 0;
        while let Some(&Binding::Rows { table, first_file }) = self.files.get(k) {
            if first_file != k {
                return None;
            }
            let n = self.tables[table].rows.len();
            if frame < start + n {
                return Some((table, frame - start));
            }
            start += n;
            // The files the same csv goes on describing.
            k += 1;
            while self.files.get(k) == Some(&Binding::Rows { table, first_file }) {
                k += 1;
            }
        }
        None
    }

    /// How many frames the csvs describe across every file ([`Self::predict`]),
    /// when they cover them all.
    fn predicted_len(&self) -> Option<usize> {
        let mut total = 0;
        let mut k = 0;
        while k < self.files.len() {
            let Binding::Rows { table, first_file } = self.files[k] else {
                return None;
            };
            if first_file != k {
                return None;
            }
            total += self.tables[table].rows.len();
            k += 1;
            while self.files.get(k) == Some(&Binding::Rows { table, first_file }) {
                k += 1;
            }
        }
        (total > 0).then_some(total)
    }

    /// The table and row describing global frame `frame` of `media` (the media
    /// these DAI were loaded for), or `None` when that frame has none.
    pub fn row_of(&self, media: &Media, frame: usize) -> Option<(&Table, usize)> {
        let (t, row) = self.locate(media, frame)?;
        Some((&self.tables[t], row))
    }

    /// [`Self::row_of`] as `(table index, row)`, which needs no media to read
    /// with ([`Self::cell`]).
    pub fn locate(&self, media: &Media, frame: usize) -> Option<(usize, usize)> {
        let (file, page) = match media.local_file(frame) {
            Some((path, page)) => (*self.file_of.get(path)?, page),
            // A single file: the frame is its page. A media of several files
            // that can't place the frame (a concatenation not yet discovered
            // that far) has the DAI its csvs place it at — never the first
            // file's by default.
            None if self.paths.len() <= 1 => (0, frame),
            None if media.at_end() => return None,
            None => return self.predict(frame),
        };
        match *self.files.get(file)? {
            Binding::None => None,
            Binding::Record(t) => Some((t, 0)),
            Binding::Rows { table, first_file } => {
                let row = if first_file == file {
                    page
                } else {
                    frame.checked_sub(media.locate_file(&self.paths[first_file], 0)?)?
                };
                Some((table, row))
            }
        }
    }

    /// The column each frame's time is read from: `column` (one the user picked,
    /// by name) when the DAI has it, else the one a plugin's table says, else
    /// the first of `proprietary.yaml`'s names. With the nanoseconds in the unit
    /// a plugin's table counts it in.
    fn time_source(&self, column: Option<&str>) -> Option<(usize, Option<f64>)> {
        let named = |name: &str| {
            let name = name.trim();
            (self.columns.iter()).position(|c| c.name.trim().eq_ignore_ascii_case(name))
        };
        let told = || {
            self.tables.iter().find_map(|t| {
                let (c, ns) = t.time?;
                Some((*self.by_name.get(&t.columns[c])?, Some(ns)))
            })
        };
        let picked = column.and_then(|c| self.by_name.get(c)).copied();
        let names = &crate::proprietary::get().dai_time;
        match (picked, told()) {
            (Some(k), Some((t, ns))) if k == t => Some((t, ns)),
            (Some(k), _) => Some((k, None)),
            (None, Some(t)) => Some(t),
            (None, None) => Some((names.iter().find_map(|n| named(n))?, None)),
        }
    }

    /// The name of the column [`Self::times`] reads.
    pub fn time_name(&self, column: Option<&str>) -> Option<&str> {
        let (k, _) = self.time_source(column)?;
        Some(&self.columns[k].name)
    }

    /// Each frame's time in nanoseconds, from [`Self::time_source`]'s column.
    /// `unit`: the nanoseconds in the unit its numbers are in, else a plugin's,
    /// else `proprietary.yaml`'s, else seconds. `known`: the media's length once
    /// it is, `pages` how its frames lie in the files.
    pub fn times(
        &self,
        column: Option<&str>,
        unit: Option<f64>,
        pages: &Pages,
        known: Option<usize>,
    ) -> Option<Vec<Option<i64>>> {
        let (col, told) = self.time_source(column)?;
        let named = || crate::timeline::unit(crate::proprietary::get().dai_time_unit.as_deref()?);
        let ns = unit.or(told).or_else(named).unwrap_or(1e9);
        let read = |at: Option<(usize, usize)>| match self.cell(at?, col)? {
            Value::Int(v) if ns.fract() == 0.0 => v.checked_mul(ns as i64),
            Value::Int(v) => Some((*v as f64 * ns).round() as i64),
            Value::Float(v) if v.is_finite() => Some((v * ns).round() as i64),
            Value::Text(t) => crate::timeline::parse_date(t),
            _ => None,
        };
        let bound =
            |file: usize, page: usize, frame: usize, start: &dyn Fn(usize) -> usize| match *self
                .files
                .get(file)?
            {
                Binding::None => None,
                Binding::Record(t) => Some((t, 0)),
                Binding::Rows { table, first_file } if first_file == file => Some((table, page)),
                Binding::Rows { table, first_file } => {
                    Some((table, frame.checked_sub(start(first_file))?))
                }
            };
        let rows = |n: usize| 0..known.unwrap_or(n);
        Some(match pages {
            Pages::OneFile => match *self.files.first()? {
                Binding::Rows { table, .. } => rows(self.tables[table].rows.len())
                    .map(|f| read(Some((table, f))))
                    .collect(),
                _ => return None,
            },
            Pages::PerFile => rows(self.files.len())
                .map(|f| read(bound(f, 0, f, &|file| file)))
                .collect(),
            Pages::Map(map) => {
                let start = |file: usize| map.partition_point(|m| *m < (file, 0));
                (map.iter().enumerate())
                    .map(|(f, &(file, page))| read(bound(file, page, f, &start)))
                    .collect()
            }
            Pages::Unknown => (0..self.predicted_len()?)
                .map(|f| read(self.predict(f)))
                .collect(),
        })
    }

    /// Whether the rotation is read from somewhere: `column` (a column the
    /// user picked, by name) when given, else any table's own rotation column
    /// (`proprietary.yaml`'s names).
    pub fn has_rotation(&self, column: Option<&str>) -> bool {
        match column {
            Some(name) => self.by_name.contains_key(name),
            None => self.tables.iter().any(|t| t.rotation_col.is_some()),
        }
    }

    /// The name of the column the rotation is read from by default: the first
    /// table's that has one (`proprietary.yaml`'s names).
    pub fn rotation_name(&self) -> Option<&str> {
        self.tables
            .iter()
            .find_map(|t| Some(t.columns[t.rotation_col?].as_str()))
    }

    /// The camera rotation recorded for `frame`, in **degrees** (the file stores
    /// radians), from `column` when given, else the frame's table's own
    /// rotation column. `None` when the frame has no DAI row, or the cell is
    /// empty, text or non-finite.
    pub fn rotation_deg(&self, media: &Media, frame: usize, column: Option<&str>) -> Option<f32> {
        let v = match column {
            Some(name) => self.value(media, frame, *self.by_name.get(name)?)?,
            None => {
                let (t, row) = self.row_of(media, frame)?;
                t.get(row, t.rotation_col?)?
            }
        }
        .as_f64()?;
        v.is_finite().then(|| v.to_degrees() as f32)
    }
}

/// The result of looking for a media's DAI: `dai` is `None` when nothing usable
/// was found, and `errors` names each matched file that failed to read.
pub struct Loaded {
    pub dai: Option<Dai>,
    pub errors: Vec<String>,
}

/// Find, read and bind the DAI for a media made of `paths`. `sequence` says the
/// media is multi-frame, which makes a csv the preferred match over a yaml of
/// equal name affinity (and the reverse for a still).
#[cfg(test)]
pub fn load(paths: &[PathBuf], sequence: bool) -> Loaded {
    load_with(paths, sequence, 0, &mut |_| true)
}

/// [`load`], reading the files from `start` on first (then the ones before it),
/// and handing `progress` what is read so far as it goes: right after the
/// first file with DAI, then at most every [`PUBLISH_EVERY`]. `progress`
/// returning `false` abandons the lookup (nobody waits for it any more).
#[cfg(test)]
pub fn load_with(
    paths: &[PathBuf],
    sequence: bool,
    start: usize,
    progress: &mut dyn FnMut(&Dai) -> bool,
) -> Loaded {
    load_in(paths, sequence, start, None, progress)
}

/// [`load_with`], looking in `folder` alone when given (`--dai FOLDER`): its
/// files of the DAI extensions ([`named_dai`]) matched to the media's by
/// name, as beside them.
pub fn load_in(
    paths: &[PathBuf],
    sequence: bool,
    start: usize,
    folder: Option<&Path>,
    progress: &mut dyn FnMut(&Dai) -> bool,
) -> Loaded {
    let mut listings: HashMap<(PathBuf, Rule), Listing> = HashMap::new();
    let mut dai = Dai::empty(paths);
    let mut by_path: HashMap<PathBuf, Option<usize>> = HashMap::new();
    let mut errors = Vec::new();
    let mut first_of: HashMap<usize, usize> = HashMap::new();
    let start = start.min(paths.len());
    let mut published: Option<std::time::Instant> = None;
    let mut changed = false;
    let mut links = Links::default();
    for k in (start..paths.len()).chain(0..start) {
        let path = &paths[k];
        // Beside the file first; then, for an `img_` file, the sibling `DAI`
        // folder.
        let mut search = |path: &Path| {
            if let Some(folder) = folder {
                let candidates = listings
                    .entry((folder.to_path_buf(), Rule::Beside))
                    .or_insert_with(|| Listing::new(folder_dai(folder), Rule::Beside));
                return Some((best_match(path, candidates, sequence)?, Rule::Beside));
            }
            [Rule::Beside, Rule::Sibling].into_iter().find_map(|rule| {
                rule.media_key(stem_of(path))?;
                let dir = rule.dir(path);
                let candidates = listings
                    .entry((dir.clone(), rule))
                    .or_insert_with(|| Listing::new(list_dai(&dir), rule));
                Some((best_match(path, candidates, sequence)?, rule))
            })
        };
        // Only when nothing matched where the file is named: where it really
        // is, behind a symbolic link (the file's or a folder's).
        let (found, via_link) = match search(path) {
            Some(f) => (Some(f), false),
            None => match links.target(path) {
                Some(target) => (search(&target), true),
                None => (None, false),
            },
        };
        let binding = match found {
            None => Binding::None,
            Some((found, rule)) => {
                let slot =
                    *by_path
                        .entry(found.clone())
                        .or_insert_with(|| match read_table(&found) {
                            Ok(t) => Some(dai.push_table(Arc::new(t))),
                            Err(e) => {
                                errors.push(format!("{}: {e}", found.display()));
                                None
                            }
                        });
                match slot {
                    None => Binding::None,
                    Some(t) if dai.tables[t].kind == Kind::Yaml => Binding::Record(t),
                    // A csv's rows start at the first of the media's files its
                    // name fits — not the first one it won, since a file before
                    // it may have been claimed by its own yaml and still be a
                    // row of the csv.
                    Some(t) => Binding::Rows {
                        table: t,
                        first_file: *first_of.entry(t).or_insert_with(|| {
                            let key = rule.dai_key(stem_of(&found)).unwrap_or("");
                            let fits = |p: &Path| {
                                rule.media_key(stem_of(p))
                                    .is_some_and(|s| affinity(s, key).is_some())
                            };
                            paths[..k]
                                .iter()
                                .position(|p| {
                                    fits(p) || via_link && links.target(p).is_some_and(|t| fits(&t))
                                })
                                .unwrap_or(k)
                        }),
                    },
                }
            }
        };
        changed |= binding != Binding::None;
        dai.bind(k, binding);
        if changed && dai.pending > 0 && published.is_none_or(|at| at.elapsed() >= PUBLISH_EVERY) {
            if !progress(&dai) {
                return Loaded { dai: None, errors };
            }
            published = Some(std::time::Instant::now());
            changed = false;
        }
    }
    let dai = (!dai.tables.is_empty()).then_some(dai);
    Loaded { dai, errors }
}

/// Where media files really are, for a lookup that found nothing where they
/// are named — which is the usual case, so it must cost next to nothing on a
/// network mount. A folder is listed once (its entries' link flags come with
/// the listing, no `lstat` per file), resolved once, and each link target is
/// resolved once however often it is asked for.
#[derive(Default)]
struct Links {
    /// Each folder's real path (`None`: it can't be resolved).
    dirs: HashMap<PathBuf, Option<PathBuf>>,
    /// Each folder's entries that are symbolic links, by name.
    links_in: HashMap<PathBuf, std::collections::HashSet<std::ffi::OsString>>,
    /// Each file asked about: where it really is (`None`: where it is named).
    targets: HashMap<PathBuf, Option<PathBuf>>,
    /// File-system calls made, for the tests.
    #[cfg(test)]
    calls: usize,
}

impl Links {
    /// `path` with every symbolic link resolved (the file's own, or a folder's
    /// on the way), or `None` when that is where it already is — or it can't
    /// be resolved.
    fn target(&mut self, path: &Path) -> Option<PathBuf> {
        if let Some(t) = self.targets.get(path) {
            return t.clone();
        }
        let t = self.resolve(path);
        self.targets.insert(path.to_path_buf(), t.clone());
        t
    }

    fn resolve(&mut self, path: &Path) -> Option<PathBuf> {
        let dir = dai_dir(path);
        let name = path.file_name()?;
        if !self.links_in.contains_key(&dir) {
            #[cfg(test)]
            {
                self.calls += 1;
            }
            let links = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_symlink()))
                        .map(|e| e.file_name())
                        .collect()
                })
                .unwrap_or_default();
            self.links_in.insert(dir.clone(), links);
        }
        let real = if self.links_in[&dir].contains(name) {
            #[cfg(test)]
            {
                self.calls += 1;
            }
            std::fs::canonicalize(path).ok()?
        } else {
            if !self.dirs.contains_key(&dir) {
                #[cfg(test)]
                {
                    self.calls += 1;
                }
                self.dirs
                    .insert(dir.clone(), std::fs::canonicalize(&dir).ok());
            }
            let real_dir = self.dirs[&dir].clone()?;
            // A relative folder is no link: compare it made absolute
            // (lexically, no file-system call).
            if real_dir == dir || std::path::absolute(&dir).is_ok_and(|a| a == real_dir) {
                return None;
            }
            real_dir.join(name)
        };
        (real != path).then_some(real)
    }
}

/// How often a lookup in progress hands over what it has read.
const PUBLISH_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// The directory a media file's DAI is looked for in: its own. A bare file
/// name (`cim seq.tif`, run from the file's folder) has the **empty** path as
/// parent, which can't be listed — that is the working directory.
fn dai_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// A file's stem as text (empty when it has none, or isn't UTF-8).
fn stem_of(path: &Path) -> &str {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("")
}

/// `name` without the ASCII `prefix`, compared case-insensitively.
fn strip_prefix_ci<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let at = prefix.len();
    (name.is_char_boundary(at) && name[..at].eq_ignore_ascii_case(prefix)).then(|| &name[at..])
}

/// Where a media file's DAI may be, and which part of the two names is compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Rule {
    /// In the file's own folder, whole names compared.
    Beside,
    /// `<folder>/img_<name>.ext` → `<folder>/../DAI/dai_<name>.csv`: the `img_`
    /// and `dai_` prefixes are set aside and the rest compared as `Beside`
    /// compares whole names — so `dai_car.csv` also covers a run of
    /// `img_car_0001.tif`, … as `car.csv` beside it would.
    Sibling,
}

impl Rule {
    const MEDIA_PREFIX: &str = "img_";
    const DAI_PREFIX: &str = "dai_";
    const DAI_FOLDER: &str = "DAI";

    fn dir(self, path: &Path) -> PathBuf {
        let own = dai_dir(path);
        match self {
            Rule::Beside => own,
            Rule::Sibling => match own.parent() {
                Some(d) if !d.as_os_str().is_empty() => d.join(Self::DAI_FOLDER),
                // `.` (a bare file name) or a root: go up lexically.
                _ => own.join("..").join(Self::DAI_FOLDER),
            },
        }
    }

    /// The part of a media stem this rule compares (`None`: the rule doesn't
    /// apply to it).
    fn media_key(self, stem: &str) -> Option<&str> {
        match self {
            Rule::Beside => Some(stem),
            Rule::Sibling => strip_prefix_ci(stem, Self::MEDIA_PREFIX).filter(|s| !s.is_empty()),
        }
    }

    /// The part of a DAI stem this rule compares (`None`: not a candidate).
    fn dai_key(self, stem: &str) -> Option<&str> {
        match self {
            Rule::Beside => Some(stem),
            Rule::Sibling => strip_prefix_ci(stem, Self::DAI_PREFIX).filter(|s| !s.is_empty()),
        }
    }
}

/// The DAI files (csv / yaml) in `dir`; an unreadable directory has none.
fn list_dai(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| Kind::of(p).is_some() && p.is_file())
        .collect();
    out.sort(); // deterministic tie-breaks
    out
}

/// The files of `folder` a `--dai FOLDER` reads ([`named_dai`]), sorted.
fn folder_dai(folder: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| named_dai(p) && p.is_file())
        .collect();
    out.sort();
    out
}

fn read_table(path: &Path) -> Result<Table, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = decode_text(&bytes);
    match Kind::of(path) {
        Some(Kind::Csv) => Table::parse_csv(path.to_path_buf(), &text),
        Some(Kind::Yaml) => Table::parse_yaml(path.to_path_buf(), &text),
        // An extension `proprietary.yaml` lists but cim doesn't know: a csv
        // when it reads as one, else a yaml.
        None => Table::parse_csv(path.to_path_buf(), &text)
            .or_else(|_| Table::parse_yaml(path.to_path_buf(), &text)),
    }
}

/// The name components of a file stem, lower-cased: split on `_ - . space` and
/// at letter→digit / digit→letter changes (`seqA00012` → `seqa`, `00012`).
fn components(stem: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in stem.chars() {
        if matches!(c, '_' | '-' | '.' | ' ') {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some(prev) = cur.chars().last() {
            if prev.is_ascii_digit() != c.is_ascii_digit() {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// How well a DAI file named `dai` fits a media file named `media` (both stems),
/// higher is better; `None` = unrelated. Same name beats a DAI name that is a
/// component prefix of the media's (longer prefix better), which beats a media
/// name that is a prefix of the DAI's (shorter DAI name better). Anything else
/// — `seqA_1` against `seqA_2` — doesn't match.
///
/// A DAI name may carry a `_dai` tag (`seqA.tif` → `seqA_dai.csv`), which is
/// set aside before comparing: such a file counts as the same name, ranked just
/// under an untagged one. Below those ranks a processed version of an
/// acquisition reading the DAI of its **raw** one — `seq.versionA.tif` →
/// `seq.raw.csv` (or `seq.raw_dai.csv`), the last dotted part of the media's
/// name replaced by `raw`.
fn affinity(media: &str, dai: &str) -> Option<(u8, isize)> {
    let (core, tagged) = dai_core(dai);
    let (a, b) = (components(media), components(core));
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        return Some((3, if tagged { -1 } else { 0 }));
    }
    if let (Some((base, _)), Some((dai_base, tag))) =
        (media.rsplit_once('.'), core.rsplit_once('.'))
    {
        if tag.eq_ignore_ascii_case("raw")
            && !base.is_empty()
            && base.eq_ignore_ascii_case(dai_base)
        {
            return Some((3, -2));
        }
    }
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if common == b.len() {
        Some((2, common as isize))
    } else if common == a.len() {
        Some((1, -(b.len() as isize)))
    } else {
        None
    }
}

/// A DAI file name with its `_dai` tag set aside, and whether it had one.
fn dai_core(dai: &str) -> (&str, bool) {
    match dai
        .len()
        .checked_sub(4)
        .filter(|&at| dai.is_char_boundary(at))
    {
        Some(at) if at > 0 && dai[at..].eq_ignore_ascii_case("_dai") => (&dai[..at], true),
        _ => (dai, false),
    }
}

/// The first name component of a stem (see `components`), or `None` for one
/// with none.
fn first_component(stem: &str) -> Option<String> {
    components(stem).into_iter().next()
}

/// A directory's DAI files (sorted), bucketed by the first name component of
/// each (tag set aside). Every rule `affinity` accepts needs the two names'
/// first components to agree — equal names, a component prefix either way,
/// or the same base before `.raw` — so a media file is only ever compared with
/// its own bucket. Comparing it with every file instead made a folder of
/// per-image yamls quadratic: 10k images against 10k yamls, each pair splitting
/// both names into fresh strings.
struct Listing {
    files: Vec<PathBuf>,
    by_first: HashMap<String, Vec<usize>>,
    rule: Rule,
}

impl Listing {
    fn new(files: Vec<PathBuf>, rule: Rule) -> Listing {
        let mut by_first: HashMap<String, Vec<usize>> = HashMap::new();
        for (k, f) in files.iter().enumerate() {
            let first = rule
                .dai_key(stem_of(f))
                .and_then(|s| first_component(dai_core(s).0));
            if let Some(first) = first {
                by_first.entry(first).or_default().push(k); // stays sorted
            }
        }
        Listing {
            files,
            by_first,
            rule,
        }
    }
}

/// The best DAI file for the media file `path` among `candidates`.
fn best_match(path: &Path, candidates: &Listing, sequence: bool) -> Option<PathBuf> {
    let rule = candidates.rule;
    let stem = rule.media_key(path.file_stem()?.to_str()?)?;
    let bucket = candidates.by_first.get(&first_component(stem)?)?;
    let preferred = if sequence { Kind::Csv } else { Kind::Yaml };
    bucket
        .iter()
        .map(|&k| &candidates.files[k])
        .filter(|c| c.as_path() != path)
        .filter_map(|c| {
            let score = affinity(stem, rule.dai_key(c.file_stem()?.to_str()?)?)?;
            Some(((score, Kind::of(c) == Some(preferred)), c))
        })
        // `max_by_key` keeps the last of equals; candidates are sorted, so
        // reverse to keep the first.
        .rev()
        .max_by_key(|(key, _)| *key)
        .map(|(_, c)| c.clone())
}

/// Values that mean "nothing" in a categorical column — compared without
/// surrounding quotes and case — which sit at the bottom of its axis, under
/// the rest in alphabetical order.
const NULL_CATEGORIES: [&str; 6] = ["NONE", "0", "FAUX", "FALSE", "AUCUNE", "NON"];

/// Whether `s` is one of [`NULL_CATEGORIES`], quoted (`'NONE'`) or not.
pub fn is_null_category(s: &str) -> bool {
    let t = s.trim();
    let t = ['\'', '"']
        .iter()
        .find_map(|&q| t.strip_prefix(q).and_then(|t| t.strip_suffix(q)))
        .unwrap_or(t);
    NULL_CATEGORIES.iter().any(|n| t.eq_ignore_ascii_case(n))
}

/// A text column's categories in axis order: the distinct values sorted
/// alphabetically (case aside), the "nothing" ones ([`is_null_category`])
/// first, at 0.
pub fn categories<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut cats: Vec<String> = values
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    cats.sort_by_key(|c| (!is_null_category(c), c.to_lowercase(), c.clone()));
    cats
}

/// `names` that match `query` ([`fuzzy_score`]), best first, as `(score,
/// index)`; ties keep the names' own order.
pub fn fuzzy_rank<'a>(query: &str, names: impl IntoIterator<Item = &'a str>) -> Vec<(i32, usize)> {
    let mut hits: Vec<(i32, usize)> = names
        .into_iter()
        .enumerate()
        .filter_map(|(k, n)| Some((fuzzy_score(query, n)?, k)))
        .collect();
    hits.sort_by_key(|&(score, k)| (std::cmp::Reverse(score), k));
    hits
}

/// Fuzzy match of a typed `query` against a column `name`, case-insensitive:
/// every query character must appear in order. Higher is better — consecutive
/// runs, word starts (after `_ . - space` or a lower→upper change) and an early
/// first hit score up, gaps score down (the best alignment counts, not the
/// leftmost). `None` = no match; an empty query
/// matches everything equally.
pub fn fuzzy_score(query: &str, name: &str) -> Option<i32> {
    let q: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if q.is_empty() {
        return Some(0);
    }
    let n: Vec<char> = name.chars().collect();
    let lower: Vec<char> = n
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let bonus = |i: usize| {
        let word_start = i == 0
            || matches!(n[i - 1], '_' | '.' | '-' | ' ')
            || (n[i - 1].is_lowercase() && n[i].is_uppercase());
        1 + if word_start { 8 } else { 0 }
    };
    // best[i]: the best score of the query so far with its last character
    // matched at name position `i` — the best *alignment*, not the leftmost,
    // so `roll` finds the trailing `_roll` rather than scattered letters.
    const NO: i32 = i32::MIN / 2;
    let mut best: Vec<i32> = (0..n.len())
        .map(|i| {
            if lower[i] == q[0] {
                bonus(i) - i.min(3) as i32
            } else {
                NO
            }
        })
        .collect();
    for &qc in &q[1..] {
        let mut next = vec![NO; n.len()];
        for i in 1..n.len() {
            if lower[i] != qc {
                continue;
            }
            // Only from a position the query so far really matched at: `NO`
            // plus a bonus is still no match.
            let run = (best[i - 1] > NO).then(|| best[i - 1] + 8);
            let gap = (0..i - 1)
                .filter(|&j| best[j] > NO)
                .map(|j| best[j] - (i - j - 1).min(5) as i32)
                .max();
            if let Some(prev) = run.max(gap) {
                next[i] = prev + bonus(i);
            }
        }
        best = next;
    }
    best.into_iter().max().filter(|&b| b > NO)
}

/// Bind one DAI file the user named (`--dai N=PATH`) to the whole media made
/// of `paths`, instead of looking for one by name: a csv's rows are the
/// media's frames from the first (row `k` = frame `k`, across all its files),
/// a yaml describes every frame. Unlike the automatic lookup, a file that
/// can't be read is always reported — it was asked for.
///
/// A numbered token (`seq_%05u.csv,1,40`) names one DAI file per media file,
/// in order: file `k` of the run describes the media's file `k` ([`load_run`]).
pub fn load_file(dai: &Path, paths: &[PathBuf]) -> Loaded {
    if let Some(files) = dai.to_str().and_then(crate::cli::expand_sequence_token) {
        return load_run(&files, paths);
    }
    match read_table(dai) {
        Ok(t) => Loaded {
            dai: Some(Dai::of_table(paths, t)),
            errors: Vec::new(),
        },
        Err(e) => Loaded {
            dai: None,
            errors: vec![format!("{}: {e}", dai.display())],
        },
    }
}

/// A run of DAI files named by the user (`--dai seq_%05u.csv,1,40`), bound in
/// order to the media's files: a csv's rows are its file's pages, a yaml
/// describes all of them. Media files past the run have none; each file that
/// can't be read is reported, and leaves its media file without DAI.
fn load_run(dai: &[PathBuf], paths: &[PathBuf]) -> Loaded {
    let mut tables = Vec::new();
    let mut errors = Vec::new();
    let mut files = vec![Binding::None; paths.len().max(1)];
    for (k, (slot, f)) in files.iter_mut().zip(dai).enumerate() {
        match read_table(f) {
            Ok(t) => {
                let table = tables.len();
                *slot = match t.kind {
                    Kind::Yaml => Binding::Record(table),
                    Kind::Csv => Binding::Rows {
                        table,
                        first_file: k,
                    },
                };
                tables.push(t);
            }
            Err(e) => errors.push(format!("{}: {e}", f.display())),
        }
    }
    let dai = (!tables.is_empty()).then(|| Dai::new(paths.to_vec(), files, tables));
    Loaded { dai, errors }
}

/// Whether `path` is named like a DAI file (`.csv`, `.yaml`/`.yml`,
/// `.dai`/`.dai2`).
pub fn is_dai_file(path: &Path) -> bool {
    Kind::of(path).is_some()
}

/// Whether `path` is a DAI file the user names: one of `proprietary.yaml`'s
/// `dai.extensions` when it lists any, else [`is_dai_file`] — what `--dai`
/// completes to and what a `--dai FOLDER` reads.
pub fn named_dai(path: &Path) -> bool {
    let exts = &crate::proprietary::get().dai_extensions;
    match exts.is_empty() {
        true => is_dai_file(path),
        false => crate::proprietary::has_extension(path, exts),
    }
}

/// A DAI lookup for one pane's files.
pub struct LoadJob {
    pub paths: Vec<PathBuf>,
    pub sequence: bool,
    /// The DAI files named by the user, used instead of the lookup by name.
    pub named: Vec<PathBuf>,
    /// The file to read first: the one holding the frame on screen.
    pub start: usize,
    /// Where the lookup leaves what it has read so far. The lookup stops once
    /// it is the only holder (the app asked again, or the pane closed).
    pub progress: Arc<Progress>,
}

/// A lookup in progress, shared between the DAI thread and the app.
#[derive(Default)]
pub struct Progress {
    /// The latest snapshot not yet taken by the app.
    partial: std::sync::Mutex<Option<Arc<Dai>>>,
    /// Files looked at, of `total`.
    pub done: std::sync::atomic::AtomicUsize,
    pub total: std::sync::atomic::AtomicUsize,
}

impl Progress {
    /// The newest snapshot since the last call, if any.
    pub fn take(&self) -> Option<Arc<Dai>> {
        self.partial.lock().unwrap().take()
    }
}

/// A finished DAI lookup.
pub struct DaiDone {
    pub dai: Option<Arc<Dai>>,
    pub errors: Vec<String>,
    /// How many of the files named were not read, nothing joining them.
    pub ignored: usize,
}

/// The single worker thread that finds and parses DAI files.
pub type DaiLoader = KeyedWorker<LoadJob, DaiDone>;

/// How many media's DAI lookups run at once: they wait on the file system
/// (a folder of thousands of small files, often over the network) more than
/// they compute, and one queue made a media wait for every one before it.
const LOOKUPS_AT_ONCE: usize = 4;

/// Start the DAI threads; `ctx` is woken when a lookup lands, or has more to
/// show.
pub fn loader(ctx: eframe::egui::Context) -> DaiLoader {
    use std::sync::atomic::Ordering;
    let wake = ctx.clone();
    KeyedWorker::pool(ctx, LOOKUPS_AT_ONCE, move |job: LoadJob| {
        let progress = &job.progress;
        progress.total.store(job.paths.len(), Ordering::Relaxed);
        // A plugin's first: finding or joining it in a way of its own.
        let expanded: Vec<PathBuf> = job
            .named
            .iter()
            .flat_map(|f| {
                let run = f.to_str().and_then(crate::cli::expand_sequence_token);
                run.unwrap_or_else(|| vec![f.clone()])
            })
            .collect();
        let (table, mut failed) = crate::plugins::dai_table(&job.paths, &expanded, job.sequence);
        if let Some(t) = table {
            return DaiDone {
                dai: Some(Arc::new(Dai::of_table(&job.paths, t))),
                errors: failed,
                ignored: 0,
            };
        }
        // Joining several is a plugin's work: without one, the first is read.
        let named = job.named.first();
        let folder = named.map(PathBuf::as_path).filter(|f| f.is_dir());
        let Loaded { dai, errors } = match named {
            Some(f) if folder.is_none() => load_file(f, &job.paths),
            _ => load_in(&job.paths, job.sequence, job.start, folder, &mut |dai| {
                if Arc::strong_count(progress) <= 1 {
                    return false;
                }
                progress
                    .done
                    .store(dai.paths.len() - dai.pending, Ordering::Relaxed);
                *progress.partial.lock().unwrap() = Some(Arc::new(dai.snapshot()));
                wake.request_repaint();
                true
            }),
        };
        failed.extend(errors);
        DaiDone {
            dai: dai.map(Arc::new),
            errors: failed,
            ignored: job.named.len().saturating_sub(1),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{fixture_dir, write_multipage_tiff_u16, write_png_run};

    #[test]
    fn csv_skips_the_free_form_header() {
        let text = "Acquisition report\nOperator: someone\n\n\
                    frame;camRotation;label;ok\n\
                    0;0,5;\"a;b\";true\n\
                    1;NaN;;false\n\
                    2;1.25\n";
        let t = Table::parse_csv("x.csv".into(), text).unwrap();
        assert_eq!(t.columns, ["frame", "camRotation", "label", "ok"]);
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.rows[0][1], Value::Float(0.5)); // decimal comma
        assert_eq!(t.rows[0][2], Value::Text("a;b".into())); // quoted separator
        assert_eq!(t.rows[0][3], Value::Text("true".into())); // no booleans
        assert!(t.rows[1][1].as_f64().unwrap().is_nan());
        assert_eq!(t.rows[1][2], Value::Empty);
        assert_eq!(t.rows[2][1], Value::Float(1.25));
        assert_eq!(t.rows[2][3], Value::Empty); // short row padded
        assert_eq!(t.rotation_col, Some(1));
        assert!(Table::parse_csv("x.csv".into(), "no separators\nhere").is_err());
        // The names come from `proprietary.yaml` (test stand-ins here), tried
        // in order, case-insensitively.
        let old = Table::parse_csv("x.csv".into(), "a;camRotationOld\n1;2\n").unwrap();
        assert_eq!(old.rotation_col, Some(1));
        let both = Table::parse_csv("x.csv".into(), "camRotationOld;camRotation\n1;2\n").unwrap();
        assert_eq!(both.rotation_col, Some(1));
    }

    /// A preamble line holding a `;` isn't taken for the column names: the
    /// header is the first line as wide as the data.
    #[test]
    fn csv_header_skips_a_preamble_with_semicolons() {
        let text =
            "Date;2024-05-01\nOperator;someone;x\na;camRotation;c;d\n1;0,5;3;9\n2;0,25;;\n3;1;4;9\n";
        let t = Table::parse_csv("x.csv".into(), text).unwrap();
        assert_eq!(t.columns, ["a", "camRotation", "c", "d"]);
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.rotation_col, Some(1));
        let case = Table::parse_csv("x.csv".into(), "x; CAMROTATION \n1;2\n").unwrap();
        assert_eq!(case.rotation_col, Some(1));
    }

    #[test]
    fn text_decodes_whatever_the_encoding() {
        let s = "a;é\n";
        let utf16le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(s.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode_text(&utf16le), s);
        let no_bom: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode_text(&no_bom), s);
        let be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain(s.encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode_text(&be), s);
        assert_eq!(decode_text(b"\xEF\xBB\xBFa;b"), "a;b");
        assert_eq!(decode_text(b"a;\xE9"), "a;é"); // Latin-1
    }

    /// Structure past the subset (a list of mappings, a block scalar) skips
    /// those lines instead of failing the file, so its other keys still load.
    #[test]
    fn yaml_beyond_the_subset_keeps_the_rest() {
        let text = "\
cam:
  roll: 0.25
points:
  - x: 1
    y: 2
  - x: 3
    y: 4
note: |
  free text
  over lines
after: 7
";
        let t = Table::parse_yaml("x.dai2".into(), text).unwrap();
        let get = |k: &str| t.columns.iter().position(|c| c == k).map(|c| &t.rows[0][c]);
        assert_eq!(get("cam.roll"), Some(&Value::Float(0.25)));
        assert_eq!(get("after"), Some(&Value::Int(7)));
        assert_eq!(
            t.rotation_col,
            t.columns.iter().position(|c| c == "cam.roll")
        );
    }

    #[test]
    fn yaml_flattens_a_nested_record() {
        let text = "# per-image record\n---\n\
                    cam:\n  roll: -0.25  # radians\n\
                    name: \"img #1\"\n\
                    camera:\n  model: X1\n  gain: 3\n\
                    tags:\n  - a\n  - b\n\
                    missing: ~\n";
        let t = Table::parse_yaml("x.yaml".into(), text).unwrap();
        let get = |k: &str| &t.rows[0][t.columns.iter().position(|c| c == k).unwrap()];
        assert_eq!(get("cam.roll"), &Value::Float(-0.25));
        assert_eq!(
            t.rotation_col,
            t.columns.iter().position(|c| c == "cam.roll")
        );
        assert_eq!(get("name"), &Value::Text("img #1".into()));
        assert_eq!(get("camera.model"), &Value::Text("X1".into()));
        assert_eq!(get("camera.gain"), &Value::Int(3));
        assert_eq!(get("tags"), &Value::Text("[a, b]".into()));
        assert_eq!(get("missing"), &Value::Empty);
        assert!(Table::parse_yaml("x.yaml".into(), "just text").is_err());
    }

    #[test]
    fn columns_are_typed_and_merged_across_files() {
        let t = Table::parse_csv(
            "a.csv".into(),
            "i;f;s;flag;none\n1;1;x;0;\n2;2,5;3;1;\n;NaN;;1;\n",
        )
        .unwrap();
        let u = Table::parse_csv("b.csv".into(), "i;extra\n3;7\n").unwrap();
        let dai = Dai::new(vec![], vec![], vec![t, u]);
        let ty: Vec<(&str, ColType)> = dai
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c.ty))
            .collect();
        assert_eq!(
            ty,
            [
                ("i", ColType::Int),
                ("f", ColType::Float), // an int and a float (and NaN) → float
                ("s", ColType::Text),
                ("flag", ColType::Int), // 0/1 stays an int, never a boolean
                ("none", ColType::Empty),
                ("extra", ColType::Int),
            ]
        );
        assert_eq!(dai.columns[0].in_table, [Some(0), Some(0)]);
        assert_eq!(dai.columns[5].in_table, [None, Some(1)]);
    }

    #[test]
    fn fuzzy_search_ranks_word_starts_and_runs() {
        assert!(fuzzy_score("crt", "camRotation").is_some());
        assert!(fuzzy_score("xyz", "camRotation").is_none());
        assert!(fuzzy_score("rq", "camRotation").is_none()); // `r` matches, `q` never does
        assert!(fuzzy_score("ab", "ba").is_none()); // order matters
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        // Contiguous / word-start hits beat scattered ones.
        let a = fuzzy_score("roll", "cam_absolute_orient_roll").unwrap();
        let b = fuzzy_score("roll", "rate_of_lateral_lift").unwrap();
        assert!(a > b, "{a} vs {b}");
        let c = fuzzy_score("rot", "camRotation").unwrap();
        let d = fuzzy_score("rot", "dummy_error_offset").unwrap();
        assert!(c > d, "{c} vs {d}");
        assert!(fuzzy_score("ROLL", "cam_absolute_orient_roll").is_some());
    }

    #[test]
    fn floats_display_compactly() {
        assert_eq!(fmt_float(0.5), "0.5");
        assert_eq!(fmt_float(2.0), "2");
        assert_eq!(fmt_float(1.0 / 3.0), "0.333333");
        assert_eq!(fmt_float(1.5e-7), "1.5000e-7");
        assert_eq!(fmt_float(f64::NAN), "NaN");
    }

    /// A file opened by its bare name looks in the working directory: its
    /// parent is the empty path, which `read_dir` refuses — so DAI was silently
    /// never found for `cim seq.tif` run from the file's own folder.
    #[test]
    fn a_bare_file_name_looks_in_the_working_directory() {
        assert_eq!(dai_dir(Path::new("seq.tif")), Path::new("."));
        assert_eq!(dai_dir(Path::new("d/seq.tif")), Path::new("d"));
        assert_eq!(dai_dir(Path::new("/seq.tif")), Path::new("/"));
        assert!(std::fs::read_dir(dai_dir(Path::new("seq.tif"))).is_ok());
    }

    #[test]
    fn names_match_by_common_components() {
        assert_eq!(affinity("seqA", "seqA"), Some((3, 0)));
        assert!(affinity("seqA_variation", "seqA").is_some());
        assert!(affinity("seqA", "seqA_dai").is_some());
        assert!(affinity("seqA00012", "seqA").is_some());
        assert_eq!(affinity("seqA_1", "seqA_2"), None);
        assert_eq!(affinity("seqA", "seqB"), None);
        // A processed version reads its raw acquisition's DAI.
        assert_eq!(affinity("seq.versionA", "seq.raw"), Some((3, -2)));
        assert_eq!(affinity("seq_1.VersionB", "seq_1.RAW"), Some((3, -2)));
        assert_eq!(affinity("seq.versionA", "seq.raw_dai"), Some((3, -2)));
        // A `_dai` tag counts as the same name, just under an untagged one.
        assert_eq!(affinity("seqA", "seqA_dai"), Some((3, -1)));
        assert_eq!(affinity("seqA", "seqA_DAI"), Some((3, -1)));
        assert!(affinity("seqA", "seqA_dai") < affinity("seqA", "seqA"));
        assert!(affinity("seqA", "seqA_dai") > affinity("seqA", "seqA_other"));
        assert!(affinity("seqA_variation", "seqA_dai").is_some());
        assert_eq!(affinity("seqB", "seqA_dai"), None);
        assert_eq!(affinity("x", "_dai"), None);
        let tagged: Vec<PathBuf> = ["d/seqA_dai.csv", "d/seqA_x.csv", "d/img.dai", "d/pic.dai2"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(
            best_match(
                Path::new("d/seqA.tif"),
                &Listing::new(tagged.clone(), Rule::Beside),
                true
            )
            .unwrap(),
            Path::new("d/seqA_dai.csv")
        );
        assert_eq!(
            best_match(
                Path::new("d/img.png"),
                &Listing::new(tagged.clone(), Rule::Beside),
                false
            )
            .unwrap(),
            Path::new("d/img.dai")
        );
        assert_eq!(
            best_match(
                Path::new("d/pic.png"),
                &Listing::new(tagged.clone(), Rule::Beside),
                false
            )
            .unwrap(),
            Path::new("d/pic.dai2")
        );
        assert_eq!(affinity("seq.versionA", "other.raw"), None);
        assert!(affinity("seq.versionA", "seq.raw") < affinity("seq.versionA", "seq.versionA"));
        assert!(affinity("seq.versionA", "seq.raw") > affinity("seq.versionA", "seq"));
        let raw: Vec<PathBuf> = ["d/seq.csv", "d/seq.raw.csv", "d/seq.versionB.csv"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(
            best_match(
                Path::new("d/seq.versionA.tif"),
                &Listing::new(raw.clone(), Rule::Beside),
                true
            )
            .unwrap(),
            Path::new("d/seq.raw.csv")
        );
        let c: Vec<PathBuf> = [
            "d/seqA.csv",
            "d/seqA.yaml",
            "d/seqA_variation.csv",
            "d/seqB.csv",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let pick = |p: &str, seq| {
            best_match(Path::new(p), &Listing::new(c.clone(), Rule::Beside), seq).unwrap()
        };
        assert_eq!(
            pick("d/seqA_variation.tif", true),
            Path::new("d/seqA_variation.csv")
        );
        assert_eq!(pick("d/seqA.tif", true), Path::new("d/seqA.csv"));
        assert_eq!(pick("d/seqA.tif", false), Path::new("d/seqA.yaml"));
        assert_eq!(pick("d/seqA_other.tif", true), Path::new("d/seqA.csv"));
        assert!(best_match(
            Path::new("d/seqC.tif"),
            &Listing::new(c.clone(), Rule::Beside),
            true
        )
        .is_none());
    }

    /// One csv beside a multi-page TIFF gives each page its own row.
    #[test]
    fn a_tiff_sequence_reads_its_csv_rows() {
        let dir = fixture_dir("dai_tiff");
        let tif = dir.join("seqA_variation.tif");
        write_multipage_tiff_u16(&tif, &[[4, 4]; 3]);
        std::fs::write(
            dir.join("seqA.csv"),
            "header\ncamRotation;x\n0;a\n1,5;b\n;c\n",
        )
        .unwrap();
        let media = crate::media::load(&tif).unwrap();
        let dai = load(std::slice::from_ref(&tif), true).dai.unwrap();
        assert!(dai.has_rotation(None));
        assert_eq!(dai.rotation_deg(&media, 0, None), Some(0.0));
        assert_eq!(
            dai.rotation_deg(&media, 1, None),
            Some(1.5f64.to_degrees() as f32)
        );
        assert_eq!(dai.rotation_deg(&media, 2, None), None); // empty cell
        assert_eq!(dai.rotation_deg(&media, 9, None), None); // no such row
        assert_eq!(dai.rotation_name(), Some("camRotation"));
    }

    /// A column picked by name is the rotation in place of the default one —
    /// any numeric column, with or without a default rotation column.
    #[test]
    fn a_picked_column_is_the_rotation() {
        let dir = fixture_dir("dai_pick");
        let tif = dir.join("seq.tif");
        write_multipage_tiff_u16(&tif, &[[4, 4]; 2]);
        std::fs::write(
            dir.join("seq.csv"),
            "camRotation;yaw;label\n0;0,5;a\n1;2;b\n",
        )
        .unwrap();
        let media = crate::media::load(&tif).unwrap();
        let dai = load(std::slice::from_ref(&tif), true).dai.unwrap();
        let deg = |r: f64| Some(r.to_degrees() as f32);
        assert_eq!(dai.rotation_deg(&media, 1, None), deg(1.0));
        assert_eq!(dai.rotation_deg(&media, 1, Some("yaw")), deg(2.0));
        assert_eq!(dai.rotation_deg(&media, 0, Some("yaw")), deg(0.5));
        assert_eq!(dai.rotation_deg(&media, 0, Some("label")), None); // text
        assert!(dai.has_rotation(Some("yaw")));
        assert!(!dai.has_rotation(Some("gone")));
        assert_eq!(dai.rotation_deg(&media, 0, Some("gone")), None);
    }

    /// `<folder>/img_<name>` reads `<folder>/../DAI/dai_<name>.csv` when
    /// nothing beside it matches: one TIFF, a numbered run sharing one csv, a
    /// bare file name, and a file without the `img_` prefix never looking.
    #[test]
    fn img_files_read_the_sibling_dai_folder() {
        let root = fixture_dir("dai_sibling");
        let (shots, dais) = (root.join("shots"), root.join("DAI"));
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::create_dir_all(&dais).unwrap();
        let csv = |name: &str, rows: &[&str]| {
            let body: String = rows.iter().map(|r| format!("{r};\n")).collect();
            std::fs::write(dais.join(name), format!("camRotation;\n{body}")).unwrap();
        };
        let deg = |r: f64| Some(r.to_degrees() as f32);

        let tif = shots.join("img_car.tif");
        write_multipage_tiff_u16(&tif, &[[4, 4]; 2]);
        csv("dai_car.csv", &["0.5", "0.25"]);
        csv("dai_bus.csv", &["9"]);
        let media = crate::media::load(&tif).unwrap();
        let dai = load(std::slice::from_ref(&tif), true).dai.unwrap();
        assert_eq!(dai.tables[0].path, dais.join("dai_car.csv"));
        assert_eq!(dai.rotation_deg(&media, 1, None), deg(0.25));

        // A run of `img_run_k` files, one `dai_run.csv` for all of them.
        let files: Vec<PathBuf> = write_png_run(&shots, 3, 4, 4)
            .into_iter()
            .enumerate()
            .map(|(k, f)| {
                let to = shots.join(format!("img_run_{k:03}.png"));
                std::fs::rename(&f, &to).unwrap();
                to
            })
            .collect();
        csv("dai_run.csv", &["0", "0.1", "0.2"]);
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let dai = load(&files, true).dai.unwrap();
        for f in 0..3 {
            assert_eq!(
                dai.rotation_deg(&media, f, None),
                deg(f as f64 * 0.1),
                "frame {f}"
            );
        }

        // A DAI file beside the image comes first.
        std::fs::write(shots.join("img_car.csv"), "camRotation;\n1;\n2;\n").unwrap();
        let dai = load(std::slice::from_ref(&tif), true).dai.unwrap();
        assert_eq!(dai.tables[0].path, shots.join("img_car.csv"));

        // Only `img_` files look there.
        let plain = shots.join("car.tif");
        write_multipage_tiff_u16(&plain, &[[4, 4]; 1]);
        assert!(load(&[plain], true).dai.is_none());

        // A bare file name (run from its own folder) goes up from `.`.
        assert_eq!(
            Rule::Sibling.dir(Path::new("img_car.tif")),
            Path::new("./../DAI")
        );
        assert_eq!(
            Rule::Sibling.dir(Path::new("a/b/img_car.tif")),
            Path::new("a/DAI")
        );
    }

    /// A media file that is a symbolic link reads the DAI beside its target
    /// when there is none beside the link — and only then.
    #[cfg(unix)]
    #[test]
    fn a_linked_file_reads_the_dai_beside_its_target() {
        use std::os::unix::fs::symlink;
        let root = fixture_dir("dai_link");
        let (real, links) = (root.join("real"), root.join("links"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&links).unwrap();
        let tif = real.join("acq.tif");
        write_multipage_tiff_u16(&tif, &[[4, 4]; 2]);
        std::fs::write(real.join("acq.csv"), "camRotation;\n0.5;\n0.25;\n").unwrap();
        let link = links.join("seq.tif");
        symlink(&tif, &link).unwrap();
        let dai = load(std::slice::from_ref(&link), true).dai.unwrap();
        assert_eq!(
            dai.tables[0].path,
            std::fs::canonicalize(real.join("acq.csv")).unwrap()
        );

        // A run of links, one csv beside their targets for all of them.
        let files: Vec<PathBuf> = write_png_run(&real, 3, 4, 4)
            .into_iter()
            .enumerate()
            .map(|(k, f)| {
                let to = real.join(format!("run_{k:03}.png"));
                std::fs::rename(&f, &to).unwrap();
                let l = links.join(format!("shot_{k:03}.png"));
                symlink(&to, &l).unwrap();
                l
            })
            .collect();
        std::fs::write(real.join("run.csv"), "camRotation;\n0;\n0.1;\n0.2;\n").unwrap();
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        // Starting from the last file: the rows still count from the first.
        let dai = load_with(&files, true, 2, &mut |_| true).dai.unwrap();
        for f in 0..3 {
            let want = Some((f as f64 * 0.1).to_degrees() as f32);
            assert_eq!(dai.rotation_deg(&media, f, None), want, "frame {f}");
        }

        // A DAI file beside the link wins; the target's is never read.
        std::fs::write(links.join("seq.csv"), "camRotation;\n1;\n2;\n").unwrap();
        let dai = load(std::slice::from_ref(&link), true).dai.unwrap();
        assert_eq!(dai.tables.len(), 1);
        assert_eq!(dai.tables[0].path, links.join("seq.csv"));
    }

    /// Resolving a folder of files with no DAI costs a listing and a
    /// `canonicalize` for the folder, not a call per file — and asking about a
    /// file again costs nothing.
    #[cfg(unix)]
    #[test]
    fn resolving_links_costs_calls_per_folder_not_per_file() {
        use std::os::unix::fs::symlink;
        let root = fixture_dir("dai_link_calls");
        let (real, links) = (root.join("real"), root.join("links"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&links).unwrap();
        let files = write_png_run(&real, 20, 2, 2);
        let mut l = Links::default();
        for _ in 0..3 {
            for f in &files {
                assert_eq!(l.target(f), None);
            }
        }
        assert_eq!(l.calls, 2, "one listing, one canonicalize");

        // A linked folder: each file is found behind it, for the same price.
        let via = root.join("via");
        symlink(&real, &via).unwrap();
        let mut l = Links::default();
        for f in &files {
            let named = via.join(f.file_name().unwrap());
            let t = l.target(&named).unwrap();
            assert_eq!(t, std::fs::canonicalize(f).unwrap());
        }
        assert_eq!(l.calls, 2);

        // A folder of linked files: a call each, once.
        let mut linked = Vec::new();
        for f in &files {
            let at = links.join(f.file_name().unwrap());
            symlink(f, &at).unwrap();
            linked.push(at);
        }
        let mut l = Links::default();
        for _ in 0..2 {
            for f in &linked {
                assert!(l.target(f).is_some());
            }
        }
        assert_eq!(l.calls, 1 + files.len());
    }

    /// `--dai FOLDER`: the folder's DAI files matched to the media's by name,
    /// as beside them — not the ones beside the media, nor its other files.
    #[test]
    fn a_named_folder_is_matched_by_name() {
        let dir = fixture_dir("dai_folder");
        let files = write_png_run(&dir, 2, 4, 4);
        let stem = |k: usize| files[k].file_stem().unwrap().to_str().unwrap().to_string();
        // Beside the media: not looked at.
        std::fs::write(dir.join(format!("{}.yaml", stem(0))), "cam:\n  roll: 9\n").unwrap();
        let folder = dir.join("dai");
        std::fs::create_dir_all(&folder).unwrap();
        for k in 0..2 {
            std::fs::write(
                folder.join(format!("{}.dai2", stem(k))),
                format!("cam:\n  roll: {}\n", k + 1),
            )
            .unwrap();
        }
        std::fs::write(folder.join(format!("{}.txt", stem(0))), "junk").unwrap();
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let dai = load_in(&files, false, 0, Some(&folder), &mut |_| true)
            .dai
            .unwrap();
        for k in 0..2 {
            assert_eq!(
                dai.rotation_deg(&media, k, None),
                Some(((k + 1) as f64).to_degrees() as f32),
                "frame {k}"
            );
        }
        assert!(dai.tables.iter().all(|t| t.path.starts_with(&folder)));
    }

    /// A numbered still run: per-image yamls win over a run-wide csv, and with
    /// only the csv its rows follow the run's frames.
    #[test]
    fn a_still_run_binds_per_file_yaml_or_one_csv() {
        let dir = fixture_dir("dai_run");
        let files = write_png_run(&dir, 3, 4, 4);
        let stem = files[0].file_stem().unwrap().to_str().unwrap().to_string();
        let prefix = components(&stem)[0].clone();
        std::fs::write(
            dir.join(format!("{prefix}.csv")),
            "camRotation\n0\n0.1\n0.2\n".replace('\n', ";\n"),
        )
        .unwrap();
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let dai = load(&files, true).dai.unwrap();
        for f in 0..3 {
            let want = (f as f64 * 0.1).to_degrees() as f32;
            assert_eq!(dai.rotation_deg(&media, f, None), Some(want), "frame {f}");
        }
        std::fs::write(dir.join(format!("{stem}.yaml")), "cam:\n  roll: 1\n").unwrap();
        let dai = load(&files, true).dai.unwrap();
        assert_eq!(
            dai.rotation_deg(&media, 0, None),
            Some(1f64.to_degrees() as f32)
        );
        assert_eq!(
            dai.rotation_deg(&media, 1, None),
            Some(0.1f64.to_degrees() as f32)
        );
    }

    /// A lookup started at a later file reads it first and shows it at once,
    /// ends up binding exactly what one from the start does — a csv's rows
    /// still counted from the first file it fits — and stops when abandoned.
    #[test]
    fn a_lookup_shows_its_start_file_first_and_binds_the_same() {
        let dir = fixture_dir("dai_lazy");
        let files = write_png_run(&dir, 6, 4, 4);
        let stem = |k: usize| files[k].file_stem().unwrap().to_str().unwrap().to_string();
        let prefix = components(&stem(0))[0].clone();
        std::fs::write(
            dir.join(format!("{prefix}.csv")),
            "camRotation;\n0;\n0.1;\n0.2;\n0.3;\n0.4;\n0.5;\n",
        )
        .unwrap();
        for k in [0, 4] {
            std::fs::write(dir.join(format!("{}.yaml", stem(k))), "cam:\n  roll: 2\n").unwrap();
        }
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let whole = load(&files, true).dai.unwrap();
        let mut first: Option<Dai> = None;
        let lazy = load_with(&files, true, 3, &mut |d| {
            first.get_or_insert_with(|| d.snapshot());
            true
        })
        .dai
        .unwrap();
        let first = first.expect("a partial before the end");
        assert!(first.pending > 0);
        assert_eq!(
            first.rotation_deg(&media, 3, None),
            whole.rotation_deg(&media, 3, None)
        );
        assert_eq!(first.rotation_deg(&media, 1, None), None, "not read yet");
        assert_ne!(first.uid, lazy.uid);
        assert_eq!(lazy.pending, 0);
        for f in 0..6 {
            assert_eq!(
                lazy.rotation_deg(&media, f, None),
                whole.rotation_deg(&media, f, None),
                "frame {f}"
            );
        }
        let gone = load_with(&files, true, 0, &mut |_| false);
        assert!(gone.dai.is_none(), "abandoned");
    }

    /// A folder where a few images have no DAI file of their own: the others
    /// keep theirs — as a still run, and as a run of one-page TIFFs (a
    /// concatenation, whose frames are discovered lazily).
    #[test]
    fn images_without_dai_leave_the_others_theirs() {
        let dir = fixture_dir("dai_gaps_png");
        let files = write_png_run(&dir, 4, 4, 4);
        for k in [0usize, 1, 3] {
            let stem = files[k].file_stem().unwrap().to_str().unwrap();
            std::fs::write(
                dir.join(format!("{stem}.dai2")),
                format!("cam:\n  roll: {k}\n"),
            )
            .unwrap();
        }
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let dai = load(&files, true).dai.unwrap();
        let deg = |k: f64| Some(k.to_degrees() as f32);
        assert_eq!(dai.rotation_deg(&media, 0, None), deg(0.0));
        assert_eq!(dai.rotation_deg(&media, 1, None), deg(1.0));
        assert_eq!(dai.rotation_deg(&media, 2, None), None);
        assert_eq!(dai.rotation_deg(&media, 3, None), deg(3.0));

        let dir = fixture_dir("dai_gaps_tif");
        let tifs: Vec<PathBuf> = (0..4)
            .map(|k| dir.join(format!("img_{k:03}.tif")))
            .collect();
        for (k, t) in tifs.iter().enumerate() {
            write_multipage_tiff_u16(t, &[[4, 4]]);
            if k != 2 {
                std::fs::write(
                    dir.join(format!("img_{k:03}.dai2")),
                    format!("cam:\n  roll: {k}\n"),
                )
                .unwrap();
            }
        }
        let mut media = crate::media::load_sequence(&tifs, "run".into()).unwrap();
        let dai = load(&tifs, true).dai.unwrap();
        // An undiscovered frame has no file yet, so no DAI — not file 0's.
        assert_eq!(dai.rotation_deg(&media, 0, None), deg(0.0));
        assert_eq!(dai.rotation_deg(&media, 1, None), None);
        // Discover the run as the frontier probes do: each one-page file ends,
        // rolling on to the next file's page 0.
        while media.frame_count() < 4 {
            let n = media.frame_count();
            media.frontier_ended(n);
            media.note_frontier(n);
        }
        assert_eq!(dai.rotation_deg(&media, 0, None), deg(0.0));
        assert_eq!(dai.rotation_deg(&media, 1, None), deg(1.0));
        assert_eq!(dai.rotation_deg(&media, 2, None), None); // no file of its own
        assert_eq!(dai.rotation_deg(&media, 3, None), deg(3.0));
    }

    /// A DAI file named by hand covers the whole media: csv rows are frames.
    #[test]
    fn a_named_dai_file_binds_to_every_frame() {
        let dir = fixture_dir("dai_named");
        let files = write_png_run(&dir, 3, 4, 4);
        let csv = dir.join("elsewhere.csv");
        std::fs::write(&csv, "camRotation;\n0;\n1;\n2;\n").unwrap();
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let dai = load_file(&csv, &files).dai.unwrap();
        for k in 0..3 {
            assert_eq!(
                dai.rotation_deg(&media, k, None),
                Some((k as f64).to_degrees() as f32)
            );
        }
        let missing = load_file(&dir.join("nope.csv"), &files);
        assert!(missing.dai.is_none() && missing.errors.len() == 1);
    }

    /// A numbered token named by hand gives each media file its own DAI file,
    /// in order: a csv's rows are its file's pages.
    #[test]
    fn a_named_dai_run_binds_file_by_file() {
        let dir = fixture_dir("dai_named_run");
        let files: Vec<PathBuf> = (1..=2).map(|k| dir.join(format!("s_{k:03}.tif"))).collect();
        write_multipage_tiff_u16(&files[0], &[[4, 4], [4, 4]]);
        write_multipage_tiff_u16(&files[1], &[[4, 4], [4, 4], [4, 4]]);
        let csvs = dir.join("dai");
        std::fs::create_dir_all(&csvs).unwrap();
        std::fs::write(csvs.join("d_001.csv"), "camRotation;\n0;\n1;\n").unwrap();
        std::fs::write(csvs.join("d_002.csv"), "camRotation;\n10;\n11;\n12;\n").unwrap();
        let mut media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let token = format!("{}/d_%03u.csv,1,2", csvs.display());
        let dai = load_file(Path::new(&token), &files).dai.unwrap();
        let deg = |v: f64| Some(v.to_degrees() as f32);
        let want = [deg(0.0), deg(1.0), deg(10.0), deg(11.0), deg(12.0), None];
        // Before the headers are read, the csvs' rows place the frames;
        // once they are, the files' own pages do — the same.
        assert!(media.frame_count() < 5);
        assert_eq!(dai.span(&media), 5);
        let got: Vec<_> = (0..6).map(|k| dai.rotation_deg(&media, k, None)).collect();
        assert_eq!(got, want);
        crate::media::apply_offset_counts(&mut media, &[2, 3]).unwrap();
        let got: Vec<_> = (0..6).map(|k| dai.rotation_deg(&media, k, None)).collect();
        assert_eq!(got, want);
        assert_eq!(dai.span(&media), 5);
    }

    /// Found by name too: a csv per file, or one for the whole run, places
    /// the frames of a concatenation not discovered yet; a yaml (which says
    /// nothing of its file's length) stops the prediction.
    #[test]
    fn csvs_place_the_frames_not_discovered_yet() {
        let dir = fixture_dir("dai_predict");
        let files: Vec<PathBuf> = (0..3).map(|k| dir.join(format!("s_{k:03}.tif"))).collect();
        for f in &files {
            write_multipage_tiff_u16(f, &[[4, 4], [4, 4]]);
        }
        let media = crate::media::load_sequence(&files, "run".into()).unwrap();
        let deg = |v: f64| Some(v.to_degrees() as f32);
        // One csv for the run.
        std::fs::write(dir.join("s.csv"), "camRotation;\n0;\n1;\n2;\n3;\n4;\n5;\n").unwrap();
        let dai = load(&files, true).dai.unwrap();
        assert_eq!(dai.span(&media), 6);
        assert_eq!(dai.rotation_deg(&media, 5, None), deg(5.0));
        assert_eq!(dai.rotation_deg(&media, 6, None), None);
        // A csv per file, but a yaml for the middle one.
        std::fs::remove_file(dir.join("s.csv")).unwrap();
        std::fs::write(dir.join("s_000.csv"), "camRotation;\n0;\n1;\n").unwrap();
        std::fs::write(dir.join("s_001.yaml"), "camRotation: 9\n").unwrap();
        std::fs::write(dir.join("s_002.csv"), "camRotation;\n4;\n5;\n").unwrap();
        let dai = load(&files, true).dai.unwrap();
        assert_eq!(dai.rotation_deg(&media, 1, None), deg(1.0));
        assert_eq!(dai.rotation_deg(&media, 4, None), None);
        assert_eq!(dai.span(&media), media.frame_count());
    }

    #[test]
    fn an_unreadable_match_is_reported_not_fatal() {
        let dir = fixture_dir("dai_bad");
        let tif = dir.join("seqA.tif");
        write_multipage_tiff_u16(&tif, &[[4, 4]]);
        std::fs::write(dir.join("seqA.csv"), "no header here\n").unwrap();
        let loaded = load(std::slice::from_ref(&tif), true);
        assert!(loaded.dai.is_none());
        assert_eq!(loaded.errors.len(), 1);
        // A `.dai2` file is yaml inside.
        let still = dir.join("pic.tif");
        write_multipage_tiff_u16(&still, &[[4, 4]]);
        std::fs::write(dir.join("pic.dai2"), "cam:\n  roll: 0.5\n").unwrap();
        let media = crate::media::load(&still).unwrap();
        let dai = load(std::slice::from_ref(&still), false).dai.unwrap();
        assert_eq!(
            dai.rotation_deg(&media, 0, None),
            Some(0.5f64.to_degrees() as f32)
        );
        // No DAI file at all: nothing, and nothing to report.
        let other = dir.join("lonely.tif");
        write_multipage_tiff_u16(&other, &[[4, 4]]);
        let loaded = load(std::slice::from_ref(&other), true);
        assert!(loaded.dai.is_none() && loaded.errors.is_empty());
    }

    /// Bucketing the candidates by first component changes no pick: against an
    /// exhaustive search over every candidate, for names that exercise each
    /// rule (case, tags, separators, digits, `.raw`, prefixes both ways).
    #[test]
    fn bucketed_matching_picks_what_an_exhaustive_search_does() {
        let names = [
            "seqA.csv",
            "SEQA.yaml",
            "seqA_dai.csv",
            "seq_a.csv",
            "seqA_1.csv",
            "seqA00012.yaml",
            "seq.raw.csv",
            "Seq.raw_dai.csv",
            "seq.csv",
            "x.dai",
            "_x.dai2",
            "img-01.yaml",
            "img 01.csv",
            "other.csv",
            "a.b.c.csv",
        ];
        let files: Vec<PathBuf> = names
            .iter()
            .map(|n| PathBuf::from(format!("d/{n}")))
            .collect();
        let mut sorted = files.clone();
        sorted.sort();
        let listing = Listing::new(sorted.clone(), Rule::Beside);
        let media = [
            "seqA.tif",
            "SeqA_variation.tif",
            "seq.versionA.tif",
            "seq_a_b.tif",
            "x.png",
            "img-01.png",
            "img01.png",
            "a.b.tif",
            "nothing.tif",
            "seqA00012.tif",
        ];
        for m in media {
            let path = PathBuf::from(format!("d/{m}"));
            for seq in [true, false] {
                let stem = path.file_stem().unwrap().to_str().unwrap();
                let preferred = if seq { Kind::Csv } else { Kind::Yaml };
                let brute = sorted
                    .iter()
                    .filter_map(|c| {
                        let score = affinity(stem, c.file_stem()?.to_str()?)?;
                        Some(((score, Kind::of(c)? == preferred), c))
                    })
                    .rev()
                    .max_by_key(|(key, _)| *key)
                    .map(|(_, c)| c.clone());
                assert_eq!(best_match(&path, &listing, seq), brute, "{m} seq={seq}");
            }
        }
    }

    /// A text column's categories: alphabetical, case aside, with the values
    /// meaning "nothing" (quoted or not) first, at 0.
    #[test]
    fn categories_sort_with_the_nothing_ones_first() {
        let cats = categories(["b", "A", "'NONE'", "c", "b", "a"].into_iter());
        assert_eq!(cats, ["'NONE'", "A", "a", "b", "c"]);
        let cats = categories(["OUI", "NON"].into_iter());
        assert_eq!(cats, ["NON", "OUI"]);
        for n in ["'NONE'", "0", "'0'", "Faux", "FALSE", "\"AUCUNE\"", "non"] {
            assert!(is_null_category(n), "{n}");
        }
        for n in ["NONEX", "'NONE", "00", "yes"] {
            assert!(!is_null_category(n), "{n}");
        }
    }
}
