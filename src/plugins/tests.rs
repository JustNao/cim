//! The loader against real libraries (the examples, built by the test run) and
//! against tables a plugin should never give.

use std::path::Path;

use cim_plugin::abi;

use super::*;
use crate::media::{self, DecodeReq, Format, Media, Samples};
use crate::testutil::{example_plugins, fixture_dir, write_cimraw, write_vmap};

fn manifest(dir: &Path, text: &str) {
    std::fs::write(dir.join("plugin.json"), text).unwrap();
}

/// A plugin's sequence opens as a media, decodes on the pool's terms and gives
/// the file's own samples; its extension is a format like cim's own.
#[test]
fn a_plugin_s_format_opens_and_decodes() {
    example_plugins();
    let path = fixture_dir("cimraw").join("seq.CIMRAW");
    write_cimraw(&path, [6, 4], 5, None);
    let Some(Format::Plugin { id, sequence: true }) = Format::of(&path) else {
        panic!("not the plugin's: {:?}", Format::of(&path));
    };
    assert!(media::video_exts().contains(&"cimraw".to_string()));

    let m = media::load_ready(&path).unwrap();
    assert!(matches!(m, Media::Plugin(_)));
    assert_eq!((m.frame_count(), m.size(), m.at_end()), (5, [6, 4], true));
    assert!(m.hi_depth() && m.is_sequence() && !m.is_video());
    assert!(m.resident(0).is_some());
    assert!(m.decode_job(5).is_none() && m.probe_job(5).is_none());
    let Some(DecodeReq::Plugin { frame, serial, .. }) = m.decode_job(3) else {
        panic!("not a plugin job");
    };
    assert_eq!((frame, serial), (3, false));

    let mut r = FormatReader::open(id, &path).unwrap();
    let f = r.decode(3).unwrap().unwrap();
    let Samples::U16(v) = &f.samples else {
        panic!("not u16")
    };
    assert_eq!((v[0], v[23]), (3000, 3023));
    assert!(r.decode(5).unwrap().is_none(), "past the end");
    assert!(matches!(id.get().state(), State::Loaded));
}

#[test]
fn a_file_the_plugin_refuses_says_why() {
    example_plugins();
    let path = fixture_dir("cimraw_bad").join("bad.cimraw");
    std::fs::write(&path, "something else\n").unwrap();
    let why = format!("{:#}", media::load(&path).err().expect("refused"));
    assert!(why.contains("format-raw") && why.contains("not a CIMRAW file"));
    // Cut short: the header reads, a frame doesn't.
    write_cimraw(&path, [6, 4], 5, None);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 20]).unwrap();
    let Some(Format::Plugin { id, .. }) = Format::of(&path) else {
        panic!()
    };
    let mut r = FormatReader::open(id, &path).unwrap();
    assert!(r.decode(4).is_err());
    assert!(r.decode(3).unwrap().is_some(), "the others still decode");
}

#[test]
fn the_check_passes_a_good_file_and_fails_a_bad_one() {
    let dir = example_plugins().join("format-raw");
    let path = fixture_dir("cimraw_check").join("a.cimraw");
    write_cimraw(&path, [8, 8], 12, Some(&[0; 12]));
    assert_eq!(check(&[dir.clone(), path.clone()]), 0);
    write_cimraw(&path, [8, 8], 2, Some(&[5, 4]));
    assert_eq!(check(&[dir.clone(), path]), 1, "times going backwards");
    assert_eq!(check(&[dir.join("nowhere")]), 1);
    assert_eq!(check(&[]), 2);
}

