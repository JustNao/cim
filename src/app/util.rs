//! Small helpers shared across the app modules: pane-vec index remapping for
//! reorder, the live drag-to-reorder pieces (preview order, glide, moving an
//! item's painted shapes), wheel/zoom input reading, and string ellipsizing.

use super::*;

/// Update an index after moving the pane at `from` to index `to`
/// (`remove(from)` then `insert(to)`) — the reorder used by the Media manager.
pub(super) fn remap_move(v: &mut usize, from: usize, to: usize) {
    if *v == from {
        *v = to;
    } else if from < *v && *v <= to {
        *v -= 1;
    } else if to <= *v && *v < from {
        *v += 1;
    }
}

// ---- Live drag-to-reorder (the DAI lanes, the Media manager, the pane grid) ----
//
// While an item is held, everything is drawn as if it were already dropped:
// the others slide to the slots the drop would give them, the held one follows
// the pointer over them, and the slot it lands in stays open. Items are laid
// out (and interact) where they really are; only their *painted shapes* move
// (`shift_shapes`), so a pane keeps its real cell — what its renders are sized
// against — however far its picture glides.

/// Seconds an item takes to slide to a new place.
/// A frame index as the UI writes it: **0-based** everywhere — the frame bar,
/// the loop fields, the pane footer, the DAI window, Measure, a Surface — so
/// one frame reads the same number wherever it is shown.
pub(super) fn frame_label(f: usize) -> String {
    f.to_string()
}

/// A typed frame index, as [`frame_label`] writes it.
pub(super) fn parse_frame(text: &str) -> Option<usize> {
    text.trim().parse().ok()
}

/// A typed value's field, the one rule every such field follows: while not
/// focused it shows `shown`; a click selects the whole text so it can be
/// typed over; **Enter or a click away commits** (the text is handed back),
/// **Escape abandons** the edit. `style` sets the field's width, alignment
/// and font. The buffer `buf` lives with the caller (it must outlive the
/// frame), keyed by `id`.
pub(super) fn commit_field(
    ui: &mut egui::Ui,
    buf: &mut String,
    id: Id,
    shown: impl FnOnce() -> String,
    style: impl FnOnce(egui::TextEdit<'_>) -> egui::TextEdit<'_>,
) -> (egui::Response, Option<String>) {
    if !ui.memory(|m| m.has_focus(id)) {
        *buf = shown();
    }
    let mut out = style(egui::TextEdit::singleline(buf).id(id)).show(ui);
    let resp = out.response.response.clone();
    if resp.gained_focus() {
        let end = buf.chars().count();
        out.state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(end),
            )));
        out.state.store(ui.ctx(), resp.id);
    }
    let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let committed = (resp.lost_focus() && !escaped).then(|| buf.clone());
    (resp, committed)
}

/// A collapsible group's header: its **title** toggles it as the triangle
/// does, and `right` lays out what sits at the row's right end (a Sync
/// toggle, a Lin | Log switch…), usable while the group is folded. `open` until
/// first toggled; the caller adds the body (`.body(…)`).
pub(super) fn group_header<'u>(
    ui: &'u mut egui::Ui,
    id: Id,
    title: impl Into<egui::WidgetText>,
    open: bool,
    right: impl FnOnce(&mut egui::Ui),
) -> egui::collapsing_header::HeaderResponse<'u, ()> {
    let mut clicked = false;
    let mut header =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open)
            .show_header(ui, |ui| {
                clicked = ui
                    .add(
                        egui::Label::new(title)
                            .selectable(false)
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
            });
    if clicked {
        header.toggle();
    }
    header
}

pub(super) const GLIDE: f32 = 0.12;

/// The slot item `k` takes when item `from` is moved to slot `to` — the order
/// `remove(from)` then `insert(to)` makes, so the preview is the result.
pub(super) fn preview_slot(k: usize, from: usize, to: usize) -> usize {
    if k == from {
        return to;
    }
    let s = if k > from { k - 1 } else { k };
    if s >= to {
        s + 1
    } else {
        s
    }
}

