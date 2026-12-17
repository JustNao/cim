//! Annotations (§19, `docs/arch/annotations.md`): object-detection boxes and
//! points of interest read from csv files, drawn over a pane by cim itself.
//!
//! - **Model**: an [`Item`] is a [`Shape`] (a box, oriented or not, or a point
//!   with an optional vector) plus its class, score, object id and the whole
//!   row it came from (shown on hover). A [`Layer`] is what one `--annotations`
//!   path gave: items per frame, per image file (a folder of per-image csv),
//!   or for every frame.
//! - **Columns** are named by a [`Schema`]: the `annotations:` section of
//!   `proprietary.yaml` (§12.2) first, then the public names built in here.
//!   A simple field (frame, class…) is a list of names, the first in the
//!   header wins; a geometry is a list of **forms**, each a coherent set of
//!   columns used only when all its required ones are present — chosen once
//!   per file, from its header.
//!
//! Pure and unit-tested; the app reads layers on a worker ([`loader`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::dai::{Value, YamlEntry};

/// A shape in **image coordinates** (pixels, y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// A box by its centre and size; `angle` in radians, turning the box
    /// clockwise on screen (y points down). `0` is an axis-aligned box.
    Box {
        cx: f32,
        cy: f32,
        w: f32,
        h: f32,
        angle: f32,
    },
    /// A point of interest, with an optional vector `(dx, dy)` in pixels.
    Point {
        x: f32,
        y: f32,
        vector: Option<[f32; 2]>,
    },
}

impl Shape {
    /// A box's four corners in image coordinates, clockwise on screen from
    /// the top-left one of the unrotated box.
    pub fn corners(&self) -> Option<[[f32; 2]; 4]> {
        let Shape::Box {
            cx,
            cy,
            w,
            h,
            angle,
        } = *self
        else {
            return None;
        };
        let (s, c) = angle.sin_cos();
        let (hw, hh) = (w / 2.0, h / 2.0);
        Some(
            [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)]
                .map(|(x, y)| [cx + x * c - y * s, cy + x * s + y * c]),
        )
    }
}

/// Whether `p` lies inside the convex polygon `pts` (either winding) — a
/// box's corners, mapped to the screen, for the hover hit-test.
pub fn in_convex(pts: &[[f32; 2]], p: [f32; 2]) -> bool {
    let mut sign = 0.0_f32;
    for (k, a) in pts.iter().enumerate() {
        let b = pts[(k + 1) % pts.len()];
        let cross = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    sign != 0.0
}

/// The csv row an item was read from: the file's header and the row's cells,
/// shown whole on hover.
#[derive(Debug)]
pub struct Row {
    pub fields: Arc<[String]>,
    pub values: Vec<String>,
}

impl Row {
    /// `(column, value)` for every non-empty cell, in file order.
    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fields
            .iter()
            .zip(&self.values)
            .map(|(f, v)| (f.as_str(), v.trim()))
            .filter(|(_, v)| !v.is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub shape: Shape,
    pub class: Option<Arc<str>>,
    pub score: Option<f64>,
    pub object: Option<Arc<str>>,
    pub row: Arc<Row>,
}

impl Item {
    /// Its class, `""` without one — the key the class filter hides by.
    pub fn class_name(&self) -> &str {
        self.class.as_deref().unwrap_or("")
    }

    /// The text drawn on the image beside the shape: the class, and the score
    /// when there is one.
    pub fn tag(&self) -> Option<String> {
        match (&self.class, self.score) {
            (Some(c), Some(s)) => Some(format!("{c} {s:.2}")),
            (Some(c), None) => Some(c.to_string()),
            (None, Some(s)) => Some(format!("{s:.2}")),
            (None, None) => None,
        }
    }

    /// Which colour the item takes, stable across files and panes: by its
    /// class (else its object id), or by its object id (else its class) — a
    /// number is its own index, a name hashed.
    pub fn colour_key(&self, by: ColourBy) -> u64 {
        let (first, then) = match by {
            ColourBy::Class => (&self.class, &self.object),
            ColourBy::Object => (&self.object, &self.class),
        };
        key_of(first.as_deref().or(then.as_deref()).unwrap_or(""))
    }
}

/// The colour key of a class or object id: a number is its own index, a name
/// hashed.
pub fn key_of(key: &str) -> u64 {
    if let Ok(n) = key.trim().parse::<u64>() {
        return n;
    }
    // FNV-1a: a fixed hash, so a class keeps its colour from run to run.
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    })
}

/// What one `--annotations` path gave.
#[derive(Debug, Default)]
pub struct Layer {
    /// Items on every frame (a csv without a frame column).
    pub all: Vec<Item>,
    /// Items by frame index (a sequence csv's frame column, 0-based).
    pub by_frame: HashMap<usize, Vec<Item>>,
    /// Items by the lowercased stem of the image they belong to (a folder of
    /// per-image csv: `img_0012.csv` annotates `img_0012.tif`).
    pub by_stem: HashMap<String, Vec<Item>>,
    /// An annotation **list**'s lines (§19.5.1), by rank: the items of the
    /// media entry of the same rank. Empty for a csv or a folder.
    pub entries: Vec<Entry>,
    /// The first of the pane's files each media entry holds, then their
    /// total, when the pane was opened from a list (one line may give a
    /// sequence, or nothing); empty when each file is an entry of its own.
    pub entry_files: Vec<usize>,
    /// Files that could not be read, as `path: why`.
    pub errors: Vec<String>,
    /// What the panel lists of it ([`Layer::summarise`]): the items by class
    /// (`""` for those without one), whether any has a score, any a vector.
    pub classes: BTreeMap<String, usize>,
    pub scored: bool,
    pub vectors: bool,
}