/// Whatever is wrong with a plugin, it is only refused, with a reason.
#[test]
fn a_bad_plugin_is_refused_and_no_more() {
    let refused = |text: &str, lib: Option<&[u8]>| {
        let dir = fixture_dir("bad_plugin");
        manifest(&dir, text);
        if let Some(b) = lib {
            std::fs::write(dir.join("lib.bin"), b).unwrap();
        }
        let id = add_beside(&dir);
        match id.get().api() {
            Ok(_) => panic!("accepted: {text}"),
            Err(why) => assert!(!why.is_empty(), "{text}"),
        }
        assert!(matches!(id.get().state(), State::Failed(_)));
    };
    refused("not json", None);
    refused(
        r#"{"name": "x", "abi": 9999, "library": "lib.bin"}"#,
        Some(b"x"),
    );
    refused(r#"{"name": "x", "abi": 0, "library": "lib.bin"}"#, None);
    refused(
        r#"{"name": "x", "abi": 0, "library": {"plan9": "lib.bin"}}"#,
        None,
    );
    refused(
        r#"{"name": "x", "abi": 0, "library": "lib.bin"}"#,
        Some(b"not a library"),
    );
    // Only what its own folder holds.
    refused(r#"{"name": "x", "abi": 0, "library": "../lib.bin"}"#, None);
}

/// A table of another ABI, and one shorter than ours (an older plugin): the
/// first refused, the second read as far as it goes.
#[test]
fn a_table_is_read_within_its_age() {
    let mut t = abi::PluginApi::EMPTY;
    t.abi = abi::ABI_VERSION + 1;
    assert!(unsafe { library::api_of(&t) }.is_err());
    assert!(unsafe { library::api_of(std::ptr::null()) }.is_err());
    let mut t = abi::PluginApi::EMPTY;
    t.format = std::ptr::without_provenance(8); // past its size: never followed
    t.size = std::mem::offset_of!(abi::PluginApi, format);
    assert!(unsafe { library::api_of(&t) }.unwrap().format.is_none());
}

/// A marker no running cim holds is a load that never returned: its plugin
/// stays off until switched on again, which forgets it.
#[test]
fn a_plugin_that_crashed_cim_stays_off() {
    let dir = library::dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let left = dir.join("crasher.1234.loading");
    std::fs::write(&left, "").unwrap();
    let held_path = dir.join("busy.1235.loading");
    let held = std::fs::File::create(&held_path).unwrap();
    held.lock().unwrap();
    let crashed = library::crashed();
    assert!(crashed.contains(&"crasher".to_string()));
    assert!(!crashed.contains(&"busy".to_string()), "another cim's");
    drop(held);
    let _ = std::fs::remove_file(held_path);

    let home = fixture_dir("crasher");
    manifest(
        &home,
        r#"{"name": "crasher", "abi": 0, "library": "lib.bin", "images": [".CRSH"]}"#,
    );
    std::fs::write(home.join("lib.bin"), "x").unwrap();
    let id = add(&home, &[], &crashed);
    assert!(matches!(id.get().state(), State::Crashed));
    assert!(format_for("crsh").is_none(), "off");
    let file = home.join("a.crsh");
    std::fs::write(&file, "x").unwrap();
    let why = format!("{:#}", media::load(&file).err().expect("off"));
    assert!(why.contains("crasher"), "says whose file it is: {why}");
    id.get().set_on(true);
    assert_eq!(format_for("crsh"), Some((id, false)));
    assert!(!left.exists(), "forgotten");
    id.get().set_on(false);
    assert!(format_for("crsh").is_none());
}

/// A layer's file opens with its plugin, its options as declared, and a frame is
/// drawn as it is seen: the arrows thinned out by the zoom, in place.
#[test]
fn a_plugin_s_layer_loads_and_draws() {
    example_plugins();
    let path = fixture_dir("vmap").join("flow.vmap");
    write_vmap(&path, [16, 8], 4, 2, |k, x, _| match x {
        3 => [f32::NAN, 0.0],
        _ => [1.0 + k as f32, 2.0],
    });
    assert!(draws(&path) && !draws(&path.with_extension("csv")));
    let id = layer_for(path.parent().unwrap()).expect("a folder of them");
    assert_eq!(Some(id), layer_for(&path));
    let l = PluginLayer::open(id, &path).unwrap();
    assert!(l.waits);
    let mut values: Vec<f64> = l.options.iter().map(|o| o.default).collect();
    let spacing = l.options.iter().position(|o| o.key == "spacing").unwrap();
    assert_eq!(l.options[spacing].kind, OptionKind::Number(8.0, 100.0));
    assert_eq!(l.options[spacing].clamp(500.0), 100.0);

    let at = |frame| FrameAt { frame, image: None };
    let arrows = |frame, scale, values: &[f64]| -> Vec<cim_plugin::Line> {
        let view = View {
            area: [0.0, 0.0, 64.0, 32.0],
            scale,
            pixels: 1.0,
        };
        let d = l.draw(&at(frame), &view, values).unwrap().unwrap();
        d.marks
            .iter()
            .flat_map(|m| match m {
                Mark::Lines(l) => l.clone(),
                _ => Vec::new(),
            })
            .collect()
    };
    // Zoomed in: every vector but the column without any.
    let all = arrows(1, 10.0, &values);
    assert_eq!(all.len(), 15 * 8);
    assert_eq!((all[0].a, all[0].b), ([2.0, 2.0], [4.0, 4.0]));
    // Further out, or wider apart: fewer, 24 points from one another.
    assert_eq!(arrows(1, 3.0, &values).len(), 8 * 4);
    values[spacing] = 48.0;
    assert_eq!(arrows(1, 3.0, &values).len(), 4 * 2);
    assert!(l.draw(&at(2), &VIEW, &values).unwrap().is_none());

    let text = l.value(&at(0), [2.0, 2.0], &values).unwrap().unwrap();
    assert!(text.starts_with("dx 1.00  dy 2.00"), "{text}");
    assert!(l.value(&at(0), [13.0, 2.0], &values).unwrap().is_none());

    let dir = example_plugins().join("layer-vectors");
    assert_eq!(check(&[dir, path.clone()]), 0);
    std::fs::write(&path, "nothing\n").unwrap();
    let why = PluginLayer::open(id, &path).err().unwrap();
    assert!(why.contains("not a VMAP file"), "{why}");
}

/// A plugin's DAI: the csv beside a media joined by time at half its rate, the
/// cells in between marked, and cim's own lookup for what the plugin declines.
#[test]
fn a_plugin_s_dai_is_a_row_per_frame() {
    use crate::dai::Value;
    example_plugins();
    let dir = fixture_dir("dai_join");
    let tif = dir.join("seq.tif");
    crate::testutil::write_multipage_tiff_u16(&tif, &[[8, 8]; 4]);
    let frames = dir.join("seq.csv");
    std::fs::write(&frames, "time;n\n0,00;0\n0,02;1\n0,04;2\n0,06;3\n").unwrap();
    let ask = |named: &[PathBuf]| dai_table(std::slice::from_ref(&tif), named, true);
    assert!(ask(&[]).0.is_none(), "declined: nothing to join");

    let sensors = dir.join("seq_sensors.csv");
    let text = "time;camRotation;state\n0,00;1,0;a\n0,04;2,0;b\n";
    std::fs::write(&sensors, text).unwrap();
    let (t, errors) = ask(&[]);
    let t = t.expect("a table");
    assert!(errors.is_empty());
    assert_eq!(t.columns, ["time", "n", "camRotation", "state"]);
    assert_eq!(t.time, Some((0, 1e9)));
    assert_eq!(t.rows.len(), 4);
    assert_eq!(t.rows[1][2], Value::Float(1.5));
    assert_eq!(t.rows[1][3], Value::Text("a".into()));
    assert_eq!(t.rows[3][2], Value::Empty, "past the last one");
    let marked: Vec<_> = (0..16).filter(|k| t.filled(k / 4, k % 4)).collect();
    assert_eq!(marked, [6, 7]);

    // Named: the same join, or why not.
    let named = [frames.clone(), sensors.clone()];
    assert_eq!(ask(&named).0.unwrap().rows, t.rows);
    assert!(ask(&named[..1]).0.is_none(), "one file is cim's to read");
    let check_args = |files: &[&PathBuf]| {
        let mut args = vec![example_plugins().join("dai-join")];
        args.extend(files.iter().map(|f| f.to_path_buf()));
        check(&args)
    };
    assert_eq!(check_args(&[&tif]), 0);
    assert_eq!(check_args(&[&tif, &frames, &sensors]), 0);
    assert_eq!(check_args(&[&frames]), 1, "no media");
    std::fs::write(&sensors, "clock;v\n0;1\n").unwrap();
    let (t, errors) = ask(&named);
    assert!(t.is_none());
    assert!(errors[0].contains("dai-join") && errors[0].contains("no time column"));
}

/// A plugin measures what cim does: a zone where it is in the frame, a turned one
/// without its corners, a line's samples; nothing where it says it doesn't.
#[test]
fn a_plugin_measures_what_a_probe_covers() {
    use crate::media::{FrameData, Zone};
    use eframe::egui::{Pos2, Rect};
    example_plugins();
    let (list, _) = measures();
    let m = list
        .iter()
        .find(|m| m.name() == "measure-sharpness")
        .expect("the example");
    assert_eq!(m.values.len(), 2);
    assert!(m.curve.is_some() && !m.takes(abi::PROBE_PIXEL));
    // A step of 5 a pixel on the left half, 9 on the right.
    let level = |x: usize| if x < 32 { x * 5 } else { 160 + (x - 32) * 9 };
    let samples = (0..64 * 40).map(|k| level(k % 64) as u16).collect();
    let f = FrameData::new([64, 40], 1, Samples::U16(samples));
    let rect = |x0, y0, x1, y1| Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
    let zone = |r| Over::Zone(Some(Zone::plain(r)));
    let of = |over| m.measure(&f, &over).unwrap();
    assert_eq!(of(zone(rect(2.0, 2.0, 20.0, 12.0))), [5.0, 5.0]);
    assert_eq!(of(zone(rect(40.0, 2.0, 99.0, 99.0))), [9.0, 9.0], "cut");
    let turned = Zone::composed(rect(6.0, 12.0, 24.0, 28.0), Default::default(), 0.5, 0.0);
    let v = of(Over::Zone(Some(turned)));
    assert!(v[0] == 5.0 || v[0] == 9.0, "one half only: {v:?}");
    assert_eq!(of(Over::Line([[0.0, 3.0], [20.0, 3.0]], 21)), [5.0, 5.0]);
    let off = of(Over::Line([[-9.0, 3.0], [10.0, 3.0]], 20));
    assert_eq!(off, [5.0, 5.0], "the samples off the image left out");
    assert!(of(zone(rect(3.0, 3.0, 4.0, 4.0)))[0].is_nan(), "a pixel");
    assert!(of(zone(rect(90.0, 3.0, 99.0, 9.0)))[0].is_nan(), "outside");
    let mean = of(Over::Zone(None))[0];
    assert!(mean > 6.5 && mean < 7.5, "{mean}");
    let c = m.curve(&f, &Over::Zone(None)).unwrap().unwrap();
    assert_eq!(c.end, 9.0);
    assert!((c.values.iter().sum::<f32>() - 100.0).abs() < 1e-2);

    let png = fixture_dir("measure_check").join("a.png");
    image::GrayImage::from_fn(80, 60, |x, y| image::Luma([(x * y % 256) as u8]))
        .save(&png)
        .unwrap();
    let dir = example_plugins().join("measure-sharpness");
    assert_eq!(check(std::slice::from_ref(&dir)), 0);
    assert_eq!(check(&[dir, png]), 0);
}

const VIEW: View = View {
    area: [0.0, 0.0, 8.0, 8.0],
    scale: 1.0,
    pixels: 1.0,
};
