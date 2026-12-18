//! A pane's layers (§19, [`crate::layers`]): reading the files named
//! for it off the UI thread, installing what lands, and drawing the items of
//! the frame on screen over the image — boxes (oriented or not), points and
//! their vectors, polygons, an agent's lines, arrows, crosses, circles and
//! texts, a class tag on each — with the hovered item's whole csv row in a
//! tooltip.

use super::*;
use crate::layers::ColourBy;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Tag text size and padding, as the probes' tags.
const TAG_FONT: f32 = 11.0;
const TAG_PAD: Vec2 = Vec2::new(3.0, 1.0);
/// A point's mark radius, and how near the pointer must come to hover it
/// (screen points).
const POINT_R: f32 = 3.5;
const POINT_HIT: f32 = 6.0;
/// A skeleton node's mark radius (screen points).
const NODE_R: f32 = 2.5;
/// The arrow head's length on a point's vector or an arrow (screen points).
const ARROW_HEAD: f32 = 7.0;
/// A cross mark's half-size (screen points).
const CROSS_R: f32 = 5.0;

impl CimApp {
    /// Read pane `i`'s layer files (`Pane.layer_files`) on the worker; the
    /// layers it shows stay up until the new ones land. A pane with none named
    /// drops what it had.
    pub(super) fn request_layers(&mut self, i: usize) {
        let Some(p) = self.panes.get_mut(i) else {
            return;
        };
        // What is read now is the watch's new baseline (the next signature).
        self.work.layer_watch.cancel(p.id);
        p.layer_watch.loaded = None;
        p.layer_watch.seen = None;
        if p.layer_files.is_empty() {
            p.layers.clear();
            self.work.layers.cancel(p.id);
            return;
        }
        // A pane opened from a list: a layer list binds to its lines.
        let media = match &p.source {
            Source::Sequence { token, .. } => Some(token.clone()),
            _ => None,
        };
        // An agent's documents no layer names any more are dropped.
        let named: BTreeSet<PathBuf> = p
            .layer_files
            .iter()
            .map(|f| crate::layers::split_group(f).0)
            .collect();
        p.layer_inline.retain(|k, _| named.contains(k));
        let job = crate::layers::Job {
            paths: p.layer_files.clone(),
            media,
            classes: self.layer_classes.clone(),
            inline: p.layer_inline.clone(),
        };
        self.work.layers.request(p.id, job);
    }

    /// The files pane `i`'s layers read, for the watch: its own, and the class
    /// tables every pane reads through.
    fn layer_watch_paths(&self, i: usize) -> Vec<PathBuf> {
        let c = &self.layer_classes;
        let mut paths: Vec<PathBuf> = self.panes[i]
            .layer_files
            .iter()
            .filter(|f| !crate::layers::is_inline(f))
            .cloned()
            .collect();
        paths.extend(c.ontology.iter().chain(&c.mapping).cloned());
        paths
    }

    /// Read again the layers of a pane whose files changed and then held
    /// still for `WATCH_DEBOUNCE` (an algorithm run again, an agent rewriting
    /// its marks): always on while a pane has layers — they are small, and
    /// signed on their own worker (`Workers::layer_watch`), at most every
    /// `WATCH_POLL`, backing off with the file count as the media's watch does.
    /// The layers shown stay up until the new ones land.
    pub(super) fn poll_layer_watches(&mut self, now: f64) {
        let mut reread = Vec::new();
        for (id, sig) in self.work.layer_watch.drain() {
            let Some(i) = self.panes.iter().position(|p| p.id == id) else {
                continue;
            };
            let Some(sig) = sig else {
                continue; // unreadable this tick: next time
            };
            let w = &mut self.panes[i].layer_watch;
            let Some(loaded) = w.loaded else {
                w.loaded = Some(sig);
                w.seen = None;
                continue;
            };
            if sig == loaded {
                w.seen = None;
                continue;
            }
            match w.seen {
                Some((seen, t0)) if seen == sig => {
                    if now - t0 >= WATCH_DEBOUNCE {
                        reread.push(i);
                    }
                }
                _ => w.seen = Some((sig, now)),
            }
        }
        for i in reread {
            self.request_layers(i);
        }
        for i in 0..self.panes.len() {
            let p = &self.panes[i];
            if p.layer_files.is_empty() || self.work.layer_watch.in_flight(p.id) {
                continue;
            }
            let paths = self.layer_watch_paths(i);
            if now - p.layer_watch.polled_at < Self::watch_interval(paths.len()) {
                continue;
            }
            let id = p.id;
            self.panes[i].layer_watch.polled_at = now;
            self.work.layer_watch.request(id, paths);
        }
    }

    /// Install the layers read, on their still-open pane; a file that couldn't
    /// be read is worth a status note.
    pub(super) fn pump_layers(&mut self) {
        let mut split = Vec::new();
        for (id, layers) in self.work.layers.drain() {
            let Some(i) = self.panes.iter().position(|p| p.id == id) else {
                continue; // pane closed
            };
            if split_groups(&mut self.panes[i], &layers) {
                split.push(i); // read again, a layer per group
                continue;
            }
            if let Some(err) = layers.iter().flat_map(|l| &l.errors).next() {
                self.status.set(t!("status.layer_read_failed", err = err));
            }
            self.panes[i].layers = layers;
        }
        for i in split {
            self.request_layers(i);
        }
    }

