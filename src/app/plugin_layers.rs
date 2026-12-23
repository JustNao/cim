//! The layers plugins draw (§20.4, [`crate::plugins::PluginLayer`]) on the
//! panes: each a layer like any other in its pane's list (`Pane.layers`), but
//! drawn from what its plugin gives for the frame and the zoom, on a worker.
//!
//! What a frame's drawing was made for stays up while the view moves and the
//! next one is made; it is kept by frame, so one is never drawn over another
//! frame's image. A layer that `waits` gates the lock-step commit
//! (`stage_and_commit`) as the pane's texture does.

use super::*;
use crate::plugins::{Drawing, FrameAt, Mark, OptionKind, PluginLayer, View};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// How far past what is visible a layer is drawn, as a share of it on each
/// side: a pan then shows no bare edge while the next drawing is made.
const MARGIN: f32 = 0.5;
/// An option's slider in the Layers window.
const SLIDER_W: f32 = 120.0;

/// What a layer worker is asked, for pane `.0`'s layer of uid `.1`.
pub(super) type Key = (u64, u64, What);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum What {
    /// Draw this frame (loading it first).
    Draw(usize),
    /// Say what is under the cursor.
    Value,
}

pub(super) struct Job {
    layer: Arc<PluginLayer>,
    at: FrameAt,
    /// The options' values, in their order.
    values: Vec<f64>,
    ask: Ask,
}

enum Ask {
    Draw(View),
    Value([f32; 2]),
}

pub(super) enum Done {
    Draw(View, Vec<f64>, Result<Option<Drawing>, String>),
    Value(Option<String>),
}

pub(super) fn run(job: Job) -> Done {
    let Job {
        layer, at, values, ..
    } = &job;
    match job.ask {
        Ask::Draw(view) => {
            let made = layer.draw(at, &view, values);
            Done::Draw(view, values.clone(), made)
        }
        // A failure to load is told by the drawing.
        Ask::Value(p) => Done::Value(layer.value(at, p, values).unwrap_or_default()),
    }
}

/// What a plugin's layer shows on a pane.
#[derive(Default)]
pub(super) struct Shown {
    frames: HashMap<usize, Drawn>,
    /// The frames asked for in this update; the others are dropped after it.
    wanted: HashSet<usize>,
    tip: Tip,
}

/// One frame, drawn.
struct Drawn {
    view: View,
    values: Vec<f64>,
    made: Result<Option<Art>, String>,
}

struct Art {
    drawing: Drawing,
    /// The drawing's images, uploaded.
    textures: Vec<egui::TextureHandle>,
}

/// The text under the cursor, and the frame and image pixel asked last.
#[derive(Default)]
struct Tip {
    asked: Option<(usize, [i32; 2])>,
    text: Option<String>,
}

/// An affine map of the image onto the screen or an export's composition.
#[derive(Clone, Copy)]
struct ImageMap {
    origin: Pos2,
    x: Vec2,
    y: Vec2,
}

impl ImageMap {
    /// `map`, which is one.
    fn of(map: &dyn Fn(f32, f32) -> Pos2) -> ImageMap {
        let origin = map(0.0, 0.0);
        ImageMap {
            origin,
            x: map(1.0, 0.0) - origin,
            y: map(0.0, 1.0) - origin,
        }
    }

    fn at(&self, [x, y]: [f32; 2]) -> Pos2 {
        self.origin + self.x * x + self.y * y
    }

    fn back(&self, p: Pos2) -> [f32; 2] {
        let d = p - self.origin;
        let det = self.x.x * self.y.y - self.x.y * self.y.x;
        [
            (d.x * self.y.y - d.y * self.y.x) / det,
            (d.y * self.x.x - d.x * self.x.y) / det,
        ]
    }

    /// The part of an image of `size` seen in `clip`, as left, top, right,
    /// bottom, `margin` of it more on each side.
    fn seen(&self, clip: Rect, size: [usize; 2], margin: f32) -> [f32; 4] {
        let c = [
            clip.left_top(),
            clip.right_top(),
            clip.left_bottom(),
            clip.right_bottom(),
        ]
        .map(|p| self.back(p));
        let along = |k: usize| {
            let lo = c.iter().map(|p| p[k]).fold(f32::INFINITY, f32::min);
            let hi = c.iter().map(|p| p[k]).fold(f32::NEG_INFINITY, f32::max);
            let more = (hi - lo) * margin;
            let n = size[k] as f32;
            ((lo - more).clamp(0.0, n), (hi + more).clamp(0.0, n))
        };
        let ((x0, x1), (y0, y1)) = (along(0), along(1));
        [x0, y0, x1, y1]
    }

