//! A tool window that is an OS window of its own, so it can be dragged out of
//! the app's window — onto another monitor — like any other window. The DAI
//! window's (`dai_panel`).
//!
//! It looks like the app's other windows: no native title bar, but the same
//! `egui::Window`, with its header and buttons, filling the OS window
//! (`fill_window`). Dragging it by an edge is handed over to the system's own
//! resize (`drive_grab`); dragging it by its header the app moves it itself,
//! so Ctrl, pressed at any point of the move, can dock it on a side of the
//! app's view (`side_dock`).
//!
//! It is an *immediate* egui viewport: its content draws inside the app's own
//! update, with the whole app at hand, at the price of the two windows always
//! repainting together — and, on glow, of each present waiting for its own
//! monitor: on a 60 Hz monitor it holds the app's window to 60 Hz.
//!
//! It is **owned** by the app's window (Windows; X11's *transient for*; `platform`),
//! which keeps it above that window (a maximized one would cover it at the
//! first click) but not above other applications, and off the taskbar. On
//! Wayland, which winit gives no way to ask it, it is a plain window.

use super::*;
use overlay::Overlay;

/// The passes after it was created (hidden) at which it is shown — cloaked on
/// Windows, so nothing is seen before it has drawn (see `overlay`) — and then
/// uncloaked.
const VISIBLE_AT: u8 = 2;
const REVEAL_AT: u8 = 5;

/// The least inner size of a tool window of its own (not as the docking
/// label, `NativeWindow::label`).
const LEAST: Vec2 = Vec2::new(480.0, 240.0);

/// How many passes a window out of docking mode asks for its size back.
const RESTORE_TRIES: u8 = 30;

/// One native tool window's state.
#[derive(Default)]
pub(super) struct NativeWindow {
    /// Passes since it was opened, up to `REVEAL_AT`.
    age: u8,
    /// The app's `clock` when it last drew: a gap means it was closed.
    drawn: u64,
    /// Where it opened. Constant while it is up: egui moves the window when
    /// what it is asked for changes.
    opened: (Option<Pos2>, Vec2),
    /// Where the user has it now (outer corner, inner size), for the next time
    /// it opens.
    place: Option<(Pos2, Vec2)>,
    /// Its Win32 handle or X11 id, once found.
    hwnd: Option<isize>,
    /// Whether the app's window owns it at the moment.
    owned: bool,
    /// Grabbed by its header or an edge, and not handed over yet.
    grab: Option<Grab>,
    /// Dragged by its header: moved by the app itself (not the system), so it
    /// can dock on a side of the app's view (`side_dock`).
    /// The pointer's offset from the window's outer corner.
    own_move: Option<Vec2>,
    /// Where it was before that move, while it may have docked: it reopens
    /// there when it leaves the side (not where it was dropped to dock).
    before_own: Option<(Pos2, Vec2)>,
    /// That move this pass, for the app's window: the pointer in it, the
    /// button, Ctrl, and the window's size (`CimApp::own_side_drag`).
    pub moved: Option<(Pos2, bool, bool, Vec2)>,
    /// In docking mode (that move with Ctrl held): the window shrunk to its
    /// title, under the cursor (`side_dock::paint_dock_label`) — it can't
    /// be hidden, as the drag's pointer events come to it. The label's size,
    /// and the window's inner size to go back to.
    label: bool,
    label_size: Vec2,
    restore: Option<Vec2>,
    /// Passes left to ask for `restore` again, out of docking mode, until
    /// the window has it back.
    restoring: u8,
}

/// A drag of the window the app moves itself (`NativeWindow::own_move`), as
/// it stands this pass: the pointer on the screen (points), and the button
/// and Ctrl.
#[derive(Clone, Copy, Debug)]
pub(super) struct OwnMove {
    pub screen: Pos2,
    pub down: bool,
    pub ctrl: bool,
}

/// What a press on the window's frame is to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Grab {
    Move,
    Resize(egui::ResizeDirection),
}

/// `window` filling the OS window it is drawn in. Resizable, so its edges look
/// and light up as any window's, but held at that size — as long as its content
/// takes all the room (`set_min_size`): egui shrinks a window to a shorter one.
pub(super) fn fill_window<'a>(ctx: &egui::Context, window: egui::Window<'a>) -> egui::Window<'a> {
    let screen = ctx.content_rect();
    window
        .current_pos(screen.min)
        .default_size(screen.size())
        .min_size(screen.size())
        .max_size(screen.size())
        .drag_area(egui::WindowDrag::TitleBar)
}

