//! A pane's annotation layers (§19, [`crate::annot`]): reading the files named
//! for it off the UI thread, installing what lands, and drawing the items of
//! the frame on screen over the image — boxes (oriented or not), points and
//! their vectors, a class tag on each — with the hovered item's whole csv row
//! in a tooltip.

use super::*;
use crate::annot::ColourBy;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Tag text size and padding, as the probes' tags.
const TAG_FONT: f32 = 11.0;
const TAG_PAD: Vec2 = Vec2::new(3.0, 1.0);
/// A point's mark radius, and how near the pointer must come to hover it
/// (screen points).
const POINT_R: f32 = 3.5;
const POINT_HIT: f32 = 6.0;
/// The arrow head's length on a point's vector (screen points).
const ARROW_HEAD: f32 = 7.0;

impl CimApp {
    /// Read pane `i`'s annotation files (`Pane.annot_files`) on the worker; the
    /// layers it shows stay up until the new ones land. A pane with none named
    /// drops what it had.
    pub(super) fn request_annot(&mut self, i: usize) {
        let Some(p) = self.panes.get_mut(i) else {
            return;
        };
        if p.annot_files.is_empty() {
            p.annot.clear();
            self.work.annot.cancel(p.id);
            return;
        }
        // A pane opened from a list: an annotation list binds to its lines.
        let media = match &p.source {
            Source::Sequence { token, .. } => Some(token.clone()),
            _ => None,
        };
        let job = crate::annot::Job {
            paths: p.annot_files.clone(),
            media,
            classes: self.annot_classes.clone(),
        };
        self.work.annot.request(p.id, job);
    }

    /// Install the layers read, on their still-open pane; a file that couldn't
    /// be read is worth a status note.
    pub(super) fn pump_annot(&mut self) {
        for (id, layers) in self.work.annot.drain() {
            let Some(p) = self.panes.iter_mut().find(|p| p.id == id) else {
                continue; // pane closed
            };
            if let Some(err) = layers.iter().flat_map(|l| &l.errors).next() {
                self.status.set(t!("status.annot_read_failed", err = err));
            }
            p.annot = layers;
        }
    }

    /// Read every pane's classes through `files` (an ontology, a mapping):
    /// the layers already there are read again. A new mapping is what the
    /// classes then go by, a new ontology too while they went by id.
    pub(super) fn set_annot_classes(&mut self, files: crate::annot::ClassFiles) {
        use crate::annot::ClassSet;
        if files == self.annot_classes {
            return;
        }
        let d = &mut self.annot_view;
        if files.mapping.is_some() && files.mapping != self.annot_classes.mapping {
            d.classes = ClassSet::Group;
        } else if files.ontology.is_some() && d.classes == ClassSet::Id {
            d.classes = ClassSet::Name;
        }
        self.annot_classes = files;
        for i in 0..self.panes.len() {
            if !self.panes[i].annot_files.is_empty() {
                self.request_annot(i);
            }
        }
    }

