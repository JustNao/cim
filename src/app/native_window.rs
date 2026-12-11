//! A tool window that is an OS window of its own, so it can be dragged out of
//! the app's window — onto another monitor — like any other window. The DAI
//! window's (`dai_panel`).
//!
//! It looks like the app's other windows: no native title bar, but the same
//! `egui::Window`, with its header and buttons, filling the OS window
//! (`fill_window`). Dragging it by its header, or by an edge, is handed
//! over to the system's own move and resize (`drive_grab`).
//!
//! It is an *immediate* egui viewport: its content draws inside the app's own
//! update, with the whole app at hand, at the price of the two windows always
//! repainting together — and, on glow, of each present waiting for its own
//! monitor: on a 60 Hz monitor it holds the app's window to 60 Hz.
//!
//! It is **owned** by the app's window (Windows; X11's *transient for*, `x11`),
//! which keeps it above that window (a maximized one would cover it at the
//! first click) but not above other applications, and off the taskbar. On
//! Wayland, which winit gives no way to ask it, it is a plain window.

use super::*;
use crate::settings::WindowPlace;
use overlay::Overlay;

/// The passes after it was created (hidden) at which it is shown — cloaked on
/// Windows, so nothing is seen before it has drawn (see `overlay`) — and then
/// uncloaked.
const VISIBLE_AT: u8 = 2;
const REVEAL_AT: u8 = 5;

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
    /// Hand a drag of the window (`window`: the response of the one filling it)
    /// over to the system.
    fn drive_grab(&mut self, ctx: &egui::Context, window: &egui::Response) {
        let (pressed, down, origin, far, focused) = ctx.input(|i| {
            let p = &i.pointer;
            let far = p.is_decidedly_dragging();
            (
                p.primary_pressed(),
                p.primary_down(),
                p.press_origin(),
                far,
                i.focused,
            )
        });
        if !down {
            self.grab = None;
            return;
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
            self.grab = Some(Grab::Move);
        }
        // Only once the press gave it the focus: X11 would keep the pointer.
        let Some(grab) = self.grab.filter(|_| focused) else {
            return;
        };
        self.grab = None;
        ctx.send_viewport_cmd(match grab {
            Grab::Move => egui::ViewportCommand::StartDrag,
            Grab::Resize(d) => egui::ViewportCommand::BeginResize(d),
        });
        // The system takes the button's release (X11): don't wait for it.
        ctx.stop_dragging();
        ctx.input_mut(|i| i.pointer = Default::default());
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
            w.opened = match w.place.or(saved) {
                Some((at, size)) => (Some(at), size),
                // Wayland tells no window's position: the compositor places it.
                None => (app_at.map(|p| p + offset), size),
            };
            (w.age, w.hwnd, w.owned) = (0, None, false);
        }
        w.drawn = clock;
        let age = w.age;
        w.age = (age + 1).min(REVEAL_AT + 1);
        if age == 1 {
            // Still titled `key`, which no other window is.
            w.hwnd = root.and_then(|_| find_window(key));
            if let Some(hwnd) = w.hwnd {
                overlay::set_cloak(hwnd, true);
                square_frame(hwnd);
            }
        }
        if let Some(hwnd) = w.hwnd {
            if own != w.owned {
                w.owned = own;
                set_owner(hwnd, root.filter(|_| own));
            }
            if age == REVEAL_AT {
                overlay::set_cloak(hwnd, false);
            }
        }
        if age < REVEAL_AT {
            ctx.request_repaint();
        }
        let (at, size) = w.opened;
        let mut builder = egui::ViewportBuilder::default()
            .with_title(if age == 0 { key } else { title })
            .with_inner_size(size)
            .with_min_inner_size([480.0, 240.0])
            .with_decorations(false)
            // An owned window has no taskbar button to come back from.
            .with_minimize_button(false)
            // The app's window keeps the keyboard; the shortcuts work in both.
            .with_active(false)
            .with_visible(age >= VISIBLE_AT);
        if let Some(at) = at {
            builder = builder.with_position(at);
        }
        let mut open = true;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(key), builder, |ui, _| {
            let ctx = ui.ctx().clone();
            let (close, place) = ctx.input(|i| {
                let v = i.viewport();
                let moved = !v.maximized.unwrap_or(false) && !v.minimized.unwrap_or(false);
                let place = v.outer_rect.zip(v.inner_rect).filter(|_| moved);
                (v.close_requested(), place)
            });
            if let Some((outer, inner)) = place.filter(|_| age > REVEAL_AT) {
                win(self).place = Some((outer.min, inner.size()));
                let keep = WindowPlace::of(Rect::from_min_size(outer.min, inner.size()));
                if self.config.windows.get(&saved_key) != Some(&keep) {
                    self.config.windows.insert(saved_key.clone(), keep);
                }
            }
            self.handle_input(&ctx);
            // Under the window, should it round to a pixel less.
            let fill = ui.visuals().window_fill;
            ui.painter().rect_filled(ctx.content_rect(), 0.0, fill);
            if let Some(shown) = add(self, &ctx, &mut open) {
                win(self).drive_grab(&ctx, &shown);
            }
            open &= !close;
        });
        open
    }
}

