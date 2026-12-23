//! Media read through a plugin's format (§20): opening one, and its frames.

use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use rust_i18n::t;

use super::source::{Media, PluginSeq, SeqCache};
use super::FrameData;
use crate::plugins::{FormatReader, PluginId};
use crate::timeline::Clock;

/// Open the file at `path` through `plugin`, its first frame decoded. One frame
/// makes a still, more a sequence of the length the plugin gives.
pub(super) fn open(plugin: PluginId, path: &Path, name: String) -> Result<Media> {
    let mut reader = FormatReader::open(plugin, path)?;
    let first = first_frame(&mut reader)?;
    let len = reader.info.frames as usize;
    // Its times are a help, not the media: one that gives bad ones still opens.
    let times = reader.times().ok().flatten();
    let clock = times.and_then(|t| Clock::new(t.into_iter().map(Some)).ok());
    if len == 1 {
        return Ok(Media::still(name, first));
    }
    let (size, hi_depth) = (first.size, first.hi_depth());
    let mut frames = SeqCache::new(len);
    frames.insert(0, Arc::new(first));
    Ok(Media::Plugin(PluginSeq {
        name,
        path: path.to_path_buf(),
        plugin,
        size,
        hi_depth,
        serial: reader.serial(),
        clock: clock.map(Arc::new),
        frames,
    }))
}

/// The first frame of the file at `path`: one image of a numbered run or a folder.
pub(super) fn decode_file(plugin: PluginId, path: &Path) -> Result<FrameData> {
    first_frame(&mut FormatReader::open(plugin, path)?)
}

fn first_frame(reader: &mut FormatReader) -> Result<FrameData> {
    reader
        .decode(0)?
        .ok_or_else(|| anyhow!(t!("plugins.no_frames").into_owned()))
}
