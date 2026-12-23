//! `cim --plugin-check DIR [FILE]`: load a plugin and try it, without a window —
//! what its author (or an agent) runs before installing it. Protocol text, in
//! English like the rest of what a plugin's author reads.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{FormatReader, Manifest, PluginId};
use crate::media::{FrameData, Samples};

/// Run it; the exit code: 0 when everything passed, 1 when something failed, 2
/// for a wrong command line.
pub fn run(args: &[PathBuf]) -> i32 {
    let Some(dir) = args.first() else {
        eprintln!("usage: cim --plugin-check DIR [FILE]");
        return 2;
    };
    match check(dir, args.get(1).map(PathBuf::as_path)) {
        Ok(()) => {
            println!("ok");
            0
        }
        Err(e) => {
            println!("FAILED: {e}");
            1
        }
    }
}

fn check(dir: &Path, file: Option<&Path>) -> Result<(), String> {
    let m = Manifest::read(dir)?;
    println!("{} {}: {}", m.name, m.version, m.description);
    // The one in DIR, whatever is installed under its name.
    let id = super::add_beside(dir);
    let api = id.get().api()?;
    println!("library loaded");
    let formats = !m.images.is_empty() || !m.sequences.is_empty();
    if formats != api.format.is_some() {
        return Err(match formats {
            true => "plugin.json lists extensions, the library has no format".into(),
            false => {
                "the library has a format, plugin.json lists no extension (images / sequences)"
                    .to_string()
            }
        });
    }
    match file {
        Some(file) if formats => check_format(id, file),
        Some(_) => Err("nothing in this plugin reads a file".into()),
        None => {
            if formats {
                println!("no FILE given: its format was not tried");
            }
            Ok(())
        }
    }
}

/// Open `file`, decode its frames as cim does — in order, back, several readers
/// at once — and compare.
fn check_format(id: PluginId, file: &Path) -> Result<(), String> {
    let text = |e: anyhow::Error| format!("{e:#}");
    let ext = file
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let m = &id.get().manifest;
    if !m.images.contains(&ext) && !m.sequences.contains(&ext) {
        return Err(format!("plugin.json doesn't list the extension {ext:?}"));
    }
    let began = Instant::now();
    let mut r = FormatReader::open(id, file).map_err(text)?;
    let n = r.info.frames as usize;
    println!("opened in {:?}: {n} frames", began.elapsed());
    if m.images.contains(&ext) && n > 1 {
        println!("note: listed in images, so a folder of these shows only their first frame");
    }
    if let Some(times) = r.times().map_err(text)? {
        if times.windows(2).any(|w| w[1] < w[0]) {
            return Err("the frames' times go backwards".into());
        }
        println!("times: {} to {} ns", times[0], times[n - 1]);
    }

    let picks: Vec<usize> = match n {
        0..=8 => (0..n).collect(),
        _ => (0..8).map(|k| k * (n - 1) / 7).collect(),
    };
    let mut first: Vec<Option<FrameData>> = Vec::new();
    let began = Instant::now();
    for &k in &picks {
        let f = r.decode(k).map_err(|e| format!("frame {k}: {e:#}"))?;
        match &f {
            Some(f) => {
                let depth = match f.samples {
                    Samples::U8(_) => "u8",
                    Samples::U16(_) => "u16",
                    Samples::F32(_) => "f32",
                };
                let (lo, hi) = f.value_extent();
                println!(
                    "frame {k}: {} x {}, {} channel(s), {depth}, values {lo} to {hi}",
                    f.size[0], f.size[1], f.channels
                );
            }
            None if k == 0 => return Err("frame 0: past the end".into()),
            None => println!("frame {k}: past the end (the count was an estimate)"),
        }
        first.push(f);
    }
    println!(
        "{:?} a frame",
        began.elapsed() / u32::try_from(picks.len()).unwrap_or(1).max(1)
    );

    let same = |k: usize, a: &Option<FrameData>, b: &Option<FrameData>| match (a, b) {
        (None, None) => Ok(()),
        (Some(a), Some(b)) if a.size == b.size && same_samples(&a.samples, &b.samples) => Ok(()),
        _ => Err(format!("frame {k}: decoded twice, not the same")),
    };
    for (&k, f) in picks.iter().zip(&first).rev() {
        same(k, f, &r.decode(k).map_err(text)?)?;
    }
    println!("same frames read backwards");
    if !r.serial() {
        std::thread::scope(|s| {
            let jobs: Vec<_> = (0..4)
                .map(|t| {
                    let (picks, first, same) = (&picks, &first, &same);
                    s.spawn(move || {
                        let mut r = FormatReader::open(id, file).map_err(text)?;
                        for i in 0..picks.len() {
                            let i = (i + t) % picks.len();
                            same(picks[i], &first[i], &r.decode(picks[i]).map_err(text)?)?;
                        }
                        Ok::<(), String>(())
                    })
                })
                .collect();
            jobs.into_iter()
                .try_for_each(|j| j.join().map_err(|_| "a reader panicked".to_string())?)
        })?;
        println!("same frames from 4 readers at once");
    }
    match r.decode(n) {
        Ok(Some(_)) => Err(format!("frame {n} is past the end, and was decoded")),
        _ => Ok(()),
    }
}

/// Bit for bit, so a NaN is itself.
fn same_samples(a: &Samples, b: &Samples) -> bool {
    match (a, b) {
        (Samples::U8(a), Samples::U8(b)) => a == b,
        (Samples::U16(a), Samples::U16(b)) => a == b,
        (Samples::F32(a), Samples::F32(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
        }
        _ => false,
    }
}
