//! JSON annotation documents (§19.2.6): `annotation_groups`, each one pass of
//! an annotator or a tool, holding its annotations flat (an image:
//! `annotations`) or by frame (a video: `frames`, each a `frame_index` and its
//! `annotations`). An annotation is a geometry (`data.type`: `bbox`, `obbox`,
//! `polygon` as WKT, `keypoint`, `skeleton`, `classification` — and cim's own
//! marks for an agent, `line`, `arrow`, `cross`, `circle`, `text`), a `class_id`
//! (named by the ontology), a `track_id` (the object id) and free
//! `attributes` (on hover, offered for the tag; a score among them is the
//! item's score). Issues and time segments are counted, not drawn.
//!
//! Read leniently: a missing field leaves its part out, an unknown geometry
//! is skipped; only a document with no groups at all is an error.

use super::*;
use serde_json::Value as Json;

/// What a JSON document gave.
pub(super) struct Doc {
    pub items: Vec<(Option<usize>, Item)>,
    /// Its groups' ids, in file order (all of them, whichever was read).
    pub groups: Vec<String>,
    /// Annotations not drawn (issues, time segments, unknown geometries).
    pub skipped: usize,
    /// An annotation names a frame itself, which isn't read ([`FRAME_KEYS`]).
    pub framed: bool,
}

/// The ids of a document's `groups`, in file order: their `group_id`, else
/// their rank from 1.
fn group_ids(groups: &[&Json]) -> Vec<String> {
    let id = |(k, g): (usize, &&Json)| {
        g.get("group_id")
            .map(cell)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}", k + 1))
    };
    groups.iter().enumerate().map(id).collect()
}

