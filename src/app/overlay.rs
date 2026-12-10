//! The image-only screen of `Action::ToggleChrome`: a borderless fullscreen
//! window opened **over** the app's window, drawing the panes pinned to the
//! screen rect they had (`chrome_fullscreen`), so they sit on exactly the same
//! pixels in either window.
//!
//! Why a second window rather than taking this one fullscreen: no window that
//! is on screen may move or resize while its content depends on where it is.
//! One that does shows its last frame at its new place until it draws the
//! next — the compositor gets the new geometry and the new frame separately
//! (DWM on Windows), or the X server carries the pixels along with the window
//! (X11) — so the images jumped a frame now and then (~1 switch in 7 here).
//! Switching windows instead, each always shows a frame drawn for where it is:
//! the overlay is only revealed once it has drawn at its final place, and
//! taking it down uncovers this window, which never moved.

use super::*;

/// The overlay's state, advanced once a pass by `show_overlay`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Overlay {
    Off,
    /// Passes since it was created (hidden). See `show_overlay` for the
    /// steps; it is revealed at `SHOW_AT`.
    Opening(u8),
    /// Revealed, and this window has stopped drawing its panes under it.
    Open,
    /// Passes since the UI was asked back: this window draws its panes again
    /// first, then the overlay goes, uncovering that frame.
    Closing(u8),
}

/// The `Opening` passes (Windows): the overlay is cloaked while hidden and
/// turned fullscreen (`FULLSCREEN_AT`), shown (`VISIBLE_AT`), then revealed
/// (`SHOW_AT`), having drawn at its final place since. This window stops
/// drawing under it after `OPEN_AT`.
const FULLSCREEN_AT: u8 = 1;
const VISIBLE_AT: u8 = 2;
const SHOW_AT: u8 = 5;
const OPEN_AT: u8 = 7;

/// The overlay's title: Alt-Tab shows it, and on Windows it is how the
/// overlay's native window is found to cloak it.
const TITLE: &str = "cim fullscreen";

/// The rect of the monitor showing `inner` (a window's client rect, in
/// points), from the monitor's size: egui knows no monitor's position. Exact
/// for one monitor, or a row/column of same-size ones; elsewhere the window
/// manager moves the overlay where fullscreen puts it.
pub(super) fn monitor_rect(inner: Rect, monitor: Vec2) -> Rect {
    let cell = |c: f32, m: f32| if m > 0.0 { (c / m).floor() * m } else { 0.0 };
    let c = inner.center();
    Rect::from_min_size(
        Pos2::new(cell(c.x, monitor.x), cell(c.y, monitor.y)),
        monitor,
    )
}

impl CimApp {
    /// Pin the panes' layout to the screen rect the image area has now, in a
    /// window whose client rect is `inner` (`chrome_fullscreen`).
    pub(super) fn pin_layout(&mut self, inner: Rect) {
        self.chrome_fullscreen = Some(self.last_area.translate(inner.min.to_vec2()));
    }

    /// Put the overlay up when the UI was just hidden, take it down when it
    /// was just shown (`toggle_chrome`). Only where real windows exist (not
    /// in the headless runs), and not over a window already fullscreen.
    pub(super) fn toggle_overlay(&mut self, ctx: &egui::Context) {
        if ctx.embed_viewports() {
            return;
        }
        if !self.show_chrome {
            match self.overlay {
                // Hidden again before it was gone: keep it.
                Overlay::Closing(_) => self.overlay = Overlay::Open,
                Overlay::Off => {
                    // The app's window, whichever one the shortcut came from.
                    let (already, inner, monitor) = ctx.input_for(egui::ViewportId::ROOT, |i| {
                        let v = i.viewport();
                        (v.fullscreen.unwrap_or(false), v.inner_rect, v.monitor_size)
                    });
                    if !already {
                        // Wayland tells no window's position: lay out as if at
                        // the screen's corner (the compositor places it anyway).
                        let inner = inner
                            .unwrap_or(Rect::from_min_size(Pos2::ZERO, ctx.content_rect().size()));
                        let monitor = monitor.unwrap_or(inner.size());
                        self.pin_layout(inner);
                        self.overlay_at = inner;
                        self.overlay_rect = monitor_rect(inner, monitor);
                        self.overlay_hwnd = None;
                        self.overlay = Overlay::Opening(0);
                    }
                }
                Overlay::Opening(_) | Overlay::Open => {}
            }
        } else {
            match self.overlay {
                // Never seen: nothing to uncover.
                Overlay::Opening(n) if n < SHOW_AT => {
                    self.overlay = Overlay::Opening(u8::MAX);
                }
                Overlay::Opening(_) | Overlay::Open => self.overlay = Overlay::Closing(0),
                Overlay::Off | Overlay::Closing(_) => {}
            }
        }
    }