    /// The view `clip` gives of it, marks drawn `marks` times their size.
    fn view(&self, clip: Rect, size: [usize; 2], marks: f32, pixels: f32) -> View {
        View {
            area: self.seen(clip, size, MARGIN),
            scale: self.x.length() / marks,
            pixels: pixels * marks,
        }
    }
}

/// `drawing`'s marks as shapes, `map` taking them to where they are seen
/// (within `clip`), `marks` times their size and at opacity `alpha`: the one
/// drawing of them, for the view and the export.
fn mark_shapes(
    drawing: &Drawing,
    map: &ImageMap,
    clip: Rect,
    marks: f32,
    alpha: f32,
    out: &mut Vec<egui::Shape>,
) {
    let ink =
        |[r, g, b, a]: [u8; 4]| Color32::from_rgba_unmultiplied(r, g, b, a).gamma_multiply(alpha);
    for mark in &drawing.marks {
        match mark {
            Mark::Lines(lines) => {
                for l in lines {
                    let (a, b) = (map.at(l.a), map.at(l.b));
                    let reach = Rect::from_two_pos(a, b).expand(l.width * marks);
                    if !clip.intersects(reach) {
                        continue;
                    }
                    let stroke = Stroke::new(l.width * marks, ink(l.color));
                    if l.head > 0.0 {
                        layers::arrow(out, a, b, stroke, l.head * marks);
                    } else {
                        out.push(egui::Shape::line_segment([a, b], stroke));
                    }
                }
            }
            Mark::Dots(dots) => {
                for d in dots {
                    let (at, r) = (map.at(d.at), d.radius * marks);
                    if !clip.expand(r).contains(at) {
                        continue;
                    }
                    out.push(match d.width > 0.0 {
                        true => {
                            let stroke = Stroke::new(d.width * marks, ink(d.color));
                            egui::Shape::circle_stroke(at, r, stroke)
                        }
                        false => egui::Shape::circle_filled(at, r, ink(d.color)),
                    });
                }
            }
            Mark::Polygon {
                points,
                width,
                color,
                fill,
            } => {
                let points: Vec<Pos2> = points.iter().map(|p| map.at(*p)).collect();
                let stroke = Stroke::new(width * marks, ink(*color));
                out.push(match fill[3] > 0 {
                    true => egui::Shape::convex_polygon(points, ink(*fill), stroke),
                    false => egui::Shape::closed_line(points, stroke),
                });
            }
        }
    }
}

/// `image` within what a texture may be, thinned out past it.
fn within(image: &Arc<egui::ColorImage>, max: usize) -> Arc<egui::ColorImage> {
    let [w, h] = image.resolution();
    let step = w.max(h).div_ceil(max.max(1));
    if step <= 1 {
        return Arc::clone(image);
    }
    let size = [w.div_ceil(step), h.div_ceil(step)];
    let px = (0..h)
        .step_by(step)
        .flat_map(|y| (0..w).step_by(step).map(move |x| image.pixels()[y * w + x]))
        .collect();
    Arc::new(egui::ColorImage::new(size, px))
}

impl CimApp {
    /// Pane `i`'s layers drawn by plugins that are shown, in order: each its
    /// place in the pane's list, and its opacity.
    fn plugin_layers(&self, i: usize) -> Vec<(Arc<PluginLayer>, f32)> {
        if self.is_surface(i) {
            return Vec::new();
        }
        layers::shown_layers(&self.panes[i])
            .filter_map(|(_, l, a)| Some((Arc::clone(l.plugin.as_ref()?), a)))
            .collect()
    }

    /// The values of `layer`'s options: those set, else its defaults.
    fn layer_values(&self, layer: &PluginLayer) -> Vec<f64> {
        let set = self.layer_opts.get(layer.plugin_name());
        let value = |o: &crate::plugins::OptionSpec| {
            let v = set.and_then(|s| s.get(&o.key)).copied();
            o.clamp(v.unwrap_or(o.default))
        };
        layer.options.iter().map(value).collect()
    }

    /// Pane `i`'s frame `frame` as a layer's data is found by.
    fn frame_at(&self, i: usize, frame: usize) -> FrameAt {
        let p = &self.panes[i];
        let file = match p.media.local_file(frame) {
            Some((path, page)) => Some((path.to_path_buf(), page)),
            None => match &p.source {
                Source::File(path, _) => Some((path.clone(), frame)),
                _ => None,
            },
        };
        FrameAt { frame, image: file }
    }