/// One line of an annotation list: its csv's items, by frame **within** the
/// media entry of the same rank (the csv's frame column), or on all its frames.
#[derive(Debug, Default)]
pub struct Entry {
    pub all: Vec<Item>,
    pub by_frame: HashMap<usize, Vec<Item>>,
}

impl Layer {
    /// The items on frame `frame`, whose image file has stem `stem` and which
    /// is frame `f` of media entry `k` (`entry`: `Some((k, f))`, see
    /// [`Layer::entry_of`]).
    pub fn items<'a>(
        &'a self,
        frame: usize,
        stem: Option<&str>,
        entry: Option<(usize, usize)>,
    ) -> impl Iterator<Item = &'a Item> {
        let by_stem = stem.and_then(|s| self.by_stem.get(&s.to_lowercase()));
        let entry = entry.and_then(|(k, f)| Some((self.entries.get(k)?, f)));
        let (e_all, e_frame) = match entry {
            Some((e, f)) => (Some(&e.all), e.by_frame.get(&f)),
            None => (None, None),
        };
        self.all
            .iter()
            .chain(self.by_frame.get(&frame).into_iter().flatten())
            .chain(by_stem.into_iter().flatten())
            .chain(e_all.into_iter().flatten())
            .chain(e_frame.into_iter().flatten())
    }

    /// Every item of the layer, whatever frame or image it is on.
    pub fn every_item(&self) -> impl Iterator<Item = &Item> {
        self.all
            .iter()
            .chain(self.by_frame.values().flatten())
            .chain(self.by_stem.values().flatten())
            .chain(
                self.entries
                    .iter()
                    .flat_map(|e| e.all.iter().chain(e.by_frame.values().flatten())),
            )
    }

    /// Whether the layer is an annotation list, bound by entry.
    pub fn listed(&self) -> bool {
        !self.entries.is_empty()
    }

    /// Which media entry the pane's file of rank `file` belongs to, and the
    /// rank of that entry's first file: `(k, first)`. Each file is an entry of
    /// its own unless the pane came from a list (`entry_files`); `None` past
    /// the last entry.
    pub fn entry_of(&self, file: usize) -> Option<(usize, usize)> {
        let Some(&total) = self.entry_files.last() else {
            return Some((file, file));
        };
        if file >= total {
            return None;
        }
        let starts = &self.entry_files[..self.entry_files.len() - 1];
        // The last entry starting at or before `file` (an empty one starts
        // where the next does, and is passed over).
        let k = starts.partition_point(|&s| s <= file).checked_sub(1)?;
        Some((k, starts[k]))
    }

    /// Fill the summary the panel reads, once the items are in.
    fn summarise(&mut self) {
        let mut classes = BTreeMap::new();
        let (mut scored, mut vectors) = (false, false);
        for it in self.every_item() {
            *classes.entry(it.class_name().to_string()).or_insert(0) += 1;
            scored |= it.score.is_some();
            vectors |= matches!(
                it.shape,
                Shape::Point {
                    vector: Some(_),
                    ..
                }
            );
        }
        (self.classes, self.scored, self.vectors) = (classes, scored, vectors);
    }
}

/// What an item's colour follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColourBy {
    #[default]
    Class,
    Object,
}

impl ColourBy {
    /// Its view-command token (`--annot-colour`).
    pub fn token(self) -> &'static str {
        match self {
            ColourBy::Class => "class",
            ColourBy::Object => "object",
        }
    }

    pub fn parse(s: &str) -> Option<ColourBy> {
        match s.trim() {
            "class" => Some(ColourBy::Class),
            "object" => Some(ColourBy::Object),
            _ => None,
        }
    }
}

/// How the layers are shown, the same over every pane: which classes are
/// hidden, the least score shown, the vectors' scale and what the colours
/// follow. Set in the Annotations panel, replayed by the view command.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub hidden: BTreeSet<String>,
    /// Items scored under it are hidden; an item without a score never is.
    pub min_score: f64,
    pub vector_scale: f32,
    pub colour: ColourBy,
}

impl Default for Display {
    fn default() -> Self {
        Display {
            hidden: BTreeSet::new(),
            min_score: 0.0,
            vector_scale: 1.0,
            colour: ColourBy::Class,
        }
    }
}

impl Display {
    /// Whether `item` is drawn.
    pub fn keeps(&self, item: &Item) -> bool {
        !self.hidden.contains(item.class_name()) && item.score.is_none_or(|s| s >= self.min_score)
    }
}

// ---------------------------------------------------------------------------
// Schema: which columns mean what

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AngleUnit {
    #[default]
    Deg,
    Rad,
}

impl AngleUnit {
    fn to_rad(self, v: f64) -> f64 {
        match self {
            AngleUnit::Deg => v.to_radians(),
            AngleUnit::Rad => v,
        }
    }
}