    /// The lowercased stem of the image file pane `idx` shows at `frame` — what
    /// a folder of per-image csv binds by.
    fn annot_stem(&self, idx: usize, frame: usize) -> Option<String> {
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

    /// Which entry of annotation list `layer` frame `frame` of pane `idx`
    /// takes, and its frame within the entry's: `(k, f)` for
    /// [`crate::annot::Layer::items`]. `None` for a layer that isn't a list,
    /// or a frame past its entries.
    pub(in crate::app) fn annot_entry(
        &self,
        idx: usize,
        frame: usize,
        layer: &crate::annot::Layer,
    ) -> Option<(usize, usize)> {
        if !layer.listed() {
            return None;
        }
        let media = &self.panes[idx].media;
        let (k, first) = layer.entry_of(media.file_index(frame)?)?;
        Some((k, frame.checked_sub(media.file_start(first)?)?))
    }

    /// Pane `idx`'s annotation items on the frame it shows (`coord_area`
    /// mapping it, drawn within `clip`), and — while the pointer is `here` —
    /// the tooltip of the item under it. Not on a Surface pane, whose pixels
    /// aren't the image's.
    pub(in crate::app) fn draw_annotations(
        &self,
        ui: &egui::Ui,
        idx: usize,
        coord_area: Rect,
        clip: Rect,
        here: bool,
    ) {
        let p = &self.panes[idx];
        if p.annot.is_empty() || self.is_surface(idx) {
            return;
        }
        let frame = self.frame_disp(idx);
        let stem = self.annot_stem(idx, frame);
        let painter = ui.painter_at(clip);
        let pointer = ui
            .ctx()
            .pointer_hover_pos()
            .filter(|&q| here && clip.contains(q));
        let to_screen = |x: f32, y: f32| self.rot_img_to_screen(idx, Vec2::new(x, y), coord_area);
        let layout = |text: String| Some(painter.layout_no_wrap(text, tag_font(), TAG_INK));
        let (shapes, hovered) = annot_shapes(
            shown_layers(p).map(|l| (&**l, self.annot_entry(idx, frame, l))),
            frame,
            stem.as_deref(),
            &self.annot_view,
            &self.config.annot_tag,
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
                (t!("annot.name"), item.name.as_deref()),
                (t!("annot.group"), item.group.as_deref()),
            ];
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                Id::unique(("annot_tip", p.id)),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| {
                egui::Grid::new("annot_row").num_columns(2).show(ui, |ui| {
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

    /// Pane `idx`'s annotations as the export draws them (§10's parity rule):
    /// the layers shown and the display options, snapshotted, drawn per
    /// exported frame by [`annot_shapes`] — what the view paints. The tags are
    /// laid out here, on the UI thread, every one the filter keeps (a class
    /// and a two-digit score make few); the export then takes the atlas
    /// holding their glyphs (`ExportPlan::annot_tex`). `None` with nothing to
    /// draw, or on a Surface pane.
    pub(super) fn export_annot(
        &self,
        ctx: &egui::Context,
        idx: usize,
    ) -> Option<crate::export::AnnotDraw> {
        let p = &self.panes[idx];
        if self.is_surface(idx) {
            return None;
        }
        let layers: Vec<Arc<crate::annot::Layer>> = shown_layers(p).cloned().collect();
        if layers.is_empty() {
            return None;
        }
        let d = self.annot_view.clone();
        let fields = self.config.annot_tag.clone();
        let painter =
            egui::Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING);
        let mut tags: HashMap<String, Arc<egui::Galley>> = HashMap::new();
        for item in layers
            .iter()
            .flat_map(|l| l.every_item())
            .filter(|it| d.keeps(it))
        {
            if let Some(text) = item.tag(&fields, d.classes) {
                tags.entry(text).or_insert_with_key(|text| {
                    painter.layout_no_wrap(text.clone(), tag_font(), TAG_INK)
                });
            }
        }
        let frames = p.media.frame_count();
        // The image each frame shows, where a folder of per-image csv binds.
        let stems: Vec<Option<String>> = if layers.iter().any(|l| !l.by_stem.is_empty()) {
            (0..frames).map(|f| self.annot_stem(idx, f)).collect()
        } else {
            Vec::new()
        };
        // Each frame's entry, per annotation list (an empty track otherwise).
        let entries: Vec<Vec<Option<(usize, usize)>>> = layers
            .iter()
            .map(|l| match l.listed() {
                true => (0..frames).map(|f| self.annot_entry(idx, f, l)).collect(),
                false => Vec::new(),
            })
            .collect();
        Some(Box::new(move |frame, map, clip| {
            let to_screen = |x: f32, y: f32| map(Vec2::new(x, y));
            let layout = |text: String| tags.get(&text).cloned();
            let stem = stems.get(frame).and_then(|s| s.as_deref());
            let at = |track: &Vec<Option<(usize, usize)>>| track.get(frame).copied().flatten();
            annot_shapes(
                layers.iter().zip(&entries).map(|(l, e)| (&**l, at(e))),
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

/// Pane `p`'s layers that are shown (`annot` follows `annot_files` in order: a
/// layer per file read).
fn shown_layers(p: &Pane) -> impl Iterator<Item = &Arc<crate::annot::Layer>> {
    p.annot
        .iter()
        .zip(&p.annot_files)
        .filter(|(_, path)| !p.annot_hidden.contains(*path))
        .map(|(layer, _)| layer)
}

/// The tags' font.
fn tag_font() -> FontId {
    FontId::monospace(TAG_FONT)
}

/// A tag's text is laid out uncoloured, so one galley serves every colour it
/// is drawn in (the shape's fallback colour fills it).
const TAG_INK: Color32 = Color32::PLACEHOLDER;

/// The shapes of `layers`' items on `frame` (whose image has stem `stem`, and
/// which is the given frame of an entry of each layer that is a list) that
/// `d` keeps — boxes, points and their vectors, each with its tag (`fields`)
/// — with `to_screen` mapping an image point and `clip` the rect they are seen
/// in; and the item under `pointer`: the **top** one where several overlap
/// (the last drawn), alone drawn thicker and last, so it is the one seen on
/// top. The one drawing of the annotations: the view paints it and the export
/// rasterises it (§10). `layout` lays a tag's text out (`None`: no tag).
#[allow(clippy::too_many_arguments)]
pub(super) fn annot_shapes<'a>(
    layers: impl Iterator<Item = (&'a crate::annot::Layer, Option<(usize, usize)>)>,
    frame: usize,
    stem: Option<&str>,
    d: &crate::annot::Display,
    fields: &crate::annot::TagFields,
    to_screen: &dyn Fn(f32, f32) -> Pos2,
    clip: Rect,
    pointer: Option<Pos2>,
    layout: &dyn Fn(String) -> Option<Arc<egui::Galley>>,
) -> (Vec<egui::Shape>, Option<&'a crate::annot::Item>) {
    // Each item kept, with its outline (a box's corners, or a point) on screen.
    let items: Vec<(&crate::annot::Item, Vec<Pos2>)> = layers
        .flat_map(|(layer, entry)| layer.items(frame, stem, entry))
        .filter(|it| d.keeps(it))
        .map(|it| {
            let pts = match it.shape {
                crate::annot::Shape::Box { .. } => {
                    let corners = it.shape.corners().unwrap_or_default();
                    corners.iter().map(|c| to_screen(c[0], c[1])).collect()
                }
                crate::annot::Shape::Point { x, y, .. } => vec![to_screen(x, y)],
            };
            (it, pts)
        })
        .collect();
    let hit = |pts: &[Pos2], q: Pos2| match pts {
        [at] => q.distance(*at) <= POINT_HIT,
        _ => {
            let quad: Vec<[f32; 2]> = pts.iter().map(|s| [s.x, s.y]).collect();
            crate::annot::in_convex(&quad, [q.x, q.y])
        }
    };
    let top = pointer.and_then(|q| items.iter().rposition(|(_, pts)| hit(pts, q)));
    let mut out = Vec::new();
    let order = (0..items.len()).filter(|&k| Some(k) != top).chain(top);
    for k in order {
        let (item, pts) = &items[k];
        let lit = Some(k) == top;
        let col = theme::annot_color(d.colour_key(item));
        let stroke = Stroke::new(if lit { 2.5 } else { 1.5 }, col);
        let anchor = match item.shape {
            crate::annot::Shape::Box { .. } => {
                // The tag hangs above the corner highest on screen.
                let top = pts
                    .iter()
                    .copied()
                    .min_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap())
                    .unwrap_or_default();
                out.push(egui::Shape::closed_line(pts.clone(), stroke));
                top
            }
            crate::annot::Shape::Point { x, y, vector } => {
                let at = pts[0];
                out.push(egui::Shape::circle_stroke(at, POINT_R, stroke));
                if let Some([dx, dy]) = vector {
                    let s = d.vector_scale;
                    arrow(&mut out, at, to_screen(x + s * dx, y + s * dy), col);
                }
                at + Vec2::new(POINT_R, -POINT_R)
            }
        };
        if let Some(galley) = item.tag(fields, d.classes).and_then(layout) {
            tag(&mut out, anchor, galley, col, lit, clip);
        }
    }
    (out, top.map(|k| items[k].0))
}

/// An arrow from `a` to `b` (a point's vector), its head at `b`.
fn arrow(out: &mut Vec<egui::Shape>, a: Pos2, b: Pos2, col: Color32) {
    let stroke = Stroke::new(1.5, col);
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
    let rect = Rect::from_min_size(
        anchor - Vec2::new(0.0, galley.size().y + 2.0 * TAG_PAD.y),
        galley.size() + 2.0 * TAG_PAD,
    );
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

/// The Annotations window's id: its title changes with the language.
pub(super) const ANNOT_WINDOW: &str = "cim_annotations_panel";
/// The Annotations window's width when it first opens.
const PANEL_W: f32 = 320.0;
/// The class list's height before it scrolls.
const CLASSES_H: f32 = 240.0;
/// The most characters of a file or column name the panel shows.
const FILE_CHARS: usize = 28;

impl CimApp {
    /// Add annotation file (or folder) `path` to pane `i` as its last layer.
    pub(super) fn add_annot(&mut self, i: usize, path: PathBuf) {
        if let Some(p) = self.panes.get_mut(i) {
            p.annot_files.push(path);
            self.request_annot(i);
        }
    }

    /// The **Annotations** window (§19): each pane's layers (show / hide,
    /// remove, add a file or folder to the selected pane), what the colours
    /// follow, the least score shown, the vectors' scale, and the classes —
    /// each shown or hidden over every pane.
    pub(super) fn draw_annot_panel(&mut self, ctx: &egui::Context) {
        let mut open = self.show_annot;
        let mut dock = self.dock(ctx, PanelKind::Annotations, t!("annot.title"));
        egui::Window::new(t!("annot.title"))
            .id(egui::Id::unique(ANNOT_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, PANEL_W))
            .default_width(PANEL_W)
            .resizable(true)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                self.annot_layers_ui(ui);
                ui.add_space(6.0);
                self.annot_display_ui(ui);
                ui.add_space(6.0);
                self.annot_tag_ui(ui);
                ui.add_space(6.0);
                self.annot_classes_ui(ui);
            });
        self.apply_dock(dock);
        self.show_annot = open;
    }

    /// Every pane's layers, then the buttons adding one to the selected pane.
    fn annot_layers_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(caption(t!("annot.layers")));
        let mut remove: Option<(usize, usize)> = None;
        for i in 0..self.panes.len() {
            if self.panes[i].annot_files.is_empty() {
                continue;
            }
            ui.label(egui::RichText::new(self.pane_name(i)).color(media_color(i)));
            let p = &mut self.panes[i];
            for (k, path) in p.annot_files.iter().enumerate() {
                let layer = p.annot.get(k);
                ui.horizontal(|ui| {
                    let hidden = p.annot_hidden.contains(path);
                    let (icon, hover) = if hidden {
                        (Icon::EyeOff, t!("annot.show"))
                    } else {
                        (Icon::Eye, t!("annot.hide"))
                    };
                    if icon_button(ui, icon, false, true, ICON_SMALL)
                        .on_hover_text(hover)
                        .clicked()
                    {
                        if hidden {
                            p.annot_hidden.remove(path);
                        } else {
                            p.annot_hidden.insert(path.clone());
                        }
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
                            ui.label(egui::RichText::new(t!("annot.items", n = n)).color(MUTED));
                            if !l.errors.is_empty() {
                                ui.label(
                                    egui::RichText::new(t!("annot.errors", n = l.errors.len()))
                                        .color(WARN),
                                )
                                .on_hover_text(l.errors.join("\n"));
                            }
                        }
                        None => {
                            ui.label(egui::RichText::new(t!("annot.reading")).color(MUTED));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if close_button(ui).on_hover_text(t!("annot.remove")).clicked() {
                            remove = Some((i, k));
                        }
                    });
                });
            }
        }
        if let Some((i, k)) = remove {
            let p = &mut self.panes[i];
            let path = p.annot_files.remove(k);
            if !p.annot_files.contains(&path) {
                p.annot_hidden.remove(&path);
            }
            // Drop the layer at once; the re-read lands the same list.
            if k < p.annot.len() {
                p.annot.remove(k);
            }
            self.request_annot(i);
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
                .button(t!("annot.add_file"))
                .on_hover_text(t!("annot.add_hover", name = to))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("csv, txt", &["csv", "txt", "lst"])
                    .pick_file()
                {
                    self.add_annot(cur, path);
                }
            }
            if ui
                .button(t!("annot.add_folder"))
                .on_hover_text(t!("annot.add_folder_hover", name = to))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                    self.add_annot(cur, path);
                }
            }
        });
    }

    /// What the colours follow, the files the classes are read through
    /// (ontology, mapping) and which class the items go by, the score
    /// threshold and the vectors' scale — the last two only when some layer
    /// has scores / vectors.
    fn annot_display_ui(&mut self, ui: &mut egui::Ui) {
        use crate::annot::ClassSet;
        let layers = || self.panes.iter().flat_map(|p| &p.annot);
        let scored = layers().any(|l| l.scored);
        let vectors = layers().any(|l| l.vectors);
        let named = layers().any(|l| l.named);
        let grouped = layers().any(|l| l.grouped);
        let mut files = self.annot_classes.clone();
        let d = &mut self.annot_view;
        egui::Grid::new("annot_display")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for (label, hover, file) in [
                    (
                        t!("annot.ontology"),
                        t!("annot.ontology_hover"),
                        &mut files.ontology,
                    ),
                    (
                        t!("annot.mapping"),
                        t!("annot.mapping_hover"),
                        &mut files.mapping,
                    ),
                ] {
                    ui.label(label).on_hover_text(hover.as_ref());
                    ui.horizontal(|ui| {
                        if ui.small_button(t!("annot.choose")).clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("csv", &["csv", "txt"])
                                .pick_file()
                            {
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
                                if close_button(ui).on_hover_text(t!("annot.clear")).clicked() {
                                    *file = None;
                                }
                            }
                            None => {
                                ui.label(egui::RichText::new(t!("annot.no_file")).color(MUTED));
                            }
                        }
                    });
                    ui.end_row();
                }
                // Which class: the csv's id always; a name or a group where
                // a table gave some (or it is the one chosen).
                let mut sets = vec![(ClassSet::Id, t!("annot.class_id").into_owned())];
                if named || d.classes == ClassSet::Name {
                    sets.push((ClassSet::Name, t!("annot.class_name").into_owned()));
                }
                if grouped || d.classes == ClassSet::Group {
                    sets.push((ClassSet::Group, t!("annot.class_group").into_owned()));
                }
                if sets.len() > 1 {
                    ui.label(t!("annot.class_by"));
                    segmented(ui, &mut d.classes, &sets);
                    ui.end_row();
                }
                ui.label(t!("annot.colour"));
                segmented(
                    ui,
                    &mut d.colour,
                    &[
                        (ColourBy::Class, t!("annot.by_class").into_owned()),
                        (ColourBy::Object, t!("annot.by_object").into_owned()),
                    ],
                );
                ui.end_row();
                if scored {
                    ui.label(t!("annot.min_score"))
                        .on_hover_text(t!("annot.min_score_hover"));
                    ui.add(egui::Slider::new(&mut d.min_score, 0.0..=1.0).fixed_decimals(2));
                    ui.end_row();
                }
                if vectors {
                    ui.label(t!("annot.vector_scale"));
                    ui.add(
                        egui::DragValue::new(&mut d.vector_scale)
                            .range(0.01..=1000.0)
                            .speed(0.05)
                            .prefix("x "),
                    );
                    ui.end_row();
                }
            });
        self.set_annot_classes(files);
    }

    /// What the tags on the image show: the class, the score, the object id
    /// and any column read as nothing else (the user's, kept in the config).
    fn annot_tag_ui(&mut self, ui: &mut egui::Ui) {
        let columns: BTreeSet<String> = self
            .panes
            .iter()
            .flat_map(|p| &p.annot)
            .flat_map(|l| l.columns.iter().cloned())
            .collect();
        let f = &mut self.config.annot_tag;
        ui.label(caption(t!("annot.tag")));
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut f.class, t!("annot.tag_class"));
            ui.checkbox(&mut f.score, t!("annot.tag_score"));
            ui.checkbox(&mut f.object, t!("annot.tag_object"));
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
    fn annot_classes_ui(&mut self, ui: &mut egui::Ui) {
        let mut classes: BTreeMap<String, usize> = BTreeMap::new();
        for l in self.panes.iter().flat_map(|p| &p.annot) {
            for (c, n) in &l.classes[self.annot_view.classes as usize] {
                *classes.entry(c.clone()).or_insert(0) += n;
            }
        }
        if classes.is_empty() {
            return;
        }
        let d = &mut self.annot_view;
        ui.horizontal(|ui| {
            ui.label(caption(t!("annot.classes")));
            if ui.small_button(t!("annot.all")).clicked() {
                d.hidden.clear();
            }
            if ui.small_button(t!("annot.none")).clicked() {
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
                            (Icon::EyeOff, t!("annot.show"))
                        } else {
                            (Icon::Eye, t!("annot.hide"))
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
                            let col = theme::annot_color(crate::annot::key_of(c));
                            ui.painter().rect_filled(r, 0.0, col);
                        }
                        let name = if c.is_empty() {
                            t!("annot.no_class").into_owned()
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
    use crate::annot::{read_csv, Display, Layer, Schema, TagFields};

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
            annot_shapes(
                [(&layer, None)].into_iter(),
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
}