/// Where to show something whose place is `target`: animated towards it over
/// `time` seconds (0 snaps), per `id` — key it by what the item *is*, not its
/// index, so the glide carries across the reorder.
pub(super) fn glide_to(ctx: &egui::Context, id: Id, target: Pos2, time: f32) -> Pos2 {
    Pos2::new(
        ctx.animate_value_with_time(id.with("x"), target.x, time),
        ctx.animate_value_with_time(id.with("y"), target.y, time),
    )
}

/// Where to show a rect whose place is `target`: eased out (cubic) from where
/// it was shown towards it over `secs` seconds whenever the target moves,
/// per `id`; `secs` 0 snaps. Asks for repaints until it arrives.
pub(super) fn ease_rect(ctx: &egui::Context, id: Id, target: Rect, secs: f32) -> Rect {
    let now = ctx.input(|i| i.time);
    let state: Option<(Rect, Rect, f64)> = ctx.data(|d| d.get_temp(id));
    let at = |(from, to, t0): (Rect, Rect, f64)| {
        let x = if secs > 0.0 {
            ((now - t0) as f32 / secs).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let e = 1.0 - (1.0 - x).powi(3);
        let r = Rect::from_min_max(from.min.lerp(to.min, e), from.max.lerp(to.max, e));
        (r, x < 1.0)
    };
    let state = match state {
        Some(s) if secs > 0.0 && s.1 == target => s,
        Some(s) if secs > 0.0 && s.1.is_finite() => (at(s).0, target, now),
        _ => (target, target, now),
    };
    ctx.data_mut(|d| d.insert_temp(id, state));
    let (shown, moving) = at(state);
    if moving {
        ctx.request_repaint();
    }
    shown
}

/// The index the next shape painted on `ui`'s layer will get: bracket what an
/// item paints with two of these to move it with [`shift_shapes`].
pub(super) fn shapes_mark(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    ui.ctx().graphics(|g| {
        g.get(ui.layer_id())
            .map_or(egui::layers::ShapeIdx(0), |l| l.next_idx())
    })
}

/// Move the shapes `start..end` of `layer` by `offset`. `lift` also takes them
/// out of their place in the paint order and puts them last, so the item is
/// drawn over everything painted after it (the one being dragged).
pub(super) fn shift_shapes(
    ctx: &egui::Context,
    layer: egui::LayerId,
    start: egui::layers::ShapeIdx,
    end: egui::layers::ShapeIdx,
    offset: Vec2,
    lift: bool,
) {
    if offset == Vec2::ZERO && !lift {
        return;
    }
    let shift = egui::emath::TSTransform::from_translation(offset);
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        let (a, b) = (start.0, end.0.min(list.next_idx().0));
        if a >= b {
            return;
        }
        if lift {
            let moved: Vec<_> = list.all_entries().skip(a).take(b - a).cloned().collect();
            for i in a..b {
                list.reset_shape(egui::layers::ShapeIdx(i));
            }
            let from = list.next_idx();
            for c in moved {
                list.add(c.clip_rect, c.shape);
            }
            let to = list.next_idx();
            list.transform_range(from, to, shift);
        } else {
            list.transform_range(egui::layers::ShapeIdx(a), egui::layers::ShapeIdx(b), shift);
        }
    });
}

/// Zoom sensitivity per scroll unit; Shift doubles it.
pub(super) fn zoom_speed(ctx: &egui::Context) -> f32 {
    if ctx.input(|i| i.modifiers.shift) {
        0.003
    } else {
        0.0015
    }
}

