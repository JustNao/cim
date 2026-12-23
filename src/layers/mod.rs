//! Layers (§19, `docs/arch/layers.md`): boxes and points of interest — an
//! annotation set, an algorithm's output, an agent's marks — read from csv
//! files, drawn over a pane by cim itself.
//!
//! - **Model**: an [`Item`] is a [`Shape`] (a box, oriented or not, or a point
//!   with an optional vector) plus its class, score, object id and the whole
//!   row it came from (shown on hover). A [`Layer`] is what one `--layer`
//!   path gave: items per frame, per image file (a folder of per-image csv),
//!   or for every frame.
//! - **Columns** are named by a [`Schema`]: the `layers:` section of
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

mod json;
pub use json::{ANNOTATION, PER_FRAME, TYPES};

/// A shape in **image coordinates** (pixels, y down).
#[derive(Clone, Debug, PartialEq)]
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
    /// A polygon — or several (a MULTIPOLYGON) — as closed rings, a hole being
    /// one more ring (inside is even-odd: [`in_rings`]).
    Polygon { rings: Vec<Vec<[f32; 2]>> },
    /// The points of one instance, with no edges known (a skeleton's nodes).
    Points { pts: Vec<[f32; 2]> },
    /// A label of the whole image or frame (a classification): no geometry,
    /// its tag drawn in the image's corner.
    Label,
    /// An open polyline — or several (a MULTILINESTRING): a distance, a path.
    Line { parts: Vec<Vec<[f32; 2]>> },
    /// An arrow from `from` to `to`, its head at `to`.
    Arrow { from: [f32; 2], to: [f32; 2] },
    /// A cross marking a point.
    Cross { x: f32, y: f32 },
    /// A circle by its centre and radius (image pixels).
    Circle { cx: f32, cy: f32, r: f32 },
    /// A text, its bottom-left corner at `(x, y)`.
    Text { x: f32, y: f32, text: Arc<str> },
}

impl Shape {
    /// The image-space rect the shape spans, `[x0, y0, x1, y1]`; `None` for a
    /// label (no geometry). A text counts as its anchor point.
    pub fn extent(&self) -> Option<[f32; 4]> {
        let span = |pts: &mut dyn Iterator<Item = [f32; 2]>| {
            pts.fold(None, |e: Option<[f32; 4]>, [x, y]| {
                Some(match e {
                    None => [x, y, x, y],
                    Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
                })
            })
        };
        match self {
            Shape::Box { .. } => span(&mut self.corners()?.into_iter()),
            Shape::Point { x, y, .. } | Shape::Cross { x, y } | Shape::Text { x, y, .. } => {
                Some([*x, *y, *x, *y])
            }
            Shape::Polygon { rings } => span(&mut rings.iter().flatten().copied()),
            Shape::Points { pts } => span(&mut pts.iter().copied()),
            Shape::Line { parts } => span(&mut parts.iter().flatten().copied()),
            Shape::Arrow { from, to } => span(&mut [*from, *to].into_iter()),
            Shape::Circle { cx, cy, r } => Some([cx - r, cy - r, cx + r, cy + r]),
            Shape::Label => None,
        }
    }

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

/// Whether `p` lies inside `rings` — closed polygons, a ring inside another
/// a hole (even-odd), either winding — mapped to the screen, for the hover.
pub fn in_rings(rings: &[Vec<[f32; 2]>], p: [f32; 2]) -> bool {
    let mut inside = false;
    for ring in rings {
        for (k, a) in ring.iter().enumerate() {
            let b = ring[(k + 1) % ring.len()];
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                inside = !inside;
            }
        }
    }
    inside
}

/// How far `p` lies from the polyline `pts` (a single point: from it) —
/// mapped to the screen, for the hover of a line or an arrow.
pub fn path_distance(pts: &[[f32; 2]], p: [f32; 2]) -> f32 {
    let seg = |a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
    };
    match pts {
        [] => f32::INFINITY,
        [a] => seg(*a, *a),
        _ => pts
            .windows(2)
            .map(|w| seg(w[0], w[1]))
            .fold(f32::INFINITY, f32::min),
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

/// What a column of an layer csv was read as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Places the shape (a box's or a point's coordinates, an angle, a vector).
    Geometry,
    Frame,
    Class,
    Score,
    Object,
    /// Read as nothing: shown on hover, offered for the tag.
    Other,
}

/// The csv row an item was read from: the file's header, what each column
/// was read as, and the row's cells, shown on hover.
#[derive(Debug)]
pub struct Row {
    pub fields: Arc<[String]>,
    pub roles: Arc<[Role]>,
    pub values: Vec<String>,
}

impl Row {
    /// `(column, value)` for every non-empty cell, in file order — but the
    /// columns placing the shape, which the drawing already shows.
    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fields
            .iter()
            .zip(self.roles.iter())
            .zip(&self.values)
            .filter(|((_, r), _)| **r != Role::Geometry)
            .map(|((f, _), v)| (f.as_str(), v.trim()))
            .filter(|(_, v)| !v.is_empty())
    }

    /// The (trimmed, non-empty) cell of column `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        let at = self.fields.iter().position(|f| f == name)?;
        Some(self.values.get(at)?.trim()).filter(|v| !v.is_empty())
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub shape: Shape,
    /// The class as the csv has it (often an id).
    pub class: Option<Arc<str>>,
    /// Its name in the ontology, and its group in the mapping ([`ClassTables`]).
    pub name: Option<Arc<str>>,
    pub group: Option<Arc<str>>,
    pub score: Option<f64>,
    pub object: Option<Arc<str>>,
    pub row: Arc<Row>,
}

impl Item {
    /// Its class in the set `set`, each falling back on the one before: the
    /// group, else the name, else the csv's class.
    pub fn label(&self, set: ClassSet) -> Option<&str> {
        let id = self.class.as_deref();
        let name = self.name.as_deref().or(id);
        match set {
            ClassSet::Id => id,
            ClassSet::Name => name,
            ClassSet::Group => self.group.as_deref().or(name),
        }
    }