    /// Read every pane's classes through `files` (an ontology, a mapping):
    /// the layers already there are read again. A new mapping is what the
    /// classes then go by, a new ontology too while they went by id.
    pub(super) fn set_layer_classes(&mut self, files: crate::layers::ClassFiles) {
        use crate::layers::ClassSet;
        if files == self.layer_classes {
            return;
        }
        let d = &mut self.layer_view;
        if files.mapping.is_some() && files.mapping != self.layer_classes.mapping {
            d.classes = ClassSet::Group;
        } else if files.ontology.is_some() && d.classes == ClassSet::Id {
            d.classes = ClassSet::Name;
        }
        self.layer_classes = files;
        for i in 0..self.panes.len() {
            if !self.panes[i].layer_files.is_empty() {
                self.request_layers(i);
            }
        }
    }

    /// The lowercased stem of the image file pane `idx` shows at `frame` — what
    /// a folder of per-image csv binds by.
    fn layer_stem(&self, idx: usize, frame: usize) -> Option<String> {
        let p = &self.panes[idx];
        let path = match p.media.local_file(frame) {
            Some((path, _)) => path,
            None => match &p.source {
                Source::File(path, _) => path.as_path(),
                _ => return None,
            },
        };
        Some(path.file_stem()?.to_string_lossy().to_lowercase())
    }

    /// Which entry of layer list `layer` frame `frame` of pane `idx`
    /// takes, and its frame within the entry's: `(k, f)` for
    /// [`crate::layers::Layer::items`]. `None` for a layer that isn't a list,
    /// or a frame past its entries.
    pub(in crate::app) fn layer_entry(
        &self,
        idx: usize,
        frame: usize,
        layer: &crate::layers::Layer,
    ) -> Option<(usize, usize)> {
        if !layer.listed() {
            return None;
        }
        let media = &self.panes[idx].media;
        let (k, first) = layer.entry_of(media.file_index(frame)?)?;
        Some((k, frame.checked_sub(media.file_start(first)?)?))
    }

    /// Pane `idx`'s items on the frame it shows (`coord_area`
    /// mapping it, drawn within `clip`), and — while the pointer is `here` —
    /// the tooltip of the item under it. Not on a Surface pane, whose pixels
    /// aren't the image's.
    pub(in crate::app) fn draw_layers(
        &self,
        ui: &egui::Ui,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
        here: bool,
    ) {
        let p = &self.panes[idx];
        if p.layers.is_empty() || self.is_surface(idx) {
            return;
        }
        let frame = self.frame_disp(idx);
        let stem = self.layer_stem(idx, frame);
        let painter = ui.painter_at(clip);
        let pointer = ui
            .ctx()
            .pointer_hover_pos()
            .filter(|&q| here && clip.contains(q));
        let to_screen = |x: f32, y: f32| self.rot_img_to_screen(idx, Vec2::new(x, y), coord_area);
        let layout = |text: String| Some(painter.layout_no_wrap(text, tag_font(), TAG_INK));
        let (shapes, hovered) = layer_shapes(
            shown_layers(p).map(|(k, l)| (&**l, self.layer_entry(idx, frame, l), k)),
            frame,
            stem.as_deref(),
            &self.layer_view,
            &self.config.layer_tag,
            &to_screen,
            clip,
            pointer,
            &layout,
        );
        painter.extend(shapes);
        if let Some(item) = hovered {
            // The class as the tables read it, then the row's own cells (but
            // its coordinates, which the drawing shows).
            let named = [
                (t!("layers.name"), item.name.as_deref()),
                (t!("layers.group"), item.group.as_deref()),
            ];
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                Id::unique(("layer_tip", p.id)),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                egui::Grid::new("layer_row").num_columns(2).show(ui, |ui| {
                    for (k, v) in &named {
                        if let Some(v) = v {
                            ui.label(egui::RichText::new(k.as_ref()).color(theme::MUTED));
                            ui.label(*v);
                            ui.end_row();
                        }
                    }
                    for (k, v) in item.row.pairs() {
                        ui.label(egui::RichText::new(k).color(theme::MUTED));
                        ui.label(v);
                        ui.end_row();
                    }
                });
            });
        }
    }

    /// Pane `idx`'s layers as the export draws them (§10's parity rule):
    /// the layers shown and the display options, snapshotted, drawn per
    /// exported frame by [`layer_shapes`] — what the view paints. The tags are
    /// laid out here, on the UI thread, every one the filter keeps (a class
    /// and a two-digit score make few); the export then takes the atlas
    /// holding their glyphs (`ExportPlan::layer_tex`). `None` with nothing to
    /// draw, or on a Surface pane.
    pub(super) fn export_layers(
        &self,
        ctx: &egui::Context,
        idx: usize,
    ) -> Option<crate::export::LayerDraw> {
        let p = &self.panes[idx];
        if self.is_surface(idx) {
            return None;
        }
        let layers: Vec<(usize, Arc<crate::layers::Layer>)> =
            shown_layers(p).map(|(k, l)| (k, Arc::clone(l))).collect();
        if layers.is_empty() {
            return None;
        }
        let d = self.layer_view.clone();
        let fields = self.config.layer_tag.clone();
        let painter =
            egui::Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING);
        let mut tags: HashMap<String, Arc<egui::Galley>> = HashMap::new();
        for item in layers
            .iter()
            .flat_map(|(_, l)| l.every_item())
            .filter(|it| d.keeps(it))
        {
            // The tag, and a text mark's text, laid out alike.
            let mark = match &item.shape {
                crate::layers::Shape::Text { text, .. } => Some(text.to_string()),
                _ => None,
            };
            for text in item.tag(&fields, d.classes).into_iter().chain(mark) {
                tags.entry(text).or_insert_with_key(|text| {
                    painter.layout_no_wrap(text.clone(), tag_font(), TAG_INK)
                });
            }
        }
        let frames = p.media.frame_count();
        // The image each frame shows, where a folder of per-image csv binds.
        let stems: Vec<Option<String>> = if layers.iter().any(|(_, l)| !l.by_stem.is_empty()) {
            (0..frames).map(|f| self.layer_stem(idx, f)).collect()
        } else {
            Vec::new()
        };
        // Each frame's entry, per layer list (an empty track otherwise).
        let entries: Vec<Vec<Option<(usize, usize)>>> = layers
            .iter()
            .map(|(_, l)| match l.listed() {
                true => (0..frames).map(|f| self.layer_entry(idx, f, l)).collect(),
                false => Vec::new(),
            })
            .collect();
        Some(Box::new(move |frame, map, clip| {
            let to_screen = |x: f32, y: f32| map(Vec2::new(x, y));
            let layout = |text: String| tags.get(&text).cloned();
            let stem = stems.get(frame).and_then(|s| s.as_deref());
            let at = |track: &Vec<Option<(usize, usize)>>| track.get(frame).copied().flatten();
            layer_shapes(
                layers
                    .iter()
                    .zip(&entries)
                    .map(|((k, l), e)| (&**l, at(e), *k)),
                frame,
                stem,
                &d,
                &fields,
                &to_screen,
                clip,
                None,
                &layout,
            )
            .0
        }))
    }
}