/// This frame's mouse-wheel movement in points, unsmoothed and before egui's
/// Shift / Alt axis remapping — what `InputState::raw_scroll_delta` was until
/// egui dropped it (0.3x). Summed from the wheel events: line steps scaled by
/// egui's default line speed (cim never changes it), pages by the window height.
pub(super) fn raw_scroll(i: &egui::InputState) -> Vec2 {
    let line = egui::InputOptions::default().line_scroll_speed;
    i.events
        .iter()
        .filter_map(|e| match e {
            egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                egui::MouseWheelUnit::Point => *delta,
                egui::MouseWheelUnit::Line => *delta * line,
                egui::MouseWheelUnit::Page => *delta * i.content_rect().height(),
            }),
            _ => None,
        })
        .fold(Vec2::ZERO, |a, d| a + d)
}

/// Effective wheel delta for zooming. While Shift is held the platform remaps
/// the mouse wheel to the horizontal axis, leaving the raw `y` at 0 —
/// so fall back to the `x` component when `y` is zero.
pub(super) fn wheel_delta(ctx: &egui::Context) -> f32 {
    ctx.input(|i| {
        let s = raw_scroll(i);
        if s.y != 0.0 {
            s.y
        } else {
            s.x
        }
    })
}

/// Best-effort absolute form of a path, for the filename hover and the reopen
/// command. Resolves a relative path against the current working directory
/// **lexically** (`std::path::absolute` — no filesystem access, so no symlink
/// resolution and, on Windows, no `\\?\` verbatim prefix); an already-absolute
/// path is normalised. Falls back to the path unchanged if it can't be resolved
/// (e.g. the CWD is unavailable).
pub(super) fn absolute_path(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// `name` prefixed by the last `n` folders `path` sits in, joined with the
/// platform separator (`a/b/name` for `n = 2`) — the pane header's title. Stops
/// early at the root, so a large `n` on a shallow path just shows every folder.
pub(super) fn with_parent_dirs(path: &Path, name: &str, n: usize) -> String {
    let mut dirs: Vec<String> = path
        .parent()
        .into_iter()
        .flat_map(|p| p.components().rev())
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .take(n)
        .collect();
    dirs.reverse();
    dirs.push(name.to_owned());
    dirs.join(std::path::MAIN_SEPARATOR_STR)
}

pub(super) fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// A horizontal separator for a window sized to its content
/// (`Window::auto_sized`): egui's `separator()` spans the available width,
/// which there is unbounded. This one takes only its height and paints the
/// line across the width the content had last frame (as egui sizes such a
/// window's title bar), so it neither widens the window nor holds it open.
pub(super) fn fit_separator(ui: &mut egui::Ui) {
    let space = ui.spacing().item_spacing.y.max(6.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(0.0, space), Sense::hover());
    let left = ui.min_rect().left();
    let width = ui.response().rect.width().max(ui.min_rect().width());
    ui.painter().hline(
        left..=left + width,
        rect.center().y,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
}

/// Where a free-floating tool window first opens: horizontally centred for a
/// window about `width` wide, its **top** a little below the toolbar. Placed by
/// its top-left corner (egui's default pivot) on purpose: a centre pivot keeps
/// the window's *centre* fixed, so every change in its content's height moved
/// its top edge — the Transformations panel jumped whenever a group opened or a
/// tone's options changed.
pub(super) fn window_pos(ctx: &egui::Context, width: f32) -> Pos2 {
    let screen = ctx.content_rect();
    Pos2::new(
        (screen.center().x - width / 2.0).max(screen.left()),
        screen.top() + (screen.height() * 0.12).min(120.0),
    )
}

/// Where a `width`-wide window docked to `panel` goes: against its right edge,
/// or its left when there is no room on the right; top-aligned with it. Shared
/// by the export preview and the operator-parameters panel.
pub(super) fn dock_beside(ctx: &egui::Context, panel: Rect, width: f32) -> Pos2 {
    const GAP: f32 = 4.0;
    let screen = ctx.content_rect();
    let x = if panel.right() + GAP + width <= screen.right() {
        panel.right() + GAP
    } else {
        (panel.left() - GAP - width).max(screen.left())
    };
    Pos2::new(x, panel.top())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drag_preview_is_the_order_the_drop_makes() {
        for from in 0..5 {
            for to in 0..5 {
                let mut v: Vec<usize> = (0..5).collect();
                let item = v.remove(from);
                v.insert(to, item);
                for k in 0..5 {
                    assert_eq!(v[preview_slot(k, from, to)], k, "{from}->{to}");
                }
                // And the indices kept elsewhere follow the same move.
                for k in 0..5 {
                    let mut i = k;
                    remap_move(&mut i, from, to);
                    assert_eq!(i, preview_slot(k, from, to));
                }
            }
        }
    }

    #[test]
    fn with_parent_dirs_prefixes_the_last_folders() {
        let sep = std::path::MAIN_SEPARATOR_STR;
        let p = Path::new("root").join("run1").join("cam").join("a.tif");
        assert_eq!(with_parent_dirs(&p, "a.tif", 0), "a.tif");
        assert_eq!(with_parent_dirs(&p, "a.tif", 1), format!("cam{sep}a.tif"));
        assert_eq!(
            with_parent_dirs(&p, "a.tif", 2),
            format!("run1{sep}cam{sep}a.tif")
        );
        // More folders than the path has: every one of them, no root/prefix.
        assert_eq!(
            with_parent_dirs(&p, "a.tif", 9),
            format!("root{sep}run1{sep}cam{sep}a.tif")
        );
        assert_eq!(with_parent_dirs(Path::new("a.tif"), "a.tif", 3), "a.tif");
    }
}

/// The cursor for the precise right-drag gestures (stats zone, line profile,
/// export crop): a thin crosshair whose centre is left open, so the pixel the
/// hotspot sits on stays visible — the OS crosshair paints right over it. White
/// arms with a dark outline read on any image. Built once; egui dedupes the
/// image by its `Arc`, so handing the same one over every frame is free.
pub(super) fn precise_cursor() -> egui::CustomCursorImage {
    static RGBA: std::sync::OnceLock<std::sync::Arc<[u8]>> = std::sync::OnceLock::new();
    const N: usize = 23; // odd, so the hotspot is a pixel
    const C: usize = N / 2;
    const GAP: usize = 3; // open radius round the hotspot
    let rgba = RGBA.get_or_init(|| {
        let arm = |x: usize, y: usize| {
            let (dx, dy) = (x.abs_diff(C), y.abs_diff(C));
            (dx == 0 && dy > GAP) || (dy == 0 && dx > GAP)
        };
        let mut px = vec![0u8; N * N * 4];
        for y in 0..N {
            for x in 0..N {
                let near = |r: usize| {
                    (y.saturating_sub(r)..=(y + r).min(N - 1))
                        .any(|yy| (x.saturating_sub(r)..=(x + r).min(N - 1)).any(|xx| arm(xx, yy)))
                };
                let c = if arm(x, y) {
                    [255, 255, 255, 255]
                } else if near(1) {
                    [0, 0, 0, 200]
                } else {
                    continue;
                };
                px[(y * N + x) * 4..][..4].copy_from_slice(&c);
            }
        }
        px.into()
    });
    egui::CustomCursorImage {
        rgba: rgba.clone(),
        size: [N as u16; 2],
        hotspot: [C as u16; 2],
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::precise_cursor;

    /// The hotspot is the open centre, and the arms start just past the gap.
    #[test]
    fn precise_cursor_leaves_the_hotspot_pixel_clear() {
        let c = precise_cursor();
        let [w, h] = c.size.map(usize::from);
        let [hx, hy] = c.hotspot.map(usize::from);
        assert_eq!((hx, hy), (w / 2, h / 2));
        let px = |x: usize, y: usize| &c.rgba[(y * w + x) * 4..][..4];
        assert_eq!(px(hx, hy)[3], 0, "hotspot covered");
        assert_eq!(px(hx + 4, hy), [255, 255, 255, 255]);
        assert_eq!(px(hx, hy - 4), [255, 255, 255, 255]);
        assert_eq!(px(0, 0)[3], 0);
    }
}