    /// Its class in `set`, `""` without one — the key the class filter hides by.
    pub fn class_name(&self, set: ClassSet) -> &str {
        self.label(set).unwrap_or("")
    }

    /// The text drawn on the image beside the shape: the fields `fields` asks
    /// for that the item has, in order — the class (in `set`), the object id,
    /// the score, then the chosen columns' cells.
    pub fn tag(&self, fields: &TagFields, set: ClassSet) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if fields.class {
            parts.extend(self.label(set).map(str::to_string));
        }
        if fields.object {
            parts.extend(self.object.as_deref().map(|o| format!("#{o}")));
        }
        if fields.score {
            parts.extend(self.score.map(|s| format!("{s:.2}")));
        }
        for c in &fields.columns {
            parts.extend(self.row.get(c).map(str::to_string));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    /// Which colour the item takes, stable across files and panes: by its
    /// class in `set` (else its object id), or by its object id (else its
    /// class) — a number is its own index, a name hashed. (By layer, the item
    /// can't tell: [`Display::colour_key`] knows the layer.)
    pub fn colour_key(&self, by: ColourBy, set: ClassSet) -> u64 {
        let class = self.label(set);
        let object = self.object.as_deref();
        let (first, then) = match by {
            ColourBy::Class | ColourBy::Layer => (class, object),
            ColourBy::Object => (object, class),
        };
        key_of(first.or(then).unwrap_or(""))
    }
}

/// Which class an item is shown by (tag, filter, colour): the csv's own, its
/// name in the ontology, or its group in the mapping — each falling back on
/// the one before where a table has no entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClassSet {
    Id,
    #[default]
    Name,
    Group,
}

impl ClassSet {
    pub const ALL: [ClassSet; 3] = [ClassSet::Id, ClassSet::Name, ClassSet::Group];

    /// Its view-command token (`--layer-classes`).
    pub fn token(self) -> &'static str {
        match self {
            ClassSet::Id => "id",
            ClassSet::Name => "name",
            ClassSet::Group => "group",
        }
    }

    pub fn parse(s: &str) -> Option<ClassSet> {
        ClassSet::ALL.into_iter().find(|c| c.token() == s.trim())
    }
}

/// What an item's tag on the image shows (the user's choice, kept in the
/// config): the class, the score, the object id, and the cells of other columns
/// by name.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TagFields {
    pub class: bool,
    pub score: bool,
    pub object: bool,
    pub columns: Vec<String>,
}

impl Default for TagFields {
    fn default() -> Self {
        TagFields {
            class: true,
            score: true,
            object: false,
            columns: Vec::new(),
        }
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

/// What one `--layer` path gave.
#[derive(Debug, Default)]
pub struct Layer {
    /// Items on every frame (a csv without a frame column).
    pub all: Vec<Item>,
    /// Items by frame index (a sequence csv's frame column, 0-based).
    pub by_frame: HashMap<usize, Vec<Item>>,
    /// Items by the lowercased stem of the image they belong to (a folder of
    /// per-image csv: `img_0012.csv` annotates `img_0012.tif`).
    pub by_stem: HashMap<String, Vec<Item>>,
    /// A layer **list**'s lines (§19.5.1), by rank: the items of the
    /// media entry of the same rank. Empty for a csv or a folder.
    pub entries: Vec<Entry>,
    /// The first of the pane's files each media entry holds, then their
    /// total, when the pane was opened from a list (one line may give a
    /// sequence, or nothing); empty when each file is an entry of its own.
    pub entry_files: Vec<usize>,
    /// Files that could not be read, as `path: why`.
    pub errors: Vec<String>,
    /// A JSON document's annotation groups, in file order (each a layer of its
    /// own once the app splits the file: `path#group`).
    pub groups: Vec<String>,
    /// Annotations read but not drawn (a JSON document's issues and time
    /// segments).
    pub skipped: usize,
    /// Why, mark by mark, for an agent (§19.4; protocol text, English): a
    /// file's marks that don't read are left out where an agent's own
    /// document is refused.
    pub notes: Vec<String>,
    /// What the panel lists of it ([`Layer::summarise`]): the items by class
    /// in each [`ClassSet`] (indexed by it; `""` for those without one),
    /// the items of each [`Kind`] (indexed by it), whether any has a class
    /// id, an object id, a score, a vector, a name or a group, and the
    /// columns read as nothing (offered for the tag).
    pub classes: [BTreeMap<String, usize>; 3],
    pub kinds: [usize; Kind::COUNT],
    pub classed: bool,
    pub objects: bool,
    pub scored: bool,
    pub vectors: bool,
    pub named: bool,
    pub grouped: bool,
    pub columns: BTreeSet<String>,
    /// What a plugin draws of it (§20.4), in place of items.
    pub plugin: Option<Arc<crate::plugins::PluginLayer>>,
}

/// One line of a layer list: its csv's items, by frame **within** the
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

    /// Whether the layer is a layer list, bound by entry.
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

    /// Keep `notes` of file `f`, those of the first files that have some.
    fn note(&mut self, f: &Path, notes: Vec<String>) {
        if !notes.is_empty() && self.notes.len() < UNREAD_LISTED {
            self.notes
                .push(format!("{}: {}", f.display(), notes.join("; ")));
        }
    }

    /// The number of items.
    pub fn len(&self) -> usize {
        self.classes[0].values().sum()
    }

    /// Fill the summary the panel reads, once the items are in.
    fn summarise(&mut self) {
        let mut classes: [BTreeMap<String, usize>; 3] = Default::default();
        let mut kinds = [0; Kind::COUNT];
        let (mut classed, mut objects) = (false, false);
        let (mut scored, mut vectors) = (false, false);
        let (mut named, mut grouped) = (false, false);
        let mut columns = BTreeSet::new();
        let mut header: Option<&Arc<[String]>> = None;
        for it in self.every_item() {
            for (set, map) in ClassSet::ALL.into_iter().zip(&mut classes) {
                *map.entry(it.class_name(set).to_string()).or_insert(0) += 1;
            }
            kinds[Kind::of(&it.shape) as usize] += 1;
            classed |= it.class.is_some();
            objects |= it.object.is_some();
            named |= it.name.is_some();
            grouped |= it.group.is_some();
            // A file's header once, not per row.
            if !header.is_some_and(|h| Arc::ptr_eq(h, &it.row.fields)) {
                header = Some(&it.row.fields);
                for (f, r) in it.row.fields.iter().zip(it.row.roles.iter()) {
                    if *r == Role::Other && !f.is_empty() {
                        columns.insert(f.clone());
                    }
                }
            }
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
        (self.kinds, self.classed, self.objects) = (kinds, classed, objects);
        (self.named, self.grouped, self.columns) = (named, grouped, columns);
    }
}

impl Layer {
    /// The kinds of item it holds, in [`Kind::ALL`]'s order.
    pub fn kinds(&self) -> impl Iterator<Item = Kind> + '_ {
        Kind::ALL
            .into_iter()
            .filter(|k| self.kinds[*k as usize] > 0)
    }
}

/// The kinds of item a layer draws, as the Layers window groups their look:
/// one size per kind, shared by every layer holding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Box,
    Polygon,
    Line,
    /// A point of interest, with or without its vector.
    Point,
    /// A skeleton's nodes (`Shape::Points`).
    Skeleton,
    /// A label of the whole image.
    Label,
    /// An agent's arrows, crosses, circles and texts.
    Mark,
}

