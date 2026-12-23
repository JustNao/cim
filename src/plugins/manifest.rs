//! A plugin's `plugin.json`: what cim knows of it without loading it.

use std::path::{Path, PathBuf};

use rust_i18n::t;
use serde::Deserialize;

pub const FILE: &str = "plugin.json";

/// The file's content. Unknown fields are ignored, so it can grow.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The ABI it was built for (`cim_plugin::abi::ABI_VERSION`).
    pub abi: u32,
    pub library: Library,
    /// Extensions of the images it reads: one file, usually one frame; a
    /// numbered run or a folder of them is one sequence.
    #[serde(default)]
    pub images: Vec<String>,
    /// Extensions of the sequences it reads: each file a media of its own, as a
    /// video is.
    #[serde(default)]
    pub sequences: Vec<String>,
    /// Extensions of the layers it draws (`--layer`).
    #[serde(default)]
    pub layers: Vec<String>,
    /// It provides DAI: asked for every media opened.
    #[serde(default)]
    pub dai: bool,
    /// It measures what a probe covers.
    #[serde(default)]
    pub measure: bool,
}

/// The library's file name in the plugin's folder: per system, or one for all.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Library {
    One(String),
    PerOs(std::collections::BTreeMap<String, String>),
}

impl Default for Library {
    fn default() -> Self {
        Library::PerOs(Default::default())
    }
}

impl Manifest {
    pub fn read(dir: &Path) -> Result<Manifest, String> {
        let text = std::fs::read_to_string(dir.join(FILE)).map_err(|e| e.to_string())?;
        let mut m: Manifest = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
        if m.name.trim().is_empty() {
            return Err(format!("{FILE}: name"));
        }
        for list in [&mut m.images, &mut m.sequences, &mut m.layers] {
            for e in list.iter_mut() {
                *e = e.trim_start_matches('.').to_lowercase();
            }
        }
        Ok(m)
    }

    /// A stand-in for one that doesn't read: named by its folder.
    pub fn unread(dir: &Path) -> Manifest {
        Manifest {
            name: dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ..Default::default()
        }
    }

    /// The library for this system, in `dir`. A bare file name only: a plugin
    /// is what its folder holds.
    pub fn library(&self, dir: &Path) -> Option<PathBuf> {
        let name = match &self.library {
            Library::One(n) => n,
            Library::PerOs(m) => m.get(std::env::consts::OS)?,
        };
        let bare = Path::new(name).file_name()? == name.as_str();
        bare.then(|| dir.join(name))
    }

    /// Why cim can't use it, as far as can be told without loading it.
    pub fn refusal(&self, dir: &Path) -> Option<String> {
        if self.abi != cim_plugin::abi::ABI_VERSION {
            return Some(
                t!(
                    "plugins.other_abi",
                    its = self.abi,
                    ours = cim_plugin::abi::ABI_VERSION
                )
                .into_owned(),
            );
        }
        match self.library(dir) {
            None => Some(t!("plugins.no_library_for", os = std::env::consts::OS).into_owned()),
            Some(p) if !p.is_file() => {
                Some(t!("plugins.library_missing", path = p.display()).into_owned())
            }
            Some(_) => None,
        }
    }
}