/// Candidate column names, tried in order.
pub type Names = Vec<String>;

#[derive(Clone, Debug, PartialEq)]
pub enum BoxForm {
    /// Centre and size, plus an optional angle (required when `need_angle`:
    /// a built-in form for a radian column ahead of the degree one).
    CenterSize {
        cx: Names,
        cy: Names,
        w: Names,
        h: Names,
        angle: Names,
        unit: AngleUnit,
        need_angle: bool,
    },
    /// Top-left corner and size (COCO's `bbox`).
    TopLeft {
        x: Names,
        y: Names,
        w: Names,
        h: Names,
    },
    /// Two opposite corners.
    Corners {
        x1: Names,
        y1: Names,
        x2: Names,
        y2: Names,
    },
}

/// A point, with an optional vector as `dx`/`dy` or as `angle`/`norm`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointForm {
    pub x: Names,
    pub y: Names,
    pub dx: Names,
    pub dy: Names,
    pub angle: Names,
    pub norm: Names,
    pub unit: AngleUnit,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schema {
    pub frame: Names,
    /// What the frame column counts from (0 or 1).
    pub frame_base: i64,
    pub object: Names,
    pub class: Names,
    pub score: Names,
    pub boxes: Vec<BoxForm>,
    pub points: Vec<PointForm>,
}

fn names(list: &[&str]) -> Names {
    list.iter().map(|s| s.to_string()).collect()
}

impl Schema {
    /// The public names, read when `proprietary.yaml` names nothing (and after
    /// what it names).
    pub fn builtin() -> Schema {
        let cx = names(&["cx", "x_center", "xc", "center_x", "centre_x"]);
        let cy = names(&["cy", "y_center", "yc", "center_y", "centre_y"]);
        let w = names(&["w", "width"]);
        let h = names(&["h", "height"]);
        Schema {
            frame: names(&[
                "frame",
                "frame_index",
                "frame_idx",
                "frame_id",
                "image_index",
            ]),
            frame_base: 0,
            object: names(&["object_id", "track_id", "object", "track", "id"]),
            class: names(&[
                "class",
                "class_name",
                "label",
                "category",
                "category_name",
                "cls",
            ]),
            score: names(&["score", "confidence", "conf", "probability"]),
            boxes: vec![
                BoxForm::CenterSize {
                    cx: cx.clone(),
                    cy: cy.clone(),
                    w: w.clone(),
                    h: h.clone(),
                    angle: names(&["theta", "angle_rad", "rotation_rad"]),
                    unit: AngleUnit::Rad,
                    need_angle: true,
                },
                BoxForm::CenterSize {
                    cx,
                    cy,
                    w,
                    h,
                    angle: names(&["angle", "angle_deg", "rotation"]),
                    unit: AngleUnit::Deg,
                    need_angle: false,
                },
                BoxForm::Corners {
                    x1: names(&["x1", "xmin", "x_min", "left"]),
                    y1: names(&["y1", "ymin", "y_min", "top"]),
                    x2: names(&["x2", "xmax", "x_max", "right"]),
                    y2: names(&["y2", "ymax", "y_max", "bottom"]),
                },
            ],
            points: vec![PointForm {
                x: names(&["x", "poi_x", "px"]),
                y: names(&["y", "poi_y", "py"]),
                dx: names(&["dx", "vx"]),
                dy: names(&["dy", "vy"]),
                angle: names(&["direction", "heading"]),
                norm: names(&["norm", "magnitude", "speed"]),
                unit: AngleUnit::Deg,
            }],
        }
    }

    /// The `annotations:` section of `proprietary.yaml` (keys without the
    /// `annotations.` prefix, in file order). Forms are named mappings — the
    /// yaml subset has no lists of mappings — tried in file order; a form's
    /// kind is its `form:` key, else its name. Unknown keys are ignored.
    pub fn from_yaml(entries: &[(String, YamlEntry)]) -> Schema {
        let list = |e: &YamlEntry| -> Names {
            match e {
                YamlEntry::List(items) => items.clone(),
                YamlEntry::Value(Value::Empty) => Vec::new(),
                YamlEntry::Value(v) => vec![scalar(v)],
            }
        };
        let mut s = Schema::default();
        // (kind, name) → its fields, in first-seen order.
        let mut forms: Vec<((String, String), HashMap<String, Names>)> = Vec::new();
        for (key, e) in entries {
            match key.as_str() {
                "frame" => s.frame = list(e),
                "frame_base" => {
                    s.frame_base = list(e)
                        .first()
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0)
                }
                "object" => s.object = list(e),
                "class" => s.class = list(e),
                "score" => s.score = list(e),
                _ => {
                    let mut parts = key.splitn(3, '.');
                    let (Some(kind @ ("box" | "point")), Some(name), Some(field)) =
                        (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    let id = (kind.to_string(), name.to_string());
                    let at = match forms.iter().position(|(k, _)| *k == id) {
                        Some(at) => at,
                        None => {
                            forms.push((id, HashMap::new()));
                            forms.len() - 1
                        }
                    };
                    forms[at].1.insert(field.to_string(), list(e));
                }
            }
        }
        for ((kind, name), mut f) in forms {
            let mut take = |k: &str| f.remove(k).unwrap_or_default();
            let unit = match take("angle_unit").first().map(|u| u.trim().to_lowercase()) {
                Some(u) if u.starts_with("rad") => AngleUnit::Rad,
                _ => AngleUnit::Deg,
            };
            let form = take("form").first().cloned().unwrap_or(name);
            if kind == "point" {
                s.points.push(PointForm {
                    x: take("x"),
                    y: take("y"),
                    dx: take("dx"),
                    dy: take("dy"),
                    angle: take("angle"),
                    norm: take("norm"),
                    unit,
                });
                continue;
            }
            match form.as_str() {
                "center_size" | "centre_size" => s.boxes.push(BoxForm::CenterSize {
                    cx: take("cx"),
                    cy: take("cy"),
                    w: take("w"),
                    h: take("h"),
                    angle: take("angle"),
                    unit,
                    need_angle: false,
                }),
                "top_left" => s.boxes.push(BoxForm::TopLeft {
                    x: take("x"),
                    y: take("y"),
                    w: take("w"),
                    h: take("h"),
                }),
                "corners" => s.boxes.push(BoxForm::Corners {
                    x1: take("x1"),
                    y1: take("y1"),
                    x2: take("x2"),
                    y2: take("y2"),
                }),
                _ => {}
            }
        }
        s
    }