impl Kind {
    pub const COUNT: usize = 7;
    pub const ALL: [Kind; Kind::COUNT] = [
        Kind::Box,
        Kind::Polygon,
        Kind::Line,
        Kind::Point,
        Kind::Skeleton,
        Kind::Label,
        Kind::Mark,
    ];

    /// The kind `shape` is drawn as.
    pub fn of(shape: &Shape) -> Kind {
        match shape {
            Shape::Box { .. } => Kind::Box,
            Shape::Polygon { .. } => Kind::Polygon,
            Shape::Line { .. } => Kind::Line,
            Shape::Point { .. } => Kind::Point,
            Shape::Points { .. } => Kind::Skeleton,
            Shape::Label => Kind::Label,
            Shape::Arrow { .. }
            | Shape::Cross { .. }
            | Shape::Circle { .. }
            | Shape::Text { .. } => Kind::Mark,
        }
    }

    /// Its view-command token (`--layer-size KIND=F`).
    pub fn token(self) -> &'static str {
        match self {
            Kind::Box => "box",
            Kind::Polygon => "polygon",
            Kind::Line => "line",
            Kind::Point => "point",
            Kind::Skeleton => "skeleton",
            Kind::Label => "label",
            Kind::Mark => "mark",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.token() == s.trim())
    }

    /// Its size by default, in screen points: the outline's width for boxes,
    /// polygons and lines, the mark's radius for points and skeleton nodes.
    /// `None` for a kind drawn at no size of its own (a label's tag, an
    /// agent's marks).
    pub fn default_size(self) -> Option<f32> {
        match self {
            Kind::Box | Kind::Polygon | Kind::Line => Some(1.5),
            Kind::Point => Some(3.5),
            Kind::Skeleton => Some(2.5),
            Kind::Label | Kind::Mark => None,
        }
    }

    /// Whether its size is an outline's width (else a mark's radius).
    pub fn sized_by_width(self) -> bool {
        matches!(self, Kind::Box | Kind::Polygon | Kind::Line)
    }
}

/// What an item's colour follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColourBy {
    #[default]
    Class,
    Object,
    /// By the layer the item is in (its place in the pane's list): ground
    /// truth and an algorithm's output told apart on one image.
    Layer,
}

impl ColourBy {
    /// Its view-command token (`--layer-colour`).
    pub fn token(self) -> &'static str {
        match self {
            ColourBy::Class => "class",
            ColourBy::Object => "object",
            ColourBy::Layer => "layer",
        }
    }

    pub fn parse(s: &str) -> Option<ColourBy> {
        match s.trim() {
            "class" => Some(ColourBy::Class),
            "object" => Some(ColourBy::Object),
            "layer" => Some(ColourBy::Layer),
            _ => None,
        }
    }
}

/// How the layers are shown, the same over every pane: which classes are
/// hidden, the least score shown, the vectors' scale, each kind's size and
/// what the colours follow. Set in the Layers window, replayed by the view
/// command.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub hidden: BTreeSet<String>,
    /// Items scored under it are hidden; an item without a score never is.
    pub min_score: f64,
    pub vector_scale: f32,
    /// Each [`Kind`]'s size (indexed by it; see [`Kind::default_size`]),
    /// for every layer holding it.
    pub sizes: [f32; Kind::COUNT],
    pub colour: ColourBy,
    /// Which class the items go by (`hidden` names classes in it).
    pub classes: ClassSet,
}

impl Default for Display {
    fn default() -> Self {
        Display {
            hidden: BTreeSet::new(),
            min_score: 0.0,
            vector_scale: 1.0,
            sizes: Kind::ALL.map(|k| k.default_size().unwrap_or(0.0)),
            colour: ColourBy::Class,
            classes: ClassSet::Name,
        }
    }
}

impl Display {
    /// Kind `k`'s size (see [`Kind::default_size`]).
    pub fn size(&self, k: Kind) -> f32 {
        self.sizes[k as usize]
    }

    /// Whether `item` is drawn.
    pub fn keeps(&self, item: &Item) -> bool {
        !self.hidden.contains(item.class_name(self.classes))
            && item.score.is_none_or(|s| s >= self.min_score)
    }