/// Split pane `p`'s JSON documents of several annotation groups, as `layers`
/// read them, into a layer per group (`doc.json#group`, in place, in file
/// order; hidden if the document was): each group an annotator's or a tool's
/// pass, compared as two files are. Whether any was.
fn split_groups(p: &mut Pane, layers: &[Arc<crate::layers::Layer>]) -> bool {
    let mut files = Vec::new();
    let mut any = false;
    for (k, path) in p.layer_files.iter().enumerate() {
        let groups = layers.get(k).map_or(&[][..], |l| l.groups.as_slice());
        if groups.len() < 2 || crate::layers::split_group(path).1.is_some() {
            files.push(path.clone());
            continue;
        }
        any = true;
        let hidden = p.layer_hidden.remove(path);
        for g in groups {
            let one = PathBuf::from(format!("{}#{g}", path.display()));
            if hidden {
                p.layer_hidden.insert(one.clone());
            }
            files.push(one);
        }
    }
    if any {
        p.layer_files = files;
    }
    any
}

/// Pane `p`'s layers that are shown, each with its place in the pane's list
/// (`layers` follows `layer_files` in order: a layer per file read).
fn shown_layers(p: &Pane) -> impl Iterator<Item = (usize, &Arc<crate::layers::Layer>)> {
    p.layers
        .iter()
        .zip(&p.layer_files)
        .enumerate()
        .filter(|(_, (_, path))| !p.layer_hidden.contains(*path))
        .map(|(rank, (layer, _))| (rank, layer))
}

/// The tags' font.
fn tag_font() -> FontId {
    FontId::monospace(TAG_FONT)
}

/// A tag's text is laid out uncoloured, so one galley serves every colour it
/// is drawn in (the shape's fallback colour fills it).
const TAG_INK: Color32 = Color32::PLACEHOLDER;

