//! What a tool window of its own (`native_window`) needs from X11 that winit
//! doesn't offer: being **transient for** the app's window, X11's counterpart of
//! a Win32 owned window. Window managers keep such a window above the one it
//! belongs to, and minimize it along.
//!
//! Over a connection of its own, opened for each of these rare requests; window
//! ids are the server's, so winit's are good here. Every request waits for the
//! server's answer: done before winit maps the window, the window manager finds
//! the properties in place. All of it is best effort — without an X server
//! (Wayland) or on an error, the window is just a plain one.

use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, PropMode, StackMode, Window,
};
use x11rb::wrapper::ConnectionExt as _;

/// This process's window titled `title`, and have it opened without taking the
/// focus (`_NET_WM_USER_TIME` 0, asked for before it is shown).
pub(super) fn find_window(title: &str) -> Option<u32> {
    let find = || -> Result<Option<u32>, Box<dyn std::error::Error>> {
        let (conn, _) = x11rb::connect(None)?;
        let atom = |name: &str| conn.intern_atom(false, name.as_bytes());
        let (name, pid, list, time) = (
            atom("_NET_WM_NAME")?,
            atom("_NET_WM_PID")?,
            atom("_NET_CLIENT_LIST")?,
            atom("_NET_WM_USER_TIME")?,
        );
        let (name, pid) = (name.reply()?.atom, pid.reply()?.atom);
        let (list, time) = (list.reply()?.atom, time.reply()?.atom);
        // Not shown yet, it is a child of the root window; shown, the window
        // manager may have put it in a frame but lists it.
        let mut windows: Vec<Window> = Vec::new();
        for screen in &conn.setup().roots {
            windows.extend(conn.query_tree(screen.root)?.reply()?.children);
            let listed = conn
                .get_property(false, screen.root, list, AtomEnum::WINDOW, 0, u32::MAX)?
                .reply()?;
            windows.extend(listed.value32().into_iter().flatten());
        }
        // All asked before the first answer is read: one round trip. A window
        // may go away meanwhile, which only rules it out.
        let asked = windows
            .into_iter()
            .map(|w| {
                let name = conn.get_property(false, w, name, AtomEnum::ANY, 0, 256)?;
                let pid = conn.get_property(false, w, pid, AtomEnum::CARDINAL, 0, 1)?;
                Ok((w, name, pid))
            })
            .collect::<Result<Vec<_>, x11rb::errors::ConnectionError>>()?;
        let mut found = None;
        for (w, name, pid) in asked {
            let (Ok(name), Ok(pid)) = (name.reply(), pid.reply()) else {
                continue;
            };
            let pid = pid.value32().and_then(|mut v| v.next());
            if name.value == title.as_bytes() && pid == Some(std::process::id()) {
                found = Some(w);
            }
        }
        if let Some(w) = found {
            conn.change_property32(PropMode::REPLACE, w, time, AtomEnum::CARDINAL, &[0])?
                .check()?;
        }
        Ok(found)
    };
    find().ok().flatten()
}

/// Make `window` transient for `owner` and raise it, or (`None`) free it.
pub(super) fn set_owner(window: u32, owner: Option<u32>) {
    let set = || -> Result<(), Box<dyn std::error::Error>> {
        let (conn, _) = x11rb::connect(None)?;
        let done: Result<(), ReplyError> = match owner {
            Some(owner) => {
                let (prop, ty) = (AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW);
                conn.change_property32(PropMode::REPLACE, window, prop, ty, &[owner])?
                    .check()?;
                // A window manager may only restack when asked to.
                let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
                conn.configure_window(window, &above)?.check()
            }
            None => conn
                .delete_property(window, AtomEnum::WM_TRANSIENT_FOR.into())?
                .check(),
        };
        Ok(done?)
    };
    // A window closed meanwhile: nothing left to do.
    let _ = set();
}

/// The pointer on the screen, in pixels, asked of the server.
///
/// For a window the app moves under the pointer (`native_window`): there the
/// pointer's place in the window plus the window's place don't add up, since
/// winit reads the window's place from the server at once while the pointer's
/// comes from events sent before the last move, so the sum ran ahead of the
/// pointer in the direction it went, and the window with it. Over one
/// connection kept for the drag's many requests.
pub(super) fn pointer() -> Option<(i32, i32)> {
    use std::sync::Mutex;
    use x11rb::rust_connection::RustConnection;
    static CONN: Mutex<Option<(RustConnection, Window)>> = Mutex::new(None);
    let mut conn = CONN.lock().ok()?;
    if conn.is_none() {
        let (c, screen) = x11rb::connect(None).ok()?;
        let root = c.setup().roots.get(screen)?.root;
        *conn = Some((c, root));
    }
    let (c, root) = conn.as_ref()?;
    match c.query_pointer(*root).ok().and_then(|r| r.reply().ok()) {
        Some(r) => Some((r.root_x.into(), r.root_y.into())),
        None => {
            // A broken connection: opened anew next time.
            *conn = None;
            None
        }
    }
}