/// Make `owner` own window `hwnd` (`None`: nobody), and put it just above.
#[cfg(windows)]
fn set_owner(hwnd: isize, owner: Option<isize>) {
    #[link(name = "user32")]
    extern "system" {
        #[cfg_attr(target_pointer_width = "32", link_name = "SetWindowLongW")]
        fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            flags: u32,
        ) -> i32;
    }
    const GWLP_HWNDPARENT: i32 = -8; // the owner, for a top-level window
    const HWND_TOP: isize = 0;
    const KEEP: u32 = 0x1 | 0x2 | 0x10; // NOSIZE | NOMOVE | NOACTIVATE
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.unwrap_or(0));
        if owner.is_some() {
            SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, KEEP);
        }
    }
}

/// No rounded corners and no shadow, which Windows gives even a borderless
/// window: the app's own windows have neither. The shadow comes with the pixel
/// row egui has winit leave to Windows at the top (`with_undecorated_shadow`,
/// not its caller's choice), so the window answers `WM_NCCALCSIZE` itself: all
/// of it is content.
#[cfg(windows)]
fn square_frame(hwnd: isize) {
    type Proc = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attr: u32,
            value: *const std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    #[link(name = "comctl32")]
    extern "system" {
        fn SetWindowSubclass(hwnd: isize, proc: Proc, id: usize, data: usize) -> i32;
        fn RemoveWindowSubclass(hwnd: isize, proc: Proc, id: usize) -> i32;
        fn DefSubclassProc(hwnd: isize, msg: u32, w: usize, l: isize) -> isize;
    }
    #[link(name = "user32")]
    extern "system" {
        fn IsZoomed(hwnd: isize) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            flags: u32,
        ) -> i32;
    }
    unsafe extern "system" fn frameless(
        hwnd: isize,
        msg: u32,
        w: usize,
        l: isize,
        id: usize,
        _: usize,
    ) -> isize {
        const WM_NCCALCSIZE: u32 = 0x83;
        const WM_NCDESTROY: u32 = 0x82;
        unsafe {
            // Maximized, winit keeps it inside the monitor's work area.
            if msg == WM_NCCALCSIZE && w != 0 && IsZoomed(hwnd) == 0 {
                return 0;
            }
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, frameless, id);
            }
            DefSubclassProc(hwnd, msg, w, l)
        }
    }
    const CORNER_PREFERENCE: u32 = 33; // Windows 11; unknown before, and needless
    const DONT_ROUND: i32 = 1;
    // NOSIZE | NOMOVE | NOZORDER | NOACTIVATE | FRAMECHANGED: ask again.
    const RECALC: u32 = 0x1 | 0x2 | 0x4 | 0x10 | 0x20;
    unsafe {
        let value = (&DONT_ROUND as *const i32).cast();
        DwmSetWindowAttribute(hwnd, CORNER_PREFERENCE, value, 4);
        SetWindowSubclass(hwnd, frameless, 1, 0);
        SetWindowPos(hwnd, 0, 0, 0, 0, 0, RECALC);
    }
}

#[cfg(not(windows))]
fn square_frame(_: isize) {}

#[cfg(windows)]
use overlay::find_window;

#[cfg(target_os = "linux")]
fn find_window(title: &str) -> Option<isize> {
    x11::find_window(title).map(|w| w as isize)
}

#[cfg(target_os = "linux")]
fn set_owner(window: isize, owner: Option<isize>) {
    x11::set_owner(window as u32, owner.map(|w| w as u32));
}

#[cfg(not(any(windows, target_os = "linux")))]
fn find_window(_: &str) -> Option<isize> {
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
fn set_owner(_: isize, _: Option<isize>) {}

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