/// A JSON value as a cell: a string as is, a number or a bool written, null
/// empty, anything else as compact JSON.
fn cell(v: &Json) -> String {
    match v {
        Json::Null => String::new(),
        Json::String(s) => s.clone(),
        Json::Number(n) => n.to_string(),
        Json::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// The numbers of `v`, an array (`coordinates`).
fn numbers(v: Option<&Json>) -> Option<Vec<f32>> {
    v?.as_array()?
        .iter()
        .map(|n| n.as_f64().map(|n| n as f32))
        .collect()
}

/// The geometries drawn, as [`shape`] reads them, each with what its `data`
/// takes: what an agent is told, by its tools as by a refusal.
pub const TYPES: &[(&str, &str)] = &[
    (
        "bbox",
        "coordinates [xc, yc, w, h]: the box's CENTRE, not its corner, then its size",
    ),
    (
        "obbox",
        "coordinates [xc, yc, w, h, degrees]: a bbox (its centre, its size) turned",
    ),
    (
        "polygon",
        "coordinates WKT 'POLYGON ((x y, x y, x y, ...))' or 'MULTIPOLYGON (...)', or \
         [[x, y], ...] or [x1, y1, x2, y2, ...], three points at least",
    ),
    ("keypoint", "coordinates [x, y]"),
    (
        "skeleton",
        "no coordinates of its own: nodes [{\"coordinates\": [x, y]}, ...] in data",
    ),
    (
        "classification",
        "no coordinates: a label of the whole image, its class_id",
    ),
    (
        "line",
        "coordinates WKT 'LINESTRING (x y, x y, ...)' or 'MULTILINESTRING (...)', or \
         [[x, y], ...] or [x1, y1, x2, y2, ...], two points at least (its length shows on hover)",
    ),
    (
        "arrow",
        "coordinates [x1, y1, x2, y2], the head at the second point",
    ),
    ("cross", "coordinates [x, y]"),
    ("circle", "coordinates [xc, yc, radius]"),
    (
        "text",
        "coordinates [x, y], the text's bottom-left, and the string as \"text\" in data \
         (plain text only)",
    ),
];

/// What type `t` takes, when it is one drawn.
fn takes(t: &str) -> Option<&'static str> {
    TYPES.iter().find(|(n, _)| *n == t).map(|(_, v)| *v)
}

/// The fields read of an annotation, and of its `data`: any other is told
/// an agent as ignored.
const ANNOTATION_KEYS: &[&str] = &[
    "annotation_id",
    "class_id",
    "track_id",
    "data",
    "attributes",
];
const DATA_KEYS: &[&str] = &[
    "type",
    "coordinates",
    "text",
    "nodes",
    "keypoint_id",
    "skeleton_id",
];

/// Fields that would put one annotation on a frame, which cim doesn't read:
/// the document says it with `frames`. Drawn on every frame instead, such a
/// mark is not what was asked, so an agent's is refused.
const FRAME_KEYS: &[&str] = &[
    "frame",
    "frames",
    "frame_index",
    "frame_id",
    "frameIndex",
    "image_id",
    "t",
];

/// An annotation's shape.
pub const ANNOTATION: &str = "{\"class_id\": ..., \"data\": {\"type\": T, \"coordinates\": C}, \
     \"track_id\": ..., \"attributes\": {...}}, all but data optional, in image pixels \
     (x right, y down)";

/// How a document puts annotations on a frame.
pub const PER_FRAME: &str = "{\"frames\": [{\"frame_index\": N, \"annotations\": [...]}, ...]} \
     (N from 0) draws each list on its frame only; {\"annotations\": [...]} draws on every frame";

/// The annotations a document may hold that are counted, not drawn.
const NOT_DRAWN: &[&str] = &["issue", "timestamp", "time_segment"];

/// An agent's document checked mark by mark (§19.4): where it doesn't read,
/// and where each drawn mark lies — each named by its place in the document
/// (`frames[2].annotations[0]`).
#[derive(Default)]
pub(super) struct Audit {
    pub unread: Vec<String>,
    /// What the marks at fault should have been, each said once.
    pub hints: BTreeSet<String>,
    /// The fields nothing reads (`annotations[].label`), and how many
    /// annotations hold each.
    pub ignored: BTreeMap<String, usize>,
    /// Each drawn mark: its place, its extent, and whether it is an upright
    /// box (drawn as its outline: one holding the whole image shows nothing).
    pub marks: Vec<(String, [f32; 4], bool)>,
}

impl Audit {
    /// What doesn't read, the first `n` named, and what to write instead.
    pub fn told(self, n: usize) -> Vec<String> {
        let more = self.unread.len().saturating_sub(n);
        let mut out: Vec<String> = self.unread.into_iter().take(n).collect();
        if more > 0 {
            out.push(format!("and {more} more"));
        }
        out.extend(self.hints);
        out
    }
}

/// Check `text` (its group `only`, when named) mark by mark: [`read_json`] leaves out what doesn't read, as
/// a file may hold geometries it doesn't draw, but an agent must hear of a
/// mark it meant to draw (a truncated WKT, a missing coordinate, a typo'd
/// type).
pub(super) fn audit(text: &str, only: Option<&str>) -> Result<Audit, String> {
    let doc: Json = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let (groups, named): (Vec<&Json>, bool) =
        match doc.get("annotation_groups").and_then(Json::as_array) {
            Some(g) => (g.iter().collect(), true),
            None => (vec![&doc], false),
        };
    let mut out = Audit::default();
    let take = |anns: Option<&Json>, at: &str, out: &mut Audit| {
        for (k, a) in anns
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let path = format!("{at}annotations[{k}]");
            let data = a.get("data");
            for (of, known, at) in [
                (Some(a), ANNOTATION_KEYS, "annotations[]"),
                (data, DATA_KEYS, "annotations[].data"),
            ] {
                for key in of
                    .and_then(Json::as_object)
                    .into_iter()
                    .flat_map(|o| o.keys())
                {
                    if known.contains(&key.as_str()) {
                        continue;
                    }
                    if FRAME_KEYS.contains(&key.as_str()) {
                        out.unread
                            .push(format!("{path}: {key:?} doesn't put it on a frame"));
                        out.hints.insert(PER_FRAME.to_string());
                    } else {
                        *out.ignored.entry(format!("{at}.{key}")).or_insert(0) += 1;
                    }
                }
            }
            let ty = data.and_then(|d| d.get("type")).and_then(Json::as_str);
            match (data.and_then(shape), ty) {
                (Some(s), _) => {
                    let upright = matches!(s, Shape::Box { angle, .. } if angle == 0.0);
                    if let Some(e) = s.extent() {
                        out.marks.push((path, e, upright));
                    }
                }
                (None, None) => {
                    out.unread.push(format!("{path}: no data.type"));
                    out.hints.insert(ANNOTATION.to_string());
                }
                (None, Some(t)) if NOT_DRAWN.contains(&t) => {}
                (None, Some(t)) => match takes(t) {
                    Some(takes) => {
                        out.unread.push(format!("{path}: a {t} that doesn't read"));
                        out.hints.insert(format!("{t} takes {takes}"));
                    }
                    None => {
                        out.unread.push(format!("{path}: unknown type {t:?}"));
                        let known: Vec<&str> = TYPES.iter().map(|(n, _)| *n).collect();
                        out.hints
                            .insert(format!("the types are {}", known.join(", ")));
                    }
                },
            }
        }
    };
    let ids = group_ids(&groups);
    for (gi, g) in groups.into_iter().enumerate() {
        if only.is_some_and(|o| o != ids[gi]) {
            continue;
        }
        let base = match named {
            true => format!("annotation_groups[{gi}]."),
            false => String::new(),
        };
        // A frame named beside the annotations is no more read than on one.
        for key in FRAME_KEYS.iter().filter(|k| **k != "frames") {
            if g.get(*key).is_some() {
                out.unread.push(format!(
                    "{base}{key}: doesn't put its annotations on a frame"
                ));
                out.hints.insert(PER_FRAME.to_string());
            }
        }
        take(g.get("annotations"), &base, &mut out);
        for (fi, f) in g
            .get("frames")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let at = format!("{base}frames[{fi}].");
            if f.get("frame_index").and_then(Json::as_u64).is_none() {
                out.unread
                    .push(format!("{at}frame_index: missing or not a whole number"));
                continue;
            }
            take(f.get("annotations"), &at, &mut out);
        }
    }
    Ok(out)
}

