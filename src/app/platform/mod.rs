//! What the app asks of the system's windows that winit doesn't offer, behind
//! one face for every platform: Win32 (`win32`), X11 (`x11`), and nothing
//! elsewhere (Wayland, macOS), where each call does nothing and each window is
//! a plain one.
//!
//! A window is named by its native handle as an `isize`: the Win32 `HWND`, or
//! the X11 window id. All of it is best effort: a call that fails leaves the
//! window as winit made it, never stuck unseen.

#[cfg(windows)]
mod win32;
#[cfg(target_os = "linux")]
mod x11;

/// The app's own window, as eframe created it (`None` on Wayland, or without
/// a handle).
pub(in crate::app) fn root_window(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let raw = cc
        .winit_window()
        .and_then(|w| w.window_handle().ok())?
        .as_raw();
    match raw {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        RawWindowHandle::Xlib(h) => Some(h.window as isize),
        RawWindowHandle::Xcb(h) => Some(h.window.get() as isize),
        _ => None,
    }
}

/// This app's window titled `title` (on X11 also asked to open without taking
/// the focus).
pub(in crate::app) fn find_window(title: &str) -> Option<isize> {
    #[cfg(windows)]
    return win32::find_window(title);
    #[cfg(target_os = "linux")]
    return x11::find_window(title).map(|w| w as isize);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = title;
        None
    }
}

/// Cloak `window` or uncloak it (Windows): a cloaked window is fully managed
/// (shown, resized, maximized) but never composited to the screen, so it can
/// draw its first frames unseen. Elsewhere nothing.
pub(in crate::app) fn set_cloak(window: isize, cloak: bool) {
    #[cfg(windows)]
    win32::set_cloak(window, cloak);
    #[cfg(not(windows))]
    let _ = (window, cloak);
}

/// Have `owner` own `window` (`None`: nobody), and put it just above: kept
/// above its owner but not above other applications, and off the taskbar.
/// X11's counterpart is *transient for*.
pub(in crate::app) fn set_owner(window: isize, owner: Option<isize>) {
    #[cfg(windows)]
    win32::set_owner(window, owner);
    #[cfg(target_os = "linux")]
    x11::set_owner(window as u32, owner.map(|w| w as u32));
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = (window, owner);
}

/// No rounded corners and no shadow on a borderless window (Windows gives it
/// both): the app's own windows have neither.
pub(in crate::app) fn square_frame(window: isize) {
    #[cfg(windows)]
    win32::square_frame(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Uncloak `window`, and have it activated anew now that it is seen, by way of
/// `root` (Windows; see `win32::reveal`). Elsewhere nothing.
pub(in crate::app) fn reveal(window: isize, root: Option<isize>) {
    #[cfg(windows)]
    win32::reveal(window, root);
    #[cfg(not(windows))]
    let _ = (window, root);
}

/// The pointer on the screen, in physical pixels, asked of the system (X11),
/// for a window the app moves under it. Elsewhere `None`: the pointer's place
/// in the window plus the window's place do.
pub(in crate::app) fn pointer_on_screen() -> Option<eframe::egui::Pos2> {
    // Under Wayland winit isn't on X11 (an XWayland server would answer for
    // its own windows only).
    #[cfg(target_os = "linux")]
    return (std::env::var_os("WAYLAND_DISPLAY").is_none())
        .then(x11::pointer)
        .flatten()
        .map(|(x, y)| eframe::egui::pos2(x as f32, y as f32));
    #[cfg(not(target_os = "linux"))]
    None
}

/// Whether a Ctrl key is down now, asked of the system (Windows), whichever of
/// the app's windows has the keyboard: a window that does not see the key's
/// events still reads it. Elsewhere `false`: the windows' own modifiers say.
pub(in crate::app) fn ctrl_held() -> bool {
    #[cfg(windows)]
    return win32::ctrl_held();
    #[cfg(not(windows))]
    false
}
