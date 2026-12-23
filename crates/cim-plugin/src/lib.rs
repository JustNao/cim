//! Write a plugin for **cim** (Compare Images & Media).
//!
//! A plugin is a Rust library cim loads from its plugins folder. Implement the
//! trait of what it adds, name it in [`export_plugin!`], and put the built
//! library beside a `plugin.json`:
//!
//! - a **file format**: [`Format`]
//! - a **layer** drawn over the images: [`Layer`]
//! - a **DAI source** (auxiliary per-image information, one row per frame), which
//!   may join several files ([`Join`]): [`Dai`]
//! - a **measurement** of what a probe covers (a pixel, a zone, a line): [`Measure`]
//!
//! It is built on its own and keeps working when cim is updated: both sides meet
//! at a small C interface ([`abi`]), which this crate hides.
//!
//! An `Err` or a panic in a trait's method is reported in cim and nothing more.
//! Undefined behaviour in `unsafe` code, a stack overflow or `panic = "abort"`
//! closes cim: a plugin runs inside it.

pub mod abi;
pub mod dai;
pub mod format;
pub mod layer;
pub mod measure;

pub use dai::{Cell, Column, Dai, Join, Request, Rule, Table, Unit, Value};
pub use format::{Format, FrameInfo, MediaInfo, Pixels, Sample};
pub use layer::{Canvas, Dot, Frame, Layer, LayerInfo, Line, Opt, Options, View};
pub use measure::{Area, Curve, Measure, MeasureInfo, Probe, Samples};

use std::sync::OnceLock;

/// Any error: `Err("why".into())`, `Err(format!(…).into())`, or `?` on whatever
/// implements [`std::error::Error`]. Its text is shown to cim's user.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

/// What cim offers a plugin ([`host`]).
#[derive(Clone, Copy)]
pub struct Host(abi::HostApi);

// SAFETY: cim's functions may be called from any thread, and its context lives
// until the program ends.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

static HOST: OnceLock<Host> = OnceLock::new();

/// The cim this plugin is loaded in; `None` outside one (a unit test).
pub fn host() -> Option<&'static Host> {
    HOST.get()
}

impl Host {
    /// Threads the plugin may keep busy at once. cim calls several instances
    /// side by side already, so a pool is rarely worth having.
    pub fn threads(&self) -> usize {
        (self.0.threads as usize).max(1)
    }

    /// A value from the `plugins.<name>.<key>` entry of cim's `proprietary.yaml`:
    /// for names that must not be written in the plugin's source.
    pub fn setting(&self, key: &str) -> Option<String> {
        let get = self.0.setting?;
        let mut text = String::new();
        // SAFETY: the arguments outlive the call.
        let r = unsafe {
            get(
                self.0.ctx,
                abi::Str::new(key),
                abi::TextOut::into(&mut text),
            )
        };
        (r == abi::OK).then_some(text)
    }

    /// [`setting`](Self::setting), for a list (`[a, b]`; a single value is a list
    /// of one). Empty when there is none.
    pub fn settings(&self, key: &str) -> Vec<String> {
        self.setting(key)
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// Write to cim's debug log (shown with `CIM_DEBUG=1`).
    pub fn log(&self, text: &str) {
        if let Some(log) = self.0.log {
            // SAFETY: as in `setting`.
            unsafe { log(self.0.ctx, abi::Str::new(text)) }
        }
    }
}

/// Run `f`, a trait's method, for cim: its error — or a panic's message — goes to
/// `err`.
fn guard(err: abi::TextOut, f: impl FnOnce() -> Result<i32>) -> i32 {
    let text = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(code)) => return code,
        Ok(Err(e)) => e.to_string(),
        Err(p) => {
            let why = p
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| p.downcast_ref::<&str>().copied())
                .unwrap_or("unknown reason");
            format!("the plugin panicked: {why}")
        }
    };
    // SAFETY: `err` is cim's, valid for this call.
    unsafe { err.put(&text) };
    abi::ERR
}

/// Keep what cim gives. Called by [`export_plugin!`].
///
/// # Safety
/// `api` is null or cim's.
#[doc(hidden)]
pub unsafe fn set_host(api: *const abi::HostApi) {
    if let Some(api) = abi::read(api) {
        let _ = HOST.set(Host(api));
    }
}

/// Export a library's plugin, by kind:
///
/// ```ignore
/// cim_plugin::export_plugin! { format: MyFormat, layer: MyLayer, dai: MyDai, measure: MyMeasure }
/// ```
#[macro_export]
macro_rules! export_plugin {
    ($($kind:ident : $t:ty),+ $(,)?) => {
        /// # Safety
        /// Called by cim, with its own table.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn cim_plugin_entry(
            host: *const $crate::abi::HostApi,
        ) -> *const $crate::abi::PluginApi {
            static PLUGIN: $crate::abi::PluginApi = {
                let mut p = $crate::abi::PluginApi::EMPTY;
                $( p.$kind = const { &$crate::$kind::table::<$t>() }; )+
                p
            };
            unsafe { $crate::set_host(host) };
            &PLUGIN
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Old {
        size: usize,
        a: u32,
        b: u32,
    }
    unsafe impl abi::Sized_ for Old {}
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct New {
        size: usize,
        a: u32,
        b: u32,
        c: Option<fn()>,
    }
    unsafe impl abi::Sized_ for New {}

    /// Either side may be older: what it lacks reads as absent, and it is never
    /// written past its end.
    #[test]
    fn structs_of_another_age_are_read_and_written_within_their_size() {
        let old = Old {
            size: std::mem::size_of::<Old>(),
            a: 1,
            b: 2,
        };
        let new = unsafe { abi::read(&old as *const Old as *const New) }.unwrap();
        assert_eq!((new.a, new.b, new.c), (1, 2, None));

        let mut room = [
            Old {
                size: std::mem::size_of::<Old>(),
                a: 0,
                b: 0,
            },
            Old {
                size: 7,
                a: 7,
                b: 7,
            },
        ];
        let v = New {
            size: 0,
            a: 3,
            b: 4,
            c: Some(|| ()),
        };
        unsafe { abi::write(room.as_mut_ptr() as *mut New, &v) };
        assert_eq!((room[0].a, room[0].b), (3, 4));
        assert_eq!(room[0].size, std::mem::size_of::<Old>(), "size is kept");
        assert_eq!((room[1].size, room[1].a, room[1].b), (7, 7, 7));
        assert!(unsafe { abi::read::<New>(std::ptr::null()) }.is_none());
    }

    #[test]
    fn errors_and_panics_become_text() {
        let mut why = String::new();
        let r = guard(abi::TextOut::into(&mut why), || Err("bad header".into()));
        assert_eq!((r, why.as_str()), (abi::ERR, "bad header"));
        let r = guard(abi::TextOut::into(&mut why), || panic!("at {}", 3));
        assert_eq!(r, abi::ERR);
        assert_eq!(why, "the plugin panicked: at 3");
    }
}