    /// `self` (the yaml's) then `other` (the built-in names): name lists
    /// joined, forms one after the other.
    pub fn then(mut self, other: Schema) -> Schema {
        let join = |a: &mut Names, b: Names| {
            for n in b {
                if !a.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
                    a.push(n);
                }
            }
        };
        join(&mut self.frame, other.frame);
        join(&mut self.object, other.object);
        join(&mut self.class, other.class);
        join(&mut self.score, other.score);
        self.boxes.extend(other.boxes);
        self.points.extend(other.points);
        self
    }
}

fn scalar(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Text(t) => t.clone(),
    }
}

/// The schema in effect: `proprietary.yaml`'s, then the built-in names.
pub fn schema() -> Arc<Schema> {
    static SCHEMA: OnceLock<Arc<Schema>> = OnceLock::new();
    Arc::clone(SCHEMA.get_or_init(|| {
        Arc::new(Schema::from_yaml(&crate::proprietary::get().annotations).then(Schema::builtin()))
    }))
}

// ---------------------------------------------------------------------------
// Reading a csv

/// A schema resolved against one header: column indices.
#[derive(Debug, Default)]
struct Columns {
    frame: Option<usize>,
    object: Option<usize>,
    class: Option<usize>,
    score: Option<usize>,
    boxes: Option<BoxCols>,
    point: Option<PointCols>,
}

#[derive(Debug)]
enum BoxCols {
    CenterSize([usize; 4], Option<usize>, AngleUnit),
    TopLeft([usize; 4]),
    Corners([usize; 4]),
}

#[derive(Debug)]
struct PointCols {
    xy: [usize; 2],
    vector: Option<([usize; 2], bool, AngleUnit)>, // (columns, polar, unit)
}

fn find(header: &[String], names: &Names) -> Option<usize> {
    names.iter().find_map(|n| {
        header
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(n.trim()))
    })
}

fn all4(header: &[String], n: [&Names; 4]) -> Option<[usize; 4]> {
    Some([
        find(header, n[0])?,
        find(header, n[1])?,
        find(header, n[2])?,
        find(header, n[3])?,
    ])
}

impl Columns {
    fn resolve(s: &Schema, header: &[String]) -> Columns {
        let boxes = s.boxes.iter().find_map(|f| match f {
            BoxForm::CenterSize {
                cx,
                cy,
                w,
                h,
                angle,
                unit,
                need_angle,
            } => {
                let c = all4(header, [cx, cy, w, h])?;
                let a = find(header, angle);
                if *need_angle && a.is_none() {
                    return None;
                }
                Some(BoxCols::CenterSize(c, a, *unit))
            }
            BoxForm::TopLeft { x, y, w, h } => all4(header, [x, y, w, h]).map(BoxCols::TopLeft),
            BoxForm::Corners { x1, y1, x2, y2 } => {
                all4(header, [x1, y1, x2, y2]).map(BoxCols::Corners)
            }
        });
        // A box's own columns are never read again as a point's.
        let used: Vec<usize> = match &boxes {
            Some(BoxCols::CenterSize(c, ..) | BoxCols::TopLeft(c) | BoxCols::Corners(c)) => {
                c.to_vec()
            }
            None => Vec::new(),
        };
        let point = s.points.iter().find_map(|f| {
            let xy = [find(header, &f.x)?, find(header, &f.y)?];
            if xy.iter().any(|c| used.contains(c)) {
                return None;
            }
            let vector = match (find(header, &f.dx), find(header, &f.dy)) {
                (Some(dx), Some(dy)) => Some(([dx, dy], false, f.unit)),
                _ => match (find(header, &f.angle), find(header, &f.norm)) {
                    (Some(a), Some(n)) => Some(([a, n], true, f.unit)),
                    _ => None,
                },
            };
            Some(PointCols { xy, vector })
        });
        Columns {
            frame: find(header, &s.frame),
            object: find(header, &s.object),
            class: find(header, &s.class),
            score: find(header, &s.score),
            boxes,
            point,
        }
    }