    /// Draw the overlay for this pass, if it is up, and advance its state.
    ///
    /// Opening: created hidden (pass 0). Windows: as an ordinary window over
    /// this one's client area, so on its monitor; turned fullscreen — winit
    /// puts it on the monitor's exact rect — then shown cloaked, so it really
    /// draws while the DWM keeps it off screen, and uncloaked at `SHOW_AT` with
    /// a frame drawn there. (A window created fullscreen or undecorated keeps a
    /// DWM frame line; one shown uncloaked can flash white or black before its
    /// first frame reaches the screen.) X11: a hidden window turns fullscreen
    /// only once mapped, and a window the WM then moves carries its pixels
    /// along, so it is created undecorated on the monitor's rect itself, where
    /// fullscreen moves nothing; mapped, it keeps the pixels under it (winit
    /// leaves X windows without a background) — the same image — until it
    /// draws.
    pub(super) fn show_overlay(&mut self, ctx: &egui::Context) {
        let id = egui::ViewportId::from_hash_of("cim_overlay");
        let (fullscreen, visible) = match self.overlay {
            Overlay::Off => return,
            // Taken down before it was ever revealed.
            Overlay::Opening(u8::MAX) => {
                self.overlay = Overlay::Off;
                self.chrome_fullscreen = None;
                return;
            }
            Overlay::Opening(n) => {
                if n == FULLSCREEN_AT {
                    self.overlay_hwnd = find_window(TITLE);
                    if let Some(hwnd) = self.overlay_hwnd {
                        set_cloak(hwnd, true);
                    }
                }
                if n == SHOW_AT {
                    if let Some(hwnd) = self.overlay_hwnd.take() {
                        reveal(hwnd, self.root_hwnd);
                    }
                    ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
                }
                self.overlay = if n + 1 >= OPEN_AT {
                    Overlay::Open
                } else {
                    Overlay::Opening(n + 1)
                };
                let cloaked = self.overlay_hwnd.is_some();
                (
                    n >= FULLSCREEN_AT,
                    n >= SHOW_AT || (cloaked && n >= VISIBLE_AT),
                )
            }
            Overlay::Open => (true, true),
            // This window drew its panes this pass and the last: uncover it.
            Overlay::Closing(n) if n >= 1 => {
                self.overlay = Overlay::Off;
                self.chrome_fullscreen = None;
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
                return;
            }
            Overlay::Closing(n) => {
                self.overlay = Overlay::Closing(n + 1);
                (true, true)
            }
        };
        if self.overlay != Overlay::Open {
            ctx.request_repaint();
        }
        // Shown without taking the focus: it takes it once revealed
        // (`SHOW_AT`). Activated while cloaked, the Windows taskbar would judge
        // it then — not fullscreen, as unseen — and stay on top of it.
        let builder = egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_active(false)
            .with_visible(visible);
        let builder = if cfg!(windows) {
            builder
                .with_position(self.overlay_at.min)
                .with_inner_size(self.overlay_at.size())
                .with_fullscreen(fullscreen)
        } else {
            builder
                .with_position(self.overlay_rect.min)
                .with_inner_size(self.overlay_rect.size())
                .with_decorations(false)
                .with_fullscreen(true)
        };
        ctx.show_viewport_immediate(id, builder, |ui, _| {
            let ctx = ui.ctx().clone();
            // Closed from outside (Alt+F4): just show the UI again.
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !self.show_chrome {
                    self.toggle_chrome(&ctx);
                }
            }
            // It has the keyboard while up: the shortcuts work there too.
            self.handle_input(&ctx);
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.draw_central(ui, &ctx));
        });
    }
}