    /// `item`'s colour key, as this display colours it; `rank` is its
    /// layer's place in its pane's list.
    pub fn colour_key(&self, item: &Item, rank: usize) -> u64 {
        match self.colour {
            ColourBy::Layer => rank as u64,
            by => item.colour_key(by, self.classes),
        }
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
    /// An ontology's columns: the class id, its name.
    pub ontology_id: Names,
    pub ontology_name: Names,
    /// A mapping's columns: the class (id, else name) mapped, its group.
    pub mapping_from: Names,
    pub mapping_to: Names,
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
                "class_id",
                "category_id",
                "label_id",
            ]),
            score: names(&["score", "confidence", "conf", "probability"]),
            ontology_id: names(&["id", "class_id", "category_id", "label_id", "class"]),
            ontology_name: names(&["name", "class_name", "category_name", "label"]),
            mapping_from: names(&["id", "class_id", "category_id", "from", "source", "class"]),
            mapping_to: names(&["group", "to", "target", "mapped", "name"]),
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

    /// The `layers:` section of `proprietary.yaml` (keys without the
    /// `layers.` prefix, in file order). Forms are named mappings — the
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
                "ontology.id" => s.ontology_id = list(e),
                "ontology.name" => s.ontology_name = list(e),
                "mapping.from" => s.mapping_from = list(e),
                "mapping.to" => s.mapping_to = list(e),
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
        join(&mut self.ontology_id, other.ontology_id);
        join(&mut self.ontology_name, other.ontology_name);
        join(&mut self.mapping_from, other.mapping_from);
        join(&mut self.mapping_to, other.mapping_to);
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
        Arc::new(Schema::from_yaml(&crate::proprietary::get().layers).then(Schema::builtin()))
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

    /// What each of `n` columns is read as.
    fn roles(&self, n: usize) -> Vec<Role> {
        let mut roles = vec![Role::Other; n];
        let mut set = |c: Option<usize>, r: Role| {
            if let Some(slot) = c.and_then(|c| roles.get_mut(c)) {
                *slot = r;
            }
        };
        set(self.frame, Role::Frame);
        set(self.object, Role::Object);
        set(self.class, Role::Class);
        set(self.score, Role::Score);
        match &self.boxes {
            Some(BoxCols::CenterSize(c, a, _)) => {
                c.iter().for_each(|&c| set(Some(c), Role::Geometry));
                set(*a, Role::Geometry);
            }
            Some(BoxCols::TopLeft(c) | BoxCols::Corners(c)) => {
                c.iter().for_each(|&c| set(Some(c), Role::Geometry));
            }
            None => {}
        }
        if let Some(p) = &self.point {
            p.xy.iter().for_each(|&c| set(Some(c), Role::Geometry));
            if let Some((v, ..)) = &p.vector {
                v.iter().for_each(|&c| set(Some(c), Role::Geometry));
            }
        }
        roles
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
        return Err(rust_i18n::t!("status.layer_no_columns").into_owned());
    };
    let fields: Arc<[String]> = header.iter().map(|h| h.trim().to_string()).collect();
    let roles: Arc<[Role]> = cols.roles(fields.len()).into();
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
            roles: Arc::clone(&roles),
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
                    name: None,
                    group: None,
                    score,
                    object: object.clone(),
                    row: Arc::clone(&row),
                },
            ));
        }
    }
    Ok(out)
}

/// A file a layer folder binds by stem: one of `proprietary.yaml`'s
/// `layers.extensions` when it lists any; else any file but a hidden one or a
/// media file (a folder may hold the images beside their annotations) — a
/// csv may be named anything, read by content.
fn is_layer_file(p: &Path) -> bool {
    let exts = &crate::proprietary::get().layer_extensions;
    p.is_file()
        && !p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        && match exts.is_empty() {
            true => crate::media::Format::of(p).is_none(),
            false => crate::proprietary::has_extension(p, exts),
        }
}

/// Whether a layer file is a JSON document: by its extension, else by its
/// first character (an object or an array), whatever it is named.
fn is_json(p: &Path, text: &str) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || text.trim_start().starts_with(['{', '['])
}

/// An agent's JSON annotation document, checked (§19.4): its items counted,
/// and where each drawn mark lies (its place in the document, its extent,
/// whether it is an upright box).
pub struct Checked {
    pub items: usize,
    pub marks: Vec<(String, [f32; 4], bool)>,
    /// The fields nothing reads, and how many annotations hold each.
    pub ignored: BTreeMap<String, usize>,
}

/// How many unreadable marks a refusal, or a layer's notes, list by name.
const UNREAD_LISTED: usize = 10;

/// Check an agent's JSON annotation document (§19.4) before it is held: it
/// reads, and so does every mark of it — an agent would otherwise report
/// marks drawn that cim skipped. A refusal names the marks at fault.
pub fn check_json(text: &str) -> Result<Checked, String> {
    let doc = json::read_json(text, &schema(), None)?;
    let audit = json::audit(text, None)?;
    if !audit.unread.is_empty() {
        return Err(format!(
            "{} annotation(s) can't be drawn as asked, so none is: {}",
            audit.unread.len(),
            audit.told(UNREAD_LISTED).join("; ")
        ));
    }
    Ok(Checked {
        items: doc.items.len(),
        marks: audit.marks,
        ignored: audit.ignored,
    })
}

/// What an agent's layer path starts with (`agent:<name>`, §19.4): a JSON
/// document sent over the channel, held in memory with its pane — not a file.
pub const INLINE: &str = "agent:";

/// Whether `path` names an agent's in-memory layer ([`INLINE`]).
pub fn is_inline(path: &Path) -> bool {
    path.to_str().is_some_and(|s| s.starts_with(INLINE))
}

/// A layer path and the JSON annotation group it names, if any:
/// `doc.json#model` is group `model` of `doc.json` — unless a file is really
/// named so. An agent's layer (`agent:<name>#model`) is never a file.
pub fn split_group(path: &Path) -> (PathBuf, Option<String>) {
    if path.exists() {
        return (path.to_path_buf(), None);
    }
    let s = path.to_string_lossy();
    match s.rsplit_once('#') {
        Some((file, group)) if Path::new(file).is_file() || is_inline(Path::new(file)) => {
            (PathBuf::from(file), Some(group.to_string()))
        }
        _ => (path.to_path_buf(), None),
    }
}

/// What one annotation file gave: its items, each with its frame when the
/// file has frames, and — a JSON document — its groups and what it doesn't
/// draw.
#[derive(Default)]
struct Read {
    items: Vec<(Option<usize>, Item)>,
    groups: Vec<String>,
    skipped: usize,
    notes: Vec<String>,
}