/// The shapes of `layers`' items on `frame` (whose image has stem `stem`, and
/// which is the given frame of an entry of each layer that is a list; each
/// layer with its place in the pane's list) that
/// `d` keeps — boxes, points and their vectors, each with its tag (`fields`)
/// — with `to_screen` mapping an image point and `clip` the rect they are seen
/// in; and the item under `pointer`: the **top** one where several overlap
/// (the last drawn), alone drawn thicker and last, so it is the one seen on
/// top. The one drawing of the layers: the view paints it and the export
/// rasterises it (§10). `layout` lays a tag's text out (`None`: no tag).
#[allow(clippy::too_many_arguments)]
pub(super) fn layer_shapes<'a>(
    layers: impl Iterator<Item = (&'a crate::layers::Layer, Option<(usize, usize)>, usize)>,
    frame: usize,
    stem: Option<&str>,
    d: &crate::layers::Display,
    fields: &crate::layers::TagFields,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
    clip: Rect,
    pointer: Option<Pos2>,
    layout: &dyn Fn(String) -> Option<Arc<egui::Galley>>,
) -> (Vec<egui::Shape>, Option<&'a crate::layers::Item>) {
    use crate::layers::Shape;
    // Each item kept, with its layer's place and its outline on screen.
    let items: Vec<(&crate::layers::Item, usize, Outline)> = layers
        .flat_map(|(layer, entry, rank)| layer.items(frame, stem, entry).map(move |it| (it, rank)))
        .filter(|(it, _)| d.keeps(it))
        .map(|(it, rank)| {
            let map = |pts: &[[f32; 2]]| -> Vec<Pos2> {
                pts.iter().map(|p| to_screen(p[0], p[1])).collect()
            };
            let outline = match &it.shape {
                Shape::Box { .. } => Outline::Quad(map(&it.shape.corners().unwrap_or_default())),
                Shape::Point { x, y, .. } => Outline::Dot(to_screen(*x, *y)),
                Shape::Polygon { rings } => Outline::Rings(rings.iter().map(|r| map(r)).collect()),
                Shape::Points { pts } => Outline::Dots(map(pts)),
                Shape::Label => Outline::Label,
                Shape::Line { parts } => Outline::Lines(parts.iter().map(|p| map(p)).collect()),
                Shape::Arrow { from, to } => {
                    Outline::Arrow([to_screen(from[0], from[1]), to_screen(to[0], to[1])])
                }
                Shape::Cross { x, y } => Outline::Cross(to_screen(*x, *y)),
                Shape::Circle { cx, cy, r } => {
                    // The map turns and scales alike in x and y: a circle
                    // stays one, its radius scaled.
                    let c = to_screen(*cx, *cy);
                    Outline::Circle(c, c.distance(to_screen(cx + r, *cy)))
                }
                Shape::Text { x, y, text } => {
                    let at = to_screen(*x, *y);
                    let rect = layout(text.to_string()).map(|g| (tag_rect(at, g.size()), g));
                    Outline::Text(at, rect)
                }
            };
            (it, rank, outline)
        })
        .collect();
    let xy = |pts: &[Pos2]| -> Vec<[f32; 2]> { pts.iter().map(|s| [s.x, s.y]).collect() };
    let hit = |o: &Outline, q: Pos2| match o {
        Outline::Quad(pts) => crate::layers::in_convex(&xy(pts), [q.x, q.y]),
        Outline::Dot(at) => q.distance(*at) <= POINT_HIT,
        Outline::Rings(rings) => {
            let rings: Vec<Vec<[f32; 2]>> = rings.iter().map(|r| xy(r)).collect();
            crate::layers::in_rings(&rings, [q.x, q.y])
        }
        Outline::Dots(pts) => pts.iter().any(|p| q.distance(*p) <= POINT_HIT),
        Outline::Label => false,
        Outline::Lines(parts) => parts
            .iter()
            .any(|p| crate::layers::path_distance(&xy(p), [q.x, q.y]) <= POINT_HIT),
        Outline::Arrow(p) => crate::layers::path_distance(&xy(p), [q.x, q.y]) <= POINT_HIT,
        Outline::Cross(at) => q.distance(*at) <= POINT_HIT.max(CROSS_R),
        Outline::Circle(c, r) => q.distance(*c) <= r.max(POINT_HIT),
        Outline::Text(at, rect) => match rect {
            Some((rect, _)) => rect.contains(q),
            None => q.distance(*at) <= POINT_HIT,
        },
    };
    let top = pointer.and_then(|q| items.iter().rposition(|(_, _, o)| hit(o, q)));
    let mut out = Vec::new();
    // The image's labels, stacked down from its corner.
    let corner = to_screen(0.0, 0.0);
    let mut labels_y = 0.0;
    let order = (0..items.len()).filter(|&k| Some(k) != top).chain(top);
    for k in order {
        let (item, rank, outline) = &items[k];
        let lit = Some(k) == top;
        let col = theme::layer_color(d.colour_key(item, *rank));
        let stroke = Stroke::new(if lit { 2.5 } else { 1.5 }, col);
        // The tag hangs above the point highest on screen.
        let highest = |pts: &mut dyn Iterator<Item = Pos2>| {
            pts.min_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap())
                .unwrap_or_default()
        };
        let galley = item.tag(fields, d.classes).and_then(layout);
        let anchor = match outline {
            Outline::Quad(pts) => {
                out.push(egui::Shape::closed_line(pts.clone(), stroke));
                highest(&mut pts.iter().copied())
            }
            Outline::Dot(at) => {
                out.push(egui::Shape::circle_stroke(*at, POINT_R, stroke));
                if let Shape::Point {
                    x,
                    y,
                    vector: Some([dx, dy]),
                } = item.shape
                {
                    let s = d.vector_scale;
                    let to = to_screen(x + s * dx, y + s * dy);
                    arrow(&mut out, *at, to, Stroke::new(1.5, col));
                }
                *at + Vec2::new(POINT_R, -POINT_R)
            }
            Outline::Rings(rings) => {
                for r in rings {
                    out.push(egui::Shape::closed_line(r.clone(), stroke));
                }
                highest(&mut rings.iter().flatten().copied())
            }
            Outline::Dots(pts) => {
                for p in pts {
                    out.push(egui::Shape::circle_stroke(*p, NODE_R, stroke));
                }
                highest(&mut pts.iter().copied()) + Vec2::new(NODE_R, -NODE_R)
            }
            Outline::Label => {
                labels_y += galley
                    .as_ref()
                    .map_or(0.0, |g| g.size().y + 2.0 * TAG_PAD.y);
                corner + Vec2::new(0.0, labels_y)
            }
            Outline::Lines(parts) => {
                for p in parts {
                    out.push(egui::Shape::line(p.clone(), stroke));
                }
                highest(&mut parts.iter().flatten().copied())
            }
            Outline::Arrow(p) => {
                arrow(&mut out, p[0], p[1], stroke);
                highest(&mut p.iter().copied())
            }
            Outline::Cross(at) => {
                for (a, b) in [(-1.0, -1.0), (-1.0, 1.0)] {
                    let v = Vec2::new(a, b) * CROSS_R;
                    out.push(egui::Shape::line_segment([*at + v, *at - v], stroke));
                }
                *at + Vec2::new(CROSS_R, -CROSS_R)
            }
            Outline::Circle(c, r) => {
                out.push(egui::Shape::circle_stroke(*c, *r, stroke));
                *c - Vec2::new(0.0, *r)
            }
            Outline::Text(at, text) => match text {
                // The text as a tag of its own; the item's tag above it.
                Some((rect, g)) => {
                    tag(&mut out, *at, g.clone(), col, lit, clip);
                    rect.left_top()
                }
                None => *at,
            },
        };
        if let Some(galley) = galley {
            tag(&mut out, anchor, galley, col, lit, clip);
        }
    }
    (out, top.map(|k| items[k].0))
}