/// This thread's native window titled `title`, to cloak (the overlay's; a
/// `native_window`'s).
#[cfg(windows)]
pub(super) fn find_window(title: &str) -> Option<isize> {
    extern "system" {
        fn GetCurrentThreadId() -> u32;
        fn EnumThreadWindows(
            thread: u32,
            callback: unsafe extern "system" fn(isize, isize) -> i32,
            param: isize,
        ) -> i32;
        fn GetWindowTextW(hwnd: isize, text: *mut u16, max: i32) -> i32;
    }
    struct Search<'a> {
        title: &'a str,
        found: isize,
    }
    unsafe extern "system" fn each(hwnd: isize, param: isize) -> i32 {
        let search = unsafe { &mut *(param as *mut Search) };
        let mut buf = [0u16; 64];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == search.title {
            search.found = hwnd;
            return 0; // found: stop
        }
        1
    }
    let mut search = Search { title, found: 0 };
    unsafe {
        EnumThreadWindows(
            GetCurrentThreadId(),
            each,
            &mut search as *mut Search as isize,
        );
    }
    (search.found != 0).then_some(search.found)
}

#[cfg(not(windows))]
pub(super) fn find_window(_: &str) -> Option<isize> {
    None
}

#[cfg(windows)]
pub(super) fn set_cloak(hwnd: isize, cloak: bool) {
    set_window_cloak(hwnd, cloak);
}

#[cfg(not(windows))]
pub(super) fn set_cloak(_: isize, _: bool) {}

/// Uncloak the overlay, and have it activated anew now that it is seen.
///
/// winit activates a window it makes fullscreen (so it comes over the
/// taskbar), and the taskbar decides whether to step aside for a window only
/// when it is activated — so it decided while the overlay was still cloaked,
/// and stays on top of it. Activating `root` and then the overlay again makes
/// it decide now. The overlay is topmost meanwhile, so `root` stays under it
/// (else activating it would bring it to the front for a moment), and back
/// among ordinary windows after, so switching to another app still covers it.
#[cfg(windows)]
fn reveal(overlay: isize, root: Option<isize>) {
    extern "system" {
        fn SetForegroundWindow(hwnd: isize) -> i32;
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
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;
    const SWP_NOSIZE: u32 = 0x1;
    const SWP_NOMOVE: u32 = 0x2;
    const SWP_NOACTIVATE: u32 = 0x10;
    let keep = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE;
    set_window_cloak(overlay, false);
    if let Some(root) = root {
        unsafe {
            SetWindowPos(overlay, HWND_TOPMOST, 0, 0, 0, 0, keep);
            SetForegroundWindow(root);
            SetForegroundWindow(overlay);
            SetWindowPos(overlay, HWND_NOTOPMOST, 0, 0, 0, 0, keep);
        }
    }
}

#[cfg(not(windows))]
fn reveal(_: isize, _: Option<isize>) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The monitor under a window, from its size alone: a single screen, and
    /// the second of two side by side.
    #[test]
    fn the_monitor_rect_is_the_one_under_the_window() {
        let m = Vec2::new(2560.0, 1440.0);
        let maximized = Rect::from_min_size(Pos2::new(0.0, 23.0), Vec2::new(2560.0, 1369.0));
        assert_eq!(
            monitor_rect(maximized, m),
            Rect::from_min_size(Pos2::ZERO, m)
        );
        let right = maximized.translate(Vec2::new(2560.0, 0.0));
        assert_eq!(
            monitor_rect(right, m),
            Rect::from_min_size(Pos2::new(2560.0, 0.0), m)
        );
    }
}