/// Read annotation file `path` (a JSON document — only its group `group`
/// when one is named — else a csv), or `inline`, an agent's JSON document,
/// in its place.
fn read_file(
    path: &Path,
    schema: &Schema,
    group: Option<&str>,
    inline: Option<&str>,
) -> Result<Read, String> {
    let text = match inline {
        Some(text) => text.to_string(),
        None => std::fs::read(path)
            .map(|b| crate::dai::decode_text(&b))
            .map_err(|e| e.to_string())?,
    };
    if inline.is_some() || is_json(path, &text) {
        let doc = json::read_json(&text, schema, group)?;
        let notes = match doc.skipped > 0 || doc.framed {
            true => json::audit(&text, group)?.told(UNREAD_LISTED),
            false => Vec::new(),
        };
        return Ok(Read {
            notes,
            items: doc.items,
            groups: doc.groups,
            skipped: doc.skipped,
        });
    }
    Ok(Read {
        items: read_csv(&text, schema)?,
        ..Default::default()
    })
}

/// Read `path` — a csv or a JSON document (one group of it: `doc.json#group`),
/// or a folder of per-image ones — into a layer; `inline` is an agent's
/// document, read in place of the file (§19.4). Never fails: what couldn't be
/// read is in `errors`.
pub fn load(
    path: &Path,
    schema: &Schema,
    media: Option<&[usize]>,
    classes: &ClassTables,
    inline: Option<&str>,
) -> Layer {
    let (path, group) = split_group(path);
    let path = path.as_path();
    if let Some(id) = crate::plugins::layer_for(path).filter(|_| inline.is_none()) {
        let mut layer = Layer::default();
        match crate::plugins::PluginLayer::open(id, path) {
            Ok(p) => layer.plugin = Some(Arc::new(p)),
            Err(why) => layer.errors.push(why),
        }
        return layer;
    }
    // A `.txt` / `.lst` that isn't itself a table of annotations is a list of
    // them, a line per media entry (§19.5.1).
    if inline.is_none() && !path.is_dir() && crate::cli::is_list(&path.to_string_lossy()) {
        if let Ok(text) = std::fs::read(path).map(|b| crate::dai::decode_text(&b)) {
            if read_csv(&text, schema).is_err() {
                return load_list(path, &text, schema, media, classes);
            }
        }
    }
    let mut layer = Layer::default();
    let files: Vec<PathBuf> = if path.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(path)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| is_layer_file(p))
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        if v.is_empty() {
            layer.errors.push(format!(
                "{}: {}",
                path.display(),
                rust_i18n::t!("status.layer_empty_folder")
            ));
        }
        v
    } else {
        vec![path.to_path_buf()]
    };
    let per_image = path.is_dir();
    for f in files {
        let read = match read_file(&f, schema, group.as_deref(), inline) {
            Ok(read) => read,
            Err(e) => {
                let e = crate::plugins::unused_for(&f).unwrap_or(e);
                layer.errors.push(format!("{}: {e}", f.display()));
                continue;
            }
        };
        layer.skipped += read.skipped;
        layer.note(&f, read.notes);
        if !per_image {
            layer.groups = read.groups;
        }
        let items = read.items;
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
    classes.apply(&mut layer);
    layer.summarise();
    layer
}

