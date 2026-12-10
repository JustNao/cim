//! A tool window that is an OS window of its own, so it can be dragged out of
//! the app's window — onto another monitor — like any other window. The DAI
//! window's (`dai_panel`).
//!
//! It is an *immediate* egui viewport: its content draws inside the app's own
//! update, with the whole app at hand, at the price of the two windows always
//! repainting together — and, on glow, of each present waiting for its own
//! monitor: on a 60 Hz monitor it holds the app's window to 60 Hz.
//!
//! On Windows it is **owned** by the app's window, which keeps it above that
//! window (a maximized one would cover it at the first click) but not above
//! other applications, and off the taskbar. Elsewhere it is a plain window.

use super::*;
use overlay::{find_window, Overlay};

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
    /// Its Win32 handle, once found.
    hwnd: Option<isize>,
    /// Whether the app's window owns it at the moment.
    owned: bool,
}

impl CimApp {
    /// Draw native window `win` (its state, found in the app) for this pass:
    /// `key` names it, `size` and `offset` (from the app's window) are for its
    /// first opening. Returns `false` when the user closed it.
    pub(super) fn show_native_window(
        &mut self,
        ctx: &egui::Context,
        win: fn(&mut CimApp) -> &mut NativeWindow,
        key: &'static str,
        title: &str,
        (offset, size): (Vec2, Vec2),
        mut add: impl FnMut(&mut CimApp, &mut egui::Ui),
    ) -> bool {
        let (clock, root) = (self.clock, self.root_hwnd);
        // Under the fullscreen overlay the app's window must stay at the back,
        // and activating a window it owns would bring it forward with it.
        let own = self.overlay == Overlay::Off;
        let w = win(self);
        if w.age == 0 || clock.wrapping_sub(w.drawn) > 1 {
            let app_at = ctx.input(|i| i.viewport().inner_rect.map(|r| r.min));
            w.opened = match w.place {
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
            w.hwnd = find_window(key);
            if let Some(hwnd) = w.hwnd {
                overlay::set_cloak(hwnd, true);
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
            open &= !close;
            if let Some((outer, inner)) = place.filter(|_| age > REVEAL_AT) {
                win(self).place = Some((outer.min, inner.size()));
            }
            self.handle_input(&ctx);
            let style = ctx.global_style();
            let frame = egui::Frame::NONE
                .fill(style.visuals.window_fill)
                .inner_margin(style.spacing.window_margin);
            egui::CentralPanel::default()
                .frame(frame)
                .show(ui, |ui| add(self, ui));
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

#[cfg(not(windows))]
fn set_owner(_: isize, _: Option<isize>) {}
