//! A pane's layers (§19, [`crate::layers`]): reading the files named
//! for it off the UI thread, installing what lands, and drawing the items of
//! the frame on screen over the image — boxes (oriented or not), points and
//! their vectors, polygons, an agent's lines, arrows, crosses, circles and
//! texts, a class tag on each — with the hovered item's whole csv row in a
//! tooltip.

use super::*;
use crate::layers::{ColourBy, Kind};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Tag text size and padding, as the probes' tags.
const TAG_FONT: f32 = 11.0;
const TAG_PAD: Vec2 = Vec2::new(3.0, 1.0);
/// How near the pointer must come to a point to hover it (screen points);
/// its mark's radius is its kind's size (`Display::sizes`).
const POINT_HIT: f32 = 6.0;
/// The outline of a point's mark, a skeleton's node, a point's vector and an
/// agent's mark (screen points); a box's, a polygon's and a line's is their
/// kind's size.
const MARK_W: f32 = 1.5;
/// How much thicker the hovered item is drawn (screen points).
const LIT_W: f32 = 1.0;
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
    pub(in crate::app) fn layer_stem(&self, idx: usize, frame: usize) -> Option<String> {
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
    /// the tooltip of the item under it: whether there is one. Not on a Surface
    /// pane, whose pixels aren't the image's.
    fn paint_layers(
        &self,
        ui: &egui::Ui,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
        here: bool,
    ) -> bool {
        let p = &self.panes[idx];
        if p.layers.is_empty() || self.is_surface(idx) {
            return false;
        }
        let painter = ui.painter_at(clip);
        let pointer = ui
            .ctx()
            .pointer_hover_pos()
            .filter(|&q| here && clip.contains(q));
        let to_screen = |x: f32, y: f32| self.rot_img_to_screen(idx, Vec2::new(x, y), coord_area);
        let (shapes, hovered) = self.pane_layer_shapes(&painter, idx, &to_screen, clip, pointer);
        painter.extend(self.plugin_layer_shapes(idx, &to_screen, clip));
        painter.extend(shapes);
        let tip = hovered.is_some();
        if let Some((item, _)) = hovered {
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
        tip
    }

    /// Draw pane `idx`'s layers: [`paint_layers`](Self::paint_layers), then what
    /// a plugin's layer says of the point under the pointer when no item is
    /// there.
    pub(in crate::app) fn draw_layers(
        &mut self,
        ui: &egui::Ui,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
        here: bool,
    ) {
        if self.blank(idx) {
            return;
        }
        let on_item = self.paint_layers(ui, idx, coord_area, clip, here);
        let within = |q: Pos2| clip.contains(q);
        if here && !on_item && ui.ctx().pointer_hover_pos().is_some_and(within) {
            self.plugin_layer_tip(ui, idx, coord_area);
        }
    }

    /// Pane `idx`'s layers on the frame it shows, as shapes (the one
    /// drawing, [`layer_shapes`]): `to_screen` maps an image point, `clip`
    /// is the rect they are seen in, and the item under `pointer` comes
    /// back with them, with its layer's place (its rank in `layer_files`). What the view paints, and the export preview.
    pub(in crate::app) fn pane_layer_shapes<'a>(
        &'a self,
        painter: &egui::Painter,
        idx: usize,
        to_screen: &dyn Fn(f32, f32) -> Pos2,
        clip: Rect,
        pointer: Option<Pos2>,
    ) -> (Vec<egui::Shape>, Option<(&'a crate::layers::Item, usize)>) {
        let p = &self.panes[idx];
        let frame = self.frame_disp(idx);
        let stem = self.layer_stem(idx, frame);
        let layout = |text: String| Some(painter.layout_no_wrap(text, tag_font(), TAG_INK));
        layer_shapes(
            shown_layers(p).map(|(k, l, a)| (&**l, self.layer_entry(idx, frame, l), k, a)),
            frame,
            stem.as_deref(),
            &self.layer_view,
            &self.config.layer_tag,
            to_screen,
            clip,
            pointer,
            &layout,
            1.0,
        )
    }

    /// The annotation at screen point `p` of pane `idx` (`coord_area`
    /// mapping it) — the top one, as hovering finds it — as a chat with the
    /// agent knows it: its key, and the chat's title and subject.
    pub(in crate::app) fn annotation_at(
        &self,
        idx: usize,
        coord_area: Rect,
        p: Pos2,
    ) -> Option<chat::AnnotTarget> {
        let pane = &self.panes[idx];
        if pane.layers.is_empty() || self.is_surface(idx) {
            return None;
        }
        let frame = self.frame_disp(idx);
        let stem = self.layer_stem(idx, frame);
        let to_screen = |x: f32, y: f32| self.rot_img_to_screen(idx, Vec2::new(x, y), coord_area);
        let (_, hit) = layer_shapes(
            shown_layers(pane).map(|(k, l, a)| (&**l, self.layer_entry(idx, frame, l), k, a)),
            frame,
            stem.as_deref(),
            &self.layer_view,
            &self.config.layer_tag,
            &to_screen,
            coord_area,
            Some(p),
            &|_| None,
            1.0,
        );
        let (item, rank) = hit?;
        let path = pane.layer_files.get(rank)?.clone();
        let layer = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let class = item.label(self.layer_view.classes);
        let shape = chat::shape_words(&item.shape);
        let title = match class {
            Some(c) => format!("{c} ({layer})"),
            None => t!("chat.annotation", layer = layer).to_string(),
        };
        let mut subject = format!(
            "annotation of layer {layer:?} on pane {idx} ({:?}), frame {frame}: ",
            self.pane_name(idx)
        );
        if let Some(c) = class {
            subject.push_str(&format!("class {c:?}, "));
        }
        subject.push_str(&format!("{shape}, in image pixels"));
        let cells: Vec<String> = item
            .row
            .pairs()
            .take(8)
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        if !cells.is_empty() {
            subject.push_str(&format!("; its row: {}", cells.join(", ")));
        }
        let sig = format!("{} {shape}", class.unwrap_or(""));
        Some(chat::AnnotTarget {
            key: chat::AnnotKey {
                pane: pane.id,
                layer: path,
                sig,
            },
            title,
            subject,
        })
    }

    /// Open the menu of the annotation at screen point `p` of pane `idx`, if
    /// any (a right-click off the probes) — while the agent's channel is
    /// open, as its one item is a chat with the agent.
    pub(in crate::app) fn annotation_menu_at(&mut self, idx: usize, coord_area: Rect, p: Pos2) {
        if self.channel.is_none() {
            return;
        }
        if let Some(target) = self.annotation_at(idx, coord_area, p) {
            self.chats.menu_on = Some(target);
            self.open_probe_menu(p, probes::MenuOn::Annotation);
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
        // The marks' size: the view's, unless a capture draws them larger.
        let scale = self.export.mark_scale;
        let font = FontId::monospace(TAG_FONT * scale);
        let p = &self.panes[idx];
        if self.is_surface(idx) {
            return None;
        }
        let layers: Vec<(usize, Arc<crate::layers::Layer>, f32)> = shown_layers(p)
            .map(|(k, l, a)| (k, Arc::clone(l), a))
            .collect();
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
            .flat_map(|(_, l, _)| l.every_item())
            .filter(|it| d.keeps(it))
        {
            // The tag, and a text mark's text, laid out alike.
            let mark = match &item.shape {
                crate::layers::Shape::Text { text, .. } => Some(text.to_string()),
                _ => None,
            };
            for text in item.tag(&fields, d.classes).into_iter().chain(mark) {
                tags.entry(text).or_insert_with_key(|text| {
                    painter.layout_no_wrap(text.clone(), font.clone(), TAG_INK)
                });
            }
        }
        let frames = p.media.frame_count();
        // The image each frame shows, where a folder of per-image csv binds.
        let stems: Vec<Option<String>> = if layers.iter().any(|(_, l, _)| !l.by_stem.is_empty()) {
            (0..frames).map(|f| self.layer_stem(idx, f)).collect()
        } else {
            Vec::new()
        };
        // Each frame's entry, per layer list (an empty track otherwise).
        let entries: Vec<Vec<Option<(usize, usize)>>> = layers
            .iter()
            .map(|(_, l, _)| match l.listed() {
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
                    .map(|((k, l, a), e)| (&**l, at(e), *k, *a)),
                frame,
                stem,
                &d,
                &fields,
                &to_screen,
                clip,
                None,
                &layout,
                scale,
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
        let alpha = p.layer_alpha.remove(path);
        for g in groups {
            let one = PathBuf::from(format!("{}#{g}", path.display()));
            if hidden {
                p.layer_hidden.insert(one.clone());
            }
            if let Some(a) = alpha {
                p.layer_alpha.insert(one.clone(), a);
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
/// (`layers` follows `layer_files` in order: a layer per file read) and its
/// opacity; one faded out entirely is not shown.
pub(super) fn shown_layers(
    p: &Pane,
) -> impl Iterator<Item = (usize, &Arc<crate::layers::Layer>, f32)> {
    p.layers
        .iter()
        .zip(&p.layer_files)
        .enumerate()
        .filter(|(_, (_, path))| !p.layer_hidden.contains(*path))
        .map(|(rank, (layer, path))| (rank, layer, layer_alpha(p, path)))
        .filter(|(_, _, a)| *a > 0.0)
}

/// The opacity pane `p` draws its layer of file `path` at.
fn layer_alpha(p: &Pane, path: &Path) -> f32 {
    p.layer_alpha.get(path).copied().unwrap_or(1.0)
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
/// layer with its place in the pane's list and its opacity) that
/// `d` keeps — boxes, points and their vectors, each with its tag (`fields`)
/// — with `to_screen` mapping an image point and `clip` the rect they are seen
/// in; and the item under `pointer` with its layer's rank: the **top** one where several overlap
/// (the last drawn), alone drawn thicker and last, so it is the one seen on
/// top. The one drawing of the layers: the view paints it and the export
/// rasterises it (§10). `layout` lays a tag's text out (`None`: no tag), at
/// `scale` times the view's size — which the marks, strokes and paddings
/// take too (1 on screen; more in an agent's capture smaller than the view).
/// A tag moves up or down off the tags and texts already placed, so two
/// never print over each other; a text mark has no tag of its own.
#[allow(clippy::too_many_arguments)]
pub(super) fn layer_shapes<'a>(
    layers: impl Iterator<Item = (&'a crate::layers::Layer, Option<(usize, usize)>, usize, f32)>,
    frame: usize,
    stem: Option<&str>,
    d: &crate::layers::Display,
    fields: &crate::layers::TagFields,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
    clip: Rect,
    pointer: Option<Pos2>,
    layout: &dyn Fn(String) -> Option<Arc<egui::Galley>>,
    scale: f32,
) -> (Vec<egui::Shape>, Option<(&'a crate::layers::Item, usize)>) {
    use crate::layers::{Kind, Shape};
    let s = scale;
    let pad = TAG_PAD * s;
    // Each item kept, with its layer's place and opacity and its outline on
    // screen.
    let items: Vec<(&crate::layers::Item, (usize, f32), Outline)> = layers
        .flat_map(|(layer, entry, rank, alpha)| {
            layer
                .items(frame, stem, entry)
                .map(move |it| (it, (rank, alpha)))
        })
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
                    let rect = layout(text.to_string()).map(|g| (tag_rect(at, g.size(), pad), g));
                    Outline::Text(at, rect)
                }
            };
            (it, rank, outline)
        })
        .collect();
    let xy = |pts: &[Pos2]| -> Vec<[f32; 2]> { pts.iter().map(|s| [s.x, s.y]).collect() };
    let (point_r, node_r) = (d.size(Kind::Point) * s, d.size(Kind::Skeleton) * s);
    let hit = |o: &Outline, q: Pos2| match o {
        Outline::Quad(pts) => crate::layers::in_convex(&xy(pts), [q.x, q.y]),
        Outline::Dot(at) => q.distance(*at) <= POINT_HIT.max(point_r),
        Outline::Rings(rings) => {
            let rings: Vec<Vec<[f32; 2]>> = rings.iter().map(|r| xy(r)).collect();
            crate::layers::in_rings(&rings, [q.x, q.y])
        }
        Outline::Dots(pts) => pts.iter().any(|p| q.distance(*p) <= POINT_HIT.max(node_r)),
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
    // The rects the tags must keep off: every text mark's, from the start.
    let mut placed: Vec<Rect> = items
        .iter()
        .filter_map(|(_, _, o)| match o {
            Outline::Text(_, Some((rect, _))) => Some(*rect),
            _ => None,
        })
        .collect();
    let order = (0..items.len()).filter(|&k| Some(k) != top).chain(top);
    for k in order {
        let (item, (rank, alpha), outline) = &items[k];
        let lit = Some(k) == top;
        let col = theme::layer_color(d.colour_key(item, *rank)).gamma_multiply(*alpha);
        // An outline `w` wide, thicker on the hovered item.
        let stroke = |w: f32| Stroke::new(if lit { w + LIT_W } else { w } * s, col);
        let mark = stroke(MARK_W);
        // The tag hangs above the point highest on screen.
        let highest = |pts: &mut dyn Iterator<Item = Pos2>| {
            pts.min_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap())
                .unwrap_or_default()
        };
        let galley = match outline {
            // A text is its own tag.
            Outline::Text(_, Some(_)) => None,
            _ => item.tag(fields, d.classes).and_then(layout),
        };
        let anchor = match outline {
            Outline::Quad(pts) => {
                out.push(egui::Shape::closed_line(
                    pts.clone(),
                    stroke(d.size(Kind::Box)),
                ));
                highest(&mut pts.iter().copied())
            }
            Outline::Dot(at) => {
                out.push(egui::Shape::circle_stroke(*at, point_r, mark));
                if let Shape::Point {
                    x,
                    y,
                    vector: Some([dx, dy]),
                } = item.shape
                {
                    let s = d.vector_scale;
                    let to = to_screen(x + s * dx, y + s * dy);
                    arrow(
                        &mut out,
                        *at,
                        to,
                        Stroke::new(MARK_W * s, col),
                        ARROW_HEAD * s,
                    );
                }
                *at + Vec2::new(point_r, -point_r)
            }
            Outline::Rings(rings) => {
                let stroke = stroke(d.size(Kind::Polygon));
                for r in rings {
                    out.push(egui::Shape::closed_line(r.clone(), stroke));
                }
                highest(&mut rings.iter().flatten().copied())
            }
            Outline::Dots(pts) => {
                for p in pts {
                    out.push(egui::Shape::circle_stroke(*p, node_r, mark));
                }
                highest(&mut pts.iter().copied()) + Vec2::new(node_r, -node_r)
            }
            Outline::Label => {
                labels_y += galley.as_ref().map_or(0.0, |g| g.size().y + 2.0 * pad.y);
                corner + Vec2::new(0.0, labels_y)
            }
            Outline::Lines(parts) => {
                let stroke = stroke(d.size(Kind::Line));
                for p in parts {
                    out.push(egui::Shape::line(p.clone(), stroke));
                }
                highest(&mut parts.iter().flatten().copied())
            }
            Outline::Arrow(p) => {
                arrow(&mut out, p[0], p[1], mark, ARROW_HEAD * s);
                highest(&mut p.iter().copied())
            }
            Outline::Cross(at) => {
                for (a, b) in [(-1.0, -1.0), (-1.0, 1.0)] {
                    let v = Vec2::new(a, b) * CROSS_R * s;
                    out.push(egui::Shape::line_segment([*at + v, *at - v], mark));
                }
                *at + Vec2::new(CROSS_R, -CROSS_R) * s
            }
            Outline::Circle(c, r) => {
                out.push(egui::Shape::circle_stroke(*c, *r, mark));
                *c - Vec2::new(0.0, *r)
            }
            Outline::Text(at, text) => match text {
                // The text drawn as a tag, where it was put.
                Some((rect, g)) => {
                    tag(&mut out, *rect, g.clone(), col, *alpha, lit, clip, pad);
                    rect.left_top()
                }
                None => *at,
            },
        };
        if let Some(galley) = galley {
            let rect = free_rect(tag_rect(anchor, galley.size(), pad), &placed);
            placed.push(rect);
            tag(&mut out, rect, galley, col, *alpha, lit, clip, pad);
        }
    }
    (out, top.map(|k| (items[k].0, items[k].1 .0)))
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

/// An arrow from `a` to `b` (a point's vector, an arrow mark), its head at
/// `b`, `head` long.
pub(super) fn arrow(out: &mut Vec<egui::Shape>, a: Pos2, b: Pos2, stroke: Stroke, head: f32) {
    out.push(egui::Shape::line_segment([a, b], stroke));
    let d = b - a;
    if d.length() < 1.0 {
        return;
    }
    let back = -d.normalized() * head;
    for turn in [0.45_f32, -0.45] {
        let (s, c) = turn.sin_cos();
        let wing = Vec2::new(back.x * c - back.y * s, back.x * s + back.y * c);
        out.push(egui::Shape::line_segment([b, b + wing], stroke));
    }
}

/// The box of a tag of text size `size` padded by `pad`, its bottom-left at
/// `anchor`.
fn tag_rect(anchor: Pos2, size: Vec2, pad: Vec2) -> Rect {
    Rect::from_min_size(
        anchor - Vec2::new(0.0, size.y + 2.0 * pad.y),
        size + 2.0 * pad,
    )
}

/// Where a tag wanting `rect` goes clear of the tags and texts `placed`:
/// the nearest free place a whole tag height up or down (up first, as a tag
/// hangs above its mark), else where it wanted to be.
fn free_rect(rect: Rect, placed: &[Rect]) -> Rect {
    let clear = |r: &Rect| !placed.iter().any(|p| p.intersects(r.shrink(0.5)));
    let step = rect.height() + 1.0;
    (0..=8)
        .flat_map(|k| [-(k as f32), k as f32])
        .map(|k| rect.translate(Vec2::new(0.0, k * step)))
        .find(clear)
        .unwrap_or(rect)
}

/// A tag (`galley`, laid out uncoloured, padded by `pad`) in `rect`: dark with the item's colour (`col`, already faded to its layer's
/// opacity `alpha`) round it, filled with it while hovered. Nothing when it
/// falls outside `clip`.
#[allow(clippy::too_many_arguments)]
fn tag(
    out: &mut Vec<egui::Shape>,
    rect: Rect,
    galley: Arc<egui::Galley>,
    col: Color32,
    alpha: f32,
    lit: bool,
    clip: Rect,
    pad: Vec2,
) {
    let ink = if lit {
        Color32::from_gray(17).gamma_multiply(alpha)
    } else {
        col
    };
    if !clip.intersects(rect) {
        return;
    }
    let fill = if lit {
        col
    } else {
        Color32::from_black_alpha(170).gamma_multiply(alpha)
    };
    out.push(egui::Shape::rect_filled(rect, 0.0, fill));
    out.push(egui::Shape::galley(rect.min + pad, galley, ink));
}

/// The Layers window's id: its title changes with the language.
pub(super) const LAYERS_WINDOW: &str = "cim_layers_panel";
/// The Layers window's width when it first opens.
const PANEL_W: f32 = 320.0;
/// The class list's rows before it scrolls (and the Column menu's height,
/// in rows of its own).
const CLASS_ROWS: f32 = 10.0;
/// The most characters of a file or column name the panel shows.
const FILE_CHARS: usize = 28;
/// A layer row's indent under its media's row.
const ROW_INDENT: f32 = 16.0;
/// The width of a row's item count, right-aligned.
const COUNT_W: f32 = 44.0;
/// The width of the Display section's labels.
const LABEL_W: f32 = 84.0;
/// A kind glyph's side.
const GLYPH: f32 = 14.0;
/// The width of a class's share bar.
const SHARE_W: f32 = 50.0;
/// The width of a layer's name, and of its slider, in the Opacity section:
/// fixed, so the rows never widen the window.
const OPACITY_NAME_W: f32 = 100.0;
const OPACITY_SLIDER_W: f32 = 90.0;
/// The width of the least-score slider.
const SCORE_SLIDER_W: f32 = 120.0;

/// What a layer's glyph shows: its one kind (a point layer with vectors as
/// such), or that it holds several.
#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Kind(Kind),
    Vector,
    Mixed,
}

impl Glyph {
    /// Layer `l`'s glyph; `None` while it holds nothing (still reading).
    fn of(l: &crate::layers::Layer) -> Option<Glyph> {
        if l.plugin.is_some() {
            return Some(Glyph::Mixed);
        }
        let mut kinds = l.kinds();
        let first = kinds.next()?;
        Some(if kinds.next().is_some() {
            Glyph::Mixed
        } else if first == Kind::Point && l.vectors {
            Glyph::Vector
        } else {
            Glyph::Kind(first)
        })
    }
}

/// Glyph `g` painted in `rect` (a `GLYPH` square), in `ink`: the item kinds as
/// the images show them.
fn paint_glyph(p: &egui::Painter, rect: Rect, g: Glyph, ink: Color32) {
    let at = |(x, y): (f32, f32)| rect.min + Vec2::new(x, y) * (rect.width() / GLYPH);
    let s = Stroke::new(1.2_f32, ink);
    let pts = |v: &[(f32, f32)]| -> Vec<Pos2> { v.iter().map(|q| at(*q)).collect() };
    let open = |v: &[(f32, f32)]| egui::Shape::line(pts(v), s);
    let closed = |v: &[(f32, f32)]| egui::Shape::closed_line(pts(v), s);
    let dot = |q: (f32, f32), r: f32| egui::Shape::circle_filled(at(q), r, ink);
    let shapes = match g {
        Glyph::Kind(Kind::Box) => vec![closed(&[
            (2.0, 3.5),
            (12.0, 3.5),
            (12.0, 10.5),
            (2.0, 10.5),
        ])],
        Glyph::Kind(Kind::Polygon) => vec![closed(&[
            (2.0, 9.0),
            (5.0, 2.5),
            (11.0, 3.5),
            (12.5, 10.0),
            (6.0, 12.0),
        ])],
        Glyph::Kind(Kind::Line) => vec![open(&[(1.5, 11.0), (5.0, 5.0), (8.5, 9.0), (12.5, 3.0)])],
        Glyph::Kind(Kind::Point) => vec![dot((7.0, 7.0), 2.0)],
        Glyph::Vector => vec![
            dot((3.5, 10.5), 1.6),
            open(&[(4.5, 9.5), (11.5, 3.0)]),
            open(&[(8.0, 3.0), (11.5, 3.0), (11.5, 6.5)]),
        ],
        Glyph::Kind(Kind::Skeleton) => [(3.0, 11.0), (7.0, 3.0), (11.0, 10.0), (7.0, 8.0)]
            .map(|q| dot(q, 1.5))
            .to_vec(),
        Glyph::Kind(Kind::Label) => vec![closed(&[
            (1.5, 3.0),
            (8.0, 3.0),
            (12.0, 7.0),
            (8.0, 11.0),
            (1.5, 11.0),
        ])],
        Glyph::Kind(Kind::Mark) => vec![
            open(&[(2.0, 12.0), (11.0, 3.0)]),
            open(&[(7.0, 3.0), (11.0, 3.0), (11.0, 7.0)]),
            open(&[(2.0, 2.5), (5.0, 5.5)]),
            open(&[(5.0, 2.5), (2.0, 5.5)]),
        ],
        // The rail's two sheets.
        Glyph::Mixed => vec![
            closed(&[(7.0, 2.8), (12.2, 5.6), (7.0, 8.4), (1.8, 5.6)]),
            open(&[(1.8, 8.4), (7.0, 11.2), (12.2, 8.4)]),
        ],
    };
    p.extend(shapes);
}

/// A glyph's room in `ui`, painted; the response for its tooltip.
fn glyph(ui: &mut egui::Ui, g: Option<Glyph>, ink: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(GLYPH), Sense::hover());
    if let Some(g) = g {
        paint_glyph(ui.painter(), rect, g, ink);
    }
    resp
}

/// Kind `k`'s name, plural, as the panel shows it.
fn kind_name(k: Kind) -> std::borrow::Cow<'static, str> {
    match k {
        Kind::Box => t!("layers.kind_box"),
        Kind::Polygon => t!("layers.kind_polygon"),
        Kind::Line => t!("layers.kind_line"),
        Kind::Point => t!("layers.kind_point"),
        Kind::Skeleton => t!("layers.kind_skeleton"),
        Kind::Label => t!("layers.kind_label"),
        Kind::Mark => t!("layers.kind_mark"),
    }
}

/// A square of colour `col`, as a media's or a class's.
fn swatch(ui: &mut egui::Ui, col: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, col);
}

/// An item count, right-aligned in `COUNT_W` (whatever its digits, so what
/// is laid out beside it lines up from row to row).
fn count(ui: &mut egui::Ui, n: String, row_h: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(COUNT_W, row_h), Sense::hover());
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    ui.painter()
        .text(r.right_center(), Align2::RIGHT_CENTER, n, font, MUTED);
}

/// A Display row's label, `LABEL_W` wide so the controls line up.
pub(super) fn row_label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    let start = ui.cursor().min.x;
    let resp = ui.label(text);
    let used = ui.cursor().min.x - start;
    ui.add_space((LABEL_W - used).max(0.0));
    resp
}

/// What remains of a row, laid out left to right: a name cut to it.
fn rest_left<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), add)
        .inner
}

