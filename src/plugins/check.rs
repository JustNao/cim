//! `cim --plugin-check DIR [FILE]...`: load a plugin and try it, without a window —
//! what its author (or an agent) runs before installing it. Protocol text, in
//! English like the rest of what a plugin's author reads.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use super::{Curve, FormatReader, FrameAt, Manifest, Over, PluginId, PluginLayer, View};
use cim_plugin::abi;
use eframe::egui::{Pos2, Rect};

use crate::dai::Value;
use crate::media::{FrameData, Samples, Zone};

/// Run it; the exit code: 0 when everything passed, 1 when something failed, 2
/// for a wrong command line.
pub fn run(args: &[PathBuf]) -> i32 {
    let Some(dir) = args.first() else {
        eprintln!("usage: cim --plugin-check DIR [FILE]...");
        return 2;
    };
    match check(dir, &args[1..]) {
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

fn check(dir: &Path, files: &[PathBuf]) -> Result<(), String> {
    let m = Manifest::read(dir)?;
    println!("{} {}: {}", m.name, m.version, m.description);
    // The one in DIR, whatever is installed under its name.
    let id = super::add_beside(dir);
    let api = id.get().api()?;
    println!("library loaded");
    let formats = !m.images.is_empty() || !m.sequences.is_empty();
    let listed = "lists extensions (images / sequences)";
    agree("format", listed, formats, api.format.is_some())?;
    let layers = !m.layers.is_empty();
    agree(
        "layer",
        "lists extensions (layers)",
        layers,
        api.layer.is_some(),
    )?;
    agree("DAI source", "says \"dai\": true", m.dai, api.dai.is_some())?;
    let says = "says \"measure\": true";
    agree("measurement", says, m.measure, api.measure.is_some())?;
    if m.measure {
        check_measure(id, files.first().map(|f| f.as_path()))?;
    }
    let Some(file) = files.first() else {
        if formats || layers || m.dai {
            println!("no FILE given: what reads one was not tried");
        }
        return Ok(());
    };
    let own = |l: &[String]| {
        let ext = file.extension().map(|e| e.to_string_lossy().to_lowercase());
        ext.is_some_and(|e| l.contains(&e))
    };
    let layer = layers && super::layer_ext(&m, file);
    let format = formats && (own(&m.images) || own(&m.sequences));
    if layer {
        check_layer(id, file)?;
    } else if format {
        check_format(id, file)?;
    }
    if m.dai {
        check_dai(id, files)
    } else if layer || format || m.measure {
        Ok(())
    } else {
        Err("nothing in this plugin reads that file".into())
    }
}

/// Whether plugin.json and the library agree on providing `kind`.
fn agree(kind: &str, says: &str, listed: bool, provided: bool) -> Result<(), String> {
    match (listed, provided) {
        (true, false) => Err(format!("plugin.json {says}, the library has no {kind}")),
        (false, true) => Err(format!(
            "the library has a {kind}, which plugin.json must say: it {says}"
        )),
        _ => Ok(()),
    }
}

/// Open layer `file`, draw its first frames at several zooms as cim does — twice,
/// and from several threads at once — and compare.
fn check_layer(id: PluginId, file: &Path) -> Result<(), String> {
    let began = Instant::now();
    let l = PluginLayer::open(id, file)?;
    let waits = if l.waits { "waits" } else { "doesn't wait" };
    println!("opened in {:?}: playback {waits} for it", began.elapsed());
    for o in &l.options {
        println!("option {}: {:?}, {} by default", o.key, o.kind, o.default);
        if o.clamp(o.default) != o.default {
            return Err(format!("option {}: its default isn't allowed", o.key));
        }
    }
    let values: Vec<f64> = l.options.iter().map(|o| o.default).collect();
    let at = |frame| FrameAt { frame, image: None };
    // A 1920 x 1080 image whole on a screen half its size, then closer.
    let views = [(0.5, 1.0), (1.0, 2.0), (8.0, 8.0)].map(|(scale, part)| View {
        area: [0.0, 0.0, 1920.0 / part, 1080.0 / part],
        scale,
        pixels: 1.0,
    });
    let mut first = Vec::new();
    for frame in 0..8 {
        for view in &views {
            let began = Instant::now();
            let d = l.draw(&at(frame), view, &values);
            let d = d.map_err(|e| format!("frame {frame}: {e}"))?;
            let took = began.elapsed();
            match &d {
                Some(d) => println!(
                    "frame {frame} at zoom {}: {} marks, {} images in {took:?}",
                    view.scale,
                    d.len(),
                    d.images.len()
                ),
                None => println!("frame {frame}: nothing"),
            }
            first.push((frame, *view, d));
        }
    }
    if first.iter().all(|(_, _, d)| d.is_none()) {
        println!("note: nothing on the first 8 frames (data found by its image's name?)");
    }
    // Options at both ends, and somewhere in the image: no error, no panic.
    for ends in [false, true] {
        let v: Vec<f64> = l
            .options
            .iter()
            .map(|o| o.clamp(if ends { f64::MAX } else { f64::MIN }))
            .collect();
        l.draw(&at(0), &views[1], &v)
            .map_err(|e| format!("options at their limits: {e}"))?;
    }
    println!(
        "value at 100, 100: {:?}",
        l.value(&at(0), [100.0; 2], &values)?
    );
    // Loaded again by others, side by side.
    side_by_side(|t| {
        let l = PluginLayer::open(id, file)?;
        for k in 0..first.len() {
            let (frame, view, d) = &first[(k + t * 5) % first.len()];
            if l.draw(&at(*frame), view, &values)? != *d {
                return Err(format!("frame {frame}: drawn twice, not the same"));
            }
        }
        Ok(())
    })?;
    println!("same drawings from 4 threads at once");
    Ok(())
}

/// Measure frames of every sample type — `file`'s first when it is an image cim
/// opens — over each kind of probe, down to the smallest and off the image's edge:
/// twice, and from several threads at once.
fn check_measure(id: PluginId, file: Option<&Path>) -> Result<(), String> {
    let m = super::measure::describe(id)?;
    for (name, hover) in &m.values {
        println!("value {name}: {hover}");
    }
    if let Some((name, unit)) = &m.curve {
        println!("curve {name}, by {unit}");
    }
    let kinds = [
        (abi::PROBE_PIXEL, "a pixel"),
        (abi::PROBE_ZONE, "a zone"),
        (abi::PROBE_LINE, "a line"),
    ];
    let taken: Vec<&str> = kinds.iter().filter(|k| m.takes(k.0)).map(|k| k.1).collect();
    if taken.is_empty() {
        return Err("it can be taken on no probe".into());
    }
    println!("taken on {}", taken.join(", "));

    let (w, h) = (96, 64);
    let at = |k: usize| (k * 7919 % 251) as u8;
    let new = |ch, samples| Arc::new(FrameData::new([w, h], ch, samples));
    let grey = (0..w * h).map(at).collect();
    let rgb = (0..w * h * 3).map(|k| at(k) as u16 * 257).collect();
    let holes = (0..w * h).map(|k| if k % 50 == 0 { f32::NAN } else { at(k) as f32 });
    let mut frames = vec![
        ("u8 grey", new(1, Samples::U8(grey))),
        ("u16 RGB", new(3, Samples::U16(rgb))),
        ("f32 with NaN", new(1, Samples::F32(holes.collect()))),
        ("all black", new(1, Samples::U8(vec![0; w * h]))),
    ];
    if let Some(f) = file.filter(|f| crate::media::Format::of(f).is_some()) {
        let media = crate::media::load_ready(f).map_err(|e| format!("{e:#}"))?;
        if let Some(f) = media.resident(0) {
            frames.insert(0, ("the file's", f));
        }
    }
    let mut first = Vec::new();
    for (name, f) in &frames {
        let [w, h] = f.size.map(|n| n as f32);
        let rect = |x0, y0, x1, y1| Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
        let zone = |r| Over::Zone(Some(Zone::plain(r)));
        let turned = Zone::composed(
            rect(w * 0.25, h * 0.25, w * 0.75, h * 0.75),
            Default::default(),
            0.4,
            0.0,
        );
        let line = |a, b, n| Over::Line([a, b], n);
        let overs = [
            ("the whole frame", Over::Zone(None)),
            ("a pixel", zone(rect(3.0, 3.0, 4.0, 4.0))),
            ("a zone", zone(rect(4.0, 4.0, w / 2.0, h / 2.0))),
            (
                "a zone past the edge",
                zone(rect(w - 5.0, h - 5.0, w + 9.0, h + 9.0)),
            ),
            ("a zone of 2 x 1", zone(rect(4.0, 4.0, 6.0, 5.0))),
            ("a turned zone", Over::Zone(Some(turned))),
            ("a line", line([0.0, 0.0], [w - 1.0, h - 1.0], w as usize)),
            ("a line of 2 samples", line([2.0, 2.0], [3.0, 2.0], 2)),
            (
                "a line off the image",
                line([-9.0, 5.0], [w + 9.0, 5.0], w as usize + 18),
            ),
        ];
        for (what, over) in overs {
            let began = Instant::now();
            let v = m
                .measure(f, &over)
                .map_err(|e| format!("{what}, {name}: {e}"))?;
            let took = began.elapsed();
            let c = m.curve(f, &over);
            let c = c.map_err(|e| format!("the curve of {what}, {name}: {e}"))?;
            let drawn = c.as_ref().map_or(String::new(), |c| {
                format!(", a curve of {} points", c.values.len())
            });
            if v.iter().any(|v| !v.is_nan()) || c.is_some() {
                println!("{name}, {what}: {v:.4?}{drawn}, in {took:?}");
            }
            first.push((f, over, v, c));
        }
    }
    if first
        .iter()
        .all(|(_, _, v, _)| v.iter().all(|v| v.is_nan()))
    {
        return Err("not one value on any probe".into());
    }
    // Bit for bit, so a NaN is itself.
    let bits = |v: &[f64]| v.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    let curve = |c: &Option<Curve>| {
        let of = |c: &Curve| (c.values.iter().map(|v| v.to_bits()).collect(), c.end);
        c.as_ref().map(of) as Option<(Vec<u32>, f32)>
    };
    side_by_side(|t| {
        for k in 0..first.len() {
            let (f, over, v, c) = &first[(k + t * 5) % first.len()];
            if bits(&m.measure(f, over)?) != bits(v) || curve(&m.curve(f, over)?) != curve(c) {
                return Err("measured twice, not the same".into());
            }
        }
        Ok(())
    })?;
    println!("same values from 4 threads at once");
    Ok(())
}

/// `job` from 4 threads at once, given its rank.
fn side_by_side(job: impl Fn(usize) -> Result<(), String> + Sync) -> Result<(), String> {
    std::thread::scope(|s| {
        let job = &job;
        let jobs: Vec<_> = (0..4).map(|t| s.spawn(move || job(t))).collect();
        jobs.into_iter()
            .try_for_each(|j| j.join().map_err(|_| "a thread panicked".to_string())?)
    })
}

/// Ask for the DAI of the media among `files`, the others being named as `--dai`
/// does — twice, and from several threads at once — and compare.
fn check_dai(id: PluginId, files: &[PathBuf]) -> Result<(), String> {
    let is_media = |f: &PathBuf| crate::media::Format::of(f).is_some();
    let (media, named): (Vec<PathBuf>, Vec<PathBuf>) = files.iter().cloned().partition(is_media);
    if media.is_empty() {
        return Err("DAI is a media's: give its FILE too".into());
    }
    let sequence = media.len() > 1 || crate::media::load(&media[0]).is_ok_and(|m| m.is_sequence());
    let ask = || super::dai::ask(id.get(), &media, &named, sequence);
    let began = Instant::now();
    let Some(t) = ask()? else {
        println!(
            "declined in {:?}: cim would look by itself",
            began.elapsed()
        );
        return Ok(());
    };
    println!(
        "{} columns of {} rows in {:?}",
        t.columns.len(),
        t.rows.len(),
        began.elapsed()
    );
    for (c, name) in t.columns.iter().enumerate() {
        let count = |f: &dyn Fn(usize) -> bool| (0..t.rows.len()).filter(|&r| f(r)).count();
        let empty = count(&|r| t.rows[r][c] == Value::Empty);
        let filled = count(&|r| t.filled(r, c));
        let unit = match t.time {
            Some((k, ns)) if k == c => format!(", the time ({ns} ns a unit)"),
            _ => String::new(),
        };
        println!(
            "column {name:?}: {empty} empty, {filled} worked out, first {:?}{unit}",
            t.rows[0][c]
        );
    }
    side_by_side(|_| match ask()? {
        // As text: a NaN is itself.
        Some(u) if format!("{u:?}") == format!("{t:?}") => Ok(()),
        _ => Err("asked twice, not the same table".to_string()),
    })?;
    println!("same table from 4 threads at once");
    Ok(())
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
        side_by_side(|t| {
            let mut r = FormatReader::open(id, file).map_err(text)?;
            for i in 0..picks.len() {
                let i = (i + t) % picks.len();
                same(picks[i], &first[i], &r.decode(picks[i]).map_err(text)?)?;
            }
            Ok(())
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