    /// Have pane `i`'s plugin layers drawn on `frame` as the pane is seen now —
    /// `ahead` of playback, else at once. Whether `frame` can be shown: the
    /// layers playback waits for are drawn (however the view has moved since),
    /// or can't be.
    pub(super) fn stage_plugin_layers(&mut self, i: usize, frame: usize, ahead: bool) -> bool {
        let shown = self.plugin_layers(i);
        if shown.is_empty() {
            return true;
        }
        let id = self.panes[i].id;
        let cell = self.panes[i].cell;
        let size = self.disp_size(i);
        let map = ImageMap::of(&|x, y| self.rot_img_to_screen(i, Vec2::new(x, y), cell));
        let now = map.view(cell, size, 1.0, self.ppp);
        let visible = map.seen(cell, size, 0.0);
        let mut ready = true;
        for (layer, _) in shown {
            let key = (id, layer.uid, What::Draw(frame));
            let values = self.layer_values(&layer);
            let state = self.plugin_shown.entry((id, layer.uid)).or_default();
            state.wanted.insert(frame);
            let drawn = state.frames.get(&frame);
            ready &= drawn.is_some() || !layer.waits;
            let good = drawn.is_some_and(|d| {
                let covers = d.view.area[0] <= visible[0]
                    && d.view.area[1] <= visible[1]
                    && d.view.area[2] >= visible[2]
                    && d.view.area[3] >= visible[3];
                // A failure is kept: it would only fail again.
                d.made.is_err()
                    || (covers
                        && (d.view.scale, d.view.pixels) == (now.scale, now.pixels)
                        && d.values == values)
            });
            if good {
                continue;
            }
            if self.work.plugin_layers.in_flight(key) {
                // Asked for another view: it lands, then is asked again.
                if !ahead {
                    self.work.plugin_layers.promote(key);
                }
                continue;
            }
            let at = self.frame_at(i, frame);
            let job = Job {
                layer,
                at,
                values,
                ask: Ask::Draw(now),
            };
            match ahead {
                true => self.work.plugin_layers.request(key, job),
                false => self.work.plugin_layers.request_urgent(key, job),
            }
        }
        ready
    }

    /// Whether every layer playback waits for is drawn on pane `i`'s `frame`.
    pub(super) fn plugin_layers_ready(&self, i: usize, frame: usize) -> bool {
        let id = self.panes[i].id;
        self.plugin_layers(i).iter().all(|(l, _)| {
            !l.waits
                || self
                    .plugin_shown
                    .get(&(id, l.uid))
                    .is_some_and(|s| s.frames.contains_key(&frame))
        })
    }

    /// Take what the layers' worker finished.
    pub(super) fn pump_plugin_layers(&mut self, ctx: &egui::Context) {
        for ((id, uid, what), done) in self.work.plugin_layers.drain() {
            let state = self.plugin_shown.entry((id, uid)).or_default();
            match (what, done) {
                (What::Draw(frame), Done::Draw(view, values, made)) => {
                    let max = decode::max_side(ctx);
                    let made = made.map(|d| {
                        d.map(|drawing| Art {
                            textures: drawing
                                .images
                                .iter()
                                .map(|p| {
                                    let image = within(&p.image, max);
                                    let name = "plugin_layer";
                                    ctx.load_texture(name, image, egui::TextureOptions::NEAREST)
                                })
                                .collect(),
                            drawing,
                        })
                    });
                    if let Err(why) = &made {
                        self.status.set(t!("status.layer_read_failed", err = why));
                    }
                    let drawn = Drawn { view, values, made };
                    state.frames.insert(frame, drawn);
                }
                (_, Done::Value(text)) => state.tip.text = text,
                _ => {}
            }
        }
    }

    /// Drop the drawings of the frames no pane asked for in this update, and
    /// the jobs for them. Called once the update's staging is done.
    pub(super) fn trim_plugin_layers(&mut self) {
        if self.plugin_shown.is_empty() {
            return;
        }
        let on: HashMap<(u64, u64), Option<usize>> = (0..self.panes.len())
            .flat_map(|i| {
                let front = self.panes[i].tex.front.as_ref().map(|t| t.shown);
                let id = self.panes[i].id;
                let uids = self.panes[i]
                    .layers
                    .iter()
                    .filter_map(|l| l.plugin.as_ref());
                uids.map(move |l| ((id, l.uid), front))
            })
            .collect();
        self.plugin_shown.retain(|k, _| on.contains_key(k));
        for (k, state) in &mut self.plugin_shown {
            let (wanted, front) = (std::mem::take(&mut state.wanted), on[k]);
            // Nothing asked: a pane that isn't staged now (a seek, a hold).
            if !wanted.is_empty() {
                let keep = |f: &usize| wanted.contains(f) || Some(*f) == front;
                state.frames.retain(|f, _| keep(f));
                let of = (k.0, k.1);
                self.work.plugin_layers.cancel_where(|(id, uid, what)| {
                    (*id, *uid) == of && matches!(what, What::Draw(f) if !keep(f))
                });
            }
        }
        self.work
            .plugin_layers
            .cancel_where(|(id, uid, _)| !on.contains_key(&(*id, *uid)));
    }