/// The id of the Layers window's section `key`.
pub(super) fn section_id(key: &str) -> egui::Id {
    egui::Id::unique(("cim_layers_section", key))
}

/// One of the Layers window's sections: its title, whether it starts `open`,
/// `right` at the right of its header (shown while folded too).
fn section<'u>(
    ui: &'u mut egui::Ui,
    key: &str,
    title: std::borrow::Cow<'_, str>,
    open: bool,
    right: impl FnOnce(&mut egui::Ui),
) -> egui::collapsing_header::HeaderResponse<'u, ()> {
    let title = egui::RichText::new(title).strong();
    util::group_header(ui, section_id(key), title, open, right)
}

/// What a click in the Layers section asks for, done once its rows are drawn.
enum RowAct {
    /// Show or hide pane `.0`'s layer of file `.1`.
    Hide(usize, PathBuf),
    /// Remove pane `.0`'s `.1`-th layer.
    Remove(usize, usize),
    /// Select the layer of file `.1` of the pane of id `.0` (again: none).
    Select(u64, PathBuf),
    /// Add a file (`false`) or a folder (`true`) to pane `.0`.
    Add(usize, bool),
}

/// The menu of `resp` (a click opens it): add a file or a folder to pane `i`,
/// named `to`.
fn add_menu(resp: &egui::Response, i: usize, to: &str, act: &mut Option<RowAct>) {
    egui::Popup::menu(resp).show(|ui| {
        if ui
            .button(t!("layers.add_file"))
            .on_hover_text(t!("layers.add_hover", name = to))
            .clicked()
        {
            *act = Some(RowAct::Add(i, false));
        }
        if ui
            .button(t!("layers.add_folder"))
            .on_hover_text(t!("layers.add_folder_hover", name = to))
            .clicked()
        {
            *act = Some(RowAct::Add(i, true));
        }
    });
}

