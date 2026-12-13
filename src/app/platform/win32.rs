//! The Win32 side of `platform`: every system call it makes, declared once.

use std::ffi::c_void;

type SubclassProc = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;

#[link(name = "user32")]
extern "system" {
    fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    #[cfg_attr(target_pointer_width = "32", link_name = "SetWindowLongW")]
    fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn IsZoomed(hwnd: isize) -> i32;
    fn EnumThreadWindows(
        thread: u32,
        callback: unsafe extern "system" fn(isize, isize) -> i32,
        param: isize,
    ) -> i32;
    fn GetWindowTextW(hwnd: isize, text: *mut u16, max: i32) -> i32;
    fn GetAsyncKeyState(key: i32) -> i16;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const c_void, size: u32) -> i32;
}

#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(hwnd: isize, proc: SubclassProc, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(hwnd: isize, proc: SubclassProc, id: usize) -> i32;
    fn DefSubclassProc(hwnd: isize, msg: u32, w: usize, l: isize) -> isize;
}

// `SetWindowPos` flags.
const SWP_NOSIZE: u32 = 0x1;
const SWP_NOMOVE: u32 = 0x2;
const SWP_NOZORDER: u32 = 0x4;
const SWP_NOACTIVATE: u32 = 0x10;
const SWP_FRAMECHANGED: u32 = 0x20;
/// Restack only: the window keeps its place, its size and the focus.
const RESTACK: u32 = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE;

const HWND_TOP: isize = 0;
const HWND_TOPMOST: isize = -1;
const HWND_NOTOPMOST: isize = -2;

/// Set a 32-bit DWM attribute. Its failure (an older DWM) is ignored.
fn set_dwm(hwnd: isize, attr: u32, value: i32) {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr,
            (&value as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// This thread's window titled `title`.
pub(super) fn find_window(title: &str) -> Option<isize> {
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

/// The DWM "cloak" attribute: see `platform::set_cloak`.
pub(super) fn set_cloak(hwnd: isize, cloak: bool) {
    const DWMWA_CLOAK: u32 = 13;
    set_dwm(hwnd, DWMWA_CLOAK, cloak as i32);
}

/// Make `owner` own `hwnd` (`None`: nobody), and put it just above.
pub(super) fn set_owner(hwnd: isize, owner: Option<isize>) {
    const GWLP_HWNDPARENT: i32 = -8; // the owner, for a top-level window
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.unwrap_or(0));
        if owner.is_some() {
            SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, RESTACK);
        }
    }
}

/// No rounded corners and no shadow. The shadow comes with the pixel row egui
/// has winit leave to Windows at the top (`with_undecorated_shadow`, not its
/// caller's choice), so the window answers `WM_NCCALCSIZE` itself: all of it
/// is content.
pub(super) fn square_frame(hwnd: isize) {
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
    set_dwm(hwnd, CORNER_PREFERENCE, DONT_ROUND);
    unsafe {
        SetWindowSubclass(hwnd, frameless, 1, 0);
        // Have the frame asked for again.
        let recalc = RESTACK | SWP_NOZORDER | SWP_FRAMECHANGED;
        SetWindowPos(hwnd, 0, 0, 0, 0, 0, recalc);
    }
}

/// Uncloak `hwnd` and have it activated anew now that it is seen.
///
/// winit activates a window it makes fullscreen (so it comes over the
/// taskbar), and the taskbar decides whether to step aside for a window only
/// when it is activated — so it decided while the window was still cloaked,
/// and stays on top of it. Activating `root` and then the window again makes
/// it decide now. The window is topmost meanwhile, so `root` stays under it
/// (else activating it would bring it to the front for a moment), and back
/// among ordinary windows after, so switching to another app still covers it.
/// Whether a Ctrl key is down now, whichever window has the keyboard.
pub(super) fn ctrl_held() -> bool {
    const VK_CONTROL: i32 = 0x11;
    // The high bit: down at this moment.
    unsafe { GetAsyncKeyState(VK_CONTROL) < 0 }
}

pub(super) fn reveal(hwnd: isize, root: Option<isize>) {
    set_cloak(hwnd, false);
    if let Some(root) = root {
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, RESTACK);
            SetForegroundWindow(root);
            SetForegroundWindow(hwnd);
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, RESTACK);
        }
    }
}