    /// The frame whose image pane `i` has on screen.
    fn layer_frame(&self, i: usize) -> usize {
        let front = self.panes[i].tex.front.as_ref().map(|t| t.shown);
        front.unwrap_or_else(|| self.frame_disp(i))
    }

    /// Pane `i`'s plugin layers on the frame it shows, as shapes: what the view
    /// paints under the other layers, and the export's preview.
    pub(super) fn plugin_layer_shapes(
        &self,
        i: usize,
        to_screen: &dyn Fn(f32, f32) -> Pos2,
        clip: Rect,
    ) -> Vec<egui::Shape> {
        let mut out = Vec::new();
        let (id, frame) = (self.panes[i].id, self.layer_frame(i));
        let map = ImageMap::of(to_screen);
        for (layer, alpha) in self.plugin_layers(i) {
            let state = self.plugin_shown.get(&(id, layer.uid));
            let drawn = state.and_then(|s| s.frames.get(&frame));
            let Some(Ok(Some(art))) = drawn.map(|d| &d.made) else {
                continue;
            };
            for (p, tex) in art.drawing.images.iter().zip(&art.textures) {
                let [x0, y0, x1, y1] = p.rect;
                let mut mesh = egui::Mesh::with_texture(tex.id());
                let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
                let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
                for (c, uv) in corners.into_iter().zip(uvs) {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: map.at(c),
                        uv: uv.into(),
                        color: Color32::WHITE.gamma_multiply(alpha),
                    });
                }
                mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                out.push(egui::Shape::mesh(mesh));
            }
            mark_shapes(&art.drawing, &map, clip, 1.0, alpha, &mut out);
        }
        out
    }

    /// What pane `idx`'s plugin layers say of the point under the pointer, as a
    /// tooltip (the top layer that says anything) — asked of the worker, so an
    /// update behind the pointer.
    pub(in crate::app) fn plugin_layer_tip(&mut self, ui: &egui::Ui, idx: usize, area: Rect) {
        let Some(pointer) = ui.ctx().pointer_hover_pos() else {
            return;
        };
        let p = self.rot_screen_to_img(idx, pointer, area);
        let [w, h] = self.disp_size(idx);
        if !(p.x >= 0.0 && p.y >= 0.0 && p.x < w as f32 && p.y < h as f32) {
            return;
        }
        let (id, frame) = (self.panes[idx].id, self.layer_frame(idx));
        let asked = Some((frame, [p.x as i32, p.y as i32]));
        let mut text = None;
        for (layer, _) in self.plugin_layers(idx) {
            let key = (id, layer.uid, What::Value);
            let values = self.layer_values(&layer);
            let at = self.frame_at(idx, frame);
            let tip = &mut self.plugin_shown.entry((id, layer.uid)).or_default().tip;
            if tip.asked != asked && !self.work.plugin_layers.in_flight(key) {
                tip.asked = asked;
                let ask = Ask::Value([p.x, p.y]);
                let job = Job {
                    layer,
                    at,
                    values,
                    ask,
                };
                self.work.plugin_layers.request_urgent(key, job);
            }
            text = tip.text.clone().or(text);
        }
        if let Some(text) = text {
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                Id::unique(("plugin_layer_tip", id)),
                egui::PopupAnchor::Pointer,
            )
            .show(|ui| ui.label(text));
        }
    }

    /// Why pane `i`'s layer `layer` isn't drawn on the frame shown.
    pub(super) fn plugin_layer_error(&self, i: usize, layer: &PluginLayer) -> Option<&str> {
        let state = self.plugin_shown.get(&(self.panes[i].id, layer.uid))?;
        let drawn = state.frames.get(&self.layer_frame(i))?;
        drawn.made.as_ref().err().map(String::as_str)
    }

    /// Pane `idx`'s plugin layers as the export draws them: the same calls as
    /// the view's, on the export's own thread, which waits for each frame.
    pub(super) fn export_plugin_layers(&self, idx: usize) -> Option<crate::export::PluginDraw> {
        let layers: Vec<(Arc<PluginLayer>, f32, Vec<f64>)> = self
            .plugin_layers(idx)
            .into_iter()
            .map(|(l, a)| (Arc::clone(&l), a, self.layer_values(&l)))
            .collect();
        if layers.is_empty() {
            return None;
        }
        let marks = self.export.mark_scale;
        let frames = self.panes[idx].media.frame_count();
        let at: Vec<FrameAt> = (0..frames).map(|f| self.frame_at(idx, f)).collect();
        let told = AtomicBool::new(false);
        Some(Box::new(move |shot: &crate::export::LayerShot| {
            let mut art = crate::export::LayerArt::default();
            let Some(at) = at.get(shot.frame) else {
                return art;
            };
            let map = ImageMap::of(&|x, y| (shot.map)(Vec2::new(x, y)));
            let view = map.view(shot.clip, shot.size, marks, shot.pixels);
            for (layer, alpha, values) in &layers {
                match layer.draw(at, &view, values) {
                    Ok(Some(d)) => {
                        mark_shapes(&d, &map, shot.clip, marks, *alpha, &mut art.shapes);
                        let pictures = d.images.into_iter();
                        art.pictures
                            .extend(pictures.map(|p| (p.rect, p.image, *alpha)));
                    }
                    Ok(None) => {}
                    // Every frame would say it: once is enough.
                    Err(why) if !told.swap(true, Ordering::Relaxed) => {
                        eprintln!("cim: frame {}: {why}", shot.frame)
                    }
                    Err(_) => {}
                }
            }
            art
        }))
    }

    /// The options of `layer`'s plugin, in the Layers window.
    pub(super) fn plugin_options_ui(&mut self, ui: &mut egui::Ui, layer: &PluginLayer) {
        ui.label(caption(layer.plugin_name().into()));
        let values = self.layer_values(layer);
        for (o, now) in layer.options.iter().zip(values) {
            let mut v = now;
            ui.horizontal(|ui| {
                layers::row_label(ui, &o.label).on_hover_text(&o.hover);
                match &o.kind {
                    OptionKind::Toggle => {
                        let mut on = v != 0.0;
                        ui.checkbox(&mut on, "");
                        v = on as u8 as f64;
                    }
                    OptionKind::Number(lo, hi) => {
                        ui.spacing_mut().slider_width = SLIDER_W;
                        ui.add(egui::Slider::new(&mut v, *lo..=*hi).max_decimals(2));
                    }
                    OptionKind::Choice(labels) => {
                        let picks: Vec<(usize, String)> =
                            labels.iter().cloned().enumerate().collect();
                        let mut k = v as usize;
                        segmented(ui, &mut k, &picks);
                        v = k as f64;
                    }
                }
            });
            if v != now {
                let set = self
                    .layer_opts
                    .entry(layer.plugin_name().to_string())
                    .or_default();
                // Only what differs is kept, so only that is in a command.
                match v == o.default {
                    true => set.remove(&o.key),
                    false => set.insert(o.key.clone(), v),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turned, mirrored and zoomed image: a point comes back where it was,
    /// and what is seen is the part under the clip.
    #[test]
    fn the_map_is_inverted() {
        let map = |x: f32, y: f32| Pos2::new(100.0 - 2.0 * y, 50.0 + 2.0 * x);
        let m = ImageMap::of(&map);
        let p = m.back(m.at([7.0, 11.0]));
        assert!((p[0] - 7.0).abs() < 1e-4 && (p[1] - 11.0).abs() < 1e-4);
        let clip = Rect::from_min_max(map(10.0, 30.0), map(20.0, 5.0));
        assert_eq!(m.seen(clip, [100, 100], 0.0), [10.0, 5.0, 20.0, 30.0]);
        // The margin, within the image.
        assert_eq!(m.seen(clip, [22, 100], 0.5), [5.0, 0.0, 22.0, 42.5]);
        let v = m.view(clip, [100, 100], 2.0, 1.5);
        assert_eq!((v.scale, v.pixels), (1.0, 3.0));
    }

    #[test]
    fn an_image_too_large_for_a_texture_is_thinned_out() {
        let px = (0..12).map(Color32::from_gray).collect();
        let image = Arc::new(egui::ColorImage::new([6, 2], px));
        assert_eq!(within(&image, 6).resolution(), [6, 2]);
        let small = within(&image, 4);
        assert_eq!(small.resolution(), [3, 1]);
        assert_eq!(small.pixels()[2], Color32::from_gray(4));
    }
}