/// What an item is drawn and hovered as, on screen.
enum Outline {
    /// A box's corners (convex).
    Quad(Vec<Pos2>),
    /// A point.
    Dot(Pos2),
    /// A polygon's rings (inside is even-odd).
    Rings(Vec<Vec<Pos2>>),
    /// Points with no edges (a skeleton's nodes).
    Dots(Vec<Pos2>),
    /// A label of the whole image: its tag alone, in the image's corner.
    Label,
    /// Open polylines.
    Lines(Vec<Vec<Pos2>>),
    /// An arrow's tail and head.
    Arrow([Pos2; 2]),
    /// A cross's centre.
    Cross(Pos2),
    /// A circle's centre and radius.
    Circle(Pos2, f32),
    /// A text's anchor and, once laid out, its box and galley.
    Text(Pos2, Option<(Rect, Arc<egui::Galley>)>),
}

/// An arrow from `a` to `b` (a point's vector, an arrow mark), its head at `b`.
fn arrow(out: &mut Vec<egui::Shape>, a: Pos2, b: Pos2, stroke: Stroke) {
    out.push(egui::Shape::line_segment([a, b], stroke));
    let d = b - a;
    if d.length() < 1.0 {
        return;
    }
    let back = -d.normalized() * ARROW_HEAD;
    for turn in [0.45_f32, -0.45] {
        let (s, c) = turn.sin_cos();
        let wing = Vec2::new(back.x * c - back.y * s, back.x * s + back.y * c);
        out.push(egui::Shape::line_segment([b, b + wing], stroke));
    }
}

/// The box of a tag of text size `size`, its bottom-left at `anchor`.
fn tag_rect(anchor: Pos2, size: Vec2) -> Rect {
    Rect::from_min_size(
        anchor - Vec2::new(0.0, size.y + 2.0 * TAG_PAD.y),
        size + 2.0 * TAG_PAD,
    )
}

/// An item's tag (`galley`, laid out uncoloured), its bottom-left at
/// `anchor`: dark with the item's colour round it, filled with it while
/// hovered. Nothing when it falls outside `clip`.
fn tag(
    out: &mut Vec<egui::Shape>,
    anchor: Pos2,
    galley: Arc<egui::Galley>,
    col: Color32,
    lit: bool,
    clip: Rect,
) {
    let ink = if lit { Color32::from_gray(17) } else { col };
    let rect = tag_rect(anchor, galley.size());
    if !clip.intersects(rect) {
        return;
    }
    let fill = if lit {
        col
    } else {
        Color32::from_black_alpha(170)
    };
    out.push(egui::Shape::rect_filled(rect, 0.0, fill));
    out.push(egui::Shape::galley(rect.min + TAG_PAD, galley, ink));
}