/// The header of `window` (the response of one shown by `fill_window`), which
/// moves it: egui's own widget, under the id it gives it.
fn header(ctx: &egui::Context, window: &egui::Response) -> Option<egui::Response> {
    ctx.read_response(window.layer_id.id.with("__title_click"))
}

/// The edge or corner of `rect` at `p`, as far in as egui's own (`side`,
/// `corner`: its grab radii).
fn edge_at(rect: Rect, p: Pos2, side: f32, corner: f32) -> Option<egui::ResizeDirection> {
    use egui::ResizeDirection as D;
    let near = |r: f32| {
        let (w, e) = (p.x - rect.left() <= r, rect.right() - p.x <= r);
        (w, e, p.y - rect.top() <= r, rect.bottom() - p.y <= r)
    };
    match near(corner) {
        (true, _, true, _) => return Some(D::NorthWest),
        (_, true, true, _) => return Some(D::NorthEast),
        (true, _, _, true) => return Some(D::SouthWest),
        (_, true, _, true) => return Some(D::SouthEast),
        _ => {}
    }
    match near(side) {
        (true, ..) => Some(D::West),
        (_, true, ..) => Some(D::East),
        (_, _, true, _) => Some(D::North),
        (_, _, _, true) => Some(D::South),
        _ => None,
    }
}

impl NativeWindow {
    /// Drive a drag of the window (`window`: the response of the one filling
    /// it, none while it is the docking label). A resize by an edge is handed
    /// over to the system; a move by the header the app does itself,
    /// following the pointer (the button held, the system keeps sending it
    /// here wherever it goes), and returns as it stands — so Ctrl, pressed at
    /// any point of it, docks the window. As the docking label it is held
    /// by `label` (the pointer less its top-left) instead.
    fn drive_grab(
        &mut self,
        ctx: &egui::Context,
        window: Option<&egui::Response>,
        label: Option<Vec2>,
    ) -> Option<OwnMove> {
        let (pressed, down, origin, far, focused, latest, ctrl, v) = ctx.input(|i| {
            let p = &i.pointer;
            let far = p.is_decidedly_dragging();
            (
                p.primary_pressed(),
                p.primary_down(),
                p.press_origin(),
                far,
                i.focused,
                p.latest_pos(),
                i.modifiers.ctrl,
                i.viewport().clone(),
            )
        });
        let ctrl = ctrl || platform::ctrl_held();
        let screen = latest.zip(v.inner_rect).map(|(p, r)| p + r.min.to_vec2());
        if let Some(grab) = self.own_move {
            // The system's pointer where it can say (X11): see `x11::pointer`.
            let ppp = ctx.pixels_per_point();
            let screen = platform::pointer_on_screen()
                .map(|p| (p.to_vec2() / ppp).to_pos2())
                .or(screen);
            if !down {
                self.own_move = None;
                // Dropped as the label: back centred on the pointer, its title bar under it
                // (and to its size, `show_native_window`).
                if let Some(s) = screen.filter(|_| label.is_some()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(s - grab));
                }
            } else if let Some(s) = screen {
                let grab = label.unwrap_or(grab);
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(s - grab));
                ctx.request_repaint();
            }
            return screen.map(|screen| OwnMove { screen, down, ctrl });
        }
        let window = window?;
        if !down {
            self.grab = None;
            return None;
        }
        if pressed {
            let i = ctx.global_style().interaction.clone();
            let (side, corner) = (i.resize_grab_radius_side, i.resize_grab_radius_corner);
            self.grab = origin
                .and_then(|p| edge_at(ctx.content_rect(), p, side, corner))
                .map(Grab::Resize);
        }
        // A mere click on the header stays one (it ends a text edit).
        let moved = || header(ctx, window).is_some_and(|h| h.dragged());
        if self.grab.is_none() && far && moved() {
            // Moved by the app, Ctrl or not, so Ctrl may be pressed at any
            // point of the move to dock it. To the system only where the
            // window's place isn't known (Wayland).
            let offset = origin
                .zip(v.inner_rect.zip(v.outer_rect))
                .map(|(o, (inner, outer))| o.to_vec2() + (inner.min - outer.min));
            if let (Some(offset), Some(screen)) = (offset, screen) {
                self.own_move = Some(offset);
                self.before_own = self.place;
                return Some(OwnMove { screen, down, ctrl });
            }
            self.grab = Some(Grab::Move);
        }
        // Only once the press gave it the focus: X11 would keep the pointer.
        let grab = self.grab.filter(|_| focused)?;
        self.grab = None;
        ctx.send_viewport_cmd(match grab {
            Grab::Move => egui::ViewportCommand::StartDrag,
            Grab::Resize(d) => egui::ViewportCommand::BeginResize(d),
        });
        // The system takes the button's release (X11): don't wait for it.
        ctx.stop_dragging();
        ctx.input_mut(|i| i.pointer = Default::default());
        None
    }
}