/// A layer list (`text`, read from `path`): each line a csv, bound by
/// rank to the media entry of the same rank — the line's frame column counting
/// from the entry's first frame. `media` is how many of the pane's files each
/// of its list's lines gave, when it came from one; a count that differs from
/// the list's is reported, and nothing is shifted.
fn load_list(
    path: &Path,
    text: &str,
    schema: &Schema,
    media: Option<&[usize]>,
    classes: &ClassTables,
) -> Layer {
    let mut layer = Layer::default();
    let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
    for f in crate::cli::list_lines(text, &base) {
        let mut entry = Entry::default();
        match read_file(&f, schema, None, None) {
            Ok(read) => {
                layer.skipped += read.skipped;
                layer.note(&f, read.notes);
                for (frame, item) in read.items {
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
            rust_i18n::t!("status.layer_empty_list")
        ));
    }
    if let Some(sizes) = media {
        if sizes.len() != layer.entries.len() {
            layer.errors.push(format!(
                "{}: {}",
                path.display(),
                rust_i18n::t!(
                    "status.layer_list_mismatch",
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
    classes.apply(&mut layer);
    layer.summarise();
    layer
}

/// The files the layers at `paths` read, as they are on disk now — a folder's
/// csv, a list and its lines, a file itself — for the watch to sign: a file
/// that isn't there is left out (one appearing then changes the signature).
pub fn watched_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        let (p, _) = split_group(p);
        let p = &p;
        if p.is_dir() {
            let mut v: Vec<PathBuf> = std::fs::read_dir(p)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| is_layer_file(p) || crate::plugins::draws(p))
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            out.extend(v);
            continue;
        }
        if !p.is_file() {
            continue;
        }
        out.push(p.clone());
        if crate::cli::is_list(&p.to_string_lossy()) {
            if let Ok(text) = std::fs::read(p).map(|b| crate::dai::decode_text(&b)) {
                let base = p.parent().map(Path::to_path_buf).unwrap_or_default();
                out.extend(crate::cli::list_lines(&text, &base).filter(|f| f.is_file()));
            }
        }
    }
    out
}

/// A pane's layer files to read.
pub struct Job {
    pub paths: Vec<PathBuf>,
    /// The list the pane was opened from (its token), if any: a layer
    /// list binds to its lines.
    pub media: Option<String>,
    /// The ontology and mapping the classes are read through.
    pub classes: ClassFiles,
    /// An agent's documents, by layer path less its group (`agent:<name>`).
    pub inline: HashMap<PathBuf, Arc<str>>,
}

// ---------------------------------------------------------------------------
// Ontology and mapping

/// The files the classes are read through, for every pane: an **ontology**
/// (class id → name) and a **mapping** (class → group: custom groups, another
/// set of classes). Each a csv, its columns named by the [`Schema`]
/// (`ontology.*` / `mapping.*` in `proprietary.yaml`), or two headerless
/// columns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassFiles {
    pub ontology: Option<PathBuf>,
    pub mapping: Option<PathBuf>,
}

/// [`ClassFiles`] read: what each class id is named, and grouped as.
#[derive(Debug, Default)]
pub struct ClassTables {
    names: HashMap<String, Arc<str>>,
    groups: HashMap<String, Arc<str>>,
    /// Files that could not be read, as `path: why`.
    pub errors: Vec<String>,
}

/// A class as the tables key it: trimmed, and a whole number written plainly
/// (`3.0` is `3`), so an id reads the same from any file.
fn class_key(s: &str) -> String {
    let s = s.trim();
    match s.parse::<f64>() {
        Ok(v) if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e15 => format!("{}", v as i64),
        _ => s.to_string(),
    }
}

impl ClassTables {
    pub fn read(files: &ClassFiles, schema: &Schema) -> ClassTables {
        let mut t = ClassTables::default();
        let mut read = |path: &Option<PathBuf>, from: &Names, to: &Names| {
            let path = path.as_ref()?;
            let table = std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|b| read_table(&crate::dai::decode_text(&b), from, to));
            table
                .map_err(|e| t.errors.push(format!("{}: {e}", path.display())))
                .ok()
        };
        let names = read(&files.ontology, &schema.ontology_id, &schema.ontology_name);
        let groups = read(&files.mapping, &schema.mapping_from, &schema.mapping_to);
        t.names = names.unwrap_or_default();
        t.groups = groups.unwrap_or_default();
        t
    }

    /// Name and group every item of `layer`: its class in the ontology, and
    /// its class — else its name — in the mapping.
    fn apply(&self, layer: &mut Layer) {
        if self.names.is_empty() && self.groups.is_empty() {
            return;
        }
        let apply = |it: &mut Item| {
            let Some(class) = it.class.as_deref().map(class_key) else {
                return;
            };
            it.name = self.names.get(&class).cloned();
            it.group = self
                .groups
                .get(&class)
                .or_else(|| self.groups.get(&class_key(it.name.as_deref()?)))
                .cloned();
        };
        layer.all.iter_mut().for_each(apply);
        for items in layer
            .by_frame
            .values_mut()
            .chain(layer.by_stem.values_mut())
        {
            items.iter_mut().for_each(apply);
        }
        for e in &mut layer.entries {
            e.all.iter_mut().for_each(apply);
            e.by_frame.values_mut().flatten().for_each(apply);
        }
    }
}

/// A two-column table (`from` → `to`) from csv `text`: the columns named in
/// its header (the first of [`HEADER_SCAN`] lines holding both), else — no
/// such header — its first two columns from the first line.
pub fn read_table(
    text: &str,
    from: &Names,
    to: &Names,
) -> Result<HashMap<String, Arc<str>>, String> {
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
            let cols = [find(&header, from)?, find(&header, to)?];
            (cols[0] != cols[1]).then_some((n + 1, sep, cols))
        });
    let (at, sep, [a, b]) = match found {
        Some(f) => f,
        None => {
            let sep = lines
                .first()
                .and_then(|l| separator(l))
                .ok_or_else(|| rust_i18n::t!("status.layer_no_table").into_owned())?;
            (0, sep, [0, 1])
        }
    };
    let mut out = HashMap::new();
    for l in &lines[at..] {
        let cells = crate::dai::split_csv(l, sep);
        let (Some(k), Some(v)) = (cells.get(a), cells.get(b)) else {
            continue;
        };
        let (k, v) = (class_key(k), v.trim());
        if !k.is_empty() && !v.is_empty() {
            out.insert(k, Arc::from(v));
        }
    }
    Ok(out)
}

/// The layers read, one per path, in order.
pub type Done = Vec<Arc<Layer>>;