    fn any_shape(&self) -> bool {
        self.boxes.is_some() || self.point.is_some()
    }
}

/// The separator a line uses: the most frequent of `;`, `,` and tab outside
/// quotes (`;` on a tie — the DAI's), `None` when it has none.
fn separator(line: &str) -> Option<char> {
    let mut counts = [(';', 0), (',', 0), ('\t', 0)];
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {}
            _ => {
                if let Some(e) = counts.iter_mut().find(|(s, _)| *s == c) {
                    e.1 += 1;
                }
            }
        }
    }
    counts
        .iter()
        .filter(|(_, n)| *n > 0)
        .max_by_key(|(s, n)| (*n, *s == ';'))
        .map(|(s, _)| *s)
}

/// A number cell; with a `;` separator a decimal comma reads too.
fn number(cell: &str, comma: bool) -> Option<f64> {
    let t = cell.trim();
    let v = if comma {
        t.replace(',', ".").parse::<f64>()
    } else {
        t.parse::<f64>()
    };
    v.ok().filter(|v| v.is_finite())
}

/// Lines a header is looked for in: a free-form preamble may come first.
const HEADER_SCAN: usize = 64;

/// One csv file's items: `(frame, item)`, the frame `None` without a frame
/// column. The header is the first line (of the first [`HEADER_SCAN`]) that
/// resolves to a box or a point.
pub fn read_csv(text: &str, schema: &Schema) -> Result<Vec<(Option<usize>, Item)>, String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .collect();
    let found = lines
        .iter()
        .take(HEADER_SCAN)
        .enumerate()
        .find_map(|(n, l)| {
            let sep = separator(l)?;
            let header = crate::dai::split_csv(l, sep);
            let cols = Columns::resolve(schema, &header);
            cols.any_shape().then_some((n, sep, header, cols))
        });
    let Some((at, sep, header, cols)) = found else {
        return Err(rust_i18n::t!("status.annot_no_columns").into_owned());
    };
    let fields: Arc<[String]> = header.iter().map(|h| h.trim().to_string()).collect();
    let comma = sep == ';';
    let mut out = Vec::new();
    for l in &lines[at + 1..] {
        let values = crate::dai::split_csv(l, sep);
        let num = |c: usize| values.get(c).and_then(|v| number(v, comma));
        let text = |c: Option<usize>| -> Option<Arc<str>> {
            let v = values.get(c?)?.trim();
            (!v.is_empty()).then(|| Arc::from(v))
        };
        let frame = match cols.frame {
            Some(c) => match num(c) {
                Some(f) if f.round() - schema.frame_base as f64 >= 0.0 => {
                    Some((f.round() as i64 - schema.frame_base) as usize)
                }
                _ => continue, // a sequence row without a usable frame
            },
            None => None,
        };
        let mut shapes = Vec::new();
        if let Some(b) = &cols.boxes {
            let shape = match b {
                BoxCols::CenterSize(c, a, unit) => (|| {
                    let angle = match a {
                        Some(a) => unit.to_rad(num(*a).unwrap_or(0.0)),
                        None => 0.0,
                    };
                    Some(Shape::Box {
                        cx: num(c[0])? as f32,
                        cy: num(c[1])? as f32,
                        w: num(c[2])? as f32,
                        h: num(c[3])? as f32,
                        angle: angle as f32,
                    })
                })(),
                BoxCols::TopLeft(c) => (|| {
                    let (w, h) = (num(c[2])?, num(c[3])?);
                    Some(Shape::Box {
                        cx: (num(c[0])? + w / 2.0) as f32,
                        cy: (num(c[1])? + h / 2.0) as f32,
                        w: w as f32,
                        h: h as f32,
                        angle: 0.0,
                    })
                })(),
                BoxCols::Corners(c) => (|| {
                    let (x1, y1, x2, y2) = (num(c[0])?, num(c[1])?, num(c[2])?, num(c[3])?);
                    Some(Shape::Box {
                        cx: ((x1 + x2) / 2.0) as f32,
                        cy: ((y1 + y2) / 2.0) as f32,
                        w: (x2 - x1).abs() as f32,
                        h: (y2 - y1).abs() as f32,
                        angle: 0.0,
                    })
                })(),
            };
            shapes.extend(shape);
        }
        if let Some(p) = &cols.point {
            if let (Some(x), Some(y)) = (num(p.xy[0]), num(p.xy[1])) {
                let vector = p.vector.as_ref().and_then(|(c, polar, unit)| {
                    let (a, b) = (num(c[0])?, num(c[1])?);
                    Some(if *polar {
                        let t = unit.to_rad(a);
                        [(b * t.cos()) as f32, (b * t.sin()) as f32]
                    } else {
                        [a as f32, b as f32]
                    })
                });
                shapes.push(Shape::Point {
                    x: x as f32,
                    y: y as f32,
                    vector,
                });
            }
        }
        if shapes.is_empty() {
            continue;
        }
        let row = Arc::new(Row {
            fields: Arc::clone(&fields),
            values: values.clone(),
        });
        let (class, object) = (text(cols.class), text(cols.object));
        let score = cols.score.and_then(num);
        for shape in shapes {
            out.push((
                frame,
                Item {
                    shape,
                    class: class.clone(),
                    score,
                    object: object.clone(),
                    row: Arc::clone(&row),
                },
            ));
        }
    }
    Ok(out)
}