impl CimApp {
    /// Draw native window `win` (its state, found in the app) for this pass:
    /// `key` names it, `size` and `offset` (from the app's window) are for its
    /// first opening. `add` shows the `egui::Window` filling it (`fill_window`)
    /// and returns its response. Returns whether it is still open.
    pub(super) fn show_native_window(
        &mut self,
        ctx: &egui::Context,
        win: fn(&mut CimApp) -> &mut NativeWindow,
        key: &'static str,
        title: &str,
        (offset, size): (Vec2, Vec2),
        mut add: impl FnMut(&mut CimApp, &egui::Context, &mut bool) -> Option<egui::Response>,
    ) -> bool {
        let (clock, root) = (self.clock, self.root_hwnd);
        // Where it was left in an earlier run, under its title key.
        let saved_key = format!("os:{key}");
        let saved = self.config.windows.get(&saved_key).map(|r| {
            let r = r.rect();
            (r.min, r.size())
        });
        // Under the fullscreen overlay the app's window must stay at the back,
        // and activating a window it owns would bring it forward with it.
        let own = self.overlay == Overlay::Off;
        let w = win(self);
        if w.age == 0 || clock.wrapping_sub(w.drawn) > 1 {
            let app_at = ctx.input(|i| i.viewport().inner_rect.map(|r| r.min));
            // Back from a side of the view: where it was before it docked.
            w.opened = match w.before_own.take().or(w.place).or(saved) {
                Some((at, size)) => (Some(at), size),
                // Wayland tells no window's position: the compositor places it.
                None => (app_at.map(|p| p + offset), size),
            };
            (w.age, w.hwnd, w.owned) = (0, None, false);
            (w.label, w.restore, w.restoring) = (false, None, 0);
        } else if w.own_move.is_none() {
            // Still its own window after a move: it did not dock.
            w.before_own = None;
        }
        w.drawn = clock;
        let age = w.age;
        w.age = (age + 1).min(REVEAL_AT + 1);
        if age == 1 {
            // Still titled `key`, which no other window is.
            w.hwnd = root.and_then(|_| platform::find_window(key));
            if let Some(hwnd) = w.hwnd {
                platform::set_cloak(hwnd, true);
                platform::square_frame(hwnd);
            }
        }
        if let Some(hwnd) = w.hwnd {
            if own != w.owned {
                w.owned = own;
                platform::set_owner(hwnd, root.filter(|_| own));
            }
            if age == REVEAL_AT {
                platform::set_cloak(hwnd, false);
            }
        }
        if age < REVEAL_AT {
            ctx.request_repaint();
        }
        let (at, size) = w.opened;
        // Unchanged while it is the docking label: that size is asked for by
        // commands (below), in an order the builder's diff doesn't keep.
        let mut builder = egui::ViewportBuilder::default()
            .with_title(if age == 0 { key } else { title })
            .with_inner_size(size)
            .with_min_inner_size(LEAST)
            .with_decorations(false)
            // An owned window has no taskbar button to come back from.
            .with_minimize_button(false)
            // The app's window keeps the keyboard; the shortcuts work in both.
            .with_active(false)
            .with_visible(age >= VISIBLE_AT);
        if let Some(at) = at {
            builder = builder.with_position(at);
        }
        // The app's own window on the screen: where a move the app makes
        // itself is in its view.
        let root_at = ctx.input(|i| i.viewport().inner_rect.map(|r| r.min));
        let mut open = true;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(key), builder, |ui, _| {
            let ctx = ui.ctx().clone();
            let (close, place) = ctx.input(|i| {
                let v = i.viewport();
                let moved = !v.maximized.unwrap_or(false) && !v.minimized.unwrap_or(false);
                let place = v.outer_rect.zip(v.inner_rect).filter(|_| moved);
                (v.close_requested(), place)
            });
            // Docking mode: being moved by the app, with Ctrl held (read by
            // the move, `drive_grab`, the pass before).
            let ctrl = ctx.input(|i| i.modifiers.ctrl) || platform::ctrl_held();
            let label = win(self).own_move.is_some() && ctrl;
            let w = win(self);
            let now = ctx.content_rect().size();
            if label && !w.label {
                w.label_size = side_dock::dock_label_size(&ctx, title);
                // Back in docking mode while it was still growing back: the
                // size it had before, not the one on the way.
                w.restore = Some(w.restore.unwrap_or(now));
                // Out of docking mode it comes back centred on the pointer,
                // its title bar under it (`side_dock::title_grab`).
                let width = w.restore.map_or(now.x, |r| r.x);
                if w.own_move.is_some() {
                    w.own_move = Some(side_dock::title_grab(&ctx, width));
                }
            } else if !label && w.label {
                w.restoring = RESTORE_TRIES;
            }
            // Back to its size, then its least size — asked again (a few
            // passes at most) until the window has it.
            if let Some(size) = w.restore.filter(|_| !label) {
                if (now - size).abs().max_elem() <= 0.5 || w.restoring == 0 {
                    w.restore = None;
                } else {
                    w.restoring -= 1;
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(LEAST));
                    ctx.request_repaint();
                }
            }
            // The label's size, asked again until the window has it: its
            // least size lowered first, or a window manager that takes the
            // size before it keeps the window at the old least (480 x 240),
            // and one may drop a resize asked for mid-move.
            if label && (now - w.label_size).abs().max_elem() > 0.5 {
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(w.label_size));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(w.label_size));
            }
            w.label = label;
            // Not its place while it is the label, or growing back from it.
            let not_label = !label && w.restore.is_none();
            if let Some((outer, inner)) = place.filter(|_| age > REVEAL_AT && not_label) {
                win(self).place = Some((outer.min, inner.size()));
                let keep = Rect::from_min_size(outer.min, inner.size());
                self.config.remember_window(&saved_key, keep);
            }
            self.handle_input(&ctx);
            let own = if label {
                // The label alone, centred under the cursor: by its own size,
                // so it is in place before the window has shrunk to it.
                let size = win(self).label_size;
                let content = ctx.content_rect();
                ui.painter()
                    .rect_filled(content, 0.0, ui.visuals().window_fill);
                let rect = Rect::from_min_size(content.min, size);
                side_dock::paint_dock_label(ui.painter(), rect, title);
                let at = Vec2::new(size.x / 2.0, -side_dock::LABEL_BELOW);
                ctx.request_repaint();
                win(self).drive_grab(&ctx, None, Some(at))
            } else {
                // Under the window, should it round to a pixel less.
                let fill = ui.visuals().window_fill;
                ui.painter().rect_filled(ctx.content_rect(), 0.0, fill);
                add(self, &ctx, &mut open)
                    .and_then(|shown| win(self).drive_grab(&ctx, Some(&shown), None))
            };
            let w = win(self);
            let size = w.restore.unwrap_or(ctx.content_rect().size());
            w.moved = own
                .zip(root_at)
                .map(|(m, root)| (m.screen - root.to_vec2(), m.down, m.ctrl, size));
            open &= !close;
        });
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header is looked up by egui's own id for it, which an update could
    /// change: the window would no longer move.
    #[test]
    fn the_header_is_found_and_the_window_fills_its_viewport() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        for pass in 0..4 {
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let ctx = ui.ctx().clone();
                let window = egui::Window::new("w").collapsible(false);
                let shown = fill_window(&ctx, window).show(&ctx, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.label("x")
                });
                let Some(shown) = shown.filter(|_| pass == 3).map(|s| s.response) else {
                    return; // egui sizes it over the first passes
                };
                assert!(
                    (shown.rect.size() - screen.size()).length() < 1.0,
                    "{:?}",
                    shown.rect
                );
                let header = header(&ctx, &shown).expect("no header");
                assert!(header.sense.senses_drag() && header.rect.height() < 60.0);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn a_grab_takes_the_edge_under_it() {
        use egui::ResizeDirection as D;
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let at = |x, y| edge_at(r, Pos2::new(x, y), 5.0, 10.0);
        assert_eq!(at(2.0, 150.0), Some(D::West));
        assert_eq!(at(399.0, 150.0), Some(D::East));
        assert_eq!(at(200.0, 1.0), Some(D::North));
        assert_eq!(at(200.0, 299.0), Some(D::South));
        assert_eq!(at(8.0, 8.0), Some(D::NorthWest));
        assert_eq!(at(392.0, 2.0), Some(D::NorthEast));
        assert_eq!(at(3.0, 293.0), Some(D::SouthWest));
        assert_eq!(at(395.0, 295.0), Some(D::SouthEast));
        assert_eq!(at(8.0, 150.0), None); // inside the sides' thinner strip
        assert_eq!(at(200.0, 150.0), None);
    }
}
