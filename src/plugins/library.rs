//! Loading a plugin's library, and remembering one that crashed cim doing so.

use std::ffi::c_void;
use std::fs::{File, TryLockError};
use std::path::PathBuf;

use cim_plugin::abi;
use rust_i18n::t;

use super::Plugin;

/// A loaded plugin's functions, copied out of its table (which may be an older,
/// shorter one: `abi::read`).
pub struct Api {
    pub format: Option<abi::FormatApi>,
    pub layer: Option<abi::LayerApi>,
    pub dai: Option<abi::DaiApi>,
    pub measure: Option<abi::MeasureApi>,
}

// SAFETY: function pointers only.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

/// Load `p`'s library and take its functions.
pub fn load(p: &'static Plugin) -> Result<Api, String> {
    let path = p.manifest.library(&p.dir).ok_or_else(String::new)?;
    let _marker = Marker::put(p.name());
    // SAFETY: running a library's code is what a plugin is for; it comes from
    // the user's or cim's own folder (`super::folders`), and says it follows
    // the ABI both versions name.
    unsafe {
        let lib = libloading::Library::new(&path).map_err(|e| {
            // The system's own reason (a missing dependency, another
            // architecture) is only in the source error on Windows.
            match std::error::Error::source(&e) {
                Some(why) => format!("{e}: {why}"),
                None => e.to_string(),
            }
        })?;
        let entry = *lib
            .get::<abi::EntryFn>(abi::ENTRY)
            .map_err(|_| t!("plugins.not_a_plugin").into_owned())?;
        // Kept for good, before any of its code runs: it may have started
        // threads, and its functions are copied into running jobs.
        std::mem::forget(lib);
        api_of(entry(host_for(p)))
    }
}

/// The functions of the table a plugin's entry gave.
///
/// # Safety
/// `table` is null or follows the ABI's rules.
pub unsafe fn api_of(table: *const abi::PluginApi) -> Result<Api, String> {
    let table = abi::read(table).ok_or_else(|| t!("plugins.not_a_plugin").into_owned())?;
    if table.abi != abi::ABI_VERSION {
        return Err(t!(
            "plugins.other_abi",
            its = table.abi,
            ours = abi::ABI_VERSION
        )
        .into_owned());
    }
    Ok(Api {
        format: abi::read(table.format),
        layer: abi::read(table.layer),
        dai: abi::read(table.dai),
        measure: abi::read(table.measure),
    })
}

/// What `p` is given: leaked, as it must outlive the library.
fn host_for(p: &'static Plugin) -> *const abi::HostApi {
    unsafe extern "C" fn setting(ctx: *const c_void, key: abi::Str, out: abi::TextOut) -> i32 {
        // SAFETY: `ctx` is the plugin given below; the rest is the caller's.
        let (p, key) = unsafe { (&*(ctx as *const Plugin), key.text()) };
        match crate::proprietary::get().plugin_setting(p.name(), &key) {
            Some(text) => {
                unsafe { out.put(&text) };
                abi::OK
            }
            None => abi::END,
        }
    }
    unsafe extern "C" fn log(ctx: *const c_void, text: abi::Str) {
        // SAFETY: as above.
        let (p, text) = unsafe { (&*(ctx as *const Plugin), text.text()) };
        if crate::debug::enabled() {
            crate::debug::log(&format!("{}: {text}", p.name()));
        }
    }
    let threads = crate::cpu::install(rayon::current_num_threads);
    Box::leak(Box::new(abi::HostApi {
        size: std::mem::size_of::<abi::HostApi>(),
        abi: abi::ABI_VERSION,
        threads: threads as u32,
        ctx: p as *const Plugin as *const c_void,
        setting: Some(setting),
        log: Some(log),
    }))
}

/// Where the markers are kept.
pub fn dir() -> Option<PathBuf> {
    // The tests load for real, but must not write in the user's folder.
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("cim_loading_{}", std::process::id())));
    }
    Some(crate::settings::config_dir()?.join("plugins-loading"))
}

/// Says a plugin is being loaded. A library that crashes cim there would do so
/// at every launch opening its files; the marker is what the next launch knows
/// it by. Held **locked** while loading: a crash frees the lock and leaves the
/// file, another cim loading the same plugin right now holds its own.
struct Marker(Option<(File, PathBuf)>);

impl Marker {
    fn put(name: &str) -> Marker {
        let made = (|| {
            let dir = dir()?;
            std::fs::create_dir_all(&dir).ok()?;
            let path = dir.join(format!("{name}.{}.loading", std::process::id()));
            let file = File::create(&path).ok()?;
            file.lock().ok()?;
            Some((file, path))
        })();
        Marker(made) // nowhere to write: load without
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        if let Some((file, path)) = self.0.take() {
            drop(file);
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The plugins whose loading crashed a cim: the markers no running one holds.
pub fn crashed() -> Vec<String> {
    let Some(dir) = dir() else {
        return Vec::new();
    };
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let file_name = e.file_name().to_string_lossy().into_owned();
            let (name, _pid) = file_name.strip_suffix(".loading")?.rsplit_once('.')?;
            let held = File::open(e.path())
                .is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)));
            (!held).then(|| name.to_string())
        })
        .collect()
}

/// Forget that `name` crashed: it was switched on again.
pub fn forgive(name: &str) {
    for e in dir()
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
    {
        let file = e.file_name().to_string_lossy().into_owned();
        let its = file
            .strip_suffix(".loading")
            .and_then(|f| f.rsplit_once('.'))
            .is_some_and(|(n, _)| n == name);
        if its {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