fn is_csv(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
}

/// Read `path` — a csv, or a folder of per-image csv — into a layer. Never
/// fails: what couldn't be read is in `errors`.
pub fn load(path: &Path, schema: &Schema, media: Option<&[usize]>) -> Layer {
    // A `.txt` / `.lst` that isn't itself a table of annotations is a list of
    // them, a line per media entry (§19.5.1).
    if !path.is_dir() && crate::cli::is_list(&path.to_string_lossy()) {
        if let Ok(text) = std::fs::read(path).map(|b| crate::dai::decode_text(&b)) {
            if read_csv(&text, schema).is_err() {
                return load_list(path, &text, schema, media);
            }
        }
    }
    let mut layer = Layer::default();
    let files: Vec<PathBuf> = if path.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(path)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| is_csv(p))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        if v.is_empty() {
            layer.errors.push(format!(
                "{}: {}",
                path.display(),
                rust_i18n::t!("status.annot_empty_folder")
            ));
        }
        v
    } else {
        vec![path.to_path_buf()]
    };
    let per_image = path.is_dir();
    for f in files {
        let read = std::fs::read(&f)
            .map_err(|e| e.to_string())
            .and_then(|b| read_csv(&crate::dai::decode_text(&b), schema));
        let items = match read {
            Ok(items) => items,
            Err(e) => {
                layer.errors.push(format!("{}: {e}", f.display()));
                continue;
            }
        };
        let stem = f
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        for (frame, item) in items {
            match frame {
                Some(n) => layer.by_frame.entry(n).or_default().push(item),
                None if per_image => layer.by_stem.entry(stem.clone()).or_default().push(item),
                None => layer.all.push(item),
            }
        }
    }
    layer.summarise();
    layer
}

/// An annotation list (`text`, read from `path`): each line a csv, bound by
/// rank to the media entry of the same rank — the line's frame column counting
/// from the entry's first frame. `media` is how many of the pane's files each
/// of its list's lines gave, when it came from one; a count that differs from
/// the list's is reported, and nothing is shifted.
fn load_list(path: &Path, text: &str, schema: &Schema, media: Option<&[usize]>) -> Layer {
    let mut layer = Layer::default();
    let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
    for f in crate::cli::list_lines(text, &base) {
        let mut entry = Entry::default();
        let read = std::fs::read(&f)
            .map_err(|e| e.to_string())
            .and_then(|b| read_csv(&crate::dai::decode_text(&b), schema));
        match read {
            Ok(items) => {
                for (frame, item) in items {
                    match frame {
                        Some(n) => entry.by_frame.entry(n).or_default().push(item),
                        None => entry.all.push(item),
                    }
                }
            }
            Err(e) => layer.errors.push(format!("{}: {e}", f.display())),
        }
        layer.entries.push(entry);
    }
    if layer.entries.is_empty() {
        layer.errors.push(format!(
            "{}: {}",
            path.display(),
            rust_i18n::t!("status.annot_empty_list")
        ));
    }
    if let Some(sizes) = media {
        if sizes.len() != layer.entries.len() {
            layer.errors.push(format!(
                "{}: {}",
                path.display(),
                rust_i18n::t!(
                    "status.annot_list_mismatch",
                    n = layer.entries.len(),
                    m = sizes.len()
                )
            ));
        }
        let mut at = 0;
        layer.entry_files = sizes
            .iter()
            .map(|&n| {
                at += n;
                at - n
            })
            .chain(std::iter::once(sizes.iter().sum()))
            .collect();
    }
    layer.summarise();
    layer
}

/// A pane's annotation files to read.
pub struct Job {
    pub paths: Vec<PathBuf>,
    /// The list the pane was opened from (its token), if any: an annotation
    /// list binds to its lines.
    pub media: Option<String>,
}

/// The layers read, one per path, in order.
pub type Done = Vec<Arc<Layer>>;