impl CimApp {
    /// Add layer file (or folder) `path` to pane `i` as its last layer.
    pub(super) fn add_layer(&mut self, i: usize, path: PathBuf) {
        if let Some(p) = self.panes.get_mut(i) {
            p.layer_files.push(path);
            self.request_layers(i);
        }
    }

    /// The layer selected in the Layers window, while its pane still has it.
    fn selected_layer(&self) -> Option<&Arc<crate::layers::Layer>> {
        let (id, path) = self.layer_sel.as_ref()?;
        let p = self.panes.iter().find(|p| p.id == *id)?;
        let k = p.layer_files.iter().position(|f| f == path)?;
        p.layers.get(k)
    }

    /// The **Layers** window (§19), in four sections: each pane's layers
    /// (show / hide, select, remove, add a file or folder to a media); how
    /// they are drawn — the colours, the least score, the tags, then the look
    /// of the selected layer's kinds, shared by every layer of the kind; each
    /// layer's opacity; and the classes present, each shown or hidden over
    /// every pane, with the tables they are named through.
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
                self.layer_opacity_ui(ui);
                ui.add_space(6.0);
                self.layer_classes_ui(ui);
            });
        self.apply_dock(dock);
        self.show_layers = open;
    }

    /// The Layers section: every media with its button adding a layer, and
    /// under it its layers — eye, kind, name, item count, and the cross
    /// removing it while the row is hovered; a click selects one.
    fn layer_files_ui(&mut self, ui: &mut egui::Ui) {
        let all = || self.panes.iter().flat_map(|p| &p.layers);
        let count = all().count();
        let items: usize = all().map(|l| l.len()).sum();
        section(ui, "files", t!("layers.files"), true, |ui| {
            if count > 0 {
                let text = t!("layers.summary", layers = count, items = items);
                ui.label(egui::RichText::new(text).color(MUTED));
            }
        })
        .body(|ui| self.layer_rows_ui(ui));
    }

    fn layer_rows_ui(&mut self, ui: &mut egui::Ui) {
        let by_layer = self.layer_view.colour == ColourBy::Layer;
        let row_h = ui.spacing().interact_size.y;
        let mut act: Option<RowAct> = None;
        for i in 0..self.panes.len() {
            let p = &self.panes[i];
            let computed = matches!(p.source, Source::Computed);
            if computed && p.layer_files.is_empty() {
                continue;
            }
            let empty = p.layer_files.is_empty();
            let name = self.pane_name(i);
            ui.horizontal(|ui| {
                swatch(ui, media_color(i));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !computed {
                        let resp = if empty {
                            ui.button(t!("layers.add_layer"))
                        } else {
                            icon_button(ui, Icon::Plus, false, true, ICON_SMALL)
                                .on_hover_text(t!("layers.add", name = name.as_str()))
                        };
                        add_menu(&resp, i, &name, &mut act);
                    }
                    let ink = if empty { MUTED } else { TEXT_DEFAULT };
                    rest_left(ui, |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(name.as_str()).color(ink))
                                .truncate(),
                        )
                    });
                });
            });
            for (k, path) in p.layer_files.iter().enumerate() {
                let layer = p.layers.get(k);
                let hidden = p.layer_hidden.contains(path);
                let selected = self
                    .layer_sel
                    .as_ref()
                    .is_some_and(|(id, f)| *id == p.id && f == path);
                // The row's click selects; the widgets over it win theirs.
                let (row, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                let click =
                    ui.interact(row, Id::unique(("cim_layer_row", p.id, k)), Sense::click());
                let hovered = ui.rect_contains_pointer(row);
                if selected {
                    ui.painter().rect_filled(row, 0.0, ROW_SELECTED_FILL);
                } else if hovered {
                    ui.painter().rect_filled(row, 0.0, ROW_HOVER_FILL);
                }
                if click.clicked() {
                    act = Some(RowAct::Select(p.id, path.clone()));
                }
                let mut rui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(row)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                {
                    let ui = &mut rui;
                    ui.add_space(ROW_INDENT);
                    let (icon, hover) = if hidden {
                        (Icon::EyeOff, t!("layers.show"))
                    } else {
                        (Icon::Eye, t!("layers.hide"))
                    };
                    if icon_button(ui, icon, false, true, ICON_SMALL)
                        .on_hover_text(hover)
                        .clicked()
                    {
                        act = Some(RowAct::Hide(i, path.clone()));
                    }
                    // Coloured by layer: the glyph takes the colour its items do.
                    let ink = match (hidden, by_layer) {
                        (true, _) => MUTED,
                        (false, true) => theme::layer_color(k as u64),
                        (false, false) => TEXT_DEFAULT,
                    };
                    let g = glyph(ui, layer.and_then(|l| Glyph::of(l)), ink);
                    if let Some(l) = layer {
                        let kinds: Vec<String> = l
                            .kinds()
                            .map(|kd| format!("{}: {}", kind_name(kd), l.kinds[kd as usize]))
                            .collect();
                        if !kinds.is_empty() {
                            g.on_hover_text(kinds.join("\n"));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if hovered {
                            if close_button(ui)
                                .on_hover_text(t!("layers.remove"))
                                .clicked()
                            {
                                act = Some(RowAct::Remove(i, k));
                            }
                        } else {
                            ui.add_space(ICON_SMALL.x);
                        }
                        // A plugin's layer has no items to count.
                        let n = layer
                            .filter(|l| l.plugin.is_none())
                            .map(|l| l.len().to_string())
                            .unwrap_or_default();
                        count(ui, n, row_h);
                        let file = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let ink = if hidden { MUTED } else { TEXT_DEFAULT };
                        rest_left(ui, |ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(file).color(ink)).truncate(),
                            )
                            .on_hover_text(path.display().to_string());
                        });
                    });
                }
                // What went wrong, or that it is still being read, under it.
                let notes = match layer {
                    None => vec![(t!("layers.reading").into_owned(), MUTED, None)],
                    Some(l) => {
                        let mut notes = Vec::new();
                        if l.skipped > 0 {
                            notes.push((
                                t!("layers.not_drawn", n = l.skipped).into_owned(),
                                WARN,
                                Some(t!("layers.not_drawn_hover").into_owned()),
                            ));
                        }
                        if !l.errors.is_empty() {
                            notes.push((
                                t!("layers.errors", n = l.errors.len()).into_owned(),
                                WARN,
                                Some(l.errors.join("\n")),
                            ));
                        }
                        let plugin = l.plugin.as_ref();
                        if let Some(why) = plugin.and_then(|p| self.plugin_layer_error(i, p)) {
                            notes.push((
                                t!("layers.errors", n = 1).into_owned(),
                                WARN,
                                Some(why.to_string()),
                            ));
                        }
                        notes
                    }
                };
                if !notes.is_empty() {
                    ui.horizontal(|ui| {
                        let gap = ui.spacing().item_spacing.x;
                        ui.add_space(ROW_INDENT + ICON_SMALL.x + GLYPH + gap);
                        for (text, col, hover) in notes {
                            let r = ui.label(egui::RichText::new(text).color(col));
                            if let Some(h) = hover {
                                r.on_hover_text(h);
                            }
                        }
                    });
                }
            }
        }
        let Some(act) = act else {
            return;
        };
        match act {
            RowAct::Hide(i, path) => {
                let hidden = &mut self.panes[i].layer_hidden;
                if !hidden.remove(&path) {
                    hidden.insert(path);
                }
            }
            RowAct::Select(id, path) => {
                let again = self.layer_sel.as_ref() == Some(&(id, path.clone()));
                self.layer_sel = (!again).then_some((id, path));
            }
            RowAct::Remove(i, k) => {
                let p = &mut self.panes[i];
                let path = p.layer_files.remove(k);
                if !p.layer_files.contains(&path) {
                    p.layer_hidden.remove(&path);
                    p.layer_alpha.remove(&path);
                }
                // Drop the layer at once; the re-read lands the same list.
                if k < p.layers.len() {
                    p.layers.remove(k);
                }
                self.request_layers(i);
            }
            RowAct::Add(i, folder) => {
                // No filter: a layer is read by its content, whatever its name.
                let dialog = rfd::FileDialog::new();
                let path = if folder {
                    dialog.pick_folder()
                } else {
                    dialog.pick_file()
                };
                if let Some(path) = path {
                    self.add_layer(i, path);
                }
            }
        }
    }

    /// The Display section: what every layer goes by — what the colours
    /// follow, the least score (off while no layer has scores), what the tags
    /// show — then the look of the selected layer's kinds.
    fn layer_display_ui(&mut self, ui: &mut egui::Ui) {
        section(ui, "display", t!("layers.display"), false, |_| {}).body(|ui| {
            let layers = || self.panes.iter().flat_map(|p| &p.layers);
            let scored = layers().any(|l| l.scored);
            let objects = layers().any(|l| l.objects);
            let columns: BTreeSet<String> =
                layers().flat_map(|l| l.columns.iter().cloned()).collect();
            let d = &mut self.layer_view;
            ui.horizontal(|ui| {
                row_label(ui, t!("layers.colour"));
                segmented(
                    ui,
                    &mut d.colour,
                    &[
                        (ColourBy::Class, t!("layers.by_class").into_owned()),
                        (ColourBy::Object, t!("layers.by_object").into_owned()),
                        (ColourBy::Layer, t!("layers.by_layer").into_owned()),
                    ],
                );
            });
            ui.horizontal(|ui| {
                row_label(ui, t!("layers.min_score")).on_hover_text(t!("layers.min_score_hover"));
                ui.add_enabled_ui(scored, |ui| {
                    ui.spacing_mut().slider_width = SCORE_SLIDER_W;
                    let slider =
                        ui.add(egui::Slider::new(&mut d.min_score, 0.0..=1.0).fixed_decimals(2));
                    if slider.changed() {
                        // Kept across runs: the next one starts at it.
                        self.config.layer_min_score = d.min_score;
                    }
                })
                .response
                .on_disabled_hover_text(t!("layers.min_score_none"));
            });
            let f = &mut self.config.layer_tag;
            ui.horizontal_top(|ui| {
                row_label(ui, t!("layers.tag"));
                ui.horizontal_wrapped(|ui| {
                    toggle(ui, &mut f.class, t!("layers.tag_class"));
                    toggle(ui, &mut f.score, t!("layers.tag_score"));
                    // Only where some layer has an object id to show.
                    let object = ui
                        .add_enabled(objects, Toggle::new(f.object, t!("layers.tag_object")))
                        .on_disabled_hover_text(t!("layers.no_object"));
                    if object.clicked() {
                        f.object = !f.object;
                    }
                    // The files' own columns picked: a click takes one off.
                    for c in f.columns.clone() {
                        let mut on = true;
                        if columns.contains(&c)
                            && toggle(ui, &mut on, ellipsize(&c, FILE_CHARS)).changed()
                        {
                            f.columns.retain(|x| *x != c);
                        }
                    }
                    if !columns.is_empty() {
                        let resp = ui
                            .button(t!("layers.column"))
                            .on_hover_text(t!("layers.column_hover"));
                        egui::Popup::menu(&resp).show(|ui| {
                            egui::ScrollArea::vertical()
                                .max_height(CLASS_ROWS * ui.spacing().interact_size.y)
                                .show(ui, |ui| {
                                    for c in &columns {
                                        let mut on = f.columns.contains(c);
                                        if ui.checkbox(&mut on, ellipsize(c, FILE_CHARS)).changed()
                                        {
                                            if on {
                                                f.columns.push(c.clone());
                                            } else {
                                                f.columns.retain(|x| x != c);
                                            }
                                        }
                                    }
                                });
                        });
                    }
                });
            });
            ui.add_space(4.0);
            self.layer_kind_ui(ui);
        });
    }

    /// The look of the selected layer's kinds, a box each: an outline's
    /// width or a mark's size (and a point's vectors' scale), the same for
    /// every layer holding the kind.
    fn layer_kind_ui(&mut self, ui: &mut egui::Ui) {
        let Some(sel) = self.selected_layer().cloned() else {
            ui.label(egui::RichText::new(t!("layers.select_hint")).color(MUTED));
            return;
        };
        if let Some(p) = &sel.plugin {
            self.plugin_options_ui(ui, p);
            return;
        }
        let kinds: Vec<Kind> = sel.kinds().filter(|k| k.default_size().is_some()).collect();
        if kinds.is_empty() {
            if sel.kinds().next().is_some() {
                ui.label(egui::RichText::new(t!("layers.kind_nothing")).color(MUTED));
            }
            return;
        }
        for k in kinds {
            let holding = self
                .panes
                .iter()
                .flat_map(|p| &p.layers)
                .filter(|l| l.kinds[k as usize] > 0)
                .count();
            let g = match k {
                Kind::Point if sel.vectors => Glyph::Vector,
                k => Glyph::Kind(k),
            };
            let d = &mut self.layer_view;
            egui::Frame::new()
                .fill(BAR_FILL)
                .stroke(Stroke::new(1.0_f32, PLOT_GRID))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        glyph(ui, Some(g), TEXT_DEFAULT);
                        ui.label(caption(kind_name(k)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let n = t!("layers.kind_layers", n = holding);
                            ui.label(egui::RichText::new(n).color(MUTED));
                        });
                    });
                    ui.horizontal(|ui| {
                        let label = if k.sized_by_width() {
                            t!("layers.line_width")
                        } else {
                            t!("layers.point_size")
                        };
                        row_label(ui, label);
                        ui.add(
                            egui::DragValue::new(&mut d.sizes[k as usize])
                                .range(0.5..=20.0)
                                .speed(0.05)
                                .fixed_decimals(1)
                                .suffix(" px"),
                        );
                    });
                    if k == Kind::Point && sel.vectors {
                        ui.horizontal(|ui| {
                            row_label(ui, t!("layers.vector_scale"));
                            ui.add(
                                egui::DragValue::new(&mut d.vector_scale)
                                    .range(0.01..=1000.0)
                                    .speed(0.05)
                                    .prefix("x "),
                            );
                        });
                    }
                });
        }
    }

    /// The Opacity section: every layer's opacity, by a slider; its header
    /// says how many are faded, and puts them all back to full.
    fn layer_opacity_ui(&mut self, ui: &mut egui::Ui) {
        let faded: usize = self
            .panes
            .iter()
            .map(|p| {
                p.layer_files
                    .iter()
                    .filter(|f| layer_alpha(p, f) < 1.0)
                    .count()
            })
            .sum();
        if self.panes.iter().all(|p| p.layer_files.is_empty()) {
            return;
        }
        let mut reset = false;
        section(ui, "opacity", t!("layers.opacity"), false, |ui| {
            if faded > 0 {
                reset = ui
                    .small_button(t!("layers.opacity_reset"))
                    .on_hover_text(t!("layers.opacity_reset_hover"))
                    .clicked();
                let text = t!("layers.faded", n = faded);
                ui.label(egui::RichText::new(text).color(MUTED));
            }
        })
        .body(|ui| {
            let several = self
                .panes
                .iter()
                .filter(|p| !p.layer_files.is_empty())
                .count()
                > 1;
            let row_h = ui.spacing().interact_size.y;
            for (i, p) in self.panes.iter_mut().enumerate() {
                for (k, path) in p.layer_files.iter().enumerate() {
                    ui.horizontal(|ui| {
                        // The media, where several have layers.
                        if several {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::new(3.0, GLYPH), Sense::hover());
                            ui.painter().rect_filled(r, 0.0, media_color(i));
                        }
                        let g = p.layers.get(k).and_then(|l| Glyph::of(l));
                        glyph(ui, g, MUTED);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        ui.allocate_ui_with_layout(
                            Vec2::new(OPACITY_NAME_W, row_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_width(OPACITY_NAME_W);
                                ui.add(egui::Label::new(name).truncate())
                                    .on_hover_text(path.display().to_string());
                            },
                        );
                        let mut pct = p.layer_alpha.get(path).copied().unwrap_or(1.0) * 100.0;
                        ui.spacing_mut().slider_width = OPACITY_SLIDER_W;
                        let slider = ui.add(
                            egui::Slider::new(&mut pct, 0.0..=100.0)
                                .fixed_decimals(0)
                                .suffix("%"),
                        );
                        if slider.changed() {
                            if pct >= 100.0 {
                                p.layer_alpha.remove(path);
                            } else {
                                p.layer_alpha.insert(path.clone(), pct / 100.0);
                            }
                        }
                    });
                }
            }
        });
        if reset {
            for p in &mut self.panes {
                p.layer_alpha.clear();
            }
        }
    }

    /// The Classes section: the files the classes are named and grouped
    /// through (a button loads one, its name shown), which class the items
    /// go by, then every class present in the layers with its count over them
    /// all — filtered, by name or by count, each shown or hidden (All / None:
    /// the classes listed), with the colour it takes while colours follow
    /// classes.
    fn layer_classes_ui(&mut self, ui: &mut egui::Ui) {
        use crate::layers::ClassSet;
        let mut classes: BTreeMap<String, usize> = BTreeMap::new();
        for l in self.panes.iter().flat_map(|p| &p.layers) {
            for (c, n) in &l.classes[self.layer_view.classes as usize] {
                *classes.entry(c.clone()).or_insert(0) += n;
            }
        }
        let total: usize = classes.values().sum();
        section(ui, "classes", t!("layers.classes"), true, |ui| {
            if !classes.is_empty() {
                let text = t!("layers.class_summary", n = classes.len(), items = total);
                ui.label(egui::RichText::new(text).color(MUTED));
            }
        })
        .body(|ui| {
            let mut files = self.layer_classes.clone();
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
                ui.horizontal(|ui| {
                    row_label(ui, label).on_hover_text(hover.as_ref());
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
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if close_button(ui).on_hover_text(t!("layers.clear")).clicked()
                                    {
                                        *file = None;
                                    }
                                    rest_left(ui, |ui| {
                                        ui.add(egui::Label::new(name).truncate())
                                            .on_hover_text(path.display().to_string());
                                    });
                                },
                            );
                        }
                        None => {
                            ui.label(egui::RichText::new(t!("layers.no_file")).color(MUTED));
                        }
                    }
                });
            }
            self.set_layer_classes(files);
            if classes.is_empty() {
                return;
            }
            let layers = || self.panes.iter().flat_map(|p| &p.layers);
            let classed = layers().any(|l| l.classed);
            let named = layers().any(|l| l.named);
            let grouped = layers().any(|l| l.grouped);
            let d = &mut self.layer_view;
            // Which class: the csv's id where its class column gave some; a
            // name or a mapping's group where a table gave some (or it is
            // the one chosen). With no id read, the items go by name (which
            // falls back on the id: nothing is lost).
            if !classed && d.classes == ClassSet::Id {
                d.classes = ClassSet::Name;
            }
            let mut sets = Vec::new();
            if classed {
                sets.push((ClassSet::Id, t!("layers.class_id").into_owned()));
            }
            if named || d.classes == ClassSet::Name {
                sets.push((ClassSet::Name, t!("layers.class_name").into_owned()));
            }
            if grouped || d.classes == ClassSet::Group {
                sets.push((ClassSet::Group, t!("layers.class_group").into_owned()));
            }
            ui.horizontal(|ui| {
                if sets.len() > 1 {
                    ui.label(egui::RichText::new(t!("layers.class_by")).color(MUTED));
                    segmented(ui, &mut d.classes, &sets);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    segmented(
                        ui,
                        &mut self.layer_class_by_count,
                        &[
                            (true, t!("layers.sort_count").into_owned()),
                            (false, t!("layers.sort_name").into_owned()),
                        ],
                    );
                });
            });
            // The classes listed: the filter's, by count or by name.
            let filter = self.layer_class_filter.to_lowercase();
            let no_class = t!("layers.no_class").into_owned();
            let shown_name = |c: &String| {
                if c.is_empty() {
                    no_class.clone()
                } else {
                    c.clone()
                }
            };
            let mut listed: Vec<(&String, usize)> = classes
                .iter()
                .filter(|(c, _)| shown_name(c).to_lowercase().contains(&filter))
                .map(|(c, n)| (c, *n))
                .collect();
            if self.layer_class_by_count {
                listed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            }
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(t!("layers.none"))
                        .on_hover_text(t!("layers.none_hover"))
                        .clicked()
                    {
                        d.hidden.extend(listed.iter().map(|(c, _)| (*c).clone()));
                    }
                    if ui
                        .small_button(t!("layers.all"))
                        .on_hover_text(t!("layers.all_hover"))
                        .clicked()
                    {
                        for (c, _) in &listed {
                            d.hidden.remove(*c);
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.layer_class_filter)
                            .hint_text(t!("layers.filter"))
                            .desired_width(ui.available_width()),
                    );
                });
            });
            let most = listed.iter().map(|(_, n)| *n).max().unwrap_or(1).max(1);
            let row_h = ui.spacing().interact_size.y;
            // Up to ten rows, then it scrolls. Asked as its least height too:
            // a scroll area otherwise fits in the height the window has, and a
            // window opened over fewer classes never grew to more.
            let row = row_h.max(ICON_SMALL.y) + ui.spacing().item_spacing.y;
            let rows = (listed.len() as f32).min(CLASS_ROWS);
            egui::ScrollArea::vertical()
                .max_height(CLASS_ROWS * row - ui.spacing().item_spacing.y)
                .min_scrolled_height((rows * row - ui.spacing().item_spacing.y).max(0.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (c, n) in &listed {
                        ui.horizontal(|ui| {
                            let hidden = d.hidden.contains(*c);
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
                                    d.hidden.remove(*c);
                                } else {
                                    d.hidden.insert((*c).clone());
                                }
                            }
                            if d.colour == ColourBy::Class {
                                let col = theme::layer_color(crate::layers::key_of(c));
                                swatch(
                                    ui,
                                    if hidden {
                                        col.gamma_multiply(0.35)
                                    } else {
                                        col
                                    },
                                );
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    count(ui, n.to_string(), row_h);
                                    // Its share of the items, against the most.
                                    let (bar, _) = ui.allocate_exact_size(
                                        Vec2::new(SHARE_W, 6.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().rect_filled(bar, 0.0, PLOT_GRID);
                                    let w = (SHARE_W * *n as f32 / most as f32).max(2.0);
                                    let fill =
                                        Rect::from_min_size(bar.min, Vec2::new(w, bar.height()));
                                    ui.painter().rect_filled(fill, 0.0, BUTTON_HOVER_FILL);
                                    let ink = if hidden { MUTED } else { TEXT_DEFAULT };
                                    rest_left(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(shown_name(c)).color(ink),
                                            )
                                            .truncate(),
                                        );
                                    });
                                },
                            );
                        });
                    }
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::{read_csv, Display, Layer, Schema, TagFields};

    /// A tag moves off those placed — up first, then down — and stays put
    /// when clear.
    #[test]
    fn tags_move_off_each_other() {
        let r = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(30.0, 12.0));
        assert_eq!(free_rect(r, &[]), r);
        let up = free_rect(r, &[r]);
        assert_eq!(up, r.translate(Vec2::new(0.0, -13.0)));
        let down = free_rect(r, &[r, up]);
        assert_eq!(down, r.translate(Vec2::new(0.0, 13.0)));
        // A neighbour only touching it leaves it be.
        assert_eq!(free_rect(r, &[r.translate(Vec2::new(30.0, 0.0))]), r);
    }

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
                [(&layer, None, 0, 1.0)].into_iter(),
                0,
                None,
                &Display::default(),
                &TagFields::default(),
                &|x, y| Pos2::new(x, y),
                Rect::EVERYTHING,
                Some(q),
                &|_| None,
                1.0,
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
        assert_eq!(
            hovered.and_then(|(it, _)| it.class.as_deref()),
            Some("small")
        );
        assert_eq!(widths(&shapes), [1.5, 1.5, 2.5], "one thick, drawn last");
        let (shapes, hovered) = shapes_at(Pos2::new(1.0, 1.0));
        assert_eq!(hovered.and_then(|(it, _)| it.class.as_deref()), Some("big"));
        assert_eq!(widths(&shapes).iter().filter(|&&w| w > 2.0).count(), 1);
        let (shapes, hovered) = shapes_at(Pos2::new(90.0, 90.0));
        assert!(hovered.is_none() && widths(&shapes).iter().all(|&w| w < 2.0));
    }

    /// A box is outlined at its kind's size, and a layer drawn at half
    /// opacity fades its outline by half; one faded out entirely isn't drawn.
    #[test]
    fn a_kind_takes_its_size_and_a_layer_its_opacity() {
        let layer = Layer {
            all: read_csv("class,cx,cy,w,h\ncar,5,5,2,2\n", &Schema::builtin())
                .unwrap()
                .into_iter()
                .map(|(_, it)| it)
                .collect(),
            ..Default::default()
        };
        let mut d = Display::default();
        d.sizes[Kind::Box as usize] = 3.0;
        let stroke = |alpha: f32| -> Option<Stroke> {
            let (shapes, _) = layer_shapes(
                [(&layer, None, 0, alpha)].into_iter(),
                0,
                None,
                &d,
                &TagFields::default(),
                &|x, y| Pos2::new(x, y),
                Rect::EVERYTHING,
                None,
                &|_| None,
                1.0,
            );
            shapes.iter().find_map(|s| match s {
                egui::Shape::Path(p) => match p.stroke.color {
                    egui::epaint::ColorMode::Solid(c) => Some(Stroke::new(p.stroke.width, c)),
                    _ => None,
                },
                _ => None,
            })
        };
        let (full, half) = (stroke(1.0).unwrap(), stroke(0.5).unwrap());
        assert_eq!(full.width, 3.0);
        assert_eq!(half.color, full.color.gamma_multiply(0.5));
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
                [(&gt, None, 0, 1.0), (&pred, None, 2, 1.0)].into_iter(),
                0,
                None,
                d,
                &TagFields::default(),
                &|x, y| Pos2::new(x, y),
                Rect::EVERYTHING,
                None,
                &|_| None,
                1.0,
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
