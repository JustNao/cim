//! **Plugins** (docs/arch/plugins.md, §20): libraries built apart from cim that
//! add a file format, a layer, a DAI source or a measurement over the C interface
//! of `crates/cim-plugin`.
//!
//! - [`init`] reads the `plugin.json` of every folder in the plugins folders,
//!   once, at startup. No library is loaded then: the manifests alone say which
//!   extensions are whose, which is what [`crate::media::Format::of`] and the
//!   shell completion ask.
//! - [`Plugin::api`] loads one, at its first use, on whichever worker needs it.
//!   It is never unloaded: its functions live in running jobs.
//! - A plugin that can't be loaded is off, with the reason in Settings; nothing
//!   else changes.
//!
//! The table of plugins only grows, its entries are leaked and named by their
//! rank ([`PluginId`]), so an id stays valid and `Copy`.

mod check;
mod dai;
mod format;
mod layer;
mod library;
mod manifest;
mod measure;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

pub use check::run as check;
pub use dai::dai_table;
pub use format::FormatReader;
pub use layer::{Drawing, FrameAt, Mark, OptionKind, OptionSpec, PluginLayer, View};
pub use manifest::Manifest;
pub use measure::{measures, measuring, Curve, Over, PluginMeasure};

/// A plugin's rank in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PluginId(u16);

/// One plugin found: its manifest, or why it has none.
pub struct Plugin {
    /// Its folder.
    pub dir: PathBuf,
    pub manifest: Manifest,
    /// Why it can't be used, known without loading it (a bad manifest, another
    /// ABI, no library for this system).
    pub refused: Option<String>,
    /// Switched on in Settings.
    on: AtomicBool,
    /// It crashed cim while being loaded, and stays off until switched on
    /// again ([`library::Marker`]).
    crashed: AtomicBool,
    loaded: OnceLock<Result<library::Api, String>>,
}

/// Where a plugin stands, for Settings.
pub enum State<'a> {
    Off,
    Crashed,
    Failed(&'a str),
    /// On, and not needed yet.
    Ready,
    Loaded,
}

static PLUGINS: RwLock<Vec<&'static Plugin>> = RwLock::new(Vec::new());

/// The plugins' folders, the user's first: a name found in one hides the same
/// name in the next. **Never** the working directory nor a media's folder:
/// opening images must not run what lies beside them.
fn folders() -> Vec<PathBuf> {
    let user = crate::settings::config_dir().map(|d| d.join("plugins"));
    let shared = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("plugins")));
    user.into_iter().chain(shared).collect()
}

/// Read the manifests, `off` naming the plugins switched off in Settings.
pub fn init(off: &[String]) {
    let crashed = library::crashed();
    for folder in folders() {
        add_folder(&folder, off, &crashed);
    }
}

/// Add every plugin of `folder` (a sub-folder with a `plugin.json` each), in
/// alphabetical order.
pub fn add_folder(folder: &Path, off: &[String], crashed: &[String]) {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join(manifest::FILE).is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        add(&dir, off, crashed);
    }
}

/// Add the plugin in `dir`, unless its name is taken.
fn add(dir: &Path, off: &[String], crashed: &[String]) -> PluginId {
    let p = Plugin::found(dir, off, crashed);
    let mut all = PLUGINS.write().unwrap();
    match all.iter().position(|q| q.name() == p.name()) {
        Some(k) => PluginId(k as u16),
        None => push(&mut all, p),
    }
}

/// Add the plugin in `dir` whatever is already there under its name: what
/// `--plugin-check` tries, by its id.
fn add_beside(dir: &Path) -> PluginId {
    push(&mut PLUGINS.write().unwrap(), Plugin::found(dir, &[], &[]))
}

fn push(all: &mut Vec<&'static Plugin>, p: Plugin) -> PluginId {
    all.push(Box::leak(Box::new(p)));
    PluginId((all.len() - 1) as u16)
}

/// Every plugin, by rank.
pub fn all() -> Vec<&'static Plugin> {
    PLUGINS.read().unwrap().clone()
}

/// The plugin that opens files of extension `ext` (lowercase), and whether they
/// are sequences (each a media of its own) rather than images.
pub fn format_for(ext: &str) -> Option<(PluginId, bool)> {
    let all = PLUGINS.read().unwrap();
    let has = |l: &[String]| l.iter().any(|e| e == ext);
    all.iter().enumerate().find_map(|(k, p)| {
        let sequence = has(&p.manifest.sequences);
        (p.usable() && (sequence || has(&p.manifest.images)))
            .then_some((PluginId(k as u16), sequence))
    })
}

/// What cim's own layers are read from: a plugin adds, it never replaces.
const LAYER_EXTS: &[&str] = &["csv", "json", "txt", "lst"];

/// Whether `m` lists `path`'s extension among its layers.
fn layer_ext(m: &Manifest, path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| m.layers.contains(&e.to_string_lossy().to_lowercase()))
}

