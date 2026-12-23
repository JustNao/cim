//! Which decoder an input file goes through, decided once from its extension.

use std::path::Path;

use crate::plugins::PluginId;

/// Still and multi-page image extensions cim reads by itself (with the plugins':
/// [`image_exts`]).
const LOADABLE_EXTS: &[&str] = &[
    "tif", "tiff", "png", "jpg", "jpeg", "bmp", "webp", "jp2", "j2k", "j2c", "jpc",
];

/// Video containers. Each opens as one pane of its own, never grouped into a
/// numbered run or a folder concatenation: a video already is a timeline.
const VIDEO_EXTS: &[&str] = &["mp4", "avi"];

/// The image extensions the app opens, the plugins' last. Shared by the file
/// dialog, the help and the agent, as [`Format::of`] reads the same two lists.
pub fn image_exts() -> Vec<String> {
    let own = LOADABLE_EXTS.iter().map(|e| e.to_string());
    own.chain(crate::plugins::extensions().0).collect()
}

/// [`image_exts`] for what opens as one media per file: videos and the
/// plugins' sequences.
pub fn video_exts() -> Vec<String> {
    let own = VIDEO_EXTS.iter().map(|e| e.to_string());
    own.chain(crate::plugins::extensions().1).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    /// Multi-page TIFF, through the `tiff` crate (page by page).
    Tiff,
    /// JPEG 2000, through `media::jp2` (possibly at a reduced level).
    Jp2,
    /// Any other still, through the `image` crate.
    Raster,
    /// mp4 / avi, through the ffmpeg CLI.
    Video,
    /// An extension a plugin reads (§20); `sequence` when each file is a media
    /// of its own, as a video is.
    Plugin { id: PluginId, sequence: bool },
}

impl Format {
    /// The format `path`'s extension names, or `None` when cim can't open it.
    /// A **symbolic link** whose own name has no extension cim knows takes its
    /// target's (`frame_001 -> /store/abc.tif`), so a folder of such links opens
    /// like a folder of images. Only then does it touch the filesystem.
    pub fn of(path: &Path) -> Option<Format> {
        Self::of_name(path).or_else(|| {
            std::fs::read_link(path).ok()?;
            Self::of_name(&std::fs::canonicalize(path).ok()?)
        })
    }

    /// [`of`](Self::of) by the extension of `path`'s own name alone.
    fn of_name(path: &Path) -> Option<Format> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        let ext = ext.as_str();
        if VIDEO_EXTS.contains(&ext) {
            Some(Format::Video)
        } else if !LOADABLE_EXTS.contains(&ext) {
            // cim's own formats come first: a plugin adds, it never replaces.
            let (id, sequence) = crate::plugins::format_for(ext)?;
            Some(Format::Plugin { id, sequence })
        } else if ext == "tif" || ext == "tiff" {
            Some(Format::Tiff)
        } else if super::jp2::EXTS.contains(&ext) {
            Some(Format::Jp2)
        } else {
            Some(Format::Raster)
        }
    }

    /// Whether each file is a media of its own, never one frame of a numbered
    /// run or a folder.
    pub fn stands_alone(self) -> bool {
        matches!(self, Format::Video | Format::Plugin { sequence: true, .. })
    }

    /// The decoder to try for `path`: an unknown extension goes to the `image`
    /// crate, which reports the error.
    pub fn decoder_for(path: &Path) -> Format {
        Format::of(path).unwrap_or(Format::Raster)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_map_to_their_decoder() {
        let f = |s: &str| Format::of(Path::new(s));
        assert_eq!(f("a.TIF"), Some(Format::Tiff));
        assert_eq!(f("a.tiff"), Some(Format::Tiff));
        assert_eq!(f("a.j2k"), Some(Format::Jp2));
        assert_eq!(f("a.Png"), Some(Format::Raster));
        assert_eq!(f("a.mp4"), Some(Format::Video));
        assert_eq!(f("a.txt"), None);
        assert_eq!(f("noext"), None);
    }

    /// A link named without an extension takes its target's.
    #[cfg(unix)]
    #[test]
    fn a_link_without_an_extension_takes_its_target_s() {
        let dir = std::env::temp_dir().join(format!("cim_fmt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.tif"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        std::os::unix::fs::symlink(dir.join("a.tif"), dir.join("frame")).unwrap();
        std::os::unix::fs::symlink(dir.join("notes.txt"), dir.join("other")).unwrap();
        assert_eq!(Format::of(&dir.join("frame")), Some(Format::Tiff));
        assert_eq!(Format::of(&dir.join("other")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_jp2_extension_is_loadable() {
        for ext in super::super::jp2::EXTS {
            assert!(LOADABLE_EXTS.contains(ext), "{ext}");
        }
    }
}