/// The worker the app reads annotation files on.
pub fn loader(ctx: eframe::egui::Context) -> crate::worker::KeyedWorker<Job, Done> {
    crate::worker::KeyedWorker::new(ctx, |job: Job| {
        let schema = schema();
        let media = job.media.as_deref().and_then(crate::cli::list_entry_sizes);
        job.paths
            .iter()
            .map(|p| Arc::new(load(p, &schema, media.as_deref())))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(text: &str) -> Vec<(Option<usize>, Item)> {
        read_csv(text, &Schema::builtin()).unwrap()
    }

    #[test]
    fn reads_centre_size_boxes_with_a_degree_angle() {
        let items = builtin("class,score,cx,cy,w,h,angle\ncar,0.9,10,20,4,2,90\n");
        assert_eq!(items.len(), 1);
        let (frame, it) = &items[0];
        assert_eq!(*frame, None);
        assert_eq!(it.class.as_deref(), Some("car"));
        assert_eq!(it.score, Some(0.9));
        let Shape::Box {
            cx,
            cy,
            w,
            h,
            angle,
        } = it.shape
        else {
            panic!()
        };
        assert_eq!((cx, cy, w, h), (10.0, 20.0, 4.0, 2.0));
        assert!((angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert_eq!(it.tag().as_deref(), Some("car 0.90"));
    }

    #[test]
    fn a_radian_angle_column_takes_the_radian_form() {
        let items = builtin("cx,cy,w,h,theta\n0,0,2,2,1.5\n");
        let Shape::Box { angle, .. } = items[0].1.shape else {
            panic!()
        };
        assert_eq!(angle, 1.5);
    }

    #[test]
    fn reads_corner_boxes_case_insensitively() {
        let items = builtin("XMin;YMin;XMax;YMax\n1;2;5;8\n");
        let Shape::Box { cx, cy, w, h, .. } = items[0].1.shape else {
            panic!()
        };
        assert_eq!((cx, cy, w, h), (3.0, 5.0, 4.0, 6.0));
    }

    #[test]
    fn a_semicolon_csv_reads_decimal_commas_after_a_preamble() {
        let items = builtin("acquisition 12\nrun;B\nx;y;dx;dy\n1,5;2;3;-4,25\n");
        assert_eq!(
            items[0].1.shape,
            Shape::Point {
                x: 1.5,
                y: 2.0,
                vector: Some([3.0, -4.25])
            }
        );
    }

    #[test]
    fn a_point_vector_may_be_polar() {
        let items = builtin("x,y,direction,norm\n0,0,90,2\n");
        let Shape::Point {
            vector: Some(v), ..
        } = items[0].1.shape
        else {
            panic!()
        };
        assert!(v[0].abs() < 1e-6 && (v[1] - 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_sequence_csv_binds_rows_to_frames_and_objects() {
        let items = builtin("frame,track_id,cx,cy,w,h\n0,7,1,1,2,2\n3,7,2,2,2,2\nx,7,0,0,1,1\n");
        let frames: Vec<_> = items.iter().map(|(f, _)| *f).collect();
        assert_eq!(frames, vec![Some(0), Some(3)]);
        assert_eq!(items[1].1.object.as_deref(), Some("7"));
    }

    #[test]
    fn a_row_missing_its_geometry_is_skipped_and_cells_stay_for_hover() {
        let items = builtin("cx,cy,w,h,note\n1,1,,2,a\n1,1,2,2,b\n");
        assert_eq!(items.len(), 1);
        let pairs: Vec<_> = items[0].1.row.pairs().collect();
        assert_eq!(pairs.last(), Some(&("note", "b")));
    }

    #[test]
    fn no_known_columns_is_an_error() {
        assert!(read_csv("a,b\n1,2\n", &Schema::builtin()).is_err());
    }

    #[test]
    fn the_yaml_names_forms_in_order_before_the_builtin_ones() {
        let yaml = "\
annotations:
  frame: [frameIndex]
  frame_base: 1
  class: [className]
  box:
    mine:
      form: center_size
      cx: [bcX]
      cy: [bcY]
      w: [bW]
      h: [bH]
      angle: [bA]
      angle_unit: rad
    corners:
      x1: [l]
      y1: [t]
      x2: [r]
      y2: [b]
  point:
    poi:
      x: [poiX]
      y: [poiY]
";
        let p = crate::proprietary::Proprietary::parse(yaml).unwrap();
        let s = Schema::from_yaml(&p.annotations);
        assert_eq!(s.frame, vec!["frameIndex"]);
        assert_eq!(s.frame_base, 1);
        assert_eq!(s.boxes.len(), 2);
        assert!(
            matches!(&s.boxes[0], BoxForm::CenterSize { unit: AngleUnit::Rad, cx, .. } if cx == &vec!["bcX".to_string()])
        );
        assert!(matches!(&s.boxes[1], BoxForm::Corners { .. }));
        assert_eq!(s.points[0].x, vec!["poiX"]);

        let s = s.then(Schema::builtin());
        let items = read_csv(
            "frameIndex;className;bcX;bcY;bW;bH;bA\n1;truck;5;5;2;2;0,5\n",
            &s,
        )
        .unwrap();
        assert_eq!(items[0].0, Some(0)); // counted from 1
        assert_eq!(items[0].1.class.as_deref(), Some("truck"));
        assert!(matches!(items[0].1.shape, Shape::Box { angle, .. } if angle == 0.5));
    }

    #[test]
    fn a_folder_binds_each_csv_to_its_image_by_stem() {
        let dir = crate::testutil::fixture_dir("annot_folder");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("img_0001.csv"), "cx,cy,w,h\n1,1,2,2\n").unwrap();
        std::fs::write(dir.join("Img_0002.CSV"), "cx,cy,w,h\n1,1,2,2\n3,3,2,2\n").unwrap();
        let layer = load(&dir, &Schema::builtin(), None);
        assert!(layer.errors.is_empty(), "{:?}", layer.errors);
        assert_eq!(layer.items(5, Some("IMG_0002"), None).count(), 2);
        assert_eq!(layer.items(0, Some("img_0001"), None).count(), 1);
        assert_eq!(layer.items(0, Some("other"), None).count(), 0);
    }

    /// An annotation list binds its lines by rank, not by name: line `k` to
    /// the media entry `k`, its frame column counting within that entry.
    #[test]
    fn an_annotation_list_binds_its_lines_by_rank() {
        let dir = crate::testutil::fixture_dir("annot_list");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("first.csv"), "frame,cx,cy,w,h\n1,1,1,2,2\n").unwrap();
        std::fs::write(dir.join("second.csv"), "cx,cy,w,h\n1,1,2,2\n3,3,2,2\n").unwrap();
        let list = dir.join("annotations.txt");
        std::fs::write(
            &list,
            "# detections\nfirst.csv\n\n\"second.csv\"\nmissing.csv\n",
        )
        .unwrap();
        // The media list's lines gave 2 files, none (a video), 3.
        let layer = load(&list, &Schema::builtin(), Some(&[2, 0, 3]));
        assert_eq!(layer.entries.len(), 3);
        assert_eq!(layer.errors.len(), 1, "the missing csv: {:?}", layer.errors);
        assert_eq!(layer.entry_files, [0, 2, 2, 5]);
        assert_eq!(layer.entry_of(0), Some((0, 0)));
        assert_eq!(layer.entry_of(1), Some((0, 0)));
        assert_eq!(layer.entry_of(2), Some((2, 2)), "past the empty entry");
        assert_eq!(layer.entry_of(4), Some((2, 2)));
        assert_eq!(layer.entry_of(5), None);
        assert_eq!(layer.items(0, None, Some((0, 1))).count(), 1);
        assert_eq!(layer.items(0, None, Some((0, 0))).count(), 0);
        assert_eq!(layer.items(9, None, Some((1, 4))).count(), 2);
        assert_eq!(layer.classes.values().sum::<usize>(), 3);

        // A media list of another length is reported, nothing shifted; and
        // without one, each file is an entry.
        let other = load(&list, &Schema::builtin(), Some(&[1, 1]));
        assert_eq!(other.errors.len(), 2, "{:?}", other.errors);
        assert_eq!(other.entry_of(1), Some((1, 1)));
        let own = load(&list, &Schema::builtin(), None);
        assert_eq!(own.entry_of(7), Some((7, 7)));

        // A `.txt` that is a table of annotations still reads as one.
        let table = dir.join("table.txt");
        std::fs::write(&table, "cx,cy,w,h\n1,1,2,2\n").unwrap();
        let t = load(&table, &Schema::builtin(), Some(&[1]));
        assert!(!t.listed() && t.all.len() == 1, "{:?}", t.errors);
    }

    #[test]
    fn a_point_is_inside_a_turned_box_either_way_round() {
        let b = Shape::Box {
            cx: 10.0,
            cy: 10.0,
            w: 8.0,
            h: 2.0,
            angle: std::f32::consts::FRAC_PI_4,
        };
        let mut c = b.corners().unwrap();
        assert!(in_convex(&c, [10.0, 10.0]));
        assert!(in_convex(&c, [12.0, 12.0])); // along the turned long side
        assert!(!in_convex(&c, [13.0, 10.0])); // inside the unturned box only
        c.reverse();
        assert!(in_convex(&c, [12.0, 12.0]));
    }

    #[test]
    fn the_display_hides_classes_and_low_scores_but_never_unscored_items() {
        let items = builtin("class,score,cx,cy,w,h\ncar,0.9,1,1,2,2\nbus,0.2,1,1,2,2\n,,1,1,2,2\n");
        let mut d = Display::default();
        assert!(items.iter().all(|(_, it)| d.keeps(it)));
        d.min_score = 0.5;
        let kept: Vec<_> = items
            .iter()
            .filter(|(_, it)| d.keeps(it))
            .map(|(_, it)| it.class_name())
            .collect();
        assert_eq!(kept, ["car", ""]);
        d.hidden.insert(String::new());
        assert!(!d.keeps(&items[2].1));
    }

    #[test]
    fn a_layer_sums_up_its_classes_scores_and_vectors() {
        let dir = crate::testutil::fixture_dir("annot_summary");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.csv");
        std::fs::write(&f, "class,x,y,dx,dy\ncar,1,1,1,0\ncar,2,2,,\nbus,3,3,,\n").unwrap();
        let layer = load(&f, &Schema::builtin(), None);
        let want: BTreeMap<String, usize> = [("bus".into(), 1), ("car".into(), 2)].into();
        assert_eq!(layer.classes, want);
        assert!(layer.vectors && !layer.scored);
    }

    #[test]
    fn colour_follows_the_class_or_the_object() {
        let items = builtin("class,track_id,cx,cy,w,h\ncar,7,1,1,2,2\ncar,8,1,1,2,2\n");
        let key = |i: usize, by| items[i].1.colour_key(by);
        assert_eq!(key(0, ColourBy::Class), key(1, ColourBy::Class));
        assert_eq!((key(0, ColourBy::Object), key(1, ColourBy::Object)), (7, 8));
    }

    #[test]
    fn box_corners_turn_clockwise_on_screen() {
        let b = Shape::Box {
            cx: 0.0,
            cy: 0.0,
            w: 2.0,
            h: 0.0,
            angle: std::f32::consts::FRAC_PI_2,
        };
        let c = b.corners().unwrap();
        // The right end of a horizontal segment goes down (y grows) a quarter turn on.
        assert!(c[1][0].abs() < 1e-6 && (c[1][1] - 1.0).abs() < 1e-6);
    }
}