/// The plugin that draws layer files named as `path` is.
fn drawer(path: &Path) -> Option<PluginId> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    if LAYER_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let all = PLUGINS.read().unwrap();
    let k = all
        .iter()
        .position(|p| p.usable() && layer_ext(&p.manifest, path))?;
    Some(PluginId(k as u16))
}

/// Whether a plugin draws layer files named as `path` is.
pub fn draws(path: &Path) -> bool {
    drawer(path).is_some()
}

/// The plugin that draws the layer at `path`: by its extension, or for a folder
/// by that of a file in it.
pub fn layer_for(path: &Path) -> Option<PluginId> {
    drawer(path).or_else(|| {
        // Asked only when a plugin draws any: a folder may be long to list.
        let any = all().iter().any(|p| !p.manifest.layers.is_empty());
        let mut files = std::fs::read_dir(path).ok().filter(|_| any)?.flatten();
        files.find_map(|e| drawer(&e.path()))
    })
}

/// Why `path` isn't opened, when its extension is that of a plugin not in use
/// (switched off, or one that crashed cim).
pub fn unused_for(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    let p = all().into_iter().find(|p| {
        let m = &p.manifest;
        !p.usable()
            && [&m.images, &m.sequences, &m.layers]
                .into_iter()
                .flatten()
                .any(|e| *e == ext)
    })?;
    let why = match p.state() {
        State::Failed(why) => why.to_string(),
        State::Crashed => rust_i18n::t!("settings.plugin_crashed").into_owned(),
        _ => rust_i18n::t!("plugins.switched_off").into_owned(),
    };
    Some(rust_i18n::t!("plugins.failed", plugin = p.name(), why = why).into_owned())
}

/// The extensions the plugins in use add: `(images, sequences)`.
pub fn extensions() -> (Vec<String>, Vec<String>) {
    let (mut images, mut sequences) = (Vec::new(), Vec::new());
    for p in all().into_iter().filter(|p| p.usable()) {
        images.extend(p.manifest.images.iter().cloned());
        sequences.extend(p.manifest.sequences.iter().cloned());
    }
    (images, sequences)
}

impl PluginId {
    pub fn get(self) -> &'static Plugin {
        PLUGINS.read().unwrap()[self.0 as usize]
    }
}

impl Plugin {
    /// The plugin in `dir`, its manifest read.
    fn found(dir: &Path, off: &[String], crashed: &[String]) -> Plugin {
        let (manifest, refused) = match Manifest::read(dir) {
            Ok(m) => {
                let refused = m.refusal(dir);
                (m, refused)
            }
            Err(e) => (Manifest::unread(dir), Some(e)),
        };
        Plugin {
            dir: dir.to_path_buf(),
            refused,
            on: AtomicBool::new(!off.contains(&manifest.name)),
            crashed: AtomicBool::new(crashed.contains(&manifest.name)),
            loaded: OnceLock::new(),
            manifest,
        }
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// Whether its files are its own to open. One whose library then fails to
    /// load keeps them: the media says why, where "unknown format" wouldn't.
    fn usable(&self) -> bool {
        self.refused.is_none()
            && self.on.load(Ordering::Relaxed)
            && !self.crashed.load(Ordering::Relaxed)
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed) && !self.crashed.load(Ordering::Relaxed)
    }

    /// Switch it on or off, for what opens from now on. On forgives a crash.
    pub fn set_on(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
        if on && self.crashed.swap(false, Ordering::Relaxed) {
            library::forgive(self.name());
        }
    }

    pub fn state(&self) -> State<'_> {
        if let Some(why) = &self.refused {
            return State::Failed(why);
        }
        if self.crashed.load(Ordering::Relaxed) {
            return State::Crashed;
        }
        if !self.on.load(Ordering::Relaxed) {
            return State::Off;
        }
        match self.loaded.get() {
            None => State::Ready,
            Some(Ok(_)) => State::Loaded,
            Some(Err(e)) => State::Failed(e),
        }
    }

    /// Its functions, the library loaded if this is the first call. A failure is
    /// kept: it would only fail again, for every frame.
    fn api(&'static self) -> Result<&'static library::Api, String> {
        if let Some(why) = &self.refused {
            return Err(why.clone());
        }
        self.loaded
            .get_or_init(|| library::load(self))
            .as_ref()
            .map_err(String::clone)
    }
}

/// What a plugin's function answered: its value, `None` past the end, or its
/// reason.
fn answer<T>(code: i32, value: T, why: String) -> Result<Option<T>, String> {
    match code {
        cim_plugin::abi::OK => Ok(Some(value)),
        cim_plugin::abi::END => Ok(None),
        _ if why.is_empty() => Err(rust_i18n::t!("plugins.no_reason").into_owned()),
        _ => Err(why),
    }
}

#[cfg(test)]
mod tests;