/// The rings of a WKT `POLYGON` or `MULTIPOLYGON` (`min` 3), or the parts of
/// a `LINESTRING` or `MULTILINESTRING` (`min` 2): every innermost
/// parenthesised list of `x y` pairs holding at least `min` of them, outer
/// boundaries and holes alike (they are told apart by even-odd). A `Z`/`M`
/// value after `x y` is ignored. `None` when there is none.
fn wkt_lists(text: &str, min: usize) -> Option<Vec<Vec<[f32; 2]>>> {
    let mut rings = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        match c {
            '(' => start = Some(i + 1),
            ')' => {
                if let Some(s) = start.take() {
                    let ring: Option<Vec<[f32; 2]>> = text[s..i]
                        .split(',')
                        .map(|pair| {
                            let mut xy = pair.split_whitespace().map(|n| n.parse::<f32>().ok());
                            Some([xy.next()??, xy.next()??])
                        })
                        .collect();
                    match ring {
                        Some(r) if r.len() >= min => rings.push(r),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    (!rings.is_empty()).then_some(rings)
}

/// The points of `v`: `[x1, y1, x2, y2, …]` or `[[x, y], …]`.
fn points(v: &Json) -> Option<Vec<[f32; 2]>> {
    if let Some(flat) = numbers(Some(v)) {
        let (pairs, odd) = flat.as_chunks::<2>();
        return odd.is_empty().then(|| pairs.to_vec());
    }
    v.as_array()?
        .iter()
        .map(|p| numbers(Some(p))?.try_into().ok())
        .collect()
}

/// The rings of a polygon or the parts of a line from its `coordinates`, each
/// of `min` points at least: WKT, or — leniently — one list of [`points`], or
/// a list of them.
fn point_lists(v: &Json, min: usize) -> Option<Vec<Vec<[f32; 2]>>> {
    if let Json::String(wkt) = v {
        return wkt_lists(wkt, min);
    }
    let lists = match points(v) {
        Some(pts) => vec![pts],
        None => v.as_array()?.iter().map(points).collect::<Option<_>>()?,
    };
    (!lists.is_empty() && lists.iter().all(|l| l.len() >= min)).then_some(lists)
}

/// The length of the polyline `pts`.
fn path_length(pts: &[[f32; 2]]) -> f32 {
    pts.windows(2)
        .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
        .sum()
}

/// The shape of an annotation's `data`; `None` for what isn't drawn.
fn shape(data: &Json) -> Option<Shape> {
    let coords = || numbers(data.get("coordinates"));
    match data.get("type")?.as_str()? {
        "bbox" => match coords()?.as_slice() {
            &[cx, cy, w, h, ..] => Some(Shape::Box {
                cx,
                cy,
                w,
                h,
                angle: 0.0,
            }),
            _ => None,
        },
        "obbox" => match coords()?.as_slice() {
            &[cx, cy, w, h, deg, ..] => Some(Shape::Box {
                cx,
                cy,
                w,
                h,
                angle: deg.to_radians(),
            }),
            _ => None,
        },
        "polygon" => Some(Shape::Polygon {
            rings: point_lists(data.get("coordinates")?, 3)?,
        }),
        "keypoint" => match coords()?.as_slice() {
            &[x, y, ..] => Some(Shape::Point { x, y, vector: None }),
            _ => None,
        },
        "skeleton" => {
            let pts: Vec<[f32; 2]> = data
                .get("nodes")?
                .as_array()?
                .iter()
                .filter_map(|n| match numbers(n.get("coordinates"))?.as_slice() {
                    &[x, y, ..] => Some([x, y]),
                    _ => None,
                })
                .collect();
            (!pts.is_empty()).then_some(Shape::Points { pts })
        }
        "classification" => Some(Shape::Label),
        // cim's own marks (an agent's, §19.4).
        "line" => Some(Shape::Line {
            parts: point_lists(data.get("coordinates")?, 2)?,
        }),
        "arrow" => match coords()?.as_slice() {
            &[x1, y1, x2, y2, ..] => Some(Shape::Arrow {
                from: [x1, y1],
                to: [x2, y2],
            }),
            _ => None,
        },
        "cross" => match coords()?.as_slice() {
            &[x, y, ..] => Some(Shape::Cross { x, y }),
            _ => None,
        },
        "circle" => match coords()?.as_slice() {
            &[cx, cy, r, ..] if r >= 0.0 => Some(Shape::Circle { cx, cy, r }),
            _ => None,
        },
        "text" => match coords()?.as_slice() {
            &[x, y, ..] => {
                let text = data.get("text")?.as_str()?;
                (!text.is_empty()).then(|| Shape::Text {
                    x,
                    y,
                    text: Arc::from(text),
                })
            }
            _ => None,
        },
        // Issues and time segments: not drawn.
        _ => None,
    }
}

/// One annotation of group `group` as an item, or `None` when not drawn. Its
/// row (the hover, the tag's columns): the group, the ids, the geometry's
/// type, a node's or skeleton's id, then the attributes in file order.
fn item(a: &Json, group: &str, schema: &Schema) -> Option<Item> {
    let data = a.get("data")?;
    let shape = shape(data)?;
    let mut fields: Vec<String> = Vec::new();
    let mut roles: Vec<Role> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    let mut push = |f: &str, role: Role, v: String| {
        fields.push(f.to_string());
        roles.push(role);
        values.push(v);
    };
    push("group", Role::Other, group.to_string());
    let text = |v: Option<&Json>| v.map(cell).filter(|s| !s.is_empty());
    let class = text(a.get("class_id"));
    let object = text(a.get("track_id"));
    push(
        "annotation_id",
        Role::Other,
        text(a.get("annotation_id")).unwrap_or_default(),
    );
    push(
        "type",
        Role::Other,
        text(data.get("type")).unwrap_or_default(),
    );
    push("class_id", Role::Class, class.clone().unwrap_or_default());
    if let Some(o) = &object {
        push("track_id", Role::Object, o.clone());
    }
    // A line's or an arrow's length (image pixels): what a distance reads as.
    let length = match &shape {
        Shape::Line { parts } => Some(parts.iter().map(|p| path_length(p)).sum::<f32>()),
        Shape::Arrow { from, to } => Some(path_length(&[*from, *to])),
        _ => None,
    };
    if let Some(l) = length {
        push("length", Role::Other, format!("{l:.1}"));
    }
    for key in ["keypoint_id", "skeleton_id"] {
        if let Some(v) = text(data.get(key)) {
            push(key, Role::Other, v);
        }
    }
    // The score: the first attribute the schema names one (as its csv column).
    let attrs = a.get("attributes").and_then(Json::as_object);
    let score_key = attrs.and_then(|m| {
        schema
            .score
            .iter()
            .find_map(|n| m.keys().find(|k| k.eq_ignore_ascii_case(n.trim())))
    });
    let mut score = None;
    for (k, v) in attrs.into_iter().flatten() {
        let role = if Some(k) == score_key {
            score = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
            Role::Score
        } else {
            Role::Other
        };
        push(k, role, cell(v));
    }
    Some(Item {
        shape,
        class: class.map(Arc::from),
        name: None,
        group: None,
        score,
        object: object.map(Arc::from),
        row: Arc::new(Row {
            fields: fields.into(),
            roles: roles.into(),
            values,
        }),
    })
}

/// Read a JSON annotation document: every group, or only group `only`.
pub(super) fn read_json(text: &str, schema: &Schema, only: Option<&str>) -> Result<Doc, String> {
    let doc: Json = serde_json::from_str(text).map_err(|e| e.to_string())?;
    // A bare group (no `annotation_groups`) reads as one, unnamed.
    let groups: Vec<&Json> = match doc.get("annotation_groups").and_then(Json::as_array) {
        Some(g) => g.iter().collect(),
        None if doc.get("annotations").is_some() || doc.get("frames").is_some() => vec![&doc],
        None => return Err(rust_i18n::t!("status.layer_no_groups").into_owned()),
    };
    let ids = group_ids(&groups);
    if let Some(only) = only {
        if !ids.iter().any(|g| g == only) {
            return Err(rust_i18n::t!("status.layer_no_group", group = only).into_owned());
        }
    }
    let mut out = Doc {
        items: Vec::new(),
        groups: ids.clone(),
        skipped: 0,
        framed: false,
    };
    for (g, gid) in groups.into_iter().zip(&ids) {
        if only.is_some_and(|o| o != gid) {
            continue;
        }
        let take = |anns: Option<&Json>, frame: Option<usize>, out: &mut Doc| {
            for a in anns.and_then(Json::as_array).into_iter().flatten() {
                out.framed |= FRAME_KEYS.iter().any(|k| a.get(*k).is_some());
                match item(a, gid, schema) {
                    Some(it) => out.items.push((frame, it)),
                    None => out.skipped += 1,
                }
            }
        };
        // An image's annotations (every frame), then a video's by frame.
        take(g.get("annotations"), None, &mut out);
        for f in g
            .get("frames")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            let Some(n) = f.get("frame_index").and_then(Json::as_u64) else {
                continue;
            };
            take(f.get("annotations"), Some(n as usize), &mut out);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An image document: two groups (a pass each), every geometry, issues
    /// and time segments counted but not drawn.
    const IMAGE: &str = r#"{
      "data_id": "img_7", "data_format": "image", "task_type": ["object_detection", "pose_estimation"],
      "annotation_groups": [
        {"group_id": "gt", "metadata": {"ontology_id": 1, "annotator_id": "a", "timestamp": "2026-12-01T00:00:00Z", "status": "reviewed"},
         "annotations": [
           {"annotation_id": 1, "class_id": 3, "data": {"type": "bbox", "coordinates": [10, 20, 4, 2]},
            "attributes": {"occluded": true, "confidence": 0.75}},
           {"annotation_id": 2, "class_id": 3, "data": {"type": "obbox", "coordinates": [10, 20, 4, 2, 90]}},
           {"annotation_id": 3, "class_id": 5, "data": {"type": "polygon",
            "coordinates": "MULTIPOLYGON (((0 0, 10 0, 10 10, 0 10, 0 0), (4 4, 6 4, 6 6, 4 6, 4 4)), ((20 20, 30 20, 25 30, 20 20)))"}},
           {"annotation_id": 4, "class_id": 1, "data": {"type": "keypoint", "coordinates": [5, 6], "keypoint_id": "nose"}},
           {"annotation_id": 5, "class_id": 1, "data": {"type": "skeleton", "skeleton_id": "s1",
            "nodes": [{"type": "keypoint", "coordinates": [1, 2]}, {"type": "keypoint", "coordinates": [3, 4]}]}},
           {"annotation_id": 6, "class_id": 9, "data": {"type": "classification"}},
           {"annotation_id": 7, "data": {"type": "issue", "object_id": [1], "message": "loose box"}}
         ]},
        {"group_id": "model", "metadata": {"ontology_id": 1, "annotator_id": "net", "timestamp": "2026-12-01T00:00:00Z", "status": "draft"},
         "annotations": [
           {"annotation_id": 1, "class_id": 3, "data": {"type": "bbox", "coordinates": [11, 20, 4, 2]}}
         ]}
      ]
    }"#;

    #[test]
    fn an_image_document_reads_every_geometry() {
        let s = Schema::builtin();
        let doc = read_json(IMAGE, &s, None).unwrap();
        assert_eq!(doc.groups, ["gt", "model"]);
        assert_eq!(doc.items.len(), 7, "the issue isn't drawn");
        assert_eq!(doc.skipped, 1);
        assert!(
            doc.items.iter().all(|(f, _)| f.is_none()),
            "an image: every frame"
        );
        let it = |k: usize| &doc.items[k].1;
        assert_eq!(
            it(0).shape,
            Shape::Box {
                cx: 10.0,
                cy: 20.0,
                w: 4.0,
                h: 2.0,
                angle: 0.0
            }
        );
        assert_eq!(it(0).class.as_deref(), Some("3"));
        assert_eq!(it(0).score, Some(0.75), "a score among the attributes");
        let pairs: Vec<_> = it(0).row.pairs().collect();
        assert!(pairs.contains(&("occluded", "true")) && pairs.contains(&("group", "gt")));
        assert!(
            matches!(it(1).shape, Shape::Box { angle, .. } if (angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6)
        );
        let Shape::Polygon { rings } = &it(2).shape else {
            panic!("a polygon")
        };
        assert_eq!(rings.len(), 3, "two outlines and a hole");
        assert!(
            in_rings(rings, [2.0, 2.0]) && !in_rings(rings, [5.0, 5.0]),
            "the hole"
        );
        assert!(in_rings(rings, [25.0, 24.0]), "the second polygon");
        assert!(matches!(it(3).shape, Shape::Point { x, y, vector: None } if (x, y) == (5.0, 6.0)));
        assert!(matches!(&it(4).shape, Shape::Points { pts } if pts.len() == 2));
        assert_eq!(it(5).shape, Shape::Label);
        assert_eq!(it(6).row.get("group"), Some("model"));

        let one = read_json(IMAGE, &s, Some("model")).unwrap();
        assert_eq!(one.items.len(), 1);
        assert_eq!(one.groups, ["gt", "model"], "the groups there are, still");
        assert!(read_json(IMAGE, &s, Some("nope")).is_err());
    }

    /// A video document: annotations by frame, the track id its object.
    #[test]
    fn a_video_document_reads_by_frame() {
        let text = r#"{"data_id": 1, "data_format": "video", "task_type": "tracking",
          "annotation_groups": [{"group_id": "g", "metadata": {},
            "frames": [
              {"frame_index": 0, "annotations": [{"annotation_id": "a", "track_id": 7, "class_id": 2,
                "data": {"type": "bbox", "coordinates": [1, 1, 2, 2]}}]},
              {"frame_index": 4, "annotations": [{"annotation_id": "b", "track_id": 7, "class_id": 2,
                "data": {"type": "bbox", "coordinates": [3, 1, 2, 2]}},
                {"annotation_id": "c", "class_id": 2, "data": {"type": "timestamp", "coordinates": [0.1, 0.4]}}]}
            ]}]}"#;
        let doc = read_json(text, &Schema::builtin(), None).unwrap();
        let frames: Vec<_> = doc.items.iter().map(|(f, _)| *f).collect();
        assert_eq!(frames, [Some(0), Some(4)]);
        assert_eq!(doc.items[1].1.object.as_deref(), Some("7"));
        assert_eq!(doc.skipped, 1, "a time segment isn't drawn");
        assert!(read_json("{}", &Schema::builtin(), None).is_err());
    }

    /// cim's own marks (an agent's): each read, a line and an arrow with
    /// their length; malformed ones skipped, not failing the document.
    #[test]
    fn an_agents_marks_are_read() {
        let text = r#"{"annotations": [
          {"class_id": "a", "data": {"type": "line", "coordinates": "LINESTRING (0 0, 3 4, 3 10)"}},
          {"data": {"type": "line", "coordinates": "MULTILINESTRING ((0 0, 1 0), (5 5, 5 7))"}},
          {"data": {"type": "line", "coordinates": [1, 1, 4, 5]}},
          {"data": {"type": "arrow", "coordinates": [1, 2, 4, 6]}},
          {"data": {"type": "cross", "coordinates": [7, 8]}},
          {"data": {"type": "circle", "coordinates": [5, 5, 2.5]}},
          {"data": {"type": "text", "coordinates": [3, 4], "text": "look here"}},
          {"data": {"type": "line", "coordinates": "LINESTRING (0 0)"}},
          {"data": {"type": "line", "coordinates": [1, 1]}},
          {"data": {"type": "arrow", "coordinates": [1, 2, 4]}},
          {"data": {"type": "circle", "coordinates": [5, 5, -1]}},
          {"data": {"type": "text", "coordinates": [3, 4]}},
          {"data": {"type": "text", "coordinates": [3, 4], "text": ""}}
        ]}"#;
        let doc = read_json(text, &Schema::builtin(), None).unwrap();
        assert_eq!(doc.skipped, 6, "the malformed marks");
        let it = |k: usize| &doc.items[k].1;
        assert_eq!(
            it(0).shape,
            Shape::Line {
                parts: vec![vec![[0.0, 0.0], [3.0, 4.0], [3.0, 10.0]]]
            }
        );
        assert_eq!(it(0).row.get("length"), Some("11.0"));
        assert_eq!(it(0).class.as_deref(), Some("a"));
        assert!(matches!(&it(1).shape, Shape::Line { parts } if parts.len() == 2));
        assert_eq!(it(1).row.get("length"), Some("3.0"), "both parts");
        assert_eq!(it(2).row.get("length"), Some("5.0"), "a flat array");
        assert_eq!(
            it(3).shape,
            Shape::Arrow {
                from: [1.0, 2.0],
                to: [4.0, 6.0]
            }
        );
        assert_eq!(it(3).row.get("length"), Some("5.0"));
        assert_eq!(it(4).shape, Shape::Cross { x: 7.0, y: 8.0 });
        assert_eq!(
            it(5).shape,
            Shape::Circle {
                cx: 5.0,
                cy: 5.0,
                r: 2.5
            }
        );
        assert!(matches!(&it(6).shape, Shape::Text { text, .. } if &**text == "look here"));
        assert!(it(4).row.get("length").is_none());
    }

    /// A polygon and a line read from plain lists too, an odd or short one not.
    #[test]
    fn rings_and_parts_read_from_lists() {
        let read = |ty: &str, coords: &str| {
            shape(
                &serde_json::from_str(&format!(r#"{{"type": "{ty}", "coordinates": {coords}}}"#))
                    .unwrap(),
            )
        };
        let tri = vec![[0.0, 0.0], [4.0, 0.0], [4.0, 3.0]];
        let one = Some(Shape::Polygon {
            rings: vec![tri.clone()],
        });
        assert_eq!(read("polygon", "[0, 0, 4, 0, 4, 3]"), one);
        assert_eq!(read("polygon", "[[0, 0], [4, 0], [4, 3]]"), one);
        assert_eq!(read("polygon", "[[[0, 0], [4, 0], [4, 3]]]"), one);
        let two = Some(Shape::Line {
            parts: vec![tri.clone(), vec![[1.0, 1.0], [2.0, 2.0]]],
        });
        assert_eq!(read("line", "[[0, 0, 4, 0, 4, 3], [1, 1, 2, 2]]"), two);
        for bad in [
            "[]",
            "[0, 0, 4, 0, 4]",
            "[[0, 0], [4, 0]]",
            "[[0, 0], 4, 0]",
        ] {
            assert_eq!(read("polygon", bad), None, "{bad}");
        }
        assert_eq!(read("line", "[0, 0, 4, 0, 4]"), None, "a coordinate short");
    }

    /// An agent hears of what isn't read of its marks: what each type takes,
    /// a frame named where none is read, a field nothing reads.
    #[test]
    fn the_audit_says_what_to_write_instead() {
        let audit = |t: &str| audit(t, None).unwrap();
        let hinted = |a: &Audit, s: &str| a.hints.iter().any(|h| h.contains(s));
        let a = audit(
            r#"{"annotations": [
              {"data": {"type": "polygon", "coordinates": [1, 2]}},
              {"data": {"type": "rect", "coordinates": [1, 2, 3, 4]}},
              {"frame": 3, "data": {"type": "cross", "coordinates": [1, 2]}},
              {"label": "x", "data": {"type": "circle", "coordinates": [1, 2, 3], "radius": 3}},
              {"label": "y", "attributes": {"frame": 3}, "data": {"type": "cross", "coordinates": [1, 2]}}
            ]}"#,
        );
        assert_eq!(a.unread.len(), 3, "{:?}", a.unread);
        assert!(hinted(&a, "POLYGON ((") && hinted(&a, "obbox") && hinted(&a, "frame_index"));
        let ignored: Vec<_> = a.ignored.iter().map(|(k, n)| (k.as_str(), *n)).collect();
        assert_eq!(
            ignored,
            [("annotations[].data.radius", 1), ("annotations[].label", 2)]
        );
        let a = audit(r#"{"frame": 2, "annotations": []}"#);
        assert!(a.unread.len() == 1 && hinted(&a, "frame_index"));
        // The canonical documents have nothing to say but what isn't drawn.
        let a = audit(IMAGE);
        assert!(a.unread.is_empty(), "{:?}", a.unread);
    }

    /// Every type listed reads as its text says it, and is the whole list.
    #[test]
    fn every_type_listed_is_drawn() {
        for (ty, _) in TYPES {
            let v = serde_json::json!({"type": ty, "coordinates": [9, 9, 4, 4, 1, 1], "text": "a",
                "nodes": [{"coordinates": [1, 2]}]});
            assert!(shape(&v).is_some(), "{ty}");
        }
    }

    #[test]
    fn wkt_reads_rings_and_skips_what_is_not_one() {
        let r = wkt_lists("POLYGON Z ((0 0 1, 4 0 1, 4 3 1, 0 0 1))", 3).unwrap();
        assert_eq!(r, [vec![[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 0.0]]]);
        assert!(wkt_lists("POLYGON EMPTY", 3).is_none());
        assert!(
            wkt_lists("POLYGON ((0 0, 1 1))", 3).is_none(),
            "two points make no ring"
        );
    }
}