/// The Layers window's id: its title changes with the language.
pub(super) const LAYERS_WINDOW: &str = "cim_layers_panel";
/// The Layers window's width when it first opens.
const PANEL_W: f32 = 320.0;
/// The class list's height before it scrolls.
const CLASSES_H: f32 = 240.0;
/// The most characters of a file or column name the panel shows.
const FILE_CHARS: usize = 28;

impl CimApp {
    /// Add layer file (or folder) `path` to pane `i` as its last layer.
    pub(super) fn add_layer(&mut self, i: usize, path: PathBuf) {
        if let Some(p) = self.panes.get_mut(i) {
            p.layer_files.push(path);
            self.request_layers(i);
        }
    }

    /// The **Layers** window (§19): each pane's layers (show / hide,
    /// remove, add a file or folder to the selected pane), what the colours
    /// follow, the least score shown, the vectors' scale, and the classes —
    /// each shown or hidden over every pane.
    pub(super) fn draw_layers_panel(&mut self, ctx: &egui::Context) {
        let mut open = self.show_layers;
        let mut dock = self.dock(ctx, PanelKind::Layers, t!("layers.title"));
        egui::Window::new(t!("layers.title"))
            .id(egui::Id::unique(LAYERS_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, PANEL_W))
            .default_width(PANEL_W)
            .resizable(true)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                self.layer_files_ui(ui);
                ui.add_space(6.0);
                self.layer_display_ui(ui);
                ui.add_space(6.0);
                self.layer_tag_ui(ui);
                ui.add_space(6.0);
                self.layer_classes_ui(ui);
            });
        self.apply_dock(dock);
        self.show_layers = open;
    }

    /// Every pane's layers, then the buttons adding one to the selected pane.
    fn layer_files_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(caption(t!("layers.files")));
        let by_layer = self.layer_view.colour == ColourBy::Layer;
        let mut remove: Option<(usize, usize)> = None;
        for i in 0..self.panes.len() {
            if self.panes[i].layer_files.is_empty() {
                continue;
            }
            ui.label(egui::RichText::new(self.pane_name(i)).color(media_color(i)));
            let p = &mut self.panes[i];
            for (k, path) in p.layer_files.iter().enumerate() {
                let layer = p.layers.get(k);
                ui.horizontal(|ui| {
                    let hidden = p.layer_hidden.contains(path);
                    let (icon, hover) = if hidden {
                        (Icon::EyeOff, t!("layers.show"))
                    } else {
                        (Icon::Eye, t!("layers.hide"))
                    };
                    if icon_button(ui, icon, false, true, ICON_SMALL)
                        .on_hover_text(hover)
                        .clicked()
                    {
                        if hidden {
                            p.layer_hidden.remove(path);
                        } else {
                            p.layer_hidden.insert(path.clone());
                        }
                    }
                    // Coloured by layer: the colour this one's items take.
                    if by_layer {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter()
                            .rect_filled(r, 0.0, theme::layer_color(k as u64));
                    }
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    let ink = if hidden { MUTED } else { TEXT_DEFAULT };
                    ui.label(egui::RichText::new(name).color(ink))
                        .on_hover_text(path.display().to_string());
                    match layer {
                        Some(l) => {
                            let n = l.len();
                            ui.label(egui::RichText::new(t!("layers.items", n = n)).color(MUTED));
                            if l.skipped > 0 {
                                ui.label(
                                    egui::RichText::new(t!("layers.not_drawn", n = l.skipped))
                                        .color(MUTED),
                                )
                                .on_hover_text(t!("layers.not_drawn_hover"));
                            }
                            if !l.errors.is_empty() {
                                ui.label(
                                    egui::RichText::new(t!("layers.errors", n = l.errors.len()))
                                        .color(WARN),
                                )
                                .on_hover_text(l.errors.join("\n"));
                            }
                        }
                        None => {
                            ui.label(egui::RichText::new(t!("layers.reading")).color(MUTED));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if close_button(ui)
                            .on_hover_text(t!("layers.remove"))
                            .clicked()
                        {
                            remove = Some((i, k));
                        }
                    });
                });
            }
        }
        if let Some((i, k)) = remove {
            let p = &mut self.panes[i];
            let path = p.layer_files.remove(k);
            if !p.layer_files.contains(&path) {
                p.layer_hidden.remove(&path);
            }
            // Drop the layer at once; the re-read lands the same list.
            if k < p.layers.len() {
                p.layers.remove(k);
            }
            self.request_layers(i);
        }
        if self.panes.is_empty() {
            return;
        }
        let cur = self.current.min(self.panes.len() - 1);
        if matches!(self.panes[cur].source, Source::Computed) {
            return;
        }
        ui.horizontal(|ui| {
            let to = self.pane_name(cur);
            if ui
                .button(t!("layers.add_file"))
                .on_hover_text(t!("layers.add_hover", name = to))
                .clicked()
            {
                // No filter: a layer is read by its content, whatever its name.
                if let Some(path) = rfd::FileDialog::new().pick_file() {
                    self.add_layer(cur, path);
                }
            }
            if ui
                .button(t!("layers.add_folder"))
                .on_hover_text(t!("layers.add_folder_hover", name = to))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                    self.add_layer(cur, path);
                }
            }
        });
    }

    /// What the colours follow, the files the classes are read through
    /// (ontology, mapping) and which class the items go by, the score
    /// threshold and the vectors' scale — the last two only when some layer
    /// has scores / vectors.
    fn layer_display_ui(&mut self, ui: &mut egui::Ui) {
        use crate::layers::ClassSet;
        let layers = || self.panes.iter().flat_map(|p| &p.layers);
        let scored = layers().any(|l| l.scored);
        let vectors = layers().any(|l| l.vectors);
        let named = layers().any(|l| l.named);
        let grouped = layers().any(|l| l.grouped);
        let mut files = self.layer_classes.clone();
        let d = &mut self.layer_view;
        egui::Grid::new("layer_display")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for (label, hover, file) in [
                    (
                        t!("layers.ontology"),
                        t!("layers.ontology_hover"),
                        &mut files.ontology,
                    ),
                    (
                        t!("layers.mapping"),
                        t!("layers.mapping_hover"),
                        &mut files.mapping,
                    ),
                ] {
                    ui.label(label).on_hover_text(hover.as_ref());
                    ui.horizontal(|ui| {
                        if ui.small_button(t!("layers.choose")).clicked() {
                            if let Some(path) = rfd::FileDialog::new().pick_file() {
                                *file = Some(path);
                            }
                        }
                        match file.clone() {
                            Some(path) => {
                                let name = path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                ui.label(ellipsize(&name, FILE_CHARS))
                                    .on_hover_text(path.display().to_string());
                                if close_button(ui).on_hover_text(t!("layers.clear")).clicked() {
                                    *file = None;
                                }
                            }
                            None => {
                                ui.label(egui::RichText::new(t!("layers.no_file")).color(MUTED));
                            }
                        }
                    });
                    ui.end_row();
                }
                // Which class: the csv's id always; a name or a group where
                // a table gave some (or it is the one chosen).
                let mut sets = vec![(ClassSet::Id, t!("layers.class_id").into_owned())];
                if named || d.classes == ClassSet::Name {
                    sets.push((ClassSet::Name, t!("layers.class_name").into_owned()));
                }
                if grouped || d.classes == ClassSet::Group {
                    sets.push((ClassSet::Group, t!("layers.class_group").into_owned()));
                }
                if sets.len() > 1 {
                    ui.label(t!("layers.class_by"));
                    segmented(ui, &mut d.classes, &sets);
                    ui.end_row();
                }
                ui.label(t!("layers.colour"));
                segmented(
                    ui,
                    &mut d.colour,
                    &[
                        (ColourBy::Class, t!("layers.by_class").into_owned()),
                        (ColourBy::Object, t!("layers.by_object").into_owned()),
                        (ColourBy::Layer, t!("layers.by_layer").into_owned()),
                    ],
                );
                ui.end_row();
                if scored {
                    ui.label(t!("layers.min_score"))
                        .on_hover_text(t!("layers.min_score_hover"));
                    let slider =
                        ui.add(egui::Slider::new(&mut d.min_score, 0.0..=1.0).fixed_decimals(2));
                    if slider.changed() {
                        // Kept across runs: the next one starts at it.
                        self.config.layer_min_score = d.min_score;
                    }
                    ui.end_row();
                }
                if vectors {
                    ui.label(t!("layers.vector_scale"));
                    ui.add(
                        egui::DragValue::new(&mut d.vector_scale)
                            .range(0.01..=1000.0)
                            .speed(0.05)
                            .prefix("x "),
                    );
                    ui.end_row();
                }
            });
        self.set_layer_classes(files);
    }

    /// What the tags on the image show: the class, the score, the object id
    /// and any column read as nothing else (the user's, kept in the config).
    fn layer_tag_ui(&mut self, ui: &mut egui::Ui) {
        let columns: BTreeSet<String> = self
            .panes
            .iter()
            .flat_map(|p| &p.layers)
            .flat_map(|l| l.columns.iter().cloned())
            .collect();
        let f = &mut self.config.layer_tag;
        ui.label(caption(t!("layers.tag")));
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut f.class, t!("layers.tag_class"));
            ui.checkbox(&mut f.score, t!("layers.tag_score"));
            ui.checkbox(&mut f.object, t!("layers.tag_object"));
            for c in &columns {
                let mut on = f.columns.contains(c);
                if ui.checkbox(&mut on, ellipsize(c, FILE_CHARS)).changed() {
                    if on {
                        f.columns.push(c.clone());
                    } else {
                        f.columns.retain(|x| x != c);
                    }
                }
            }
        });
    }

    /// Every class of every layer, with its count over them all: shown or
    /// hidden, each with the colour it takes (while colours follow classes).
    fn layer_classes_ui(&mut self, ui: &mut egui::Ui) {
        let mut classes: BTreeMap<String, usize> = BTreeMap::new();
        for l in self.panes.iter().flat_map(|p| &p.layers) {
            for (c, n) in &l.classes[self.layer_view.classes as usize] {
                *classes.entry(c.clone()).or_insert(0) += n;
            }
        }
        if classes.is_empty() {
            return;
        }
        let d = &mut self.layer_view;
        ui.horizontal(|ui| {
            ui.label(caption(t!("layers.classes")));
            if ui.small_button(t!("layers.all")).clicked() {
                d.hidden.clear();
            }
            if ui.small_button(t!("layers.none")).clicked() {
                d.hidden = classes.keys().cloned().collect();
            }
        });
        egui::ScrollArea::vertical()
            .max_height(CLASSES_H)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (c, n) in &classes {
                    ui.horizontal(|ui| {
                        let hidden = d.hidden.contains(c);
                        let (icon, hover) = if hidden {
                            (Icon::EyeOff, t!("layers.show"))
                        } else {
                            (Icon::Eye, t!("layers.hide"))
                        };
                        if icon_button(ui, icon, false, true, ICON_SMALL)
                            .on_hover_text(hover)
                            .clicked()
                        {
                            if hidden {
                                d.hidden.remove(c);
                            } else {
                                d.hidden.insert(c.clone());
                            }
                        }
                        if d.colour == ColourBy::Class {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            let col = theme::layer_color(crate::layers::key_of(c));
                            ui.painter().rect_filled(r, 0.0, col);
                        }
                        let name = if c.is_empty() {
                            t!("layers.no_class").into_owned()
                        } else {
                            c.clone()
                        };
                        let ink = if hidden { MUTED } else { TEXT_DEFAULT };
                        ui.label(egui::RichText::new(name).color(ink));
                        ui.label(egui::RichText::new(n.to_string()).color(MUTED));
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::{read_csv, Display, Layer, Schema, TagFields};

    /// Where boxes overlap under the pointer, only the top one (the last
    /// drawn) is hovered and drawn thick — and drawn last, on top.
    #[test]
    fn only_the_top_item_under_the_pointer_is_highlighted() {
        let items = read_csv(
            "class,cx,cy,w,h\nbig,10,10,20,20\nsmall,10,10,4,4\naway,50,50,2,2\n",
            &Schema::builtin(),
        )
        .unwrap();
        let layer = Layer {
            all: items.into_iter().map(|(_, it)| it).collect(),
            ..Default::default()
        };
        let shapes_at = |q: Pos2| {
            layer_shapes(
                [(&layer, None, 0)].into_iter(),
                0,
                None,
                &Display::default(),
                &TagFields::default(),
                &|x, y| Pos2::new(x, y),
                Rect::EVERYTHING,
                Some(q),
                &|_| None,
            )
        };
        let widths = |shapes: &[egui::Shape]| -> Vec<f32> {
            shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Path(p) => Some(p.stroke.width),
                    _ => None,
                })
                .collect()
        };
        let (shapes, hovered) = shapes_at(Pos2::new(10.0, 10.0));
        assert_eq!(hovered.and_then(|it| it.class.as_deref()), Some("small"));
        assert_eq!(widths(&shapes), [1.5, 1.5, 2.5], "one thick, drawn last");
        let (shapes, hovered) = shapes_at(Pos2::new(1.0, 1.0));
        assert_eq!(hovered.and_then(|it| it.class.as_deref()), Some("big"));
        assert_eq!(widths(&shapes).iter().filter(|&&w| w > 2.0).count(), 1);
        let (shapes, hovered) = shapes_at(Pos2::new(90.0, 90.0));
        assert!(hovered.is_none() && widths(&shapes).iter().all(|&w| w < 2.0));
    }

    /// Coloured by layer, the same class takes each layer's colour — by the
    /// layer's place in the pane's list, hidden ones counted.
    #[test]
    fn by_layer_each_layer_takes_its_own_colour() {
        let layer = |text: &str| Layer {
            all: read_csv(text, &Schema::builtin())
                .unwrap()
                .into_iter()
                .map(|(_, it)| it)
                .collect(),
            ..Default::default()
        };
        let (gt, pred) = (
            layer("class,cx,cy,w,h\ncar,5,5,2,2\n"),
            layer("class,cx,cy,w,h\ncar,6,6,2,2\n"),
        );
        let colours = |d: &Display| -> Vec<Color32> {
            let (shapes, _) = layer_shapes(
                [(&gt, None, 0), (&pred, None, 2)].into_iter(),
                0,
                None,
                d,
                &TagFields::default(),
                &|x, y| Pos2::new(x, y),
                Rect::EVERYTHING,
                None,
                &|_| None,
            );
            shapes
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Path(p) => match p.stroke.color {
                        egui::epaint::ColorMode::Solid(c) => Some(c),
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        };
        let mut d = Display::default();
        let by_class = colours(&d);
        assert_eq!(by_class[0], by_class[1], "one class, one colour");
        d.colour = ColourBy::Layer;
        assert_eq!(colours(&d), [theme::layer_color(0), theme::layer_color(2)]);
    }
}