/// The worker the app reads layer files on.
pub fn loader(ctx: eframe::egui::Context) -> crate::worker::KeyedWorker<Job, Done> {
    crate::worker::KeyedWorker::new(ctx, |job: Job| {
        let schema = schema();
        let media = job.media.as_deref().and_then(crate::cli::list_entry_sizes);
        let classes = ClassTables::read(&job.classes, &schema);
        let mut layers: Vec<Layer> = job
            .paths
            .iter()
            .map(|p| {
                let inline = job.inline.get(&split_group(p).0).map(|t| &**t);
                load(p, &schema, media.as_deref(), &classes, inline)
            })
            .collect();
        // The tables' own errors, once (on the first layer).
        if let Some(first) = layers.first_mut() {
            first.errors.extend(classes.errors);
        }
        layers.into_iter().map(Arc::new).collect()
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
        assert_eq!(
            it.tag(&TagFields::default(), ClassSet::Name).as_deref(),
            Some("car 0.90")
        );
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
        assert_eq!(pairs, [("note", "b")], "the coordinates aren't repeated");
    }

    #[test]
    fn no_known_columns_is_an_error() {
        assert!(read_csv("a,b\n1,2\n", &Schema::builtin()).is_err());
    }

    #[test]
    fn the_yaml_names_forms_in_order_before_the_builtin_ones() {
        let yaml = "\
layers:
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
  ontology:
    id: [catId]
    name: [catName]
  mapping:
    from: [catId]
    to: [superCat]
";
        let p = crate::proprietary::Proprietary::parse(yaml).unwrap();
        let s = Schema::from_yaml(&p.layers);
        assert_eq!(s.frame, vec!["frameIndex"]);
        assert_eq!(s.frame_base, 1);
        assert_eq!(s.boxes.len(), 2);
        assert!(
            matches!(&s.boxes[0], BoxForm::CenterSize { unit: AngleUnit::Rad, cx, .. } if cx == &vec!["bcX".to_string()])
        );
        assert!(matches!(&s.boxes[1], BoxForm::Corners { .. }));
        assert_eq!(s.points[0].x, vec!["poiX"]);
        assert_eq!(
            (s.ontology_id.clone(), s.ontology_name.clone()),
            (vec!["catId".to_string()], vec!["catName".to_string()])
        );
        assert_eq!(s.mapping_to, vec!["superCat"]);
        let t = read_table("superCat,catId\nanimal,7\n", &s.mapping_from, &s.mapping_to).unwrap();
        assert_eq!(t.get("7").map(|v| &**v), Some("animal"));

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
        let dir = crate::testutil::fixture_dir("layer_folder");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("img_0001.csv"), "cx,cy,w,h\n1,1,2,2\n").unwrap();
        std::fs::write(dir.join("Img_0002.CSV"), "cx,cy,w,h\n1,1,2,2\n3,3,2,2\n").unwrap();
        let layer = load(
            &dir,
            &Schema::builtin(),
            None,
            &ClassTables::default(),
            None,
        );
        assert!(layer.errors.is_empty(), "{:?}", layer.errors);
        assert_eq!(layer.items(5, Some("IMG_0002"), None).count(), 2);
        assert_eq!(layer.items(0, Some("img_0001"), None).count(), 1);
        assert_eq!(layer.items(0, Some("other"), None).count(), 0);
    }

    /// A layer's file is read whatever it is named: a csv by any extension,
    /// a JSON document by its content; a folder binds them all by stem but
    /// its media files and hidden ones.
    #[test]
    fn a_layer_reads_whatever_its_extension() {
        let dir = crate::testutil::fixture_dir("layer_any_ext");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("img_0001.det"), "cx,cy,w,h\n1,1,2,2\n").unwrap();
        std::fs::write(
            dir.join("img_0002"),
            r#"{"annotation_groups": [{"group_id": "g", "annotations": [
                {"data": {"type": "bbox", "coordinates": [0, 0, 2, 2]}},
                {"data": {"type": "bbox", "coordinates": [3, 3, 2, 2]}}]}]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("img_0001.tif"), b"").unwrap();
        std::fs::write(dir.join(".hidden"), "junk").unwrap();
        let load_at = |p: &Path| load(p, &Schema::builtin(), None, &ClassTables::default(), None);
        let one = load_at(&dir.join("img_0001.det"));
        assert!(one.errors.is_empty(), "{:?}", one.errors);
        assert_eq!(one.items(0, None, None).count(), 1);
        let json = load_at(&dir.join("img_0002"));
        assert!(json.errors.is_empty(), "{:?}", json.errors);
        assert_eq!(json.items(0, None, None).count(), 2);
        let folder = load_at(&dir);
        assert!(folder.errors.is_empty(), "{:?}", folder.errors);
        assert_eq!(folder.items(0, Some("img_0001"), None).count(), 1);
        assert_eq!(folder.items(0, Some("img_0002"), None).count(), 2);
    }

    /// A layer list binds its lines by rank, not by name: line `k` to
    /// the media entry `k`, its frame column counting within that entry.
    #[test]
    fn a_layer_list_binds_its_lines_by_rank() {
        let dir = crate::testutil::fixture_dir("layer_list");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("first.csv"), "frame,cx,cy,w,h\n1,1,1,2,2\n").unwrap();
        std::fs::write(dir.join("second.csv"), "cx,cy,w,h\n1,1,2,2\n3,3,2,2\n").unwrap();
        let list = dir.join("detections.txt");
        std::fs::write(
            &list,
            "# detections\nfirst.csv\n\n\"second.csv\"\nmissing.csv\n",
        )
        .unwrap();
        // The media list's lines gave 2 files, none (a video), 3.
        let layer = load(
            &list,
            &Schema::builtin(),
            Some(&[2, 0, 3]),
            &ClassTables::default(),
            None,
        );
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
        assert_eq!(layer.len(), 3);

        // A media list of another length is reported, nothing shifted; and
        // without one, each file is an entry.
        let other = load(
            &list,
            &Schema::builtin(),
            Some(&[1, 1]),
            &ClassTables::default(),
            None,
        );
        assert_eq!(other.errors.len(), 2, "{:?}", other.errors);
        assert_eq!(other.entry_of(1), Some((1, 1)));
        let own = load(
            &list,
            &Schema::builtin(),
            None,
            &ClassTables::default(),
            None,
        );
        assert_eq!(own.entry_of(7), Some((7, 7)));

        // A `.txt` that is a table of annotations still reads as one.
        let table = dir.join("table.txt");
        std::fs::write(&table, "cx,cy,w,h\n1,1,2,2\n").unwrap();
        let t = load(
            &table,
            &Schema::builtin(),
            Some(&[1]),
            &ClassTables::default(),
            None,
        );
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
    fn a_path_is_as_far_as_its_nearest_segment() {
        let l = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]];
        assert_eq!(path_distance(&l, [5.0, 3.0]), 3.0);
        assert_eq!(path_distance(&l, [13.0, 5.0]), 3.0, "the second segment");
        assert_eq!(path_distance(&l, [-3.0, -4.0]), 5.0, "past an end");
        assert_eq!(path_distance(&[[1.0, 1.0]], [4.0, 5.0]), 5.0);
        assert!(path_distance(&[], [0.0, 0.0]).is_infinite());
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
            .map(|(_, it)| it.class_name(ClassSet::Name))
            .collect();
        assert_eq!(kept, ["car", ""]);
        d.hidden.insert(String::new());
        assert!(!d.keeps(&items[2].1));
    }

    #[test]
    fn a_layer_sums_up_its_classes_scores_and_vectors() {
        let dir = crate::testutil::fixture_dir("layer_summary");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.csv");
        std::fs::write(&f, "class,x,y,dx,dy\ncar,1,1,1,0\ncar,2,2,,\nbus,3,3,,\n").unwrap();
        let layer = load(&f, &Schema::builtin(), None, &ClassTables::default(), None);
        let want: BTreeMap<String, usize> = [("bus".into(), 1), ("car".into(), 2)].into();
        assert_eq!(layer.classes[ClassSet::Id as usize], want);
        assert!(layer.vectors && !layer.scored);
    }

    #[test]
    fn colour_follows_the_class_or_the_object() {
        let items = builtin("class,track_id,cx,cy,w,h\ncar,7,1,1,2,2\ncar,8,1,1,2,2\n");
        let key = |i: usize, by| items[i].1.colour_key(by, ClassSet::Name);
        assert_eq!(key(0, ColourBy::Class), key(1, ColourBy::Class));
        assert_eq!((key(0, ColourBy::Object), key(1, ColourBy::Object)), (7, 8));
    }

    /// An ontology names the class ids, a mapping groups them (by id, else by
    /// name); each class set falls back on the one before, and the tables'
    /// columns are found by name or, headerless, taken as the first two.
    #[test]
    fn an_ontology_names_classes_and_a_mapping_groups_them() {
        let dir = crate::testutil::fixture_dir("layer_ontology");
        std::fs::create_dir_all(&dir).unwrap();
        let onto = dir.join("onto.csv");
        std::fs::write(&onto, "# classes\nname;class_id\ncar;3\nbus;4\nbike;5\n").unwrap();
        let map = dir.join("groups.csv");
        std::fs::write(&map, "3,vehicle\nbus,vehicle\n").unwrap();
        let schema = Schema::builtin();
        let files = ClassFiles {
            ontology: Some(onto),
            mapping: Some(map),
        };
        let tables = ClassTables::read(&files, &schema);
        assert!(tables.errors.is_empty(), "{:?}", tables.errors);
        let f = dir.join("a.csv");
        std::fs::write(
            &f,
            "class_id,cx,cy,w,h\n3.0,1,1,2,2\n4,1,1,2,2\n5,1,1,2,2\n9,1,1,2,2\n",
        )
        .unwrap();
        let layer = load(&f, &schema, None, &tables, None);
        let labels = |set| -> Vec<&str> { layer.all.iter().map(|it| it.class_name(set)).collect() };
        assert_eq!(labels(ClassSet::Id), ["3.0", "4", "5", "9"]);
        assert_eq!(labels(ClassSet::Name), ["car", "bus", "bike", "9"]);
        assert_eq!(labels(ClassSet::Group), ["vehicle", "vehicle", "bike", "9"]);
        assert!(layer.named && layer.grouped);
        assert_eq!(layer.classes[ClassSet::Group as usize]["vehicle"], 2);

        let missing = ClassFiles {
            ontology: Some(dir.join("nope.csv")),
            mapping: None,
        };
        assert_eq!(ClassTables::read(&missing, &schema).errors.len(), 1);
    }

    /// The tag shows the fields asked for, in order; a column read as
    /// nothing else can join it.
    #[test]
    fn the_tag_shows_the_fields_asked_for() {
        let items = builtin("class,score,track_id,cx,cy,w,h,note\ncar,0.5,7,1,1,2,2,parked\n");
        let it = &items[0].1;
        let mut f = TagFields::default();
        assert_eq!(it.tag(&f, ClassSet::Name).as_deref(), Some("car 0.50"));
        f.object = true;
        f.score = false;
        f.columns = vec!["note".into(), "cx".into()];
        assert_eq!(
            it.tag(&f, ClassSet::Name).as_deref(),
            Some("car #7 parked 1")
        );
        f = TagFields {
            class: false,
            score: false,
            object: false,
            columns: Vec::new(),
        };
        assert_eq!(it.tag(&f, ClassSet::Name), None);
        let layer = Layer {
            all: items.into_iter().map(|(_, it)| it).collect(),
            ..Default::default()
        };
        let mut layer = layer;
        layer.summarise();
        assert_eq!(layer.columns, ["note".to_string()].into());
    }

    /// A layer counts its items of each kind — what the Layers window's
    /// glyph and kind settings go by — and notes whether any has a class id
    /// or an object id (By Id, the Object id tag); a kind's token reads back.
    #[test]
    fn a_layer_counts_its_kinds() {
        let read = |text: &str| -> Vec<Item> {
            read_csv(text, &Schema::builtin())
                .unwrap()
                .into_iter()
                .map(|(_, it)| it)
                .collect()
        };
        let mut all = read("class,cx,cy,w,h\ncar,5,5,2,2\nbus,9,9,2,2\n");
        all.extend(read("class,x,y,dx,dy\nped,1,1,1,0\n"));
        let mut layer = Layer {
            all,
            ..Default::default()
        };
        layer.summarise();
        assert_eq!(layer.kinds[Kind::Box as usize], 2);
        assert_eq!(layer.kinds[Kind::Point as usize], 1);
        assert_eq!(layer.kinds().collect::<Vec<_>>(), [Kind::Box, Kind::Point]);
        assert!(layer.vectors);
        // A class column gives the items a class id; none gives an object id.
        assert!(layer.classed && !layer.objects);
        let mut bare = Layer {
            all: read("cx,cy,w,h\n5,5,2,2\n"),
            ..Default::default()
        };
        bare.summarise();
        assert!(!bare.classed && !bare.objects);
        for k in Kind::ALL {
            assert_eq!(Kind::parse(k.token()), Some(k));
        }
        assert_eq!(Display::default().size(Kind::Box), 1.5);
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

    /// An agent's document, held in memory (`agent:<name>`), reads as a
    /// file would — one group of it when the path names one — and never
    /// touches the disk.
    #[test]
    fn an_agents_layer_reads_from_memory() {
        let doc = r#"{"annotation_groups": [
          {"group_id": "a", "annotations": [{"data": {"type": "cross", "coordinates": [1, 2]}}]},
          {"group_id": "b", "annotations": [
            {"data": {"type": "circle", "coordinates": [5, 5, 2]}},
            {"data": {"type": "arrow", "coordinates": [0, 0, 3, 4]}}]}]}"#;
        let path = Path::new("agent:marks#b");
        assert!(is_inline(path));
        assert_eq!(
            split_group(path),
            (PathBuf::from("agent:marks"), Some("b".into()))
        );
        let none = ClassTables::default();
        let layer = load(path, &Schema::builtin(), None, &none, Some(doc));
        assert!(layer.errors.is_empty(), "{:?}", layer.errors);
        assert_eq!(layer.all.len(), 2, "group b alone");
        assert_eq!(layer.groups, ["a", "b"]);
        let bad = load(path, &Schema::builtin(), None, &none, Some("{"));
        assert_eq!(bad.errors.len(), 1);
        assert!(!is_inline(Path::new("/data/agent:x.csv")));
    }
}
