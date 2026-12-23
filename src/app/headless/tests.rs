//! The headless suite: the app driven windowless through `CimApp::frame`
//! (playback, statistics, docking, the rail, export fit and parity).

use super::*;
use crate::app::probe::{ProbeKind, ProbeTab};
use crate::testutil;

/// Wait for the statistics asked of the stats worker to land, and install
/// them (what the next update's `pump_stats` would do).
fn wait_stats(app: &mut CimApp) {
    let from = Instant::now();
    while app.work.stats.in_flight_where(|_| true) > 0 {
        assert!(from.elapsed() < Duration::from_secs(10), "stats stalled");
        std::thread::sleep(Duration::from_millis(1));
        app.pump_stats();
    }
    app.pump_stats();
}

/// The composited still `app`'s export would write, built inside a pass.
fn still(screen: &Screen, app: &mut CimApp) -> (usize, usize, Vec<u8>) {
    let mut out = None;
    screen.pass(app, |app, ctx| {
        let mut plan = app.build_export_plan(ctx).expect("an export plan");
        plan.start = app.shared_frame;
        plan.total = 1;
        out = Some((plan.out_w, plan.out_h, plan.compose(0)));
    });
    out.unwrap()
}

/// The export panel's **Command** replays to the same pixels: a session
/// driven like the window (chrome shown, its own config) composes an
/// export, and its command — run windowless, under a *different* saved
/// configuration — composes it again, byte for byte. This is the whole
/// promise of the button (§10's parity rule, across a process boundary).
#[test]
fn export_command_replays_to_the_same_pixels() {
    let dir = testutil::fixture_dir("headless_replay");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[96, 64], [96, 64], [96, 64]]);
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let inputs = vec![
        cli::Input::Single(tif.clone()),
        cli::Input::Single(pngs[0].clone()),
    ];

    // The live session: a 900×600 area with its chrome, at 1.25 ppp.
    let live = Screen::new((900.0, 600.0, 1.25), 1.0);
    let mut a = CimApp::with_context(
        &live.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    a.headless = true; // no config autosave from a test
    assert!(live.prepare(&mut a, false));
    // Move off the defaults: zoom/pan, a rotation, a crop, a frame, labels.
    a.shared_view.zoom = 2.37;
    a.shared_view.center = Vec2::new(41.3, 29.7);
    a.shared_view.needs_fit = false;
    a.panes[1].sync_geometry = false;
    a.panes[1].rotation = 17.0;
    a.panes[1].flip = [true, false];
    a.shared_frame = 2;
    a.pending_seek = Some(2);
    a.export.mode = Mode::Grid;
    a.export.out_height = 300;
    a.config.max_columns = 2;
    a.config.export.labels_on = true;
    a.config.export.label_style.anchor = crate::export::LabelAnchor::TopRight;
    assert!(live.prepare(&mut a, false));
    a.export.name = dir.join("out.png").display().to_string();
    let expected = still(&live, &mut a);

    // Crop it too (the other geometry path), and compare both.
    let cropped = |a: &mut CimApp| {
        a.export.region = Some(Rect::from_min_size(
            Pos2::new(10.0, 7.0),
            Vec2::new(50.0, 31.0),
        ));
        a.export.local = true;
        let _ = live.prepare(a, false);
        still(&live, a)
    };
    let cmd_full = a.export_command().expect("a command");
    let expected_crop = cropped(&mut a);
    let cmd_crop = a.export_command().expect("a command");

    for (cmd, want) in [(cmd_full, expected), (cmd_crop, expected_crop)] {
        let args = cli::split_command(&cmd).into_iter().skip(1).collect();
        let cli::Cli::Run { inputs, view } = cli::parse(args) else {
            panic!("the command parses");
        };
        assert!(view.export.output.is_some(), "{cmd}");
        // A different saved configuration on the replaying machine.
        let mut config = Config {
            max_columns: 5,
            ..Config::default()
        };
        config.export.labels_on = false;
        config.export.label_style.size_px = 40.0;
        let replay = Screen::new(view.export.canvas.unwrap(), config.ui_scale);
        let mut b = CimApp::with_context(&replay.ctx, config, Preload::start(inputs), view);
        b.headless = true;
        b.show_chrome = false;
        assert!(replay.prepare(&mut b, false));
        let got = still(&replay, &mut b);
        assert_eq!((got.0, got.1), (want.0, want.1), "{cmd}");
        assert!(got.2 == want.2, "replayed pixels differ: {cmd}");
    }
}

/// An `--export-frames` range reaching past what discovery has found so far
/// is discovered, not cut down to it: `10,199` used to read as complete as
/// soon as frame 10 was known and export that frame alone. LZW pages, so
/// the background offset scan can't measure the length up front.
#[test]
fn an_export_range_past_the_frontier_is_discovered() {
    let dir = testutil::fixture_dir("headless_range");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16_lzw(&tif, &[[16, 8]; 40]);
    let mut view = cli::ViewState::default();
    view.export.range = Some(Some((3, 30)));
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        view,
    );
    app.headless = true;
    app.show_chrome = false;
    while app.panes.is_empty() {
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.timeline_len() <= 30, "the length is still undiscovered");
    assert!(app.export_range_incomplete());
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.export_frames(), (3, 30));
}

/// The toolbar's DAI note waits out `DAI_NOTE_DELAY` (a lookup that lands
/// at once never flashes it), then names the media until the lookup lands.
#[test]
fn the_dai_note_shows_only_for_a_slow_lookup() {
    let dir = testutil::fixture_dir("dai_note");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[8, 8]; 2]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let note = |app: &mut CimApp| {
        let mut out = None;
        screen.pass(app, |app, ctx| out = Some(app.dai_loading_note(ctx)));
        out.unwrap()
    };
    assert_eq!(note(&mut app), None, "no lookup in flight");
    let id = app.panes[0].id;
    app.work.dai.hold(id); // a lookup that never lands
    assert_eq!(note(&mut app), None, "not before the delay");
    // Wind the wait's start back past the delay, rather than sleeping it out.
    app.dai_wait_since = app.dai_wait_since.map(|t| t - DAI_NOTE_DELAY - 0.05);
    let shown = note(&mut app).expect("shown once the lookup is slow");
    assert!(shown.contains("seq.tif"), "{shown}");
    app.work.dai.cancel(id);
    assert_eq!(note(&mut app), None, "gone once it lands");
}

/// Scaling a pane onto its Control replaces its frames, so it goes through
/// the one `frames_changed` teardown: the data generation moves (rejecting
/// renders and decodes still in flight for the old size), the stats and
/// histogram go, and the pane settles at the Control's size.
#[test]
fn a_scale_change_tears_down_what_the_old_frames_built() {
    let dir = testutil::fixture_dir("scale_teardown");
    let big = dir.join("big.tif");
    let small = dir.join("small.tif");
    testutil::write_multipage_tiff_u16(&big, &[[32, 16]; 2]);
    testutil::write_multipage_tiff_u16(&small, &[[16, 8]; 2]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(big), cli::Input::Single(small)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.control, 0);
    let gen = app.panes[1].render_gen;
    app.panes[1].scale = true;
    assert!(screen.prepare(&mut app, false));
    assert_ne!(app.panes[1].render_gen, gen, "the generation moved");
    assert_eq!(app.disp_size(1), [32, 16], "now at the Control's size");
    assert_eq!(
        app.panes[1].tex.front.as_ref().map(|t| t.size),
        Some([32, 16])
    );
}

/// A Sub pane's fill computes every frame whose inputs are in memory, and
/// keeps doing so as more of them land — the fill skips itself while nothing
/// in memory moves, so a frame that arrives after a complete pass must still
/// count as a move.
#[test]
fn a_binary_pane_fills_as_its_inputs_land() {
    let dir = testutil::fixture_dir("binary_fill");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[16, 8]; 6]);
    let png = testutil::write_png_run(&dir, 1, 16, 8);
    let inputs = vec![
        cli::Input::Single(tif),
        cli::Input::Single(png[0].clone()),
        cli::Input::Compute {
            kind: crate::media::Reduce::Sub,
            a: 0,
            b: Some(1),
            surface: None,
            fft: Default::default(),
            div: Default::default(),
        },
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let before = app.panes[2].media.resident_count();
    assert!(before < 6, "only what was shown so far: {before}");
    app.load_all();
    let from = Instant::now();
    while app.panes[2].media.resident_count() < 6 {
        assert!(from.elapsed() < Duration::from_secs(10), "the fill stalled");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.panes[2].media.frame_count(), 6);
}

/// A Compute pane turns with its sources' DAI camera rotation: the first
/// input that has one (A, else B), read at the frame it shows for the
/// result's frame. An FFT never does — its pixels are frequencies.
#[test]
fn compute_panes_take_their_sources_dai_rotation() {
    let dir = testutil::fixture_dir("compute_dai");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[16, 8]; 4]);
    let png = testutil::write_png_run(&dir, 1, 16, 8);
    let csv = dir.join("rot.csv");
    std::fs::write(&csv, "frame;camRotation\n0;0.1\n1;0.2\n2;0.3\n3;0.4\n").unwrap();
    let compute = |kind, a, b| cli::Input::Compute {
        kind,
        a,
        b,
        surface: None,
        fft: Default::default(),
        div: Default::default(),
    };
    use crate::media::Reduce;
    let inputs = vec![
        cli::Input::Single(tif.clone()),
        cli::Input::Single(png[0].clone()),
        compute(Reduce::Sub, 0, Some(1)),
        compute(Reduce::Add, 1, Some(0)),
        compute(Reduce::Fft, 0, None),
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.panes[0].dai = crate::dai::load_file(&csv, &[tif])
        .dai
        .map(std::sync::Arc::new);
    assert!(app.has_dai_rotation(0) && !app.has_dai_rotation(1));
    for k in 0..4 {
        let want = app.dai_rotation_at(0, k);
        assert!((want - (0.1 * (k + 1) as f32).to_degrees()).abs() < 1e-3);
        assert_eq!(app.dai_rotation_at(2, k), want, "A has it: frame {k}");
        assert_eq!(app.dai_rotation_at(3, k), want, "only B has it: frame {k}");
        assert_eq!(app.dai_rotation_at(4, k), 0.0, "an FFT never turns");
    }
    assert!(app.has_dai_rotation(2) && app.has_dai_rotation(3));
    assert!(!app.has_dai_rotation(4));
    // The export reads the same angles, frame by frame.
    let track = app.dai_rotation_track(2);
    assert_eq!(track.len(), 4);
    assert!((track[2] - 0.3).abs() < 1e-6);
    assert!(app.dai_rotation_track(4).is_empty());
    app.panes[2].dai_rotate = false;
    assert_eq!(app.dai_rotation(2), 0.0);
}

/// The rotation column picked beside "with DAI" replaces the default one
/// — for the pane and its export — while the DAI has it; it isn't in the
/// view command.
#[test]
fn a_picked_dai_column_turns_the_pane() {
    let dir = testutil::fixture_dir("dai_column");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[16, 8]; 2]);
    let csv = dir.join("rot.csv");
    std::fs::write(&csv, "camRotation;yaw, deg\n0.1;1\n0.2;2\n").unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif.clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.panes[0].dai = crate::dai::load_file(&csv, &[tif])
        .dai
        .map(std::sync::Arc::new);
    let deg = |r: f32| r.to_degrees();
    assert!((app.dai_rotation_at(0, 1) - deg(0.2)).abs() < 1e-3);
    assert_eq!(app.dai_rotation_columns(0), ["camRotation", "yaw, deg"]);
    app.panes[0].dai_column = Some("yaw, deg".into());
    assert!((app.dai_rotation_at(0, 1) - deg(2.0)).abs() < 1e-3);
    assert!((app.dai_rotation_track(0)[0] - 1.0).abs() < 1e-6);

    assert!(!app.view_command().contains("yaw"));
    // A column this DAI lacks: the default again.
    app.panes[0].dai_column = Some("gone".into());
    assert!((app.dai_rotation_at(0, 1) - deg(0.2)).abs() < 1e-3);
}

/// An FFT pane is a generated sequence like Sub's: every frame of its
/// source gets its spectrum (`fft::fft_frame`, the same frame bit for bit),
/// one channel at the source's size, and the view command round-trips it.
#[test]
fn an_fft_pane_fills_with_each_frames_spectrum() {
    let dir = testutil::fixture_dir("fft_fill");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[12, 6]; 4]);
    let inputs = vec![
        cli::Input::Single(tif),
        cli::Input::Compute {
            kind: crate::media::Reduce::Fft,
            a: 0,
            b: None,
            surface: None,
            fft: Default::default(),
            div: Default::default(),
        },
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let from = Instant::now();
    while app.panes[1].media.resident_count() < 4 {
        assert!(from.elapsed() < Duration::from_secs(10), "the fill stalled");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.panes[1].media.frame_count(), 4);
    for k in 0..4 {
        let src = app.panes[0].media.resident(k).expect("source frame");
        let got = app.panes[1].media.resident(k).expect("fft frame");
        let want = crate::fft::fft_frame(&src, Default::default());
        assert_eq!((got.size, got.channels), ([12, 6], 1));
        let (crate::media::Samples::F32(g), crate::media::Samples::F32(w)) =
            (&got.samples, &want.samples)
        else {
            panic!("an FFT frame is f32");
        };
        assert!(g.iter().zip(w).all(|(x, y)| x.to_bits() == y.to_bits()));
    }
    let token = app.compute_token(&app.panes[1]).expect("token");
    assert_eq!(token, "compute:fft:0");

    // The Domain button: the sequence is rebuilt, each frame now the
    // domain colouring (RGB), and the view rides in the token.
    app.panes[1].compute.as_mut().unwrap().fft = crate::fft::FftView::Domain;
    let from = Instant::now();
    while app.panes[1]
        .media
        .resident(3)
        .is_none_or(|f| f.channels != 3)
        || app.panes[1].media.resident_count() < 4
    {
        assert!(
            from.elapsed() < Duration::from_secs(10),
            "the refill stalled"
        );
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    for k in 0..4 {
        let src = app.panes[0].media.resident(k).expect("source frame");
        let got = app.panes[1].media.resident(k).expect("fft frame");
        let want = crate::fft::fft_frame(&src, crate::fft::FftView::Domain);
        assert_eq!((got.size, got.channels), ([12, 6], 3));
        let (crate::media::Samples::F32(g), crate::media::Samples::F32(w)) =
            (&got.samples, &want.samples)
        else {
            panic!("an FFT frame is f32");
        };
        assert!(g.iter().zip(w).all(|(x, y)| x.to_bits() == y.to_bits()));
    }
    let token = app.compute_token(&app.panes[1]).expect("token");
    assert_eq!(token, "compute:fft:0:domain");
    assert!(app.panes[1].media.name().starts_with("FFT Domain"));
}

/// A Divide pane is a generated sequence of its source's frames divided:
/// by a power of two, a u16 stack stays u16, shifted; the view command
/// round-trips the divisor.
#[test]
fn a_divide_pane_fills_with_each_frame_divided() {
    let dir = testutil::fixture_dir("divide_fill");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[12, 6]; 3]);
    let inputs = vec![
        cli::Input::Single(tif),
        cli::Input::Compute {
            kind: crate::media::Reduce::Divide,
            a: 0,
            b: None,
            surface: None,
            fft: Default::default(),
            div: crate::media::Divisor::Pow2(2),
        },
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let from = Instant::now();
    while app.panes[1].media.resident_count() < 3 {
        assert!(from.elapsed() < Duration::from_secs(10), "the fill stalled");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    for k in 0..3 {
        let src = app.panes[0].media.resident(k).expect("source frame");
        let got = app.panes[1].media.resident(k).expect("divided frame");
        let (crate::media::Samples::U16(s), crate::media::Samples::F32(g)) =
            (&src.samples, &got.samples)
        else {
            panic!("a u16 frame divided is float");
        };
        assert!(s.iter().zip(g).all(|(x, y)| *x as f32 / 4.0 == *y));
    }
    let token = app.compute_token(&app.panes[1]).expect("token");
    assert_eq!(token, "compute:div:0:p2");
    assert!(app.panes[1].media.name().contains("2^2"));
}

/// A reduction is computed on the Compute worker and lands later; a pane
/// chained on it (FFT of the Mean) waits for it instead of reading its
/// placeholder, then follows each new result — ending on the mean of
/// every frame and that mean's spectrum.
#[test]
fn a_chain_on_an_async_reduction_settles_on_its_result() {
    let dir = testutil::fixture_dir("reduce_chain");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[10, 6]; 4]);
    let inputs = vec![
        cli::Input::Single(tif),
        cli::Input::Compute {
            kind: crate::media::Reduce::Mean,
            a: 0,
            b: None,
            surface: None,
            fft: Default::default(),
            div: Default::default(),
        },
        cli::Input::Compute {
            kind: crate::media::Reduce::Fft,
            a: 1,
            b: None,
            surface: None,
            fft: Default::default(),
            div: Default::default(),
        },
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let f32s = |f: &media::FrameData| match &f.samples {
        crate::media::Samples::F32(v) => v.clone(),
        _ => panic!("a Compute result is f32"),
    };
    let settled = |app: &CimApp| {
        if app.panes[0].media.resident_count() < 4 || !app.work.compute.idle() {
            return false;
        }
        let (Some(mean), Some(spec)) = (
            app.panes[1].media.resident(0),
            app.panes[2].media.resident(0),
        ) else {
            return false;
        };
        let frames: Vec<_> = (0..4)
            .filter_map(|k| app.panes[0].media.resident(k))
            .collect();
        let want = media::reduce_frames(&frames, crate::media::Reduce::Mean).unwrap();
        f32s(&mean) == f32s(&want)
            && f32s(&spec) == f32s(&crate::fft::fft_frame(&mean, Default::default()))
    };
    let from = Instant::now();
    while !settled(&app) {
        assert!(
            from.elapsed() < Duration::from_secs(10),
            "the chain never settled"
        );
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.panes[2].media.resident(0).unwrap().size, [10, 6]);
}

/// A Surface pane (replayed from a view command) builds its surface from
/// the frame its source shows and follows it along the timeline, paints a
/// mesh whose probe is the shared cursor, round-trips its options through
/// the view command, and falls back to its form when the source closes.
#[test]
fn a_surface_pane_follows_its_source_and_round_trips() {
    use crate::surface::{grid_dims, SurfaceOpts};
    let dir = testutil::fixture_dir("surface");
    let tif = dir.join("stack.tif");
    // Pages of different shapes (not just offsets, which normalise away).
    {
        use tiff::encoder::{colortype::Gray16, TiffEncoder};
        let mut file = std::fs::File::create(&tif).unwrap();
        let mut enc = TiffEncoder::new(&mut file).unwrap();
        for k in 0..4u32 {
            let page: Vec<u16> = (0..32 * 16u32)
                .map(|i| (i * (97 + 300 * k) % 60_000) as u16)
                .collect();
            enc.write_image::<Gray16>(32, 16, &page).unwrap();
        }
    }
    let opts = SurfaceOpts::parse("max,centred,g4,az120");
    let inputs = vec![
        cli::Input::Single(tif),
        cli::Input::Compute {
            kind: crate::media::Reduce::Surface,
            a: 0,
            b: None,
            surface: Some(opts),
            fft: Default::default(),
            div: Default::default(),
        },
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let until = |app: &mut CimApp, what: &str, done: &dyn Fn(&CimApp) -> bool| {
        let from = Instant::now();
        while !done(app) {
            assert!(from.elapsed() < Duration::from_secs(10), "{what}");
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    fn sv(app: &CimApp) -> &super::super::surface::SurfaceView {
        &app.panes[1].compute.as_ref().unwrap().surface
    }
    until(&mut app, "the surface was built", &|a| sv(a).mesh.is_some());
    assert!(app.is_surface(1));
    assert_eq!(sv(&app).shown, Some(0));
    assert_eq!(sv(&app).geom().unwrap().dims, grid_dims(32, 16, 4));
    assert!(!sv(&app).mesh.as_ref().unwrap().mesh.is_empty());
    assert!(
        app.pane_texture(1).is_none(),
        "a surface is never a texture"
    );

    // Follow playback: the timeline moves, the surface follows.
    app.shared_frame = 2;
    until(&mut app, "the surface followed", &|a| {
        sv(a).shown == Some(2)
    });

    // The probe is the shared cursor: a point on the surface maps to a
    // source pixel, the same one the pane hands the other panes.
    let m = sv(&app).mesh.as_ref().unwrap();
    let pos = m.projected.pts[m.projected.pts.len() / 2 + 3];
    let ci = app.surface_hover(1, pos).expect("on the surface");
    assert!(ci.x > 0.0 && ci.x < 32.0 && ci.y > 0.0 && ci.y < 16.0);
    let cell = app.panes[1].cell;
    assert_eq!(app.hover_img_pos(1, cell, cell, pos), Some(ci));
    assert_eq!(
        app.hover_img_pos(1, cell, cell, Pos2::new(-9.0, -9.0)),
        None
    );

    // The view command carries the options back.
    let cmd = app.view_command();
    assert!(
        cmd.contains("compute:surface:0:max,centred,g4,az120"),
        "{cmd}"
    );
    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run { inputs, .. } = cli::parse(args) else {
        panic!("the command parses: {cmd}");
    };
    assert!(inputs.iter().any(|i| matches!(
        i,
        cli::Input::Compute { surface: Some(o), .. } if *o == opts
    )));

    // The export draws the current view: the surface pane alone (Single)
    // composes its drawing, the surface exactly where the pane paints it —
    // cut to what it draws (a margin around it), not the whole area.
    app.mode = Mode::Single;
    app.export.mode = Mode::Single;
    app.current = 1;
    screen.pass(&mut app, |_, _| {}); // the pane redraws in its new cell
    let region = app.export_canvas();
    let area = app.last_area;
    assert!(
        area.contains_rect(region) && region.width() < area.width(),
        "{region:?} within {area:?}"
    );
    let inner = region.shrink(11.0);
    let pts = &sv(&app).mesh.as_ref().unwrap().projected.pts;
    assert!(
        pts.iter().all(|p| inner.contains(*p)),
        "every surface point is kept, with its margin"
    );
    let (w, h, out) = still(&screen, &mut app);
    let k = h as f32 / region.height();
    let at = |p: Pos2| {
        let (x, y) = (
            ((p.x - region.min.x) * k) as usize,
            ((p.y - region.min.y) * k) as usize,
        );
        let i = (y.min(h - 1) * w + x.min(w - 1)) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    };
    let bg = [0, 0, 0, 255]; // the export background, not the pane's
    assert_eq!(
        at(region.min + Vec2::splat(1.0)),
        bg,
        "the corner is background"
    );
    let m = sv(&app).mesh.as_ref().unwrap();
    let dims = sv(&app).geom().unwrap().dims;
    // Points well inside the grid: under each, the surface is drawn.
    let mut hits = 0;
    let mut n = 0;
    for gy in 1..dims[1] - 1 {
        for gx in 1..dims[0] - 1 {
            let p = m.projected.pts[gy * dims[0] + gx];
            n += 1;
            let c = at(p);
            if c != bg && c[3] == 255 {
                hits += 1;
            }
        }
    }
    assert!(n > 0 && hits == n, "{hits} of {n} surface points drawn");

    // A video redraws the surface for each frame, from the frame its
    // source shows then — not the one on screen, held.
    let mut frames = Vec::new();
    screen.pass(&mut app, |app, ctx| {
        let mut plan = app.build_export_plan(ctx).expect("an export plan");
        plan.start = 0;
        plan.total = 4;
        frames = (0..4).map(|t| plan.compose(t)).collect();
    });
    assert!(frames[2] == out, "the frame on screen exports as its still");
    assert!(frames[0] != frames[2], "the surface moves with its source");

    // The source closes: the pane shows its form again.
    app.remove_media(0);
    screen.pass(&mut app, |_, _| {});
    let c = app.panes[0].compute.as_ref().unwrap();
    assert!(!c.computed && c.source_id.is_none());
    assert!(!app.is_surface(0));
}

/// Adding a Compute pane keeps the stats region as it was. The new pane
/// is current, and the region's size box (drawn on the current pane)
/// used to clamp the size to its 64×64 placeholder and commit a 1×1 px
/// region there; a pane showing its form now draws no region at all.
#[test]
fn adding_a_compute_pane_keeps_the_stats_region() {
    let pngs = testutil::write_png_run(&testutil::fixture_dir("region_compute"), 1, 160, 120);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let region = Rect::from_min_max(Pos2::new(70.0, 80.0), Pos2::new(150.0, 110.0));
    app.set_stats_region(Some(region));
    screen.pass(&mut app, |_, _| {});
    app.add_compute_pane();
    assert_eq!(app.current, 1);
    assert!(app.shows_compute_form(1));
    for _ in 0..4 {
        screen.pass(&mut app, |_, _| {});
    }
    assert_eq!(app.stats_region, Some(region));
}

/// **Modify** sends a computed pane back to its form with its choices, no
/// longer refreshing itself; pressing Compute again computes the new mode.
#[test]
fn modify_reopens_a_compute_pane_s_form() {
    let pngs = testutil::write_png_run(&testutil::fixture_dir("modify_compute"), 2, 40, 30);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![
        cli::Input::Single(pngs[0].clone()),
        cli::Input::Single(pngs[1].clone()),
    ];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.add_compute_pane();
    let (a, b) = (app.panes[0].id, app.panes[1].id);
    let press = |app: &mut CimApp, kind: Reduce| {
        let c = app.panes[2].compute.as_mut().unwrap();
        (c.kind, c.source_id, c.source_b, c.armed) = (kind, Some(a), Some(b), true);
        app.recompute_pane(2);
    };
    press(&mut app, Reduce::Add);
    for _ in 0..8 {
        screen.pass(&mut app, |_, _| {});
    }
    assert!(!app.shows_compute_form(2));

    app.modify_compute(2);
    let c = app.panes[2].compute.as_ref().unwrap();
    assert!(!c.armed && c.kind == Reduce::Add && c.source_b == Some(b));
    for _ in 0..4 {
        screen.pass(&mut app, |_, _| {});
    }
    assert!(app.shows_compute_form(2), "nothing recomputes it meanwhile");

    press(&mut app, Reduce::Sub);
    for _ in 0..8 {
        screen.pass(&mut app, |_, _| {});
    }
    assert!(!app.shows_compute_form(2));
    assert!(app.pane_name(2).contains('−'), "{}", app.pane_name(2));
}

/// The region's size box on a current pane whose image is smaller than
/// the region shows its size without shrinking it to fit that image.
#[test]
fn a_smaller_current_image_does_not_shrink_the_stats_region() {
    let big = testutil::write_png_run(&testutil::fixture_dir("region_big"), 1, 160, 120);
    let small = testutil::write_png_run(&testutil::fixture_dir("region_small"), 1, 32, 24);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![
        cli::Input::Single(big[0].clone()),
        cli::Input::Single(small[0].clone()),
    ];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let region = Rect::from_min_max(Pos2::new(20.0, 10.0), Pos2::new(150.0, 110.0));
    app.set_stats_region(Some(region));
    app.current = 1;
    for _ in 0..4 {
        screen.pass(&mut app, |_, _| {});
    }
    assert_eq!(app.stats_region, Some(region));
}

/// In a packed grid an image smaller than its slot (a shorter one beside
/// a taller) is centred in it: the background is balanced above and below,
/// not all on one side.
#[test]
fn a_smaller_image_is_centred_in_its_grid_slot() {
    let big = testutil::write_png_run(&testutil::fixture_dir("centre_big"), 1, 96, 64);
    let small = testutil::write_png_run(&testutil::fixture_dir("centre_small"), 1, 48, 32);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![
        cli::Input::Single(big[0].clone()),
        cli::Input::Single(small[0].clone()),
    ];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    app.mode = Mode::Grid;
    app.export.mode = Mode::Grid;
    app.config.max_columns = 2;
    app.export.out_height = 64;
    app.config.export.labels_on = false;
    assert!(screen.prepare(&mut app, false));
    let (w, h, out) = still(&screen, &mut app);
    assert_eq!((w, h), (144, 64));
    let opaque = |x: usize, y: usize| out[(y * w + x) * 4 + 3] != 0;
    let col = 96 + 24; // the middle of the small image's column
    let above = (0..h).take_while(|&y| !opaque(col, y)).count();
    let below = (0..h).rev().take_while(|&y| !opaque(col, y)).count();
    assert_eq!((above, below), (16, 16));
    // Its column is exactly its width: no background beside it.
    assert!((96..w).all(|x| opaque(x, 32)));
    assert!(
        (0..96).all(|x| opaque(x, 0)),
        "the taller image fills its row"
    );
}

/// Every table-driven per-pane flag round-trips through the view command:
/// set off its default on one pane, emitted, replayed into a fresh app, and
/// read back on the same pane — with the tone ones unsyncing it and the
/// `--tsync` they force re-syncing the other.
#[test]
fn pane_flags_round_trip_through_the_view_command() {
    let dir = testutil::fixture_dir("pane_flags");
    let a = dir.join("a.tif");
    let b = dir.join("b.tif");
    testutil::write_multipage_tiff_u16(&a, &[[16, 8]; 2]);
    testutil::write_multipage_tiff_u16(&b, &[[16, 8]; 2]);
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(a.clone()), cli::Input::Single(b.clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app
    };
    let mut live = open(cli::ViewState::default());
    live.panes[1].sync_tone = false;
    for flag in super::super::lifecycle::pane_flag_table() {
        let on = !(flag.get)(&live, 1);
        (flag.set)(&mut live.panes[1], on);
    }
    let want: Vec<bool> = super::super::lifecycle::pane_flag_table()
        .iter()
        .map(|f| (f.get)(&live, 1))
        .collect();
    let cmd = live.view_command();
    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run { view, .. } = cli::parse(args) else {
        panic!("the command parses: {cmd}");
    };
    let replay = open(view);
    let got: Vec<bool> = super::super::lifecycle::pane_flag_table()
        .iter()
        .map(|f| (f.get)(&replay, 1))
        .collect();
    assert_eq!(got, want, "{cmd}");
    assert!(!replay.panes[1].sync_tone, "{cmd}");
    assert!(replay.panes[0].sync_tone, "{cmd}");
}

/// The DAI window's pinned columns replay in their order, with the
/// filter's conditions on them while it is on — any text in a name or a
/// value — and nothing of the preview or of an unpinned column's
/// condition.
#[test]
fn dai_pins_and_filter_round_trip_through_the_view_command() {
    use super::super::dai_filter::{Cond, Mode};
    let dir = testutil::fixture_dir("dai_pins_cmd");
    let a = dir.join("a.tif");
    testutil::write_multipage_tiff_u16(&a, &[[16, 8]; 2]);
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(a.clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app
    };
    let replay = |live: &CimApp| {
        let cmd = live.view_command();
        let args = cli::split_command(&cmd).into_iter().skip(1).collect();
        let cli::Cli::Run { view, .. } = cli::parse(args) else {
            panic!("the command parses: {cmd}");
        };
        (open(view), cmd)
    };
    let mut live = open(cli::ViewState::default());
    let pinned: Vec<String> = vec!["t = \"c\", x".into(), "mode".into(), "z".into()];
    live.dai_panel.columns = pinned.clone();
    live.dai_panel.preview = Some("free".into());
    let range = Cond {
        mode: Mode::Outside,
        lo: "-1,5".into(),
        ..Default::default()
    };
    let picks = Cond {
        values: ["a b".to_string(), "x:y=1".to_string()].into(),
        text: "q r".into(),
        ..Default::default()
    };
    live.dai_filter
        .conds
        .insert(pinned[0].clone(), range.clone());
    live.dai_filter.conds.insert("mode".into(), picks.clone());
    live.dai_filter
        .conds
        .insert("unpinned".into(), range.clone());

    let (got, cmd) = replay(&live);
    assert_eq!(got.dai_panel.columns, pinned, "{cmd}");
    assert_eq!(got.dai_panel.preview, None, "{cmd}");
    let want: std::collections::BTreeMap<_, _> =
        [(pinned[0].clone(), range), ("mode".to_string(), picks)].into();
    assert_eq!(got.dai_filter.conds, want, "{cmd}");
    assert!(!got.dai_filter.off, "{cmd}");

    // Off, the filter is left out; the pins are not.
    live.dai_filter.off = true;
    let (got, cmd) = replay(&live);
    assert!(!cmd.contains("--dai-filter"), "{cmd}");
    assert_eq!(got.dai_panel.columns, pinned, "{cmd}");
    assert!(got.dai_filter.conds.is_empty(), "{cmd}");
}

/// Layer files named on the command line are read on the worker into
/// their panes — every media's, then pane N's — the frame shown picks a
/// sequence csv's rows, and the view command replays the same layers.
#[test]
fn layers_load_and_round_trip_through_the_view_command() {
    let dir = testutil::fixture_dir("layer_cmd");
    let a = dir.join("a.tif");
    let b = dir.join("b.tif");
    testutil::write_multipage_tiff_u16(&a, &[[16, 8]; 2]);
    testutil::write_multipage_tiff_u16(&b, &[[16, 8]; 2]);
    let gt = dir.join("gt.csv");
    std::fs::write(
        &gt,
        "frame,class,cx,cy,w,h\n0,car,4,4,2,2\n1,car,5,4,2,2\n1,bus,9,4,4,2\n",
    )
    .unwrap();
    let pred = dir.join("pred b.csv");
    std::fs::write(&pred, "x,y,dx,dy\n3,3,1,0\n").unwrap();
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(a.clone()), cli::Input::Single(b.clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app
    };
    let view = cli::ViewState {
        layer_files: vec![(None, gt.clone()), (Some(1), pred.clone())],
        ..Default::default()
    };
    let mut live = open(view);
    assert_eq!(live.panes[0].layer_files, std::slice::from_ref(&gt));
    assert_eq!(live.panes[1].layer_files, [gt.clone(), pred.clone()]);
    let count = |app: &CimApp, i: usize, frame: usize| -> usize {
        app.panes[i]
            .layers
            .iter()
            .map(|l| l.items(frame, None, None).count())
            .sum()
    };
    assert_eq!(count(&live, 0, 0), 1);
    assert_eq!(count(&live, 0, 1), 2);
    assert_eq!(count(&live, 1, 1), 3); // the points csv is on every frame

    // How they are shown replays too: a hidden layer, hidden classes (one
    // the items without a class), the score, the vectors, a kind's size, a
    // layer's opacity, the colours.
    live.panes[1].layer_hidden.insert(pred.clone());
    live.panes[1].layer_alpha.insert(gt.clone(), 0.5);
    let onto = dir.join("onto.csv");
    let groups = dir.join("my groups.csv");
    std::fs::write(&onto, "id,name\n1,car\n").unwrap();
    std::fs::write(&groups, "id,group\n1,vehicle\n").unwrap();
    live.set_layer_classes(crate::layers::ClassFiles {
        ontology: Some(onto),
        mapping: Some(groups),
    });
    assert_eq!(live.layer_view.classes, crate::layers::ClassSet::Group);
    live.layer_view = crate::layers::Display {
        hidden: ["bus \"x\"".to_string(), String::new()].into(),
        min_score: 0.25,
        vector_scale: 3.5,
        colour: crate::layers::ColourBy::Object,
        classes: crate::layers::ClassSet::Name,
        ..Default::default()
    };
    live.layer_view.sizes[crate::layers::Kind::Polygon as usize] = 3.0;
    let cmd = live.view_command();
    assert!(
        cmd.contains("--layer ") && cmd.contains("--layer-off "),
        "{cmd}"
    );
    assert!(!cmd.contains("--layers"), "{cmd}");
    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run { view, .. } = cli::parse(args) else {
        panic!("the command parses: {cmd}");
    };
    let replay = open(view);
    assert_eq!(replay.layer_view, live.layer_view, "{cmd}");
    assert_eq!(replay.layer_classes, live.layer_classes, "{cmd}");
    assert_eq!(
        replay.panes[1].layer_hidden, live.panes[1].layer_hidden,
        "{cmd}"
    );
    assert!(replay.panes[0].layer_hidden.is_empty(), "{cmd}");
    assert_eq!(
        replay.panes[1].layer_alpha, live.panes[1].layer_alpha,
        "{cmd}"
    );
    assert!(replay.panes[0].layer_alpha.is_empty(), "{cmd}");
    for i in 0..2 {
        assert_eq!(
            replay.panes[i].layer_files, live.panes[i].layer_files,
            "{cmd}"
        );
        assert_eq!(
            replay.panes[i].layers.len(),
            live.panes[i].layers.len(),
            "{cmd}"
        );
    }
}

/// The export draws a pane's layers where the view does (§10's parity
/// rule, §19): what the layer adds to an exported still is the outline of
/// the frame's box — mapped by the view's own `rot_img_to_screen`, turned
/// or not — in its class colour, and its tag above it; the next frame
/// exports its own box, and a hidden class exports nothing.
#[test]
fn layers_export_where_the_view_draws_them() {
    let dir = testutil::fixture_dir("layer_export");
    let a = dir.join("a.tif");
    testutil::write_multipage_tiff_u16(&a, &[[96, 64]; 2]);
    let gt = dir.join("gt.csv");
    std::fs::write(
        &gt,
        "frame,class,cx,cy,w,h\n0,7,30,36,24,20\n1,7,60,30,24,20\n",
    )
    .unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, gt.clone())],
        ..Default::default()
    };
    let inputs = vec![cli::Input::Single(a.clone())];
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.panes[0].layers.len(), 1);
    app.export.mode = Mode::Single;
    app.export.out_height = 512;
    let col = theme::layer_color(7);

    // The still at timeline frame `t`: its pixels, and where the view puts
    // image point `p` in it.
    let export = |app: &mut CimApp, t: usize| {
        let mut out = None;
        screen.pass(app, |app, ctx| {
            let mut plan = app.build_export_plan(ctx).expect("an export plan");
            plan.start = t;
            plan.total = 1;
            let px = plan.compose(0);
            out = Some((plan.out_w, plan.out_h, plan.region, px));
        });
        out.unwrap()
    };
    let check = |app: &mut CimApp, t: usize, [cx, cy, bw, bh]: [f32; 4]| {
        let (w, h, region, with) = export(app, t);
        app.panes[0].layer_hidden.insert(gt.clone());
        let (_, _, _, without) = export(app, t);
        app.panes[0].layer_hidden.clear();
        let k = h as f32 / region.height();
        let to_out = |x: f32, y: f32| {
            let s = app.rot_img_to_screen(0, Vec2::new(x, y), app.last_area);
            (s - region.min) * k
        };
        let px = |buf: &[u8], x: usize, y: usize| {
            let i = (y * w + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2]]
        };
        let near = |c: [u8; 3]| {
            c.iter()
                .zip(col.to_array())
                .all(|(&a, b)| (a as i32 - b as i32).abs() <= 24)
        };
        // Each edge's middle is drawn in the class colour.
        let (x0, y0, x1, y1) = (cx - bw / 2.0, cy - bh / 2.0, cx + bw / 2.0, cy + bh / 2.0);
        for (x, y) in [(cx, y0), (cx, y1), (x0, cy), (x1, cy)] {
            let o = to_out(x, y);
            let hit = (-2..=2).any(|dy: i32| {
                (-2..=2).any(|dx: i32| {
                    let (x, y) = (o.x as i32 + dx, o.y as i32 + dy);
                    x >= 0
                        && y >= 0
                        && (x as usize) < w
                        && (y as usize) < h
                        && near(px(&with, x as usize, y as usize))
                })
            });
            assert!(
                hit,
                "frame {t}: the edge at image ({x}, {y}) → {o:?} is drawn"
            );
        }
        // Inside the box, and well away from it, the image is untouched.
        for (x, y) in [(cx, cy), (cx + bw, cy + bh)] {
            let o = to_out(x, y);
            let (x, y) = (o.x as usize, o.y as usize);
            assert_eq!(px(&with, x, y), px(&without, x, y), "frame {t}: ({x}, {y})");
        }
        with
    };
    let f0 = check(&mut app, 0, [30.0, 36.0, 24.0, 20.0]);
    check(&mut app, 1, [60.0, 30.0, 24.0, 20.0]);

    // Turned and flipped, the box follows the view's map.
    app.panes[0].sync_geometry = false;
    app.panes[0].rotation = 90.0;
    app.panes[0].flip = [true, false];
    assert!(screen.prepare(&mut app, false));
    check(&mut app, 0, [30.0, 36.0, 24.0, 20.0]);
    app.panes[0].rotation = 0.0;
    app.panes[0].flip = [false, false];
    assert!(screen.prepare(&mut app, false));

    // A hidden class exports as no layer at all.
    app.layer_view.hidden.insert("7".into());
    let (_, _, _, none) = export(&mut app, 0);
    app.panes[0].layer_hidden.insert(gt.clone());
    let (_, _, _, bare) = export(&mut app, 0);
    assert!(none == bare && none != f0);
}

/// Media from a `.txt` list and their layers from another, bound by
/// rank, whatever the names (§19.5.1): line `k` of the layer list goes
/// with line `k` of the media list — a two-page then a three-page TIFF here —
/// its frame column counting from that entry's first frame; and the export
/// draws what the view finds there.
#[test]
fn a_layer_list_follows_the_media_list_by_rank() {
    let dir = testutil::fixture_dir("layer_lists");
    testutil::write_multipage_tiff_u16(&dir.join("a.tif"), &[[32, 24]; 2]);
    testutil::write_multipage_tiff_u16(&dir.join("b.tif"), &[[32, 24]; 3]);
    let media = dir.join("input.txt");
    std::fs::write(&media, "a.tif\nb.tif\n").unwrap();
    std::fs::write(dir.join("det_x.csv"), "frame,cx,cy,w,h\n1,8,8,6,6\n").unwrap();
    std::fs::write(
        dir.join("det_y.csv"),
        "frame,cx,cy,w,h\n0,8,8,6,6\n2,8,8,6,6\n2,20,12,6,6\n",
    )
    .unwrap();
    let list = dir.join("detections.txt");
    std::fs::write(&list, "det_x.csv\ndet_y.csv\n").unwrap();

    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, list.clone())],
        ..Default::default()
    };
    let inputs = cli::inputs_for_path(media.clone());
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let from = Instant::now();
    while app.panes[0].media.frame_count() < 5 || !app.panes[0].media.at_end() {
        assert!(
            from.elapsed() < Duration::from_secs(10),
            "the discovery stalled"
        );
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    let layer = app.panes[0].layers[0].clone();
    assert!(layer.errors.is_empty(), "{:?}", layer.errors);
    let counts: Vec<usize> = (0..5)
        .map(|f| layer.items(f, None, app.layer_entry(0, f, &layer)).count())
        .collect();
    assert_eq!(counts, [0, 1, 1, 0, 2]);

    // The export at frame 4 (b.tif's third page) draws its two boxes.
    app.export.mode = Mode::Single;
    let export = |app: &mut CimApp| {
        let mut out = None;
        screen.pass(app, |app, ctx| {
            let mut plan = app.build_export_plan(ctx).expect("an export plan");
            plan.start = 4;
            plan.total = 1;
            out = Some(plan.compose(0));
        });
        out.unwrap()
    };
    let with = export(&mut app);
    app.panes[0].layer_hidden.insert(list.clone());
    assert!(with != export(&mut app));
}

/// Panes sharing a view move together, on the same frame: a drag on the
/// grid's second pane moves the first one's image as much as its own (the
/// first, painted before the second's input, trailed it by a frame).
#[test]
fn synced_panes_move_together_on_the_frame_of_the_drag() {
    let dir = testutil::fixture_dir("synced_drag");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![
        cli::Input::Single(pngs[0].clone()),
        cli::Input::Single(pngs[0].clone()),
    ];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = false;
    app.show_chrome = false;
    app.mode = Mode::Grid;
    assert!(app.panes.iter().all(|p| p.sync_spatial));
    screen.pass(&mut app, |_, _| {});
    // Each pane's image (its textured meshes' bounds), left to right.
    let images = |shapes: &[egui::epaint::ClippedShape]| -> Vec<Rect> {
        let mut rects: Vec<Rect> = Vec::new();
        for c in shapes {
            if let egui::Shape::Mesh(m) = &c.shape {
                if m.texture_id != egui::TextureId::default() {
                    let b = m.calc_bounds();
                    if !rects
                        .iter()
                        .any(|r| r.center().x.round() == b.center().x.round())
                    {
                        rects.push(b);
                    }
                }
            }
        }
        rects.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
        rects
    };
    let cells = app.grid_cells(&app.visible_indices(), app.last_area);
    let a = cells[1].1.center();
    let before =
        images(&screen.pass_shapes(&mut app, vec![egui::Event::PointerMoved(a)], |_, _| {}));
    assert_eq!(before.len(), 2, "two images");
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    screen.pass_with(&mut app, vec![button(a, true)], |_, _| {});
    let mut last = before;
    for step in 1..=3 {
        let p = a + Vec2::new(20.0, 12.0) * step as f32;
        let now =
            images(&screen.pass_shapes(&mut app, vec![egui::Event::PointerMoved(p)], |_, _| {}));
        let moved = |k: usize| now[k].min - last[k].min;
        assert!(
            moved(1) != Vec2::ZERO,
            "step {step}: the dragged pane moved"
        );
        assert!(
            (moved(0) - moved(1)).length() < 0.01,
            "step {step}: both panes moved alike ({:?} vs {:?})",
            moved(0),
            moved(1)
        );
        last = now;
    }
}

/// A drag moves the image and its layers together, on the same frame:
/// the image is painted with the view the frame's input left, as the marks
/// over it are (it was painted before the pan, a frame behind them).
#[test]
fn a_dragged_image_and_its_layers_move_together() {
    let dir = testutil::fixture_dir("layer_drag");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let gt = dir.join("gt.csv");
    std::fs::write(&gt, "cx,cy,w,h\n20,20,10,10\n").unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, gt)],
        ..Default::default()
    };
    let inputs = vec![cli::Input::Single(pngs[0].clone())];
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = false;
    app.show_chrome = false;
    screen.pass(&mut app, |_, _| {});
    // The image's rect (its textured mesh) and the box's first corner.
    let marks = |shapes: &[egui::epaint::ClippedShape]| {
        let mut image = None;
        let mut corner = None;
        for c in shapes {
            match &c.shape {
                egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {
                    image.get_or_insert(m.calc_bounds());
                }
                egui::Shape::Path(p) if p.closed && p.points.len() == 4 => {
                    corner.get_or_insert(p.points[0]);
                }
                _ => {}
            }
        }
        (image.expect("the image"), corner.expect("the box"))
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let a = app.last_area.center();
    let (img0, box0) =
        marks(&screen.pass_shapes(&mut app, vec![egui::Event::PointerMoved(a)], |_, _| {}));
    screen.pass_with(&mut app, vec![button(a, true)], |_, _| {});
    for step in 1..=3 {
        let p = a + Vec2::new(25.0, 15.0) * step as f32;
        let (img, corner) =
            marks(&screen.pass_shapes(&mut app, vec![egui::Event::PointerMoved(p)], |_, _| {}));
        assert!(img.min != img0.min, "step {step}: the image moved");
        let (was, now) = (box0 - img0.min, corner - img.min);
        assert!(
            (was - now).length() < 0.01,
            "step {step}: the box kept its place on the image ({was:?} vs {now:?})"
        );
    }
}

/// A layer file rewritten (an algorithm run again, an agent's marks) is read
/// again once it holds still, the media untouched — and so is a file of a
/// layer list, and a file that wasn't there when the layer was read.
#[test]
fn rewritten_layer_files_are_read_again() {
    let dir = testutil::fixture_dir("layer_watch");
    let pngs = testutil::write_png_run(&dir, 1, 32, 24);
    let csv = dir.join("pred.csv");
    std::fs::write(&csv, "cx,cy,w,h\n4,4,2,2\n").unwrap();
    let late = dir.join("late.csv");
    let list = dir.join("list.txt");
    std::fs::write(&list, "late.csv\n").unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, csv.clone()), (None, list.clone())],
        ..Default::default()
    };
    let inputs = vec![cli::Input::Single(pngs[0].clone())];
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let count =
        |app: &CimApp| -> Vec<usize> { app.panes[0].layers.iter().map(|l| l.len()).collect() };
    assert_eq!(count(&app), [1, 0]);
    let media = app.panes[0].render_gen;
    // Drive the clock until `done`, or fail.
    let run = |app: &mut CimApp, done: &dyn Fn(&CimApp) -> bool| {
        let mut t = screen.t0.elapsed().as_secs_f64();
        let from = Instant::now();
        while !done(app) {
            assert!(
                from.elapsed() < Duration::from_secs(10),
                "not read again: {:?}",
                count(app)
            );
            t += 0.05;
            screen.clock.set(Some(t));
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    // The baseline first, then the rewrite.
    run(&mut app, &|app| app.panes[0].layer_watch.loaded.is_some());
    std::fs::write(&csv, "cx,cy,w,h\n4,4,2,2\n8,8,2,2\n9,9,2,2\n").unwrap();
    run(&mut app, &|app| count(app) == [3, 0]);
    // A list's line appearing.
    run(&mut app, &|app| app.panes[0].layer_watch.loaded.is_some());
    std::fs::write(&late, "cx,cy,w,h\n1,1,2,2\n").unwrap();
    run(&mut app, &|app| count(app) == [3, 1]);
    assert_eq!(app.panes[0].render_gen, media, "the media wasn't reloaded");
    screen.clock.set(None);
}

/// A replica's DAI is its media pane's: one lookup, followed rather than
/// queued behind it (6000+ files took a minute before the replica's began,
/// and it had no rotation meanwhile), landing in both panes at once.
#[test]
fn a_replica_takes_its_media_panes_dai() {
    let dir = testutil::fixture_dir("dai_replica");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[32, 24]; 3]);
    std::fs::write(dir.join("seq.csv"), "camRotation;\n0;\n0.1;\n0.2;\n").unwrap();
    let args = vec![tif.display().to_string(), "-r".into(), "2".into()];
    let cli::Cli::Run { inputs, view } = cli::parse(args) else {
        panic!("a run");
    };
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.panes.len(), 2);
    let (a, b) = (app.panes[0].id, app.panes[1].id);
    assert!(
        !app.work.dai.in_flight(b),
        "the replica has no lookup of its own"
    );
    let from = Instant::now();
    while app.panes.iter().any(|p| p.dai.is_none()) {
        assert!(from.elapsed() < Duration::from_secs(10), "no DAI");
        assert!(!app.work.dai.in_flight(b));
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(5));
    }
    let (da, db) = (
        app.panes[0].dai.clone().unwrap(),
        app.panes[1].dai.clone().unwrap(),
    );
    assert!(std::sync::Arc::ptr_eq(&da, &db), "one DAI, read once");
    assert!(da.has_rotation(None));
    assert!(app.work.dai_follow.is_empty() && !app.work.dai.in_flight(a));
}

/// Several `--dai` for one media are all kept, and replayed by the view command;
/// with no plugin to join them, the first is read and the others said to be
/// left out. A pane's own replace those given for every media.
#[test]
fn several_dai_files_are_kept_for_a_media() {
    let dir = testutil::fixture_dir("dai_several");
    let file = |name: &str| dir.join(name).display().to_string();
    let tif = |name: &str| {
        testutil::write_multipage_tiff_u16(&dir.join(name), &[[16, 8]; 2]);
        file(name)
    };
    for (name, text) in [("x.csv", "a\n1\n2\n"), ("y.csv", "b\n3\n4\n")] {
        std::fs::write(dir.join(name), text.replace('\n', ";\n")).unwrap();
    }
    let one = format!("1={}", file("y.csv"));
    let args = [
        tif("p.tif"),
        tif("q.tif"),
        "--dai".into(),
        file("x.csv"),
        "--dai".into(),
        file("y.csv"),
        "--dai".into(),
        one.clone(),
    ];
    let cli::Cli::Run { inputs, view } = cli::parse(args.to_vec()) else {
        panic!("a run");
    };
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let from = Instant::now();
    while app.panes.iter().any(|p| p.dai.is_none()) {
        assert!(from.elapsed() < Duration::from_secs(10), "no DAI");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(5));
    }
    let column =
        |app: &CimApp, i: usize| app.panes[i].dai.as_ref().unwrap().columns[0].name.clone();
    assert_eq!((column(&app, 0), column(&app, 1)), ("a".into(), "b".into()));
    let cmd = app.view_command();
    assert_eq!(cmd.matches("--dai ").count(), 3, "{cmd}");
    assert!(cmd.contains(&one), "{cmd}");
    app.panes[1].dai_files = app.panes[0].dai_files.clone();
    let cmd = app.view_command();
    assert_eq!(cmd.matches("--dai ").count(), 2, "shared: {cmd}");
}

/// A plugin joining the DAI files named for a media gives the pane its DAI: every
/// frame's rotation, whichever file it is in, and what was worked out marked.
#[test]
fn a_plugin_joins_the_dai_files_of_a_media() {
    testutil::example_plugins();
    let dir = testutil::fixture_dir("dai_plugin");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[16, 8]; 3]);
    let (frames, turns) = (dir.join("frames.csv"), dir.join("turns.csv"));
    std::fs::write(&frames, "time;n\n0;0\n1;1\n2;2\n").unwrap();
    std::fs::write(&turns, "time;camRotation\n0;0,1\n2;0,3\n").unwrap();
    let args = [&tif, &frames, &turns].map(|p| p.display().to_string());
    let args = [&args[0], "--dai", &args[1], "--dai", &args[2]].map(String::from);
    let cli::Cli::Run { inputs, view } = cli::parse(args.to_vec()) else {
        panic!("a run");
    };
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let from = Instant::now();
    while app.panes[0].dai.is_none() {
        assert!(from.elapsed() < Duration::from_secs(10), "no DAI");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!((app.dai_rotation_at(0, 1) - 0.2_f32.to_degrees()).abs() < 1e-3);
    let (dai, media) = (app.panes[0].dai.clone().unwrap(), &app.panes[0].media);
    let c = dai.columns.iter().position(|c| c.name == "camRotation");
    let marked: Vec<bool> = (0..3).map(|f| dai.filled(media, f, c.unwrap())).collect();
    assert_eq!(marked, [false, true, false]);
    // The window draws it, in the graph and in the table.
    app.dai_panel.show = true;
    app.dai_panel.columns = vec!["camRotation".into(), "n".into()];
    for _ in 0..3 {
        screen.pass(&mut app, |_, _| {});
    }
}

/// `-r` shows one sequence in a pane per layer: each pane its own layer, the
/// frames decoded once — the replica's are its media pane's very frames —
/// and the view command replays the replica as `mirror:0`.
#[test]
fn a_replica_shares_its_media_panes_frames() {
    let dir = testutil::fixture_dir("layer_replica");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[32, 24]; 4]);
    let gt = dir.join("gt.csv");
    let pred = dir.join("pred.csv");
    std::fs::write(&gt, "cx,cy,w,h\n4,4,2,2\n").unwrap();
    std::fs::write(&pred, "cx,cy,w,h\n5,5,2,2\n6,6,2,2\n").unwrap();
    let args = |extra: &str| -> Vec<String> {
        let mut v = vec![tif.display().to_string()];
        v.extend(extra.split_whitespace().map(String::from));
        v
    };
    let open = |args: Vec<String>| {
        let cli::Cli::Run { inputs, view } = cli::parse(args) else {
            panic!("a run");
        };
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        (screen, app)
    };
    let (screen, mut app) = open(args(&format!(
        "-r --layer {} --layer {}",
        gt.display(),
        pred.display()
    )));
    assert_eq!(app.panes.len(), 2);
    assert_eq!(app.panes[1].mirror_of, Some(app.panes[0].id));
    assert_eq!(app.panes[0].layer_files, std::slice::from_ref(&gt));
    assert_eq!(app.panes[1].layer_files, std::slice::from_ref(&pred));

    app.load_all();
    let from = Instant::now();
    let shared = |app: &CimApp| {
        (0..4).all(|f| {
            match (
                app.panes[0].media.resident(f),
                app.panes[1].media.resident(f),
            ) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(&a, &b),
                _ => false,
            }
        })
    };
    while app.panes[0].media.frame_count() < 4 || !shared(&app) {
        assert!(
            from.elapsed() < Duration::from_secs(10),
            "the frames weren't shared"
        );
        // The replica asks too, as it would to show a frame.
        let n = app.panes[1].media.frame_count();
        for f in 0..n {
            app.request(1, f);
        }
        let replica = app.panes[1].id;
        assert!(
            !app.work.inflight.iter().any(|&(id, _)| id == replica),
            "the replica asks its media pane, not the decoder"
        );
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }

    let cmd = app.view_command();
    assert!(cmd.contains(" mirror:0"), "{cmd}");
    let mut replay_args: Vec<String> = cli::split_command(&cmd).into_iter().skip(1).collect();
    replay_args.retain(|a| !a.is_empty());
    let (_, replay) = open(replay_args);
    assert_eq!(replay.panes.len(), 2, "{cmd}");
    assert_eq!(replay.panes[1].mirror_of, Some(replay.panes[0].id), "{cmd}");
    assert_eq!(replay.panes[1].layer_files, [pred], "{cmd}");
}

/// A JSON annotation document of two groups opens as two layers (`#gt`,
/// `#model`), compared as two files; its polygon is drawn (an even-odd hole
/// not hovered) and the split replays through the view command.
#[test]
fn a_json_documents_groups_open_as_layers() {
    let dir = testutil::fixture_dir("layer_json");
    let pngs = testutil::write_png_run(&dir, 1, 64, 48);
    let doc = dir.join("doc.json");
    std::fs::write(
        &doc,
        r#"{"data_id": 1, "task_type": "object_detection", "annotation_groups": [
          {"group_id": "gt", "metadata": {}, "annotations": [
            {"annotation_id": 1, "class_id": 3, "data": {"type": "polygon",
             "coordinates": "POLYGON ((10 10, 40 10, 40 40, 10 40, 10 10), (20 20, 30 20, 30 30, 20 30, 20 20))"}}]},
          {"group_id": "model", "metadata": {}, "annotations": [
            {"annotation_id": 1, "class_id": 3, "data": {"type": "bbox", "coordinates": [25, 25, 20, 20]}},
            {"annotation_id": 2, "class_id": 7, "data": {"type": "classification"}}]}]}"#,
    )
    .unwrap();
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(pngs[0].clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        // The split asks again: let it land.
        let from = Instant::now();
        while app.panes[0].layers.len() < app.panes[0].layer_files.len()
            || app.work.layers.in_flight(app.panes[0].id)
        {
            assert!(
                from.elapsed() < Duration::from_secs(10),
                "the groups weren't read"
            );
            screen.pass(&mut app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        (screen, app)
    };
    let view = cli::ViewState {
        layer_files: vec![(None, doc.clone())],
        ..Default::default()
    };
    let (screen, mut app) = open(view);
    let gt = PathBuf::from(format!("{}#gt", doc.display()));
    let model = PathBuf::from(format!("{}#model", doc.display()));
    assert_eq!(app.panes[0].layer_files, [gt.clone(), model.clone()]);
    let counts: Vec<usize> = app.panes[0].layers.iter().map(|l| l.len()).collect();
    assert_eq!(counts, [1, 2]);

    // Hidden, the model's group: the polygon alone; over its hole, no hover.
    app.panes[0].layer_hidden.insert(model.clone());
    app.export.show = false;
    let at =
        |x: f32, y: f32, app: &CimApp| app.rot_img_to_screen(0, Vec2::new(x, y), app.last_area);
    for (x, y, hovered) in [(15.0, 15.0, true), (25.0, 25.0, false)] {
        let p = at(x, y, &app);
        screen.pass_with(&mut app, vec![egui::Event::PointerMoved(p)], |_, _| {});
        let shapes = screen.pass_shapes(&mut app, vec![], |_, _| {});
        let widths: Vec<f32> = shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Path(path)
                    if path.closed
                        && path.stroke.color
                            == egui::epaint::ColorMode::Solid(theme::layer_color(3)) =>
                {
                    Some(path.stroke.width)
                }
                _ => None,
            })
            .collect();
        assert_eq!(widths.len(), 2, "the outline and the hole: {widths:?}");
        assert_eq!(widths.iter().any(|&w| w > 2.0), hovered, "at ({x}, {y})");
    }

    let cmd = app.view_command();
    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run { view, .. } = cli::parse(args) else {
        panic!("the command parses: {cmd}");
    };
    let (_, replay) = open(view);
    assert_eq!(replay.panes[0].layer_files, [gt, model.clone()], "{cmd}");
    assert!(replay.panes[0].layer_hidden.contains(&model), "{cmd}");
}

/// An agent's marks (§19.4) — a line, an arrow, a cross, a circle, a text —
/// drawn from a JSON layer, a line hovered along its stroke only, and each
/// exported where the view draws it (§10).
#[test]
fn an_agents_marks_draw_hover_and_export() {
    let dir = testutil::fixture_dir("layer_marks");
    let pngs = testutil::write_png_run(&dir, 1, 128, 96);
    let doc = dir.join("marks.json");
    std::fs::write(
        &doc,
        r#"{"annotations": [
          {"class_id": 3, "data": {"type": "line", "coordinates": "LINESTRING (10 80, 40 80)"}},
          {"class_id": 3, "data": {"type": "arrow", "coordinates": [60, 10, 60, 40]}},
          {"class_id": 3, "data": {"type": "cross", "coordinates": [100, 20]}},
          {"class_id": 3, "data": {"type": "circle", "coordinates": [25, 25, 8]}},
          {"class_id": 3, "data": {"type": "text", "coordinates": [70, 90], "text": "here"}}]}"#,
    )
    .unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, doc.clone())],
        ..Default::default()
    };
    let inputs = vec![cli::Input::Single(pngs[0].clone())];
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.panes[0].layers[0].len(), 5);
    // No tag: the text mark's own box is then the only one drawn.
    app.config.layer_tag = crate::layers::TagFields {
        class: false,
        score: false,
        object: false,
        columns: Vec::new(),
    };
    app.export.show = false;
    let col = theme::layer_color(3);
    let at =
        |x: f32, y: f32, app: &CimApp| app.rot_img_to_screen(0, Vec2::new(x, y), app.last_area);

    // Over the line it is hovered (drawn thick); beside it, not.
    for (x, y, hovered) in [(25.0, 80.0, true), (25.0, 70.0, false)] {
        let p = at(x, y, &app);
        screen.pass_with(&mut app, vec![egui::Event::PointerMoved(p)], |_, _| {});
        let shapes = screen.pass_shapes(&mut app, vec![], |_, _| {});
        let thick = shapes.iter().any(|c| match &c.shape {
            egui::Shape::Path(path) => {
                !path.closed
                    && path.stroke.width > 2.0
                    && path.stroke.color == egui::epaint::ColorMode::Solid(col)
            }
            _ => false,
        });
        assert_eq!(thick, hovered, "at ({x}, {y})");
    }
    screen.pass_with(
        &mut app,
        vec![egui::Event::PointerMoved(Pos2::ZERO)],
        |_, _| {},
    );

    // Exported: each mark's colour where the view puts it, nothing between.
    app.export.mode = Mode::Single;
    app.export.out_height = 512;
    let export = |app: &mut CimApp| {
        let mut out = None;
        screen.pass(app, |app, ctx| {
            let mut plan = app.build_export_plan(ctx).expect("an export plan");
            plan.total = 1;
            let px = plan.compose(0);
            out = Some((plan.out_w, plan.out_h, plan.region, px));
        });
        out.unwrap()
    };
    let (w, h, region, with) = export(&mut app);
    app.panes[0].layer_hidden.insert(doc.clone());
    let (_, _, _, without) = export(&mut app);
    let k = h as f32 / region.height();
    let to_out = |x: f32, y: f32| (at(x, y, &app) - region.min) * k;
    let px = |buf: &[u8], x: i32, y: i32| {
        let i = (y as usize * w + x as usize) * 4;
        [buf[i], buf[i + 1], buf[i + 2]]
    };
    let near = |c: [u8; 3]| {
        c.iter()
            .zip(col.to_array())
            .all(|(&a, b)| (a as i32 - b as i32).abs() <= 24)
    };
    let around = |x: f32, y: f32, f: &dyn Fn(i32, i32) -> bool| {
        let o = to_out(x, y);
        (-2..=2).any(|dy| {
            (-2..=2).any(|dx| {
                let (x, y) = (o.x as i32 + dx, o.y as i32 + dy);
                x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && f(x, y)
            })
        })
    };
    for (x, y, what) in [
        (25.0, 80.0, "the line"),
        (60.0, 25.0, "the arrow's shaft"),
        (100.0, 20.0, "the cross"),
        (25.0, 17.0, "the circle's top"),
        (33.0, 25.0, "the circle's right"),
    ] {
        assert!(
            around(x, y, &|x, y| near(px(&with, x, y))),
            "{what} at ({x}, {y})"
        );
    }
    for (x, y) in [(25.0, 25.0), (25.0, 45.0), (45.0, 40.0)] {
        let o = to_out(x, y);
        let (x, y) = (o.x as i32, o.y as i32);
        assert_eq!(px(&with, x, y), px(&without, x, y), "({x}, {y})");
    }
    // The text's box, its bottom-left at its anchor: a few screen points
    // above and right of it.
    let o = to_out(70.0, 90.0) + Vec2::new(4.0, -4.0) * k;
    let (x, y) = (o.x as i32, o.y as i32);
    assert_ne!(px(&with, x, y), px(&without, x, y), "the text");
}

/// An agent's requests over the channel (§19.4), answered by the app pass
/// by pass: `open` adds a pane (then replaces them), `set_view` sets the
/// layout, `set_layer` holds a JSON document as `agent:<name>` (and removes
/// it), `capture` is a PNG of the view with the layer in it — and the view
/// command never names the in-memory layer. Unix: the endpoint is a socket
/// file of the test's own.
#[cfg(unix)]
#[test]
fn an_agent_drives_cim_over_the_channel() {
    use crate::channel::{self, Opened};
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_channel");
    let (da, db) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    let a = testutil::write_png_run(&da, 1, 64, 48).remove(0);
    let b = testutil::write_png_run(&db, 1, 64, 48).remove(0);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![cli::Input::Single(a.clone())];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let ep = channel::Endpoint::for_test(&dir);
    let Opened::Listening(server) = channel::listen_at(ep.clone(), None) else {
        panic!("the channel opens");
    };
    app.channel = Some(server);

    // Ask from another thread, as the bridge would, passing frames meanwhile.
    let ask = |app: &mut CimApp, req: serde_json::Value| {
        let ep = ep.clone();
        let asked = std::thread::spawn(move || channel::request(&ep, &req).unwrap());
        let from = Instant::now();
        while !asked.is_finished() {
            assert!(from.elapsed() < Duration::from_secs(20), "no answer");
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        let answer = asked.join().unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        answer
    };
    let decode = |b64: &str| {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        let digits: Vec<u8> = b64.bytes().filter(|&c| c != b'=').map(val).collect();
        let mut out = Vec::new();
        for c in digits.chunks(4) {
            let n = c.iter().fold(0u32, |n, &d| n << 6 | d as u32) << (6 * (4 - c.len()));
            out.extend(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..c.len() - 1]);
        }
        image::load_from_memory(&out).unwrap().to_rgba8()
    };

    let opened = ask(
        &mut app,
        json!({"op": "open", "args": [b.display().to_string()]}),
    );
    assert_eq!(opened["panes"], json!([1]));
    let state = ask(&mut app, json!({"op": "state"}));
    assert_eq!(state["panes"].as_array().unwrap().len(), 2);
    assert_eq!(state["panes"][1]["size"], json!([64, 48]));

    ask(
        &mut app,
        json!({"op": "set_view", "args": ["--mode", "single", "--pane", "0"]}),
    );
    assert!(app.mode == Mode::Single && app.current == 0);

    let doc = json!({"annotations": [{"class_id": 3, "data": {"type": "circle", "coordinates": [32, 24, 12]}}]});
    let set = ask(
        &mut app,
        json!({"op": "set_layer", "pane": 0, "name": "marks", "doc": doc}),
    );
    assert_eq!(set["layer"], "agent:marks");
    let col = theme::layer_color(3).to_array();
    let marked = |img: &image::RgbaImage| {
        img.pixels()
            .filter(|p| (0..3).all(|c| (p[c] as i32 - col[c] as i32).abs() <= 24))
            .count()
    };
    let shot = ask(&mut app, json!({"op": "capture", "height": 240}));
    assert_eq!(shot["height"], 240);
    let with = decode(shot["png"].as_str().unwrap());
    assert_eq!(with.height(), 240);
    assert_eq!(app.panes[0].layers[0].len(), 1, "the layer landed first");
    assert!(
        !app.view_command().contains("agent:"),
        "{}",
        app.view_command()
    );

    ask(
        &mut app,
        json!({"op": "set_layer", "pane": 0, "name": "marks", "doc": null}),
    );
    assert!(app.panes[0].layer_files.is_empty());
    let shot = ask(&mut app, json!({"op": "capture", "height": 240}));
    let without = decode(shot["png"].as_str().unwrap());
    assert!(
        marked(&with) > marked(&without) + 50,
        "the circle is in the capture: {} vs {}",
        marked(&with),
        marked(&without)
    );

    let replaced = ask(
        &mut app,
        json!({"op": "open", "args": [a.display().to_string()], "replace": true}),
    );
    assert_eq!(replaced["panes"], json!([0]));
    assert_eq!(app.panes.len(), 1);
}

/// An agent hears what it got (§19.4): the frame a `goto_frame` reached, a
/// refusal past the sequences' limit it can lift with `confirm` (never a
/// confirmation left waiting), the error of a bad path, the marks that can't
/// be drawn or don't show, its layer read back, a pane closed, and `state`'s
/// paths, sample type and tone.
#[test]
fn an_agent_is_told_what_it_got() {
    use crate::channel::{self, Opened};
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_told");
    // Nine folders of three images: nine sequences, one past the limit.
    let seqs: Vec<PathBuf> = (0..9)
        .map(|k| {
            let d = dir.join(format!("s{k}"));
            std::fs::create_dir_all(&d).unwrap();
            testutil::write_png_run(&d, 3, 32, 24);
            d
        })
        .collect();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = cli::inputs_for_path(seqs[0].clone());
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let ep = channel::Endpoint::for_test(&dir);
    let Opened::Listening(server) = channel::listen_at(ep.clone(), None) else {
        panic!("the channel opens");
    };
    app.channel = Some(server);
    let ask = |app: &mut CimApp, req: serde_json::Value| {
        let ep = ep.clone();
        let asked = std::thread::spawn(move || channel::request(&ep, &req).unwrap());
        let from = Instant::now();
        while !asked.is_finished() {
            assert!(from.elapsed() < Duration::from_secs(20), "no answer");
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        asked.join().unwrap()
    };

    let went = ask(&mut app, json!({"op": "goto_frame", "frame": 99}));
    assert_eq!(went["frame"], 2, "{went}");
    assert_eq!(
        (&went["asked"], &went["clamped"]),
        (&json!(99), &json!(true))
    );
    let went = ask(&mut app, json!({"op": "goto_frame", "frame": 1}));
    assert_eq!(went["frame"], 1, "{went}");
    assert!(went["clamped"].is_null());

    let state = ask(&mut app, json!({"op": "state"}));
    let pane = &state["panes"][0];
    assert_eq!(pane["dtype"], "uint8", "{pane}");
    assert_eq!(pane["frames"], 3);
    assert_eq!(pane["frames_known"], true);
    assert!(
        pane["first_file"].as_str().unwrap().ends_with(".png"),
        "{pane}"
    );
    assert!(std::path::Path::new(pane["first_file"].as_str().unwrap()).is_absolute());
    assert_eq!(pane["tone"]["mode"], "linear", "{pane}");

    let paths = |r: std::ops::Range<usize>| -> Vec<String> {
        seqs[r].iter().map(|d| d.display().to_string()).collect()
    };
    let refused = ask(&mut app, json!({"op": "open", "args": paths(1..9)}));
    assert_eq!(refused["ok"], false);
    assert!(
        refused["error"].as_str().unwrap().contains("confirm"),
        "{refused}"
    );
    assert!(
        app.pending_open.is_none(),
        "nothing waits on a confirmation"
    );
    let missing = dir.join("does_not_exist.tif").display().to_string();
    let bad = ask(&mut app, json!({"op": "open", "args": [missing]}));
    assert_eq!(bad["ok"], false);
    assert!(
        !bad["error"].as_str().unwrap().contains("confirm"),
        "the open's own error: {bad}"
    );
    let opened = ask(
        &mut app,
        json!({"op": "open", "args": paths(1..9), "confirm": true}),
    );
    assert_eq!(opened["panes"].as_array().unwrap().len(), 8, "{opened}");
    let closed = ask(&mut app, json!({"op": "close", "pane": 8}));
    assert_eq!(closed["panes"], 8, "{closed}");

    let broken = json!({"frames": [{"frame_index": 0, "annotations": [
        {"data": {"type": "polygon", "coordinates": "POLYGON ((10 10, 20 20"}},
        {"data": {"type": "rect", "coordinates": [1, 2, 3, 4]}}]}]});
    let refused = ask(
        &mut app,
        json!({"op": "set_layer", "pane": 0, "name": "m", "doc": broken}),
    );
    let why = refused["error"].as_str().unwrap();
    assert!(
        why.contains("frames[0].annotations[0]") && why.contains("frames[0].annotations[1]"),
        "{why}"
    );
    assert!(
        why.contains("POLYGON ((") && why.contains("the types are bbox"),
        "says what to write instead: {why}"
    );
    let framed = json!({"annotations": [
        {"frame": 1, "data": {"type": "cross", "coordinates": [5, 5]}}]});
    let refused = ask(
        &mut app,
        json!({"op": "set_layer", "pane": 0, "name": "m", "doc": framed}),
    );
    assert!(
        refused["error"].as_str().unwrap().contains("frame_index"),
        "a frame on a mark isn't dropped silently: {refused}"
    );
    let doc = json!({"annotations": [
        {"data": {"type": "bbox", "coordinates": [16, 12, 8, 8]}},
        {"data": {"type": "bbox", "coordinates": [-50, -50, 2000, 2000]}},
        {"data": {"type": "cross", "coordinates": [500, 500]}}]});
    let set = ask(
        &mut app,
        json!({"op": "set_layer", "pane": 0, "name": "m", "doc": doc}),
    );
    assert_eq!(set["items"], 3, "{set}");
    assert_eq!(
        set["outside"],
        json!(["annotations[1]", "annotations[2]"]),
        "{set}"
    );
    let got = ask(&mut app, json!({"op": "get_layer", "name": "m"}));
    let got = &got["panes"][0];
    assert_eq!(got["items"], 3, "{got}");
    assert_eq!(got["doc"], doc);
}

/// Bits turned off: the pane renders `v & keep` over the kept bits' range,
/// the view command carries the mask, and the replay renders the same.
#[test]
fn bits_off_render_and_round_trip() {
    let dir = testutil::fixture_dir("bits_off");
    let a = dir.join("a.tif");
    testutil::write_multipage_tiff_u16(&a, &[[16, 8]; 1]);
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(a.clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app
    };
    let mut live = open(cli::ViewState::default());
    let frame = live.panes[0].media.resident(0).unwrap();
    let before = live.render_curve(0, &frame);
    live.visual_mut(0).tone.bits_off = 0x00f0;
    let curve = live.render_curve(0, &frame);
    assert_ne!(curve, before);
    let top = frame.bits_used().unwrap();
    let hi = (u32::MAX >> (frame.value_extent().1 as u32).leading_zeros()) as u16 & !0x00f0;
    assert_eq!((curve.lo(), curve.hi()), (0.0, hi as f32), "used {top:#x}");
    let cmd = live.view_command();
    assert!(cmd.contains("--bits-off 0x00f0"), "{cmd}");
    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run { view, .. } = cli::parse(args) else {
        panic!("the command parses: {cmd}");
    };
    let replay = open(view);
    assert_eq!(replay.visual(0).tone.bits_off, 0x00f0);
    assert_eq!(replay.render_curve(0, &frame), curve);
}

/// Fit shows every media whole: the synced panes share one view, so it fits
/// the union of their images — one turned 45°, whose turned outline is what
/// sets the zoom, and a tall one — clear of the toolbar, each pane's header
/// and footer, and the frame bar.
#[test]
fn fit_shows_each_media_whole_clear_of_its_bars() {
    let dir = testutil::fixture_dir("fit_each");
    let wide = dir.join("wide.tif");
    let tall = dir.join("tall.tif");
    testutil::write_multipage_tiff_u16(&wide, &[[600, 500]; 2]);
    testutil::write_multipage_tiff_u16(&tall, &[[120, 600]; 2]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![cli::Input::Single(wide), cli::Input::Single(tall)];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_chrome = true;
    app.panes[0].sync_geometry = false;
    app.set_rotation(0, 45.0);
    app.shared_view.request_fit();
    screen.pass(&mut app, |_, _| {});
    screen.pass(&mut app, |_, _| {});
    assert!(!app.shared_view.needs_fit);
    for i in 0..2 {
        let cell = app.panes[i].cell;
        let size = app.disp_size(i);
        let shown = app.shared_view.image_rect(size, cell);
        let turned = super::super::canvas::turned_bounds(size, app.pane_orient(i).theta);
        let shown = Rect::from_center_size(shown.center(), turned.size() * app.shared_view.zoom);
        let (top, bot) = app.chrome_insets(cell);
        let clear = Rect::from_min_max(
            Pos2::new(cell.min.x, cell.min.y + top + HEADER_H),
            Pos2::new(cell.max.x, cell.max.y - bot - FOOTER_H),
        )
        .expand(1e-3);
        assert!(
            clear.contains_rect(shown),
            "pane {i}: {shown:?} outside {clear:?}"
        );
    }
}

/// Global statistics with the clip on clips an integer media's frames in
/// memory together: the bounds reach the clip of the two pages pooled once
/// the counts worker has counted both.
#[test]
fn a_global_clip_pools_the_frames_in_memory() {
    let dir = testutil::fixture_dir("global_clip");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[40, 30]; 2]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![cli::Input::Single(tif.clone())];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let started = Instant::now();
    while app.panes[0].media.resident(1).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "page 1 never decoded"
        );
        app.request(0, 1);
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    let pages: Vec<_> = (0..2)
        .map(|k| app.panes[0].media.resident(k).unwrap())
        .collect();
    let pooled = |p: f32| {
        let mut v = Vec::new();
        for f in &pages {
            let crate::media::Samples::U16(s) = &f.samples else {
                panic!("u16 pages")
            };
            v.extend_from_slice(s);
        }
        crate::media::FrameData::new([40, 60], 1, crate::media::Samples::U16(v)).clip_bounds(p)
    };
    let pct = 2.0;
    let tone = &mut app.visual_mut(0).tone;
    tone.clip.enabled = true;
    tone.clip.percent = pct;
    tone.global = true;
    assert!(app.wants_global_clip(0));
    // Nothing counted yet: no global bounds, so the pane keeps its own clip
    // instead of passing through the min/max.
    assert_eq!(app.global_bounds(0), None);
    let started = Instant::now();
    while app.global_bounds(0) != Some(pooled(pct)) {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?} != {:?}",
            app.global_bounds(0),
            pooled(pct)
        );
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_ne!(
        pooled(pct),
        pages[0].clip_bounds(pct),
        "the pool differs from one page"
    );

    // The histogram's axis is every frame's min/max, the same on each page.
    let extent = app.panes[0].media.resident_extent().unwrap();
    for k in 0..2 {
        app.shared_frame = k;
        app.ensure_pane_histogram(0);
        wait_stats(&mut app);
        let v = app.visual(0);
        let axis = app.hist_view(0, v.contrast, &v.tone).axis;
        assert_eq!((axis.min, axis.max), extent, "page {k}");
    }

    // With the clip off it is the min/max again, and the sum is freed.
    app.visual_mut(0).tone.clip.enabled = false;
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.global_bounds(0), app.panes[0].media.resident_extent());
    assert!(app.panes[0].global_counts.is_empty());
}

/// The View command window's *Add offsets* pins a multi-page TIFF to the
/// page it shows by that page's IFD offset, and *Start at 0* makes that page
/// the media's frame 0 and leaves `--frame` out — in the command only: the
/// view stays on its frame. Replayed, the command shows the same page.
#[test]
fn the_view_command_can_start_at_the_shown_page() {
    let dir = testutil::fixture_dir("viewcmd_offsets");
    let tif = dir.join("mixed.tif");
    let sizes = [[9, 7], [8, 6], [9, 7], [7, 5], [10, 4]];
    testutil::write_multipage_tiff_u16(&tif, &sizes);
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(tif.clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app
    };
    let mut live = open(cli::ViewState {
        frame: Some(3),
        ..Default::default()
    });
    assert_eq!(live.shared_frame, 3);
    let offset = crate::media::page_offset(&tif, None, 3).unwrap();
    live.show_viewcmd = true;
    live.viewcmd.offsets = true;
    let started = Instant::now();
    while live.viewcmd_start().pinned.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no offset found"
        );
        live.drive_viewcmd_offsets();
        std::thread::sleep(Duration::from_millis(2));
    }
    let cmd = live.view_command();
    assert!(cmd.contains(&format!(",3@{offset}")), "{cmd}");
    assert!(cmd.contains("--frame 3"), "{cmd}");

    live.viewcmd.from_zero = true;
    live.drive_viewcmd_offsets(); // the page is the same: nothing to ask
    let cmd = live.view_command();
    assert!(cmd.contains(&format!("@{offset}")), "{cmd}");
    assert!(!cmd.contains(",3@") && !cmd.contains("--frame"), "{cmd}");
    assert_eq!(live.shared_frame, 3, "the view keeps its frame");

    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run {
        inputs: paths,
        view,
    } = cli::parse(args)
    else {
        panic!("the command parses: {cmd}");
    };
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut replay =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(paths), view);
    replay.headless = true;
    assert!(screen.prepare(&mut replay, false));
    assert_eq!(replay.shared_frame, 0);
    let shown = replay.panes[0]
        .media
        .resident(0)
        .expect("frame 0 is loaded");
    assert_eq!(shown.size, sizes[3], "{cmd}");

    // Closed, the window's rewrites no longer apply.
    live.show_viewcmd = false;
    assert!(live.view_command().contains("--frame 3"));
}

/// Playback of frames rendered **off-thread** shows a new frame every
/// update, not every other one: the update that commits a step also starts
/// the next (`refresh_textures`). Before, the next step was only picked an
/// update later, so each frame cost two updates — and with every update
/// held to the display's refresh, playback ran at half the refresh rate
/// however fast the renders were.
#[test]
fn off_thread_playback_steps_every_update() {
    let dir = testutil::fixture_dir("headless_playback");
    let tif = dir.join("big.tif");
    // A page at the off-thread threshold (`ASYNC_RENDER_PIXELS`), shown
    // 1:1 with adaptive rendering off, so every frame renders on the pool.
    testutil::write_multipage_tiff_u16(&tif, &[[1024, 1024]; 6]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.config.adaptive_render = false;
    app.shared_view.zoom = 1.0;
    app.shared_view.needs_fit = false;
    app.playback.fps = 20.0;
    app.playback.playing = true;
    // Every pass is due a step (each is longer than 1/20 s) and leaves the
    // pool time to render; the first few warm the decode cache up.
    let mut moved = 0;
    for k in 0..16 {
        let before = app.shared_frame;
        screen.pass(&mut app, |_, _| {});
        if k >= 6 && app.shared_frame != before {
            moved += 1;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(moved >= 9, "a new frame on only {moved} of 10 updates");
}

/// Next / previous step by the Step stride while it is on, and one frame
/// while it is off; a stride stops on the sequence's end and wraps from it.
#[test]
fn next_and_previous_follow_the_step() {
    let dir = testutil::fixture_dir("headless_step");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[8, 8]; 20]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    for _ in 0..500 {
        if app.transport_at_end() {
            break;
        }
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.transport_at_end() && app.transport_len() == 20);
    let ctx = screen.ctx.clone();
    let step = |app: &mut CimApp, a: Action| {
        app.apply_action(a, &ctx);
        app.transport_frame()
    };
    assert_eq!(step(&mut app, Action::NextFrame), 1); // Step off
    app.playback.fast_forward = 5;
    assert_eq!(step(&mut app, Action::NextFrame), 2); // still off
    app.playback.step_on = true;
    assert_eq!(step(&mut app, Action::NextFrame), 7);
    assert_eq!(step(&mut app, Action::PrevFrame), 2);
    assert_eq!(step(&mut app, Action::PrevFrame), 0); // onto the start
    assert_eq!(step(&mut app, Action::PrevFrame), 19); // wrap
    assert_eq!(step(&mut app, Action::NextFrame), 0); // wrap
    app.set_transport_frame(17);
    assert_eq!(step(&mut app, Action::NextFrame), 19); // onto the end
                                                       // Ctrl+Shift+wheel's stride, Step on or off.
    app.playback.step_on = false;
    app.step_frames(app.playback.fast_forward, false);
    assert_eq!(app.transport_frame(), 14);
    // Next / previous step: the Step value, Step on or off.
    assert_eq!(step(&mut app, Action::PrevStep), 9);
    assert_eq!(step(&mut app, Action::NextStep), 14);
}

/// Loop start / end here put that end of the loop window on the playhead,
/// keeping the other unless the playhead is past it.
#[test]
fn loop_ends_go_to_the_current_frame() {
    let dir = testutil::fixture_dir("headless_loop_here");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[8, 8]; 20]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    for _ in 0..500 {
        if app.transport_at_end() {
            break;
        }
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.transport_len(), 20);
    let ctx = screen.ctx.clone();
    let here = |app: &mut CimApp, f: usize, a: Action| {
        app.set_transport_frame(f);
        app.apply_action(a, &ctx);
        app.playback.loop_range
    };
    // No end set: `[` leaves it open, following the last frame.
    assert_eq!(
        here(&mut app, 8, Action::LoopStartHere),
        Some((8, usize::MAX))
    );
    assert_eq!(app.loop_bounds(30), (8, 29));
    assert_eq!(here(&mut app, 12, Action::LoopEndHere), Some((8, 12)));
    assert_eq!(here(&mut app, 10, Action::LoopStartHere), Some((10, 12)));
    // Past the other end: that end goes to the sequence's.
    assert_eq!(
        here(&mut app, 15, Action::LoopStartHere),
        Some((15, usize::MAX))
    );
    assert_eq!(here(&mut app, 3, Action::LoopEndHere), Some((0, 3)));
}

/// The DAI filter: playback and the steps stop on the passing frames only,
/// also past the frontier (the csv tells which pass before the pages are
/// discovered); several conditions add up; a deselected column's rests; and
/// off, every frame is back.
#[test]
fn the_dai_filter_limits_playback_and_steps() {
    use super::super::dai_filter::{Cond, Kind, Mode};
    let dir = testutil::fixture_dir("dai_filter");
    let tif = dir.join("stack.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[8, 8]; 60]);
    // rot passes 0.2 on 3..=5 and 50..=51; mode is "b" from 5 on; frame 4
    // has no mode.
    let csv = dir.join("stack.csv");
    let mut text = String::from("frame;rot;mode\n");
    for f in 0..60 {
        let rot = if matches!(f, 3..=5 | 50..=51) {
            0.3
        } else {
            -0.1
        };
        let mode = match f {
            4 => "",
            0..=4 => "a",
            _ => "b",
        };
        text += &format!("{f};{rot};{mode}\n");
    }
    std::fs::write(&csv, text).unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif.clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.panes[0].dai = crate::dai::load_file(&csv, &[tif])
        .dai
        .map(std::sync::Arc::new);
    let id = app.panes[0].id;
    // The filter's answers, taken in.
    let settle = |app: &mut CimApp| {
        for _ in 0..3 {
            screen.pass(app, |_, _| {});
            while app.work.dai_filter.in_flight(id) {
                std::thread::sleep(Duration::from_millis(1));
                screen.pass(app, |_, _| {});
            }
        }
    };
    let ctx = screen.ctx.clone();
    let step = |app: &mut CimApp, a: Action| {
        app.apply_action(a, &ctx);
        app.step_origin()
    };
    app.dai_panel.columns = vec!["rot".into(), "mode".into()];
    let above = Cond {
        mode: Mode::Inside,
        lo: "0.2".into(),
        ..Default::default()
    };
    app.dai_filter.conds.insert("rot".into(), above);
    settle(&mut app);
    let frames = |app: &CimApp| app.timeline_pass().map(|p| p.frames.clone());
    assert_eq!(frames(&app), Some(vec![3, 4, 5, 50, 51]));

    // Steps: over the gaps, and past the frontier if it is still short.
    assert_eq!(step(&mut app, Action::NextFrame), 3);
    assert_eq!(step(&mut app, Action::NextFrame), 4);
    assert_eq!(step(&mut app, Action::PrevFrame), 3);
    app.set_transport_frame(5);
    assert_eq!(step(&mut app, Action::NextFrame), 50);
    for _ in 0..2000 {
        if app.pending_seek.is_none() && app.transport_at_end() {
            break;
        }
        app.load_offsets();
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.transport_frame(), 50);

    // Playback shows no other frame, and loops over them.
    let play = |app: &mut CimApp| {
        let mut seen = Vec::new();
        app.playback.fps = 20.0;
        app.playback.playing = true;
        let mut t = screen.t0.elapsed().as_secs_f64();
        for _ in 0..600 {
            t += 0.05;
            screen.clock.set(Some(t));
            screen.pass(app, |_, _| {});
            let f = app.transport_frame();
            if seen.last() != Some(&f) {
                seen.push(f);
            }
            if seen.len() > 10 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        app.playback.playing = false;
        seen
    };
    let seen = play(&mut app);
    assert!(seen.len() > 10, "{seen:?}");
    assert!(
        seen.iter().all(|f| [3, 4, 5, 50, 51].contains(f)),
        "{seen:?}"
    );
    assert!(seen.windows(2).any(|w| w == [5, 50]), "{seen:?}");
    assert!(seen.windows(2).any(|w| w == [51, 3]), "{seen:?}");

    // A second condition: both must hold, and a missing value doesn't.
    let mode_b = Cond {
        values: ["b".to_owned()].into(),
        ..Default::default()
    };
    app.dai_filter.conds.insert("mode".into(), mode_b);
    settle(&mut app);
    assert_eq!(frames(&app), Some(vec![5, 50, 51]));
    let info = app.dai_filter.column(id, "mode").unwrap();
    assert_eq!(info.kind, Kind::Values);
    assert_eq!(info.values, [("a".into(), 4), ("b".into(), 55)]);
    assert_eq!((info.kept, app.dai_filter.active(id)), (Some(55), 2));
    // Deselected, a column's condition rests.
    app.dai_panel.columns = vec!["rot".into()];
    settle(&mut app);
    assert_eq!(frames(&app), Some(vec![3, 4, 5, 50, 51]));

    // Switched off, every frame is back.
    app.dai_filter.off = true;
    assert_eq!(frames(&app), None);
    app.set_transport_frame(5);
    assert_eq!(step(&mut app, Action::NextFrame), 6);
    // None passes: playback stops rather than show one kept out.
    app.dai_filter.off = false;
    app.dai_filter.conds.get_mut("rot").unwrap().lo = "9".into();
    settle(&mut app);
    assert_eq!(play(&mut app), [6]);
}

/// Frames rendered ahead of playback: once the queue has filled, a due step
/// finds its frame already rendered and never waits for a render — which is
/// what lets rendering's throughput, not its latency, set the frame rate.
/// And nothing rendered ahead under an older tone is ever shown: after a
/// tone change, every committed frame carries the new tone's signature.
#[test]
fn playback_renders_ahead_and_never_shows_a_stale_tone() {
    let dir = testutil::fixture_dir("headless_ahead");
    let tif = dir.join("big.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[1024, 1024]; 8]);
    // Whole-image renders, then adaptive ones (a base and a region a frame).
    for (adaptive, zoom) in [(false, 1.0), (true, 8.0)] {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let mut app = CimApp::with_context(
            &screen.ctx,
            Config::default(),
            Preload::start(vec![cli::Input::Single(tif.clone())]),
            cli::ViewState::default(),
        );
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app.config.adaptive_render = adaptive;
        app.shared_view.zoom = zoom;
        app.shared_view.needs_fit = false;
        app.playback.fps = 20.0;
        app.playback.playing = true;
        let pass = |app: &mut CimApp| {
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(80));
        };
        for _ in 0..10 {
            pass(&mut app); // decode and render the queue full
        }
        let waited = app.steps_waited;
        let steps = app.steps_committed;
        for _ in 0..10 {
            pass(&mut app);
        }
        assert!(app.steps_committed - steps >= 9, "adaptive {adaptive}");
        assert_eq!(
            app.steps_waited, waited,
            "a due step waited for its render (adaptive {adaptive})"
        );
        assert_eq!(app.panes[0].region_show.is_some(), adaptive);

        // A tone change: the frames already rendered ahead are for the old one.
        app.visual_mut(0).tone.clip.percent = 2.5;
        // (The pane keeps its last frame, old tone and all, until the first
        // frame rendered with the new one commits.)
        let sig = app.tone_sig(0);
        let before = app.steps_committed;
        for _ in 0..6 {
            pass(&mut app);
            if app.steps_committed > before {
                let front = app.panes[0].tex.front.as_ref().expect("a texture");
                assert_eq!(
                    front.sig, sig,
                    "frame {} shown with an old tone",
                    front.shown
                );
            }
        }
        assert!(app.steps_committed > before, "playback resumed");
    }
}

/// Frames rendered ahead are uploaded within a per-update budget: a burst
/// of them waits in the queue rather than all landing in one paint, while
/// a frame needed *now* jumps the queue — so playback never waits on the
/// rationing itself, even with two panes whose frames compete for it.
#[test]
fn uploads_of_frames_rendered_ahead_are_rationed() {
    let dir = testutil::fixture_dir("headless_uploads");
    let tif = dir.join("big.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[1024, 1024]; 10]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let inputs = vec![cli::Input::Single(tif.clone()), cli::Input::Single(tif)];
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.config.adaptive_render = false;
    app.shared_view.zoom = 1.0;
    app.shared_view.needs_fit = false;
    app.playback.fps = 20.0;
    app.playback.playing = true;
    // A budget of one frame per update, though each update shows one per
    // pane; and a slow measured render, so each pane's queue runs as deep
    // as it goes and its frames land in bursts.
    app.upload_floor = 1;
    let frame = 1024 * 1024 * 4;
    let (mut held_back, mut waited) = (false, 0);
    for k in 0..24 {
        app.set_render_ema(0.5);
        app.step_bytes = 0;
        if k == 10 {
            waited = app.steps_waited;
        }
        screen.pass(&mut app, |_, _| {});
        if k >= 10 {
            // The budget's one frame, plus the frames needed at once.
            assert!(
                app.uploaded_last <= 3 * frame,
                "{} MiB in one update",
                app.uploaded_last >> 20
            );
        }
        held_back |= !app.work.uploads.is_empty();
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(held_back, "no burst was ever held back");
    assert_eq!(
        app.steps_waited, waited,
        "a due step waited on the rationing"
    );

    // With the real budget, while playing every update uploads about one
    // step's textures — never the burst a refill lands in (here forced by
    // a tone change, which makes every frame rendered ahead stale).
    app.upload_floor = UPLOAD_FLOOR;
    app.visual_mut(0).tone.clip.percent = 2.5;
    for k in 0..14 {
        app.set_render_ema(0.5);
        screen.pass(&mut app, |_, _| {});
        if k >= 2 {
            assert!(
                app.uploaded_last <= 2 * app.step_bytes.max(frame),
                "{} MiB in one update, against a {} MiB step",
                app.uploaded_last >> 20,
                app.step_bytes >> 20
            );
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

/// Asking for more frames per second than are presented skips the ones the
/// screen has no time for, so the sequence plays at the rate asked: here
/// updates come ~80 ms apart against a 25 ms step, so each should advance
/// about three frames. Capping a step in flight at one step of elapsed time
/// — and with frames rendered ahead a step is nearly always in flight —
/// held it to one frame per update whatever the fps.
#[test]
fn a_rate_above_the_update_rate_skips_frames() {
    let dir = testutil::fixture_dir("headless_skip");
    let tif = dir.join("big.tif");
    let len = 12;
    testutil::write_multipage_tiff_u16(&tif, &[[1024, 1024]; 12]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.config.adaptive_render = false;
    app.shared_view.zoom = 1.0;
    app.shared_view.needs_fit = false;
    app.playback.fps = 40.0;
    app.playback.playing = true;
    let mut moved = 0;
    for k in 0..30 {
        let before = app.shared_frame;
        screen.pass(&mut app, |_, _| {});
        if k >= 14 {
            moved += (app.shared_frame + len - before) % len;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    // 16 updates at ~3.2 steps each: ~50 frames; one per update is 16.
    assert!(moved >= 32, "only {moved} frames in 16 updates");
}

/// More fps than the display shows, on frames rendered off-thread: a
/// commit is due 2 or 3 steps by turns. Rendered ahead at the average
/// stride, the frame a 2-step commit lands on was never rendered, and a
/// third of the steps waited (160 fps on ~60 updates/s played at ~119);
/// rendering every step while renders are cheap leaves none waiting.
#[test]
fn cheap_renders_cover_every_step_a_commit_may_take() {
    let dir = testutil::fixture_dir("headless_every_step");
    let tif = dir.join("big.tif");
    let len = 40;
    // At the off-thread threshold, shown 1:1 with adaptive rendering off.
    testutil::write_multipage_tiff_u16(&tif, &vec![[1024, 1024]; len]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.config.adaptive_render = false;
    app.shared_view.zoom = 1.0;
    app.shared_view.needs_fit = false;
    app.load_all();
    let from = Instant::now();
    while app.panes[0].media.resident_count() < len {
        assert!(from.elapsed() < Duration::from_secs(30), "load stalled");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    app.playback.fps = 160.0;
    app.playback.playing = true;
    // A 60 Hz display on the test's own clock, the renders it asked for
    // done by the next update and measured cheap: how fast this machine
    // renders, beside the other tests, is not what is tested.
    screen.clock.set(Some(screen.t0.elapsed().as_secs_f64()));
    let pass = |app: &mut CimApp| {
        screen.clock.set(screen.clock.get().map(|t| t + 1.0 / 60.0));
        screen.pass(app, |_, _| {});
        // Taken in here, none lands during an update and counts its time.
        let from = Instant::now();
        while app.work.busy() {
            assert!(from.elapsed() < Duration::from_secs(30), "render stalled");
            std::thread::sleep(Duration::from_millis(1));
            app.pump_render(&screen.ctx);
        }
        app.set_render_ema(0.0005);
    };
    for _ in 0..30 {
        pass(&mut app);
    }
    assert!(app.playback.steps_per_commit > 2.0, "no steps were skipped");
    assert_eq!(app.ahead_stride(), 1, "renders this cheap cover every step");
    let (waited, commits) = (app.steps_waited, app.steps_committed);
    let (mut frames, mut uploaded) = (0, 0);
    for _ in 0..60 {
        let before = app.shared_frame;
        pass(&mut app);
        uploaded += app.uploaded_now;
        frames += (app.shared_frame + len - before) % len;
    }
    assert_eq!(app.steps_waited, waited, "a due step waited");
    let commits = app.steps_committed - commits;
    assert!(
        frames >= 2 * commits as usize,
        "{frames} frames in {commits} commits"
    );
    // Every step is rendered, but only about the frames shown are
    // uploaded: the frame a commit needs is uploaded first and fills the
    // one-step budget, so the steps the commits skip aren't copied too.
    let shown = uploaded as f64 / (1024.0 * 1024.0 * 4.0);
    assert!(
        shown <= 1.5 * commits as f64,
        "{shown} frames uploaded for {commits} commits ({frames} steps)"
    );
}

/// A commit stride stuck above one (left by a slow start) with dear
/// renders: rendered ahead at that stride, the frame a step away was
/// never rendered, so playback held for the one beyond — and the steps
/// it then landed counted as due, keeping the stride. 25 fps played every
/// other frame; at 10 fps, where no more than one step is ever due, the
/// hold never ended and playback froze. Now the stride follows the
/// display, and a hold never follows a hold.
#[test]
fn a_stale_commit_stride_neither_skips_nor_freezes() {
    let dir = testutil::fixture_dir("headless_stale_stride");
    let tif = dir.join("big.tif");
    let len = 40;
    testutil::write_multipage_tiff_u16(&tif, &vec![[1024, 1024]; len]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.config.adaptive_render = false;
    app.shared_view.zoom = 1.0;
    app.shared_view.needs_fit = false;
    app.load_all();
    let from = Instant::now();
    while app.panes[0].media.resident_count() < len {
        assert!(from.elapsed() < Duration::from_secs(30), "load stalled");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    screen.clock.set(Some(screen.t0.elapsed().as_secs_f64()));
    // A 60 Hz display; renders measured dear enough that rendering every
    // step is off at both rates (2 x 0.05 x 10 > 0.6).
    let pass = |app: &mut CimApp| {
        screen.clock.set(screen.clock.get().map(|t| t + 1.0 / 60.0));
        screen.pass(app, |_, _| {});
        let from = Instant::now();
        while app.work.busy() {
            assert!(from.elapsed() < Duration::from_secs(30), "render stalled");
            std::thread::sleep(Duration::from_millis(1));
            app.pump_render(&screen.ctx);
        }
        app.set_render_ema(0.05);
    };
    for fps in [25.0, 10.0] {
        app.playback.fps = fps;
        app.playback.playing = true;
        app.playback.steps_per_commit = 2.0;
        // Settle, then two seconds of playback.
        for _ in 0..30 {
            pass(&mut app);
        }
        let (mut frames, mut jumps) = (0, Vec::new());
        for _ in 0..120 {
            let before = app.shared_frame;
            pass(&mut app);
            let moved = (app.shared_frame + len - before) % len;
            frames += moved;
            if moved > 1 {
                jumps.push(moved);
            }
        }
        let want = (2.0 * fps) as usize;
        assert!(
            frames + 2 >= want && frames <= want + 2,
            "{frames} frames in 2 s at {fps} fps"
        );
        assert!(jumps.is_empty(), "frames skipped at {fps} fps: {jumps:?}");
        app.playback.playing = false;
        pass(&mut app);
    }
}

/// Geometry-synced Surface panes share one 3D view: moving one moves the
/// others, an unsynced one keeps its own, and one re-joining the sync
/// takes the shared view.
#[test]
fn synced_surfaces_share_their_camera() {
    let dir = testutil::fixture_dir("headless_surface_sync");
    let pngs = testutil::write_png_run(&dir, 1, 32, 24);
    let surface = |a| cli::Input::Compute {
        kind: crate::media::Reduce::Surface,
        a,
        b: None,
        surface: None,
        fft: Default::default(),
        div: Default::default(),
    };
    let inputs = vec![
        cli::Input::Single(pngs[0].clone()),
        surface(0),
        surface(0),
        surface(0),
    ];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert!((1..4).all(|i| app.is_surface(i)));
    let cam = |app: &CimApp, i: usize| app.panes[i].compute.as_ref().unwrap().surface.opts.camera;
    app.set_sync_geometry(3, false);
    let mut moved = cam(&app, 1);
    moved.orbit(Vec2::new(40.0, -25.0));
    moved.zoom = 1.7;
    app.panes[1].compute.as_mut().unwrap().surface.opts.camera = moved;
    app.share_surface_camera(1);
    assert_eq!(cam(&app, 2), moved, "a synced Surface follows");
    assert_ne!(cam(&app, 3), moved, "an unsynced one keeps its own");
    app.set_sync_geometry(3, true);
    assert_eq!(cam(&app, 3), moved, "re-joining takes the shared view");
}

/// The Measure series follows a zone while it moves: a move keeps the
/// last values up (no blank plot) and the new zone's land without a
/// release.
#[test]
fn measure_follows_a_moving_zone() {
    let dir = testutil::fixture_dir("headless_measure_move");
    let pngs = testutil::write_png_run(&dir, 4, 64, 48);
    let inputs = vec![cli::Input::Sequence {
        token: dir.display().to_string(),
        files: pngs,
    }];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let len = app.timeline_len();
    assert_eq!(len, 4);
    let from = Instant::now();
    while app.panes[0].media.resident_count() < len {
        assert!(from.elapsed() < Duration::from_secs(10), "load stalled");
        screen.pass(&mut app, |_, _| {});
    }
    let settle = |app: &mut CimApp, zone: Rect| {
        let from = Instant::now();
        loop {
            app.measure.drain(&mut app.work.measure);
            let (v, fresh) =
                app.measure_series(0, 0, crate::app::measure::Source::Zone(Some(zone)), len);
            if fresh == len {
                return v;
            }
            assert!(from.elapsed() < Duration::from_secs(10), "measure stalled");
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let a = Rect::from_min_max(Pos2::new(2.0, 2.0), Pos2::new(20.0, 12.0));
    let b = a.translate(Vec2::new(17.0, 9.0));
    let va = settle(&mut app, a);
    // The zone moved (as on every frame of a drag): the old values stay.
    let (moving, fresh) = app.measure_series(0, 0, crate::app::measure::Source::Zone(Some(b)), len);
    assert_eq!(fresh, 0);
    assert_eq!(moving, va, "a move keeps the last values up");
    let vb = settle(&mut app, b);
    assert_ne!(va, vb, "the new zone measured, with no release");
}

/// On a turned pane the zone stays square to the screen, so its chip —
/// and the region tone — read the turned pixels under the outline, not
/// the upright rectangle of the same numbers: checked against a naive
/// pixel-by-pixel test of where each pixel is shown.
#[test]
fn a_turned_pane_measures_the_pixels_under_its_zone() {
    let dir = testutil::fixture_dir("headless_zone_turned");
    let pngs = testutil::write_png_run(&dir, 1, 64, 48);
    let inputs = pngs.into_iter().map(cli::Input::Single).collect();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let theta = 30.0f32;
    app.set_rotation(0, theta);
    let rect = Rect::from_min_max(Pos2::new(10.0, 14.0), Pos2::new(44.0, 26.0));
    app.set_stats_region(Some(rect));
    app.open_probe(ProbeKind::Zone, ProbeTab::Frame);
    for _ in 0..3 {
        screen.pass(&mut app, |_, _| {});
    }
    wait_stats(&mut app);
    let frame = app.panes[0].media.resident(0).expect("decoded");
    let c = Pos2::new(32.0, 24.0);
    let (sn, cs) = theta.to_radians().sin_cos();
    let mut seen = Vec::new();
    for y in 0..48 {
        for x in 0..64 {
            let d = Pos2::new(x as f32 + 0.5, y as f32 + 0.5) - c;
            if rect.contains(c + Vec2::new(d.x * cs - d.y * sn, d.x * sn + d.y * cs)) {
                seen.push(frame.intensity_at(x, y) as f64);
            }
        }
    }
    let z = app.panes[0]
        .probe_stats
        .get(&1)
        .and_then(|s| s.data)
        .expect("zone stats");
    let mean = seen.iter().sum::<f64>() / seen.len() as f64;
    assert!(
        z.count.abs_diff(seen.len() as u64) <= 2,
        "{} vs {}",
        z.count,
        seen.len()
    );
    assert!((z.mean - mean).abs() < 1.0, "{} vs {mean}", z.mean);
    // The upright rectangle holds other pixels: the test is not vacuous.
    let upright = frame.zone_stats(&crate::media::Zone::plain(rect)).unwrap();
    assert!((upright.mean - mean).abs() > 1.0 || upright.count != z.count);
    // The region tone walks the same pixels.
    app.panes[0].region_tone = true;
    let zone = app.tone_region(0).expect("pinned");
    assert_eq!(zone, app.zone_at(0, rect, 0));
}

/// A zone's statistics and its media's histograms are computed while the
/// Probe panel shows it, never before (the zone draws no chip), the
/// histograms all on one axis. A pick (a table row) selects the media — the
/// panel's reference — and clearing the zone drops them.
#[test]
fn zone_histograms_wait_for_the_panel() {
    let dir = testutil::fixture_dir("headless_zone");
    let pngs = testutil::write_png_run(&dir, 2, 64, 48);
    let inputs = pngs.into_iter().map(cli::Input::Single).collect();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.panes.len(), 2);
    app.mode = Mode::Grid;
    app.set_stats_region(Some(Rect::from_min_max(
        Pos2::new(4.0, 4.0),
        Pos2::new(30.0, 20.0),
    )));
    for _ in 0..3 {
        screen.pass(&mut app, |_, _| {});
    }
    wait_stats(&mut app);
    for p in &app.panes {
        assert!(p.probe_stats.is_empty(), "a closed panel measures nothing");
        assert!(p.probe_hist.is_empty(), "a closed panel bins nothing");
    }

    app.open_probe(ProbeKind::Zone, ProbeTab::Frame);
    let settle = |app: &mut CimApp| {
        for _ in 0..2 {
            screen.pass(app, |_, _| {});
            wait_stats(app);
        }
    };
    settle(&mut app);
    for p in &app.panes {
        let z = p
            .probe_stats
            .get(&1)
            .and_then(|s| s.data)
            .expect("zone stats");
        assert_eq!(z.count, 26 * 16);
    }
    let keys = |app: &CimApp, n: u32, count: u64| -> Vec<_> {
        app.panes
            .iter()
            .map(|p| {
                let h = p.probe_hist.get(&n).expect("binned while open");
                assert_eq!(h.bins.iter().sum::<u64>(), count);
                h.key.2
            })
            .collect()
    };
    let one = keys(&app, 1, 26 * 16);
    assert_eq!(one[0], one[1], "one shared axis");

    // A second zone: both on the graph, on one axis.
    app.probes.expect_zone(false);
    app.set_stats_region(Some(Rect::from_min_max(
        Pos2::new(40.0, 20.0),
        Pos2::new(50.0, 30.0),
    )));
    settle(&mut app);
    settle(&mut app);
    assert_eq!(app.probes.items.len(), 2);
    let (one, two) = (keys(&app, 1, 26 * 16), keys(&app, 2, 100));
    assert_eq!(one, two, "every probe on one axis");

    // Removing one drops its statistics and selects the other.
    app.remove_probe(2);
    assert!(app.panes.iter().all(|p| !p.probe_hist.contains_key(&2)));
    assert_eq!(app.probes.selected, Some(1));
    assert_eq!(app.probes.zone, Some(1), "the one left is active again");
}

/// A right-click on the zone opens its menu and leaves the zone; one off it
/// does nothing (it used to clear the zone).
#[test]
fn a_right_click_on_the_zone_opens_its_menu() {
    let dir = testutil::fixture_dir("headless_zone_menu");
    let pngs = testutil::write_png_run(&dir, 1, 640, 480);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = false;
    app.show_chrome = true;
    screen.pass(&mut app, |_, _| {});
    let zone = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(300.0, 250.0));
    app.set_stats_region(Some(zone));
    let at = |app: &CimApp, p: Pos2| {
        app.view_ref(0)
            .img_to_screen(p.to_vec2(), app.panes[0].cell)
    };
    let right_click = |app: &mut CimApp, p: Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(p)],
            vec![button(true)],
            vec![button(false)],
            vec![],
        ] {
            screen.pass_with(app, events, |_, _| {});
        }
    };
    let off = at(&app, Pos2::new(500.0, 400.0));
    right_click(&mut app, off);
    assert!(app.probe_menu.is_none(), "off the zone: no menu");
    assert_eq!(app.stats_region, Some(zone), "nor cleared");
    let on = at(&app, zone.center());
    right_click(&mut app, on);
    assert!(app.probe_menu.is_some(), "on the zone: its menu");
    assert_eq!(app.stats_region, Some(zone));
}

/// A right-drag on the Probe panel's plot — over time, a zone's histogram,
/// a line's profile — zooms that plot, and leaves the image under the
/// window alone: no new zone, no new line.
#[test]
fn a_right_drag_zooms_each_comparison_plot() {
    let dir = testutil::fixture_dir("headless_plot_zoom");
    let pngs = testutil::write_png_run(&dir, 12, 64, 48);
    let inputs = vec![cli::Input::Sequence {
        token: dir.display().to_string(),
        files: pngs,
    }];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let zone = Rect::from_min_max(Pos2::new(4.0, 4.0), Pos2::new(30.0, 20.0));
    app.set_stats_region(Some(zone));

    let right_drag = |app: &mut CimApp, window: &str| {
        for _ in 0..3 {
            screen.pass(app, |_, _| {});
            wait_stats(app);
        }
        let mut r = None;
        screen.pass(app, |_, ctx| {
            r = ctx.memory(|m| m.area_rect(egui::Id::unique(window)))
        });
        let r = r.expect("the window is shown");
        let at = |t: f32| Pos2::new(r.left() + t * r.width(), r.top() + 0.6 * r.height());
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(at(0.4))],
            vec![button(at(0.4), true)],
            vec![egui::Event::PointerMoved(at(0.8))],
            vec![button(at(0.8), false)],
            vec![],
        ] {
            screen.pass_with(app, events, |_, _| {});
        }
    };

    app.open_probe(ProbeKind::Zone, ProbeTab::Time);
    right_drag(&mut app, "probe");
    assert!(app.measure.zoomed(), "Over time");

    app.open_probe(ProbeKind::Zone, ProbeTab::Frame);
    right_drag(&mut app, "probe");
    assert!(app.zone_zoom.zoomed(), "a zone's histogram");
    app.probe.show = false;
    screen.pass(&mut app, |_, _| {});
    assert!(!app.zone_zoom.zoomed(), "closing it forgets the zoom");

    let line = LineProfile {
        a: Pos2::new(2.0, 2.0),
        b: Pos2::new(60.0, 40.0),
    };
    app.line_profile = Some(line);
    app.open_probe(ProbeKind::Line, ProbeTab::Frame);
    right_drag(&mut app, "probe");
    assert!(app.line_zoom.zoomed(), "a line's profile");

    assert_eq!(app.stats_region, Some(zone));
    let kept = app.line_profile.expect("the line stays");
    assert_eq!((kept.a, kept.b), (line.a, line.b));
}

/// Every zone or line drawn is a new numbered probe, the last drawn the
/// active one; a probe made active again brings its zone back, a hidden one
/// is no longer the zone, a removed one takes its line with it, and the
/// Over time tab measures every shown probe.
#[test]
fn every_drawing_is_a_new_probe() {
    use super::rail::Tool;
    let dir = testutil::fixture_dir("headless_probes");
    let pngs = testutil::write_png_run(&dir, 3, 640, 480);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Sequence {
            token: dir.display().to_string(),
            files: pngs,
        }]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = false;
    app.show_chrome = true;
    screen.pass(&mut app, |_, _| {});
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let drag = |app: &mut CimApp, a: Pos2, b: Pos2| {
        for events in [
            vec![egui::Event::PointerMoved(a)],
            vec![button(a, true)],
            vec![egui::Event::PointerMoved(a + (b - a) * 0.5)],
            vec![egui::Event::PointerMoved(b)],
            vec![button(b, false)],
            vec![],
        ] {
            screen.pass_with(app, events, |_, _| {});
        }
    };
    app.tool = Tool::Zone;
    drag(&mut app, Pos2::new(600.0, 300.0), Pos2::new(700.0, 380.0));
    let first = app.stats_region.expect("a zone");
    drag(&mut app, Pos2::new(800.0, 450.0), Pos2::new(900.0, 520.0));
    let second = app.stats_region.expect("another zone");
    assert_ne!(first, second);
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probes.items.len(), 2, "two probes");
    assert_eq!(app.probes.zone, Some(2));

    app.activate_probe(1);
    assert_eq!(app.stats_region, Some(first), "the first zone is back");
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probes.items.len(), 2, "and no probe added");

    app.tool = Tool::Line;
    drag(&mut app, Pos2::new(500.0, 600.0), Pos2::new(700.0, 650.0));
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probes.items.len(), 3);
    assert_eq!(app.probes.line, Some(3));

    app.open_probe(ProbeKind::Zone, ProbeTab::Time);
    for _ in 0..3 {
        screen.pass(&mut app, |_, _| {});
    }
    let id = app.panes[0].id;
    assert_eq!(
        app.measure.measured_slots(),
        vec![(id, 1), (id, 2), (id, 3)],
        "every probe measured"
    );

    app.set_probe_hidden(1, true);
    assert_eq!(
        app.stats_region, None,
        "a hidden probe is no longer the zone"
    );
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probes.items.len(), 3, "but kept");
    app.remove_probe(3);
    assert!(app.line_profile.is_none(), "its line goes with it");
    screen.pass(&mut app, |_, _| {});
    assert_eq!(
        app.probes.items.iter().map(|k| k.n).collect::<Vec<_>>(),
        [1, 2]
    );
}

/// The rail's tool is what a left-drag on an image does: pan it, or draw
/// the zone or the line from where the button was pressed, the view left
/// alone. A click still only selects the pane, and keeps the line.
#[test]
fn the_picked_tool_takes_the_left_drag() {
    use super::rail::Tool;
    let dir = testutil::fixture_dir("headless_rail_tool");
    let pngs = testutil::write_png_run(&dir, 1, 640, 480);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = false; // `prepare` opened it, over the image
    app.show_chrome = true;
    screen.pass(&mut app, |_, _| {});

    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let drag = |app: &mut CimApp, a: Pos2, b: Pos2| {
        for events in [
            vec![egui::Event::PointerMoved(a)],
            vec![button(a, true)],
            vec![egui::Event::PointerMoved(a + (b - a) * 0.5)],
            vec![egui::Event::PointerMoved(b)],
            vec![button(b, false)],
            vec![],
        ] {
            screen.pass_with(app, events, |_, _| {});
        }
    };
    let (a, b) = (Pos2::new(700.0, 400.0), Pos2::new(900.0, 520.0));
    let on_image = |app: &CimApp, p: Pos2| {
        app.view_ref(0)
            .screen_to_img(p, app.panes[0].cell)
            .to_pos2()
    };

    let before = on_image(&app, a);
    drag(&mut app, a, b);
    let after = on_image(&app, b);
    assert!(
        (after - before).length() < 0.5,
        "Pan pans: {before:?} {after:?} cell {:?}",
        app.panes[0].cell
    );
    assert!(app.stats_region.is_none() && app.line_profile.is_none());

    let (ia, ib) = (on_image(&app, a), on_image(&app, b));
    app.tool = Tool::Zone;
    drag(&mut app, a, b);
    let zone = app.stats_region.expect("a zone");
    assert!((zone.min - ia).length() < 2.0, "{zone:?} from {ia:?}");
    assert!((zone.max - ib).length() < 2.0, "{zone:?} to {ib:?}");

    // Across the zone: it isn't moved.
    app.tool = Tool::Line;
    let (c, d) = (Pos2::new(780.0, 450.0), Pos2::new(860.0, 500.0));
    drag(&mut app, c, d);
    let line = app.line_profile.expect("a line");
    assert!((line.a - on_image(&app, c)).length() < 0.5);
    assert!((line.b - on_image(&app, d)).length() < 0.5);
    assert_eq!(app.stats_region, Some(zone));
    assert_eq!(on_image(&app, a), ia, "the view didn't move");

    // Off the zone and the line.
    let clear = Pos2::new(150.0, 800.0);
    for events in [
        vec![egui::Event::PointerMoved(clear)],
        vec![button(clear, true)],
        vec![button(clear, false)],
    ] {
        screen.pass_with(&mut app, events, |_, ctx| {
            let at = ctx.layer_id_at(clear).map(|l| l.order);
            assert_eq!(at, Some(egui::Order::Background));
        });
    }
    assert!(
        app.line_profile.is_none() && app.stats_region.is_none(),
        "a click off them clears the zone and the line"
    );

    // A click inside the zone keeps both, and selects the zone; Escape then
    // removes them. Low on the image, clear of the Probe panel.
    let (za, zb) = (Pos2::new(700.0, 600.0), Pos2::new(900.0, 780.0));
    app.tool = Tool::Zone;
    drag(&mut app, za, zb);
    app.tool = Tool::Line;
    drag(&mut app, Pos2::new(720.0, 620.0), Pos2::new(880.0, 640.0));
    assert!(app.stats_region.is_some() && app.line_profile.is_some());
    let inside = Pos2::new(800.0, 750.0);
    for events in [
        vec![egui::Event::PointerMoved(inside)],
        vec![button(inside, true)],
        vec![button(inside, false)],
        vec![],
    ] {
        screen.pass_with(&mut app, events, |_, ctx| {
            let at = ctx.layer_id_at(inside).map(|l| l.order);
            assert_eq!(at, Some(egui::Order::Background));
        });
    }
    assert!(app.stats_region.is_some() && app.line_profile.is_some());
    assert_eq!(app.probes.selected, app.probes.zone, "the click selects it");
    let esc = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    // No window open (a line doesn't open the Probe panel): Escape removes
    // the selected probe — the zone, which the click inside it selected —
    // and selects the line, which the next Escape removes.
    assert!(!app.probe.show);
    screen.pass_with(&mut app, vec![esc.clone()], |_, _| {});
    assert!(app.stats_region.is_none() && app.line_profile.is_some());
    assert_eq!(app.probes.selected, app.probes.line);
    screen.pass_with(&mut app, vec![esc], |_, _| {});
    assert!(app.stats_region.is_none() && app.line_profile.is_none());
    assert!(app.probes.items.is_empty());
}

/// The rail and its tab stay centred on the window when a sequence brings
/// the frame bar up.
#[test]
fn the_frame_bar_does_not_move_the_rail() {
    let dir = testutil::fixture_dir("headless_rail_centre");
    let pngs = testutil::write_png_run(&dir, 3, 64, 48);
    let still = cli::Input::Single(pngs[0].clone());
    let run = cli::Input::Sequence {
        token: dir.display().to_string(),
        files: pngs,
    };
    for (input, bar) in [(still, false), (run, true)] {
        let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
        let mut app = CimApp::with_context(
            &screen.ctx,
            Config::default(),
            Preload::start(vec![input]),
            cli::ViewState::default(),
        );
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app.show_chrome = true;
        for (pinned, id) in [(false, "tool_rail_tab"), (true, "tool_rail")] {
            app.config.rail_pinned = pinned;
            for _ in 0..4 {
                screen.pass(&mut app, |_, _| {});
            }
            let mut rect = None;
            screen.pass(&mut app, |_, ctx| {
                rect = ctx.memory(|m| m.area_rect(egui::Id::unique(id)));
            });
            let rect = rect.expect("shown");
            assert!((rect.center().y - 450.0).abs() <= 1.0, "{id} {rect:?}");
        }
        assert_eq!(app.framebar_h > 0.0, bar);
    }
}

/// Hiding the UI puts an image-only window over the whole monitor
/// (`overlay`), whose client area starts higher and is taller than this
/// window's (no title bar, no taskbar). Pinned to the screen rect the image
/// area had, the panes it draws put the image on the very same pixels, and
/// paint out to its edges; showing the UI again leaves the image where it
/// was. (The overlay's own window needs a real backend: here the pinned
/// layout is drawn in a window reporting the overlay's client rect.)
#[test]
fn the_ui_hidden_overlay_never_moves_the_image() {
    let dir = testutil::fixture_dir("headless_chrome_overlay");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    let windowed = Rect::from_min_size(Pos2::new(0.0, 30.0), Vec2::new(1600.0, 822.0));
    let full = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 900.0));
    screen.inner.set(Some(windowed));
    assert!(screen.prepare(&mut app, false));
    // The image's rect on the desktop.
    let on_screen = |app: &mut CimApp, inner: Rect| {
        let area = app.last_area;
        app.view_mut(0)
            .image_rect([96, 64], area)
            .translate(inner.min.to_vec2())
    };
    screen.pass(&mut app, |_, _| {});
    let before = on_screen(&mut app, windowed);
    // Hide: the bars go, the layout is pinned, and the overlay draws it.
    screen.pass(&mut app, |app, ctx| app.toggle_chrome(ctx));
    assert!(!app.show_chrome);
    app.pin_layout(windowed);
    screen.inner.set(Some(full));
    screen.pass(&mut app, |_, _| {});
    assert_eq!(on_screen(&mut app, full), before, "moved in the overlay");
    // ...yet the pane paints (and pans) out to the overlay's edges, over
    // the strips this window does not cover.
    assert_eq!(
        app.bleed(app.last_area),
        Rect::from_min_size(Pos2::ZERO, full.size())
    );
    // Show: the overlay goes, uncovering this window.
    screen.pass(&mut app, |app, ctx| app.toggle_chrome(ctx));
    app.chrome_fullscreen = None;
    screen.inner.set(Some(windowed));
    screen.pass(&mut app, |_, _| {});
    assert_eq!(on_screen(&mut app, windowed), before, "moved coming back");
    assert!(app.bleed.is_none());
}

/// The Transformations window keeps the width it opens at: a panel whose
/// content asked for the window's whole width used to grow it a little
/// every pass until it hit the screen edge (and then could not be
/// resized back), since egui 0.35 sizes a window to at least its content.
#[test]
fn the_transform_panel_does_not_grow() {
    let dir = testutil::fixture_dir("headless_transform_width");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_transform = true;
    let id = egui::Id::unique(super::canvas::TRANSFORM_WINDOW);
    let mut widths = Vec::new();
    for _ in 0..40 {
        screen.pass(&mut app, |_, ctx| {
            if let Some(r) = ctx.memory(|m| m.area_rect(id)) {
                widths.push(r.width());
            }
        });
    }
    let (first, last) = (widths[2], *widths.last().unwrap());
    assert!(
        (last - first).abs() < 1.0,
        "window width drifted {first} -> {last}: {widths:?}"
    );
}

/// The Agent window holds its height, floating and docked on the right —
/// its thread takes what the composer leaves, never a guess the window
/// grows to fit — and its message field has a width to type in.
#[test]
fn the_agent_window_does_not_grow() {
    use super::dock::PanelKind;
    use super::side_dock::Side;
    let dir = testutil::fixture_dir("headless_agent_height");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.chats.show = true;
    let id = egui::Id::unique(super::chat::AGENT_WINDOW);
    for docked in [false, true] {
        if docked {
            app.sided = vec![(PanelKind::Agent, Side::Right)];
        }
        let mut heights = Vec::new();
        for _ in 0..40 {
            screen.pass(&mut app, |_, ctx| {
                if let Some(r) = ctx.memory(|m| m.area_rect(id)) {
                    heights.push(r.height());
                }
            });
        }
        let (first, last) = (heights[4], *heights.last().unwrap());
        assert!(
            (last - first).abs() < 1.0,
            "docked {docked}: height drifted {first} -> {last}: {heights:?}"
        );
        let chat = app.chats.active.expect("General");
        // Lines written, then taken back: the field follows, the window not.
        for (draft, rows) in [("a\nb\nc", 3.0), ("", 1.0)] {
            app.chats.get_mut(chat).unwrap().draft = draft.into();
            // The agent at work, then not: its row takes from the thread.
            for busy in [true, true, true, false, false, false] {
                app.chats.status(busy);
                screen.pass(&mut app, |_, ctx| {
                    if let Some(r) = ctx.memory(|m| m.area_rect(id)) {
                        heights.push(r.height());
                    }
                });
            }
            let f = screen
                .ctx
                .read_response(egui::Id::unique(("chat_draft", chat)))
                .unwrap();
            let row = 12.0;
            assert!(
                f.rect.height() > rows * row && f.rect.height() < (rows + 1.0) * row * 1.5,
                "{rows} rows: field {:?}",
                f.rect
            );
            if rows == 1.0 {
                let h = super::chat::COMPOSER_H;
                assert!(
                    (f.rect.height() - h).abs() < 0.5 && (app.chats.field_h - h).abs() < 0.5,
                    "one line is as high as Send: field {:?}, row {}",
                    f.rect,
                    app.chats.field_h
                );
            }
            // Nothing between "Sent with" and the field.
            let shapes = screen.pass_shapes(&mut app, vec![], |_, _| {});
            let caption = shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == t!("chat.sent_with") => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
                .expect("the caption is drawn");
            let gap = f.rect.top() - caption.bottom();
            assert!(gap.abs() < 5.0, "{rows} rows: {gap} over the field");
        }
        let last = *heights.last().unwrap();
        assert!(
            (last - first).abs() < 1.0,
            "docked {docked}: lines grew the window {first} -> {last}: {heights:?}"
        );
        let field = screen
            .ctx
            .read_response(egui::Id::unique(("chat_draft", chat)))
            .expect("the message field is drawn");
        assert!(
            field.rect.width() > 150.0,
            "docked {docked}: field {:?}",
            field.rect
        );
    }
}

/// The Agent panel's shortcut, as its rail button, works only while an agent
/// is connected.
#[test]
fn the_agent_shortcut_needs_an_agent() {
    let dir = testutil::fixture_dir("headless_agent_shortcut");
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![]),
        cli::ViewState::default(),
    );
    app.headless = true;
    let ep = crate::channel::Endpoint::for_test(&dir);
    let crate::channel::Opened::Listening(server) = crate::channel::listen_at(ep, None) else {
        panic!("the channel opens");
    };
    app.channel = Some(server);
    app.apply_action(Action::ToggleAgent, &screen.ctx);
    assert!(!app.chats.show, "nobody there");
    app.chats.status(true);
    app.apply_action(Action::ToggleAgent, &screen.ctx);
    assert!(app.chats.show);
}

/// The first agent to connect is announced under the toolbar, centred on the
/// window; the notice's button opens the chat, the chat open takes the notice
/// down, and a later connection says nothing.
#[test]
fn an_agent_connecting_is_announced_once() {
    let dir = testutil::fixture_dir("headless_agent_notice");
    let id = egui::Id::unique("notice");
    // The notice's rect in a pass that painted its text.
    let drawn = |screen: &Screen, app: &mut CimApp, at: f64, events| {
        screen.clock.set(Some(at));
        let shapes = screen.pass_shapes(app, events, |_, _| {});
        let text = shapes.iter().find(
            |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == t!("chat.connected")),
        )?;
        assert!(text.clip_rect.top() >= app.toolbar_h - 0.5, "over the bar");
        screen.ctx.memory(|m| m.area_rect(id))
    };
    for click in [true, false] {
        let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
        let mut app = CimApp::with_context(
            &screen.ctx,
            Config::default(),
            Preload::start(vec![]),
            cli::ViewState::default(),
        );
        app.headless = true;
        app.show_chrome = true;
        let ep = crate::channel::Endpoint::for_test(&dir.join(click.to_string()));
        let crate::channel::Opened::Listening(server) = crate::channel::listen_at(ep, None) else {
            panic!("the channel opens");
        };
        app.channel = Some(server);
        assert!(drawn(&screen, &mut app, 1.0, vec![]).is_none(), "nobody");

        app.chats.status(true);
        for i in 0..4 {
            drawn(&screen, &mut app, 1.1 + 0.05 * i as f64, vec![]);
        }
        let r = drawn(&screen, &mut app, 2.0, vec![]).expect("announced");
        assert!((r.center().x - 800.0).abs() <= 1.0, "centred: {r:?}");
        assert!(r.top() >= app.toolbar_h + HEADER_H, "clear of it: {r:?}");

        if click {
            // Its button: left of the cross at its right end.
            let pos = egui::Pos2::new(r.right() - 50.0, r.center().y);
            for pressed in [true, false] {
                let press = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                let events = vec![egui::Event::PointerMoved(pos), press];
                drawn(&screen, &mut app, 2.1, events);
            }
            assert!(app.chats.show, "the button opens the chat");
        } else {
            app.apply_action(Action::ToggleAgent, &screen.ctx);
        }
        assert!(drawn(&screen, &mut app, 2.2, vec![]).is_none(), "chat open");

        app.chats.show = false;
        app.chats.status(false);
        drawn(&screen, &mut app, 2.3, vec![]);
        app.chats.status(true);
        for i in 0..4 {
            let again = drawn(&screen, &mut app, 2.4 + 0.3 * i as f64, vec![]);
            assert!(again.is_none(), "said once");
        }
    }
}

/// No window grows by itself: each panel opened alone, floating, keeps
/// every window's width and height over 40 frames (AGENTS.md: content
/// sized from a window must fit it; once the histogram chips, then the
/// Agent window's thread did not).
#[test]
fn no_window_grows_by_itself() {
    use super::dock::PanelKind;
    let dir = testutil::fixture_dir("headless_no_growth");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let mut grew = Vec::new();
    for kind in PanelKind::ALL {
        let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
        let mut app = CimApp::with_context(
            &screen.ctx,
            Config::default(),
            Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
            cli::ViewState::default(),
        );
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        app.open_panel(kind);
        let mut seen: HashMap<egui::Id, Vec<Vec2>> = HashMap::new();
        for _ in 0..40 {
            screen.pass(&mut app, |_, ctx| {
                ctx.memory(|m| {
                    for layer in m.areas().visible_layer_ids() {
                        if let Some(r) = m.area_rect(layer.id) {
                            seen.entry(layer.id).or_default().push(r.size());
                        }
                    }
                })
            });
        }
        for sizes in seen.values().filter(|v| v.len() > 8) {
            let (first, last) = (sizes[6], *sizes.last().unwrap());
            if (last - first).abs().max_elem() >= 1.0 {
                grew.push(format!("{kind:?}: {first:?} -> {last:?}"));
            }
        }
    }
    assert!(grew.is_empty(), "windows grew: {grew:#?}");
}

/// The Layers window holds its width over its layers, options and
/// classes (§14).
#[test]
fn the_layers_window_does_not_grow() {
    let dir = testutil::fixture_dir("headless_layers_width");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let csv = dir.join("a fairly long layer file name for the panel.csv");
    std::fs::write(
        &csv,
        "class,score,x,y,dx,dy,a rather long note column\ncar,0.9,4,4,1,0,n\npedestrian crossing,0.3,8,8,0,1,m\n",
    )
    .unwrap();
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, csv)],
        ..Default::default()
    };
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        view,
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert_eq!(app.panes[0].layers[0].classes[0].len(), 2);
    // A mapping too: the class set, the files' rows.
    let groups = dir.join("groups with a long name.csv");
    std::fs::write(&groups, "car,vehicle\n").unwrap();
    app.set_layer_classes(crate::layers::ClassFiles {
        ontology: None,
        mapping: Some(groups),
    });
    app.show_layers = true;
    // The selected layer's kind settings, and a faded layer, shown too.
    let path = app.panes[0].layer_files[0].clone();
    app.layer_sel = Some((app.panes[0].id, path.clone()));
    app.panes[0].layer_alpha.insert(path, 0.4);
    let id = egui::Id::unique(super::layers::LAYERS_WINDOW);
    let section = |key: &str| {
        let id = super::layers::section_id(key);
        egui::collapsing_header::CollapsingState::load(&screen.ctx, id).expect("the section shows")
    };
    // As it opens, Display and Opacity folded, then with everything shown.
    for all in [false, true] {
        if all {
            for (key, open) in [
                ("files", true),
                ("display", false),
                ("opacity", false),
                ("classes", true),
            ] {
                let mut s = section(key);
                assert_eq!(s.is_open(), open, "{key} at first");
                s.set_open(true);
                s.store(&screen.ctx);
            }
        }
        let mut widths = Vec::new();
        for _ in 0..40 {
            screen.pass(&mut app, |_, ctx| {
                if let Some(r) = ctx.memory(|m| m.area_rect(id)) {
                    widths.push(r.width());
                }
            });
        }
        assert!(widths.len() > 2, "the window shows");
        let (first, last) = (widths[2], *widths.last().unwrap());
        assert!(
            (last - first).abs() < 1.0,
            "all {all}: window width drifted {first} -> {last}: {widths:?}"
        );
    }
}

/// A selected overlay with a long name is cut to the panel's room: the
/// panel keeps its width, and holds it.
#[test]
fn a_long_overlay_name_does_not_widen_the_transform_panel() {
    let dir = testutil::fixture_dir("headless_overlay_width");
    let pngs = testutil::write_png_run(&dir, 2, 96, 64);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(pngs.iter().cloned().map(cli::Input::Single).collect()),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_transform = true;
    let id = egui::Id::unique(super::canvas::TRANSFORM_WINDOW);
    let width = |app: &mut CimApp| {
        let mut w = 0.0;
        for _ in 0..10 {
            screen.pass(app, |_, ctx| {
                w = ctx.memory(|m| m.area_rect(id)).map_or(0.0, |r| r.width());
            });
        }
        w
    };
    let plain = width(&mut app);
    app.panes[1].custom_name = Some("a very long overlay source name ".repeat(6));
    app.visual_mut(0).overlay = Some(OverlaySpec {
        src_id: app.panes[1].id,
        color: Color32::RED,
        opacity: 0.5,
        shown: true,
    });
    let with = width(&mut app);
    assert!(plain > 0.0);
    assert!((with - plain).abs() < 1.0, "{plain} -> {with}");
    assert!((width(&mut app) - with).abs() < 1.0, "it drifts");
}

/// The keyboard shortcuts open beside Settings, touching neither it nor
/// the screen's edge, and hold still from frame to frame.
#[test]
fn the_shortcuts_dock_beside_settings() {
    let dir = testutil::fixture_dir("headless_shortcuts");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    // Wide enough for the panel on Settings' right (with its Reset
    // column, it goes left of it on a 1600-point screen).
    let screen = Screen::new((1800.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_settings = true;
    app.settings_side = Some(PanelKind::Shortcuts);
    let keys = super::super::dock::side_panel_id(PanelKind::Shortcuts);
    let mut rects = Vec::new();
    for _ in 0..30 {
        screen.pass(&mut app, |_, ctx| {
            if let Some(r) = ctx.memory(|m| m.area_rect(keys)) {
                rects.push(r);
            }
        });
    }
    let (first, last) = (rects[3], *rects.last().unwrap());
    assert!(
        (last.min - first.min).length() < 1.0 && (last.size() - first.size()).length() < 1.0,
        "shortcuts panel drifted {first:?} -> {last:?}"
    );
    // The header (and its move button) spans the whole panel: the width
    // it is laid out at is the one the list took, the frame's stroke aside.
    let mut header_w = None;
    screen.pass(&mut app, |_, ctx| {
        header_w = ctx.data(|d| d.get_temp::<f32>(keys.with("width")));
    });
    let header_w = header_w.expect("the measured width");
    assert!(
        last.width() - header_w <= 3.0,
        "header {header_w} short of the panel {}",
        last.width()
    );
    assert!(last.width() >= super::panels::SHORTCUTS_W);
    assert!(last.right() <= 1800.0 + 0.5 && last.left() >= -0.5);

    // Dragging Settings by its title carries the shortcuts along.
    let win = egui::Id::unique(super::panels::SETTINGS_WINDOW);
    let mut settings = None;
    screen.pass(&mut app, |_, ctx| {
        settings = ctx.memory(|m| m.area_rect(win))
    });
    let settings = settings.expect("the Settings window");
    let gap = last.left() - settings.right();
    assert!(
        (0.0..=8.0).contains(&gap),
        "beside Settings: {settings:?} {last:?}"
    );
    let grab = Pos2::new(settings.left() + 30.0, settings.top() + 10.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    screen.pass_with(
        &mut app,
        vec![egui::Event::PointerMoved(grab), button(grab, true)],
        |_, _| {},
    );
    let mut end = grab;
    for k in 1..=4 {
        end = grab + Vec2::new(-20.0 * k as f32, 25.0 * k as f32);
        screen.pass_with(&mut app, vec![egui::Event::PointerMoved(end)], |_, _| {});
    }
    screen.pass_with(&mut app, vec![button(end, false)], |_, _| {});
    let (mut moved, mut keys_at) = (None, None);
    for _ in 0..3 {
        screen.pass(&mut app, |_, ctx| {
            moved = ctx.memory(|m| m.area_rect(win));
            keys_at = ctx.memory(|m| m.area_rect(keys));
        });
    }
    let (moved, keys_at) = (moved.unwrap(), keys_at.unwrap());
    assert!(moved.top() > settings.top() + 50.0, "Settings moved");
    assert!(
        app.side_attached(super::dock::PanelKind::Shortcuts),
        "still attached"
    );
    assert_eq!(keys_at.top(), moved.top(), "{moved:?} {keys_at:?}");
    assert!((keys_at.left() - moved.right() - gap).abs() < 1.0);
}

/// The Export window sizes to its content both ways — widened by the
/// frame range's slider, narrowed again when it goes — and its preview
/// stays docked to its right edge throughout.
#[test]
fn the_export_window_fits_its_content() {
    let dir = testutil::fixture_dir("headless_export_fit");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[64, 48]; 8]);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif)]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = true;
    let win = egui::Id::unique(super::export_ui::EXPORT_WINDOW);
    let preview = super::super::dock::side_panel_id(PanelKind::ExportPreview);
    let settle = |app: &mut CimApp| {
        let mut r = (None, None);
        for _ in 0..6 {
            screen.pass(app, |_, ctx| {
                r = (
                    ctx.memory(|m| m.area_rect(win)),
                    ctx.memory(|m| m.area_rect(preview)),
                )
            });
        }
        let (w, p) = (r.0.expect("Export"), r.1.expect("preview"));
        assert!(
            (p.left() - w.right() - 4.0).abs() < 1.5 && p.top() == w.top(),
            "preview beside Export: {w:?} {p:?}"
        );
        w
    };
    let narrow = settle(&mut app);
    app.export.range = Some((0, 7));
    let wide = settle(&mut app);
    assert!(
        wide.width() > narrow.width() + 20.0,
        "{narrow:?} -> {wide:?}"
    );
    app.export.range = None;
    let back = settle(&mut app);
    assert!(
        (back.width() - narrow.width()).abs() < 1.0,
        "shrinks back: {narrow:?} -> {back:?}"
    );
}

/// A panel moved into the view takes the cell after the panes', in the
/// grid and beside a Single view alike, gives it back when closed, and its
/// centred content settles (no frame-to-frame drift).
#[test]
fn a_panel_in_the_view_takes_a_cell() {
    use super::dock::PanelKind;
    let dir = testutil::fixture_dir("headless_dock");
    let pngs = testutil::write_png_run(&dir, 2, 96, 64);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config {
            max_columns: 3,
            ..Config::default()
        },
        Preload::start(pngs.iter().map(|p| cli::Input::Single(p.clone())).collect()),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.mode = Mode::Grid;
    app.show_help = true;
    screen.pass(&mut app, |_, _| {});
    let area = app.last_area;
    let halves = app.grid_cells(&[0, 1], area);
    assert!((halves[0].1.width() - area.width() / 2.0).abs() < 1.0);

    app.toggle_dock(PanelKind::Help);
    let docked = egui::Id::unique(("docked_panel", PanelKind::Help));
    let mut rects = Vec::new();
    for _ in 0..6 {
        screen.pass(&mut app, |_, ctx| {
            rects.push(ctx.memory(|m| m.area_rect(docked)))
        });
    }
    // Three slots: the two panes, then the panel.
    let thirds = app.grid_cells(&[0, 1], area);
    assert!((thirds[1].1.width() - area.width() / 3.0).abs() < 1.0);
    let cell = app.panel_cell(PanelKind::Help).expect("in the view");
    assert!((cell.min.x - thirds[1].1.max.x).abs() < 1.0);
    let shown = rects.last().unwrap().expect("drawn in its cell");
    assert!(
        (shown.min.x - cell.min.x).abs() < 1.0 && shown.min.y >= cell.min.y,
        "{shown:?} at {cell:?}"
    );
    assert_eq!(rects[rects.len() - 2], rects[rects.len() - 1], "settled");
    // The panes' own cells really shrank.
    assert!((app.panes[1].cell.width() - area.width() / 3.0).abs() < 1.0);

    // Dragged by its header onto the first pane's cell: it takes that
    // slot and the panes shift right, as a pane's drag would.
    let grab = Pos2::new(shown.center().x, shown.min.y + 10.0);
    let target = thirds[0].1.center() + Vec2::new(0.0, 10.0 - cell.height() / 2.0);
    let press = |pressed| egui::Event::PointerButton {
        pos: grab,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    screen.pass_with(
        &mut app,
        vec![egui::Event::PointerMoved(grab), press(true)],
        |_, _| {},
    );
    for k in 1..=4 {
        let p = grab + (target - grab) * (k as f32 / 4.0);
        screen.pass_with(&mut app, vec![egui::Event::PointerMoved(p)], |_, _| {});
    }
    assert!(app.panel_drag.is_some(), "the drag was taken up");
    let release = egui::Event::PointerButton {
        pos: target,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    };
    screen.pass_with(&mut app, vec![release], |_, _| {});
    screen.pass(&mut app, |_, _| {});
    assert!(app.panel_drag.is_none());
    let moved = app.panel_cell(PanelKind::Help).unwrap();
    assert!((moved.min.x - area.min.x).abs() < 1.0, "{moved:?}");
    let shifted = app.grid_cells(&[0, 1], area);
    assert!((shifted[0].1.min.x - thirds[1].1.min.x).abs() < 1.0);

    // Single: the view and the panel share the area.
    app.mode = Mode::Single;
    screen.pass(&mut app, |_, _| {});
    assert!((app.panes[app.current].cell.width() - area.width() / 2.0).abs() < 1.0);
    // ...in the order the drag left: the panel first.
    assert!(app.single_area().min.x > area.center().x - 1.0);
    assert!((app.single_area().width() - area.width() / 2.0).abs() < 1.0);

    // Closed, it gives the cell back; reopened, it takes it again.
    app.show_help = false;
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.panes[app.current].cell, area);
    app.show_help = true;
    screen.pass(&mut app, |_, _| {});
    assert!(app.panel_cell(PanelKind::Help).is_some());

    // Moved back out: a window again.
    app.toggle_dock(PanelKind::Help);
    screen.pass(&mut app, |_, _| {});
    assert!(app.panel_cell(PanelKind::Help).is_none());
    assert_eq!(app.panes[app.current].cell, area);
}

/// A side panel (here the LUT editor) is part of its floating parent:
/// dragging it moves nothing. With the parent in the view it can be
/// dragged away, and stays where it was left; the parent floating again
/// takes it back beside it.
#[test]
fn a_side_panel_can_be_dragged_away() {
    use super::dock::PanelKind;
    let dir = testutil::fixture_dir("headless_side_drag");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_transform = true;
    app.config.lut_editor = true;
    let lut = super::super::dock::side_panel_id(PanelKind::LutEditor);
    let rect = |screen: &Screen, app: &mut CimApp| {
        let mut r = None;
        screen.pass(app, |_, ctx| r = ctx.memory(|m| m.area_rect(lut)));
        r.expect("the LUT editor is shown")
    };
    // Grab its header's empty middle and drag it down by 100.
    let drag = |screen: &Screen, app: &mut CimApp, from: Rect| {
        let grab = Pos2::new(from.center().x, from.min.y + 12.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        screen.pass_with(
            app,
            vec![egui::Event::PointerMoved(grab), button(grab, true)],
            |_, _| {},
        );
        let mut end = grab;
        for k in 1..=4 {
            end = grab + Vec2::new(0.0, 25.0 * k as f32);
            screen.pass_with(app, vec![egui::Event::PointerMoved(end)], |_, _| {});
        }
        screen.pass_with(app, vec![button(end, false)], |_, _| {});
    };
    let settle = |screen: &Screen, app: &mut CimApp| {
        for _ in 0..3 {
            screen.pass(app, |_, _| {});
        }
    };
    settle(&screen, &mut app);
    let floating = rect(&screen, &mut app);
    drag(&screen, &mut app, floating);
    settle(&screen, &mut app);
    assert!(
        app.side_attached(PanelKind::LutEditor),
        "beside a floating parent it can't be dragged away"
    );
    assert_eq!(rect(&screen, &mut app).min, floating.min);

    // The parent in the view: now it can.
    app.toggle_dock(PanelKind::Transform);
    settle(&screen, &mut app);
    let before = rect(&screen, &mut app);
    drag(&screen, &mut app, before);
    let after = rect(&screen, &mut app);
    assert!(
        !app.side_attached(PanelKind::LutEditor),
        "detached by the drag"
    );
    assert!(after.min.y > before.min.y + 50.0, "{before:?} -> {after:?}");
    // It stays there over the following frames, no longer pulled back.
    settle(&screen, &mut app);
    assert_eq!(rect(&screen, &mut app).min, after.min);

    // The parent floating again takes it back beside it.
    app.toggle_dock(PanelKind::Transform);
    assert!(app.side_attached(PanelKind::LutEditor), "re-attached");
    settle(&screen, &mut app);
    assert_eq!(rect(&screen, &mut app).min, floating.min);
}

/// The Pipette pins the pixel clicked as a 1 × 1 stats zone, and a drag pans
/// as with the Pan tool; its size grows round the centre (an even
/// side's extra pixel after it), by the window's value or the wheel; and the
/// Pin pixel shortcut pins with any tool.
#[test]
fn the_pipette_pins_a_pixel_as_the_zone() {
    use super::rail::Tool;
    let dir = testutil::fixture_dir("headless_pipette");
    let pngs = testutil::write_png_run(&dir, 1, 640, 480);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.export.show = false;
    app.show_chrome = true;
    screen.pass(&mut app, |_, _| {});

    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let on_image = |app: &CimApp, p: Pos2| {
        app.view_ref(0)
            .screen_to_img(p, app.panes[0].cell)
            .to_pos2()
    };
    let pixel = |app: &CimApp, p: Pos2| {
        let q = on_image(app, p);
        Pos2::new(q.x.floor(), q.y.floor())
    };
    let square =
        |c: Pos2, n: f32, before: f32| Rect::from_min_size(c - Vec2::splat(before), Vec2::splat(n));

    // Low and left on the image, clear of the Pixel window.
    let at = |app: &CimApp, x: f32, y: f32| {
        app.view_ref(0)
            .img_to_screen(Vec2::new(x, y), app.panes[0].cell)
    };
    app.tool = Tool::Pipette;
    let p = at(&app, 100.3, 380.6);
    for events in [
        vec![egui::Event::PointerMoved(p)],
        vec![button(p, true)],
        vec![button(p, false)],
        vec![],
    ] {
        screen.pass_with(&mut app, events, |_, _| {});
    }
    let c = pixel(&app, p);
    assert_eq!(app.stats_region, Some(square(c, 1.0, 0.0)), "a click pins");
    assert_eq!(app.pipette.pin.map(|(r, _)| r), app.stats_region);

    let q = at(&app, 140.5, 420.5);
    let held = on_image(&app, p);
    let pinned = app.stats_region;
    for events in [
        vec![button(p, true)],
        vec![egui::Event::PointerMoved(p + (q - p) * 0.5)],
        vec![egui::Event::PointerMoved(q)],
        vec![button(q, false)],
        vec![],
    ] {
        screen.pass_with(&mut app, events, |_, _| {});
    }
    assert_eq!(app.stats_region, pinned, "a drag leaves the pin");
    assert_eq!(on_image(&app, q), held, "and pans the view");
    let c = pixel(&app, p);
    let q = app
        .view_ref(0)
        .img_to_screen(c.to_vec2() + Vec2::splat(0.5), app.panes[0].cell);
    for events in [
        vec![egui::Event::PointerMoved(q)],
        vec![button(q, true)],
        vec![button(q, false)],
        vec![],
    ] {
        screen.pass_with(&mut app, events, |_, _| {});
    }
    assert_eq!(app.stats_region, Some(square(c, 1.0, 0.0)));

    app.resize_probe(4);
    assert_eq!(app.stats_region, Some(square(c, 4.0, 1.0)));
    app.probe_wheel(40.0);
    assert_eq!(app.pipette.size, 5);
    assert_eq!(app.stats_region, Some(square(c, 5.0, 2.0)));
    app.probe_wheel(-20.0);
    assert_eq!(app.pipette.size, 5, "half a notch is no step yet");
    app.probe_wheel(-20.0);
    assert_eq!(app.pipette.size, 4);

    // The shortcut, with the Pan tool, at the pixel under the cursor.
    app.tool = Tool::Pan;
    let r = at(&app, 200.5, 300.5);
    screen.pass_with(&mut app, vec![egui::Event::PointerMoved(r)], |_, _| {});
    let k = egui::Event::Key {
        key: egui::Key::K,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    screen.pass_with(&mut app, vec![k], |_, _| {});
    let c = pixel(&app, r);
    assert_eq!(app.stats_region, Some(square(c, 4.0, 1.0)));

    // H picks Pan; J shows and hides the Probe panel.
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    screen.pass_with(&mut app, vec![key(egui::Key::H)], |_, _| {});
    assert_eq!(app.tool, Tool::Pan);
    let shown = app.probe.show;
    screen.pass_with(&mut app, vec![key(egui::Key::J)], |_, _| {});
    assert_eq!(app.probe.show, !shown);
}

/// On a turned or mirrored pane a probe's zone holds the pixel it is centred
/// on, and reads back to it.
#[test]
fn a_probe_holds_its_pixel_on_a_turned_pane() {
    let dir = testutil::fixture_dir("headless_pipette_turned");
    let pngs = testutil::write_png_run(&dir, 1, 640, 480);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let f = app.frame_disp(0);
    let size = app.disp_size(0);
    for (deg, flip) in [
        (0.0, [false; 2]),
        (30.0, [false; 2]),
        (-75.0, [true, false]),
        (0.0, [false, true]),
    ] {
        app.set_rotation(0, deg);
        app.set_flip(0, flip);
        for px in [[0_i64, 0], [123, 45], [639, 479]] {
            for n in 1..=6 {
                let rect = app.probe_rect(0, px, n);
                assert_eq!(
                    app.probe_centre(0, rect),
                    px,
                    "{deg}° {flip:?} {px:?} n {n}"
                );
            }
            let zone = app.zone_at(0, app.probe_rect(0, px, 1), f);
            let (x, y) = (px[0] as usize, px[1] as usize);
            assert_eq!(
                zone.bounds(size),
                Some((x, y, x + 1, y + 1)),
                "{deg}° {flip:?} {px:?}"
            );
        }
    }
}

/// A pinned `n` × `n` probe holds exactly the `n` × `n` image pixels round
/// its pixel, however the pane is turned — and its outline is their edges.
#[test]
fn a_pinned_probe_holds_whole_pixels_on_a_turned_pane() {
    let dir = testutil::fixture_dir("headless_pin_block");
    let pngs = testutil::write_png_run(&dir, 1, 640, 480);
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let f = app.frame_disp(0);
    let size = app.disp_size(0);
    for deg in [0.0, 30.0, 45.0, -75.0] {
        app.set_rotation(0, deg);
        for n in [1_u32, 2, 3, 5] {
            app.pipette.size = n;
            app.pin_pixel(0, [100, 60], true);
            let reg = app.stats_region.expect("pinned");
            let zone = app.zone_at(0, reg, f);
            assert!(zone.block.is_some(), "{deg}° n {n}");
            let b = (n as usize - 1) / 2;
            let (x0, y0) = (100 - b, 60 - b);
            let want = (x0, y0, x0 + n as usize, y0 + n as usize);
            assert_eq!(zone.bounds(size), Some(want), "{deg}° n {n}");
            let ring = zone.outline(size);
            assert_eq!(ring.len(), 4, "{deg}° n {n}");
            assert!(ring.contains(&Pos2::new(x0 as f32, y0 as f32)));
        }
    }
    // A zone drawn by hand stays the pixels under its rectangle.
    app.set_rotation(0, 45.0);
    let drawn = Rect::from_min_size(Pos2::new(200.0, 150.0), Vec2::new(40.0, 25.0));
    app.set_stats_region(Some(drawn));
    assert!(app.zone_at(0, drawn, f).block.is_none());
}

/// The Probe panel shows one probe, and its kind follows the tool: the
/// Pipette opens it on a pixel, the Zone and Line tools switch it, Pan
/// leaves it.
#[test]
fn the_probe_kind_follows_the_tool() {
    use super::rail::Tool;
    let dir = testutil::fixture_dir("headless_probe_kind");
    let pngs = testutil::write_png_run(&dir, 3, 64, 48);
    let inputs = vec![cli::Input::Sequence {
        token: dir.display().to_string(),
        files: pngs,
    }];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    assert!(!app.probe.show);

    app.tool = Tool::Pipette;
    screen.pass(&mut app, |_, _| {});
    assert!(app.probe.show, "the Pipette's readout is the panel");
    assert_eq!(app.probe.kind, ProbeKind::Pixel);

    app.tool = Tool::Line;
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probe.kind, ProbeKind::Line);
    app.tool = Tool::Zone;
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probe.kind, ProbeKind::Zone);
    app.tool = Tool::Pan;
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probe.kind, ProbeKind::Zone, "Pan draws nothing: kept");

    let mut at = None;
    screen.pass(&mut app, |_, ctx| {
        at = ctx.memory(|m| m.area_rect(egui::Id::unique("probe")))
    });
    assert!(at.is_some(), "the panel is shown");
    app.open_probe(ProbeKind::Pixel, ProbeTab::Time);
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.probe.tab, ProbeTab::Time);
}

/// A line measured over time measures every frame in memory.
#[test]
fn a_line_over_time_measures_every_frame() {
    let dir = testutil::fixture_dir("headless_kymograph");
    let pngs = testutil::write_png_run(&dir, 4, 64, 48);
    let inputs = vec![cli::Input::Sequence {
        token: dir.display().to_string(),
        files: pngs,
    }];
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let len = app.timeline_len();
    let from = Instant::now();
    while app.panes[0].media.resident_count() < len {
        assert!(from.elapsed() < Duration::from_secs(10), "load stalled");
        screen.pass(&mut app, |_, _| {});
    }
    let lp = LineProfile {
        a: Pos2::new(2.0, 2.0),
        b: Pos2::new(42.0, 32.0),
    };
    let from = Instant::now();
    loop {
        app.measure.drain(&mut app.work.measure);
        let (_, fresh) = app.measure_series(0, 0, crate::app::measure::Source::Line(lp), len);
        if fresh == len {
            break;
        }
        assert!(from.elapsed() < Duration::from_secs(10), "measure stalled");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A new line doesn't open the Probe panel; an open one shows it.
#[test]
fn a_new_line_does_not_open_the_probe_panel() {
    use super::rail::Tool;
    let dir = testutil::fixture_dir("headless_probe_auto");
    let pngs = testutil::write_png_run(&dir, 1, 640, 480);
    let inputs = vec![cli::Input::Sequence {
        token: dir.display().to_string(),
        files: pngs,
    }];
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(inputs),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let draw = |app: &mut CimApp| {
        let (a, b) = (Pos2::new(700.0, 650.0), Pos2::new(900.0, 700.0));
        for events in [
            vec![egui::Event::PointerMoved(a)],
            vec![button(a, true)],
            vec![egui::Event::PointerMoved(a + (b - a) * 0.5)],
            vec![egui::Event::PointerMoved(b)],
            vec![button(b, false)],
            vec![],
        ] {
            screen.pass_with(app, events, |_, _| {});
        }
        assert!(app.line_profile.is_some(), "a line");
    };

    app.tool = Tool::Line;
    screen.pass(&mut app, |_, _| {});
    assert!(!app.probe.show);
    draw(&mut app);
    assert!(!app.probe.show, "a new line leaves the panel closed");

    app.open_probe(ProbeKind::Zone, ProbeTab::Frame);
    draw(&mut app);
    assert_eq!(app.probe.kind, ProbeKind::Line, "an open panel shows it");
    app.line_profile = None;
    screen.pass(&mut app, |_, _| {});
    assert!(app.probe.show, "and stays when it goes");
}

/// Where windows were docked comes back with the config: sides in order, the
/// sides' thickness and the grid cells; a key this build doesn't know is
/// skipped. A pass writes the same places back.
#[test]
fn docked_windows_come_back_where_they_were() {
    use super::dock::PanelKind;
    use super::side_dock::Side;
    let docks = crate::settings::DockPlaces {
        sides: vec![
            ("dai".into(), "right".into()),
            ("probe".into(), "right".into()),
            ("gone".into(), "left".into()),
            ("settings".into(), "nowhere".into()),
        ],
        side_size: Some([300.0, 410.0, 10.0, 220.0]),
        weights: vec![("dai".into(), 2.5), ("gone".into(), 3.0)],
        cells: vec![("help".into(), 2)],
    };
    let config = Config {
        docks,
        ..Default::default()
    };
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        config,
        Preload::start(Vec::new()),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert_eq!(
        app.sided,
        [
            (PanelKind::Dai, Side::Right),
            (PanelKind::Probe, Side::Right)
        ]
    );
    assert_eq!(app.docked, [(PanelKind::Help, 2)]);
    assert_eq!(app.side_size[1], 410.0);
    assert_eq!(app.side_weight.get(&PanelKind::Dai), Some(&2.5));
    assert!(
        app.side_size[2] >= 160.0,
        "a side keeps its least thickness"
    );
    let before = app.config.docks.sides.len();
    screen.pass(&mut app, |_, _| {});
    assert_eq!(app.config.docks.sides.len(), before - 2);
    assert_eq!(app.config.docks.cells, [("help".to_owned(), 2)]);
}

/// The view command carries the docks: replayed, the windows open where
/// they were, each side at its thickness and the windows at their shares;
/// the view command's own window is left out.
#[test]
fn the_view_command_replays_the_docks() {
    use super::dock::PanelKind;
    use super::side_dock::Side;
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let new = || {
        let mut app = CimApp::with_context(
            &screen.ctx,
            Config::default(),
            Preload::start(Vec::new()),
            cli::ViewState::default(),
        );
        app.headless = true;
        app
    };
    let mut live = new();
    live.sided = vec![
        (PanelKind::Probe, Side::Right),
        (PanelKind::Help, Side::Right),
        (PanelKind::ViewCmd, Side::Bottom),
    ];
    live.docked = vec![(PanelKind::Manager, 1)];
    (live.probe.show, live.show_help, live.show_viewcmd) = (true, true, true);
    live.show_manager = true;
    live.side_size[1] = 512.0;
    live.side_weight.insert(PanelKind::Probe, 1.5);
    let cmd = live.view_command();
    assert!(cmd.contains("--dock right=512:probe/1.5,help"), "{cmd}");
    assert!(cmd.contains("--dock view=1:manager"), "{cmd}");
    assert!(!cmd.contains("bottom"), "{cmd}");
    let (parsed, _) = cli::parse_command(&cmd).expect("parses");
    let mut replay = new();
    replay.apply_view_state(parsed);
    assert_eq!(
        replay.sided,
        [
            (PanelKind::Probe, Side::Right),
            (PanelKind::Help, Side::Right)
        ]
    );
    assert_eq!(replay.docked, [(PanelKind::Manager, 1)]);
    assert!(replay.probe.show && replay.show_help && replay.show_manager);
    assert_eq!(replay.side_size[1], 512.0);
    assert_eq!(replay.side_weight.get(&PanelKind::Probe), Some(&1.5));
}

/// Docking like VS Code: a window dragged with Ctrl is hidden while the view
/// shows where it would dock; Ctrl released mid-drag brings it back under the
/// pointer as it was grabbed; a release with Ctrl docks it, and the panes
/// ease out of its way rather than jump.
#[test]
fn a_window_held_with_ctrl_hides_and_docks() {
    use super::dock::PanelKind;
    use super::side_dock::Side;
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(Vec::new()),
        cli::ViewState::default(),
    );
    app.headless = true;
    let mut t = 100.0;
    screen.clock.set(Some(t));
    let tick = |t: &mut f64, dt: f64| {
        *t += dt;
        screen.clock.set(Some(*t));
    };
    app.show_settings = true;
    let win = egui::Id::unique(super::panels::SETTINGS_WINDOW);
    let mut rect = None;
    for _ in 0..4 {
        tick(&mut t, 1.0 / 60.0);
        screen.pass(&mut app, |_, ctx| rect = ctx.memory(|m| m.area_rect(win)));
    }
    let settings = rect.expect("the Settings window");
    let full = app.last_area;
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    let grab = Pos2::new(settings.left() + 30.0, settings.top() + 10.0);
    let move_to = |app: &mut CimApp, t: &mut f64, p: Pos2| {
        tick(t, 1.0 / 60.0);
        screen.pass_with(app, vec![egui::Event::PointerMoved(p)], |_, _| {});
    };
    tick(&mut t, 1.0 / 60.0);
    screen.pass_with(
        &mut app,
        vec![egui::Event::PointerMoved(grab), button(grab, true)],
        |_, _| {},
    );
    for k in 1..=4 {
        move_to(&mut app, &mut t, grab + Vec2::new(10.0 * k as f32, 0.0));
    }
    assert!(app.side_drag.is_some(), "the drag is followed");
    assert!(!app.panel_hidden(PanelKind::Settings));

    // Ctrl, near the right edge: hidden, the right side targeted.
    screen.mods.set(egui::Modifiers::CTRL);
    let edge = Pos2::new(1500.0, 450.0);
    move_to(&mut app, &mut t, edge);
    move_to(&mut app, &mut t, edge);
    assert!(app.panel_hidden(PanelKind::Settings));
    assert_eq!(app.side_drag.and_then(|d| d.target), Some((Side::Right, 0)));

    // Ctrl released: back centred on the pointer, its title bar under it.
    screen.mods.set(egui::Modifiers::NONE);
    // High enough that the screen's edge doesn't push it back.
    let free = Pos2::new(700.0, 200.0);
    for _ in 0..3 {
        move_to(&mut app, &mut t, free);
    }
    assert!(!app.panel_hidden(PanelKind::Settings));
    let mut shown = None;
    screen.pass(&mut app, |_, ctx| shown = ctx.memory(|m| m.area_rect(win)));
    let shown = shown.expect("shown again");
    let title = super::side_dock::title_grab(&screen.ctx, shown.width()).y;
    assert!(
        (shown.center().x - free.x).abs() < 2.0 && (shown.min.y + title - free.y).abs() < 2.0,
        "{shown:?} under {free:?}, title at {title}"
    );
    // On the title bar indeed: its middle, as the window lays it out.
    assert!(title > 8.0 && title < 24.0, "{title}");

    // Ctrl again, and released on the right: docked; the panes ease.
    screen.mods.set(egui::Modifiers::CTRL);
    move_to(&mut app, &mut t, edge);
    move_to(&mut app, &mut t, edge);
    tick(&mut t, 1.0 / 60.0);
    screen.pass_with(&mut app, vec![button(edge, false)], |_, _| {});
    screen.mods.set(egui::Modifiers::NONE);
    assert!(app.sided.contains(&(PanelKind::Settings, Side::Right)));
    tick(&mut t, 0.03);
    screen.pass(&mut app, |_, _| {});
    let easing = app.last_area.width();
    for _ in 0..30 {
        tick(&mut t, 1.0 / 60.0);
        screen.pass(&mut app, |_, _| {});
    }
    let docked = app.last_area.width();
    assert!(
        docked < full.width() - 100.0,
        "{docked} of {}",
        full.width()
    );
    assert!(
        easing > docked + 1.0 && easing <= full.width(),
        "eases: {easing} between {} and {docked}",
        full.width()
    );
}

/// A profile made from a pane gives that look back after a reset to Basic,
/// leaves each media its own value of what it doesn't change, opens new media
/// as the default, and a deleted default falls back to Basic.
#[test]
fn a_profile_saves_and_applies_the_look() {
    let dir = testutil::fixture_dir("headless_profiles");
    let tif = dir.join("seq.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[16, 8]; 2]);
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(tif.clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.visual_mut(0).tone.invert = true;
    app.visual_mut(0).tone.clip.percent = 0.5;
    app.new_profile();
    assert_eq!(app.profile_count(), 2);
    assert_eq!(app.profiles.sel, 1);
    let changes = &app.config.profiles[0].changes;
    assert!(changes.clip.is_none(), "the clip toggle wasn't changed");
    assert_eq!(changes.invert, Some(true));

    app.apply_profile(0);
    assert!(!app.visual(0).tone.invert, "Basic resets it");
    assert!(app.visual(0).tone.clip.enabled, "a 16-bit media's own clip");
    assert_eq!(app.visual(0).tone.clip.percent, 0.01);
    app.apply_profile(1);
    assert!(app.visual(0).tone.invert);
    assert_eq!(app.visual(0).tone.clip.percent, 0.5);
    app.step_profile(true);
    assert!(!app.visual(0).tone.invert, "Next wraps to Basic");

    app.config.default_profile = 1;
    let media = crate::media::load(&tif).unwrap();
    assert!(
        !app.opening_visual(&media).tone.invert,
        "not in a windowless export"
    );
    app.headless = false;
    assert!(
        app.opening_visual(&media).tone.invert,
        "opens with the default"
    );
    app.headless = true;
    app.delete_profile(1);
    assert_eq!(app.config.default_profile, 0);
    assert_eq!(app.profile_count(), 1);
}

/// The Profiles panel opens beside Settings in place of the shortcuts, and
/// holds still from frame to frame with a profile picked.
#[test]
fn the_profiles_panel_docks_beside_settings() {
    let dir = testutil::fixture_dir("headless_profiles_panel");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1800.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.visual_mut(0).tone.invert = true;
    app.new_profile();
    app.show_settings = true;
    app.settings_side = Some(PanelKind::Profiles);
    let panel = super::super::dock::side_panel_id(PanelKind::Profiles);
    let keys = super::super::dock::side_panel_id(PanelKind::Shortcuts);
    let mut rects = Vec::new();
    for _ in 0..20 {
        screen.pass(&mut app, |_, ctx| {
            if let Some(r) = ctx.memory(|m| m.area_rect(panel)) {
                rects.push(r);
            }
        });
    }
    let (first, last) = (rects[3], *rects.last().unwrap());
    assert!(
        (last.min - first.min).length() < 1.0 && (last.size() - first.size()).length() < 1.0,
        "profiles panel drifted {first:?} -> {last:?}"
    );
    assert!(!app.profiles.focus_name, "the new name was focused");
    let win = egui::Id::unique(super::panels::SETTINGS_WINDOW);
    let mut settings = None;
    screen.pass(&mut app, |_, ctx| {
        settings = ctx.memory(|m| m.area_rect(win))
    });
    let gap = last.left() - settings.unwrap().right();
    assert!((0.0..=8.0).contains(&gap), "beside Settings: {gap}");
    // One side panel at a time: the shortcuts stay closed.
    assert!(!app.panel_open(PanelKind::Shortcuts));
    let mut shown = false;
    screen.pass(&mut app, |_, ctx| {
        shown = ctx.memory(|m| {
            m.areas()
                .visible_last_frame(&egui::LayerId::new(egui::Order::Middle, keys))
        })
    });
    assert!(!shown);
}

/// The Manager toggle pushed to the Default row's right end doesn't widen
/// Settings: the window, which sizes itself to its content, holds still.
#[test]
fn settings_hold_still_with_the_manager_at_the_right() {
    let dir = testutil::fixture_dir("headless_settings_width");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1800.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_settings = true;
    let win = egui::Id::unique(super::panels::SETTINGS_WINDOW);
    let mut rects = Vec::new();
    for _ in 0..20 {
        screen.pass(&mut app, |_, ctx| {
            if let Some(r) = ctx.memory(|m| m.area_rect(win)) {
                rects.push(r);
            }
        });
    }
    let (first, last) = (rects[3], *rects.last().unwrap());
    assert!(
        (last.size() - first.size()).length() < 1.0,
        "Settings grew {first:?} -> {last:?}"
    );
}

/// Escape closes every floating window, and leaves the ones docked in the
/// view or on a side.
#[test]
fn escape_closes_the_floating_windows() {
    let dir = testutil::fixture_dir("headless_escape_windows");
    let pngs = testutil::write_png_run(&dir, 1, 96, 64);
    let screen = Screen::new((1800.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Single(pngs[0].clone())]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.show_settings = true;
    app.settings_side = Some(PanelKind::Profiles);
    app.show_help = true;
    app.show_manager = true;
    app.toggle_dock(PanelKind::Manager); // into the view
    for _ in 0..3 {
        screen.pass(&mut app, |_, _| {});
    }
    assert!(app.is_docked(PanelKind::Manager));
    let esc = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    screen.pass_with(&mut app, vec![esc], |_, _| {});
    assert!(
        !app.show_settings && !app.show_help,
        "floating windows closed"
    );
    assert!(app.show_manager, "a docked window stays");
}

/// The Media manager grows to show 10 media rows — even from a small saved
/// height — then scrolls; a shorter list takes just its rows, and a height
/// dragged on its bottom edge holds until double-clicked away.
#[test]
fn the_media_manager_shows_ten_rows_then_scrolls() {
    let dir = testutil::fixture_dir("headless_manager_rows");
    let pngs = testutil::write_png_run(&dir, 14, 32, 24);
    let mut config = Config::default();
    config.windows.insert(
        "manager".into(),
        crate::settings::WindowPlace {
            x: 100.0,
            y: 100.0,
            w: 560.0,
            h: 120.0,
        },
    );
    let screen = Screen::new((1800.0, 1400.0, 1.0), 1.0);
    let inputs = |n: usize| {
        pngs[..n]
            .iter()
            .map(|p| cli::Input::Single(p.clone()))
            .collect()
    };
    let height = |app: &mut CimApp| {
        let win = egui::Id::unique(super::panels::MANAGER_WINDOW);
        let mut h = 0.0;
        for _ in 0..6 {
            screen.pass(app, |_, ctx| {
                h = ctx.memory(|m| m.area_rect(win)).map_or(0.0, |r| r.height())
            });
        }
        h
    };
    let metrics = |app: &mut CimApp| {
        let mut m = None;
        screen.pass(app, |_, ctx| {
            m = ctx.data(|d| d.get_temp::<(f32, f32)>(egui::Id::unique("manager_row_metrics")))
        });
        m.unwrap()
    };
    let open = |n: usize| {
        let mut app = CimApp::with_context(
            &screen.ctx,
            config.clone(),
            Preload::start(inputs(n)),
            cli::ViewState::default(),
        );
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        assert_eq!(app.panes.len(), n);
        app.show_manager = true;
        app
    };
    let mut many = open(14);
    let tall = height(&mut many);
    let (lead, pitch) = metrics(&mut many);
    let ten = lead + 10.0 * pitch;
    assert!(
        tall > ten && tall < ten + 80.0,
        "{tall} for ten rows of {pitch}"
    );

    let mut few = open(3);
    let short = height(&mut few);
    assert!(
        short < tall - 6.0 * pitch,
        "a short list fits its rows: {short}"
    );

    many.manager_list_h = Some(lead + 4.0 * pitch);
    let dragged = height(&mut many);
    assert!(
        (tall - dragged - 6.0 * pitch).abs() < 2.0,
        "{tall} -> {dragged}"
    );
    many.manager_list_h = None;
    assert!((height(&mut many) - tall).abs() < 1.0);
}

/// An app answering an agent's channel at an endpoint of the test's own, as
/// the agent tests drive it: `ask` sends a request from another thread, as
/// the bridge would, passing frames until it is answered.
struct AgentRig {
    screen: Screen,
    app: CimApp,
    ep: crate::channel::Endpoint,
}

impl AgentRig {
    fn new(dir: &Path, inputs: Vec<cli::Input>) -> Self {
        use crate::channel::{self, Opened};
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let mut app = CimApp::with_context(
            &screen.ctx,
            Config::default(),
            Preload::start(inputs),
            cli::ViewState::default(),
        );
        app.headless = true;
        assert!(screen.prepare(&mut app, false));
        let ep = channel::Endpoint::for_test(dir);
        let Opened::Listening(server) = channel::listen_at(ep.clone(), None) else {
            panic!("the channel opens");
        };
        app.channel = Some(server);
        AgentRig { screen, app, ep }
    }

    fn ask(&mut self, req: serde_json::Value) -> serde_json::Value {
        let ep = self.ep.clone();
        let asked = std::thread::spawn(move || crate::channel::request(&ep, &req).unwrap());
        let from = Instant::now();
        while !asked.is_finished() {
            assert!(from.elapsed() < Duration::from_secs(20), "no answer");
            self.screen.pass(&mut self.app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        asked.join().unwrap()
    }

    /// `set_view` with `flags`.
    fn set_view(&mut self, flags: &[&str]) -> serde_json::Value {
        self.ask(serde_json::json!({"op": "set_view", "args": flags}))
    }
}

/// `set_view` refuses what wouldn't apply (F2 of the agent review), naming
/// each flag, and applies nothing of it: a value that doesn't read, a pane,
/// layer or column past the end, a list for more panes than are open, a
/// frame past the known end, an unknown operator. What it applies, it lists.
/// `open`'s own flags are checked once its panes exist.
#[test]
fn set_view_refuses_what_wont_apply() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_set_view");
    let (da, db) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    testutil::write_png_run(&da, 3, 32, 24);
    let b = testutil::write_png_run(&db, 1, 32, 24).remove(0);
    let mut rig = AgentRig::new(&dir, cli::inputs_for_path(da.clone()));
    let opened = rig.ask(json!({"op": "open", "args": [b.display().to_string()]}));
    assert_eq!(opened["panes"], json!([1]), "{opened}");

    let before = (rig.app.mode, rig.app.current, rig.app.config.max_columns);
    for bad in [
        &["--mode", "banana"][..],
        &["--cols", "abc"],
        &["--zoom", "-3"],
        &["--pane", "9"],
        &["--frame", "abc"],
        &["--frame", "3"],
        &["--ab", "0,9,0.5"],
        &["--tone"],
        &["--show", "1,0,1"],
        &["--show", "maybe"],
        &["--layer-off", "1=0"],
        &["--dai-filter", "0=value:x"],
        &["--op-params", "0=nope:k=1"],
        &["--export", "out.png"],
        &["--mode", "single", "--pane", "9"],
    ] {
        let answer = rig.set_view(bad);
        assert_eq!(answer["ok"], false, "{bad:?}: {answer}");
        let error = answer["error"].as_str().unwrap();
        let named = bad.iter().rev().find(|a| a.starts_with("--")).unwrap();
        assert!(error.contains(named), "{bad:?} names {named}: {error}");
    }
    assert!(
        (rig.app.mode, rig.app.current, rig.app.config.max_columns) == before,
        "nothing of a refused set_view applies"
    );

    // Checked only: refused alike, else nothing changes either.
    let mut dry =
        |flags: &[&str]| rig.ask(json!({"op": "set_view", "args": flags, "dry_run": true}));
    assert_eq!(dry(&["--mode", "banana"])["ok"], false);
    let ok = dry(&["--mode", "single", "--pane", "1"]);
    assert_eq!(ok["would_apply"], json!(["--mode", "--pane"]), "{ok}");
    assert!((rig.app.mode, rig.app.current) == (before.0, before.1));
    // An operator's tone is offered, and taken, only with its library.
    let caps = rig.ask(json!({"op": "capabilities"}));
    let offered = caps["tones"].as_array().unwrap().contains(&json!("boost"));
    assert_eq!(offered, ContrastMode::Boost.library_loaded());
    let boost = rig.ask(json!({"op": "set_view", "args": ["--tone", "boost"], "dry_run": true}));
    assert_eq!(boost["ok"], offered, "{boost}");

    let answer = rig.set_view(&["--mode", "single", "--pane", "1", "--cols", "2"]);
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["applied"], json!(["--mode", "--pane", "--cols"]));
    assert!(rig.app.mode == Mode::Single && rig.app.current == 1);

    let c = dir.join("c");
    std::fs::create_dir_all(&c).unwrap();
    let c = testutil::write_png_run(&c, 1, 32, 24).remove(0);
    let opened = rig.ask(json!({"op": "open", "args": [c.display().to_string(), "--pane", "7"]}));
    assert_eq!(opened["ok"], true, "the media open: {opened}");
    assert_eq!(opened["rejected"][0]["flag"], "--pane", "{opened}");
    assert_eq!(rig.app.current, 1, "its flags didn't apply");

    let bad = rig.ask(json!({"op": "open", "args": ["compute:mean:0,1"]}));
    assert_eq!(bad["ok"], false);
    assert!(
        bad["error"].as_str().unwrap().contains("compute:KIND:A"),
        "an arity error, not a decode one: {bad}"
    );
}

/// `state` reads back what `set_view` set (F3 of the agent review), and
/// `view.command` is a snapshot: changed views put back by `set_view` with
/// it read the same again.
#[test]
fn state_reads_the_view_back_and_its_command_restores_it() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_snapshot");
    let (da, db) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    testutil::write_png_run(&da, 4, 32, 24);
    testutil::write_png_run(&db, 4, 32, 24);
    let mut inputs = cli::inputs_for_path(da);
    inputs.extend(cli::inputs_for_path(db));
    let mut rig = AgentRig::new(&dir, inputs);
    let set = rig.set_view(&[
        "--mode",
        "ab",
        "--ab",
        "1,0,0.25",
        "--zoom",
        "3",
        "--center",
        "10,12",
        "--cols",
        "3",
        "--tone",
        "linear,colormap:turbo",
        "--rotate",
        "0,90",
        "--flip",
        "h,-",
        "--loop",
        "1,2",
        "--name",
        "0=first one",
        "--show",
        "1,0",
        "--layer-min-score",
        "0.5",
        "--control",
        "1",
    ]);
    assert_eq!(set["ok"], true, "{set}");
    let state = rig.ask(json!({"op": "state"}));
    let view = &state["view"];
    assert_eq!(view["zoom"], 3.0, "{view}");
    assert_eq!(view["center"], json!([10.0, 12.0]));
    assert_eq!(view["cols"], 3);
    assert_eq!(view["ab"], json!([1, 0, 0.25]));
    assert_eq!(view["loop"], json!([1, 2]));
    assert_eq!(view["control"], 1);
    assert_eq!(view["layers"]["min_score"], 0.5);
    let pane = &state["panes"][1];
    assert_eq!(pane["tone"]["mode"], "colormap", "{pane}");
    assert_eq!(pane["tone"]["palette"], "turbo");
    assert_eq!(
        (&pane["rotate"], &pane["show"]),
        (&json!(90.0), &json!(false))
    );
    assert_eq!(state["panes"][0]["flip"], "h");
    assert_eq!(state["panes"][0]["name"], "first one");

    let snapshot = view["command"].clone();
    let other = rig.set_view(&[
        "--mode",
        "grid",
        "--zoom",
        "1",
        "--center",
        "0,0",
        "--cols",
        "2",
        "--tone",
        "raw,raw",
        "--rotate",
        "0,0",
        "--flip",
        "-,-",
        "--loop",
        "0,3",
        "--name",
        "0=x",
        "--show",
        "1,1",
        "--control",
        "0",
    ]);
    assert_eq!(other["ok"], true, "{other}");
    let restored = rig.ask(json!({"op": "set_view", "args": snapshot}));
    assert_eq!(restored["ok"], true, "{restored}");
    let again = rig.ask(json!({"op": "state"}));
    assert_eq!(again["view"], state["view"]);
    assert_eq!(again["panes"], state["panes"]);
    assert_eq!(again["mode"], state["mode"]);
}

/// A numbered run of multi-page TIFFs is one timeline of every file's pages
/// (F4 of the agent review: read as "frames past the files"): `state` says
/// it is a concatenation, which files' pages are known, and while `discover`
/// runs that it is discovering; once done, `frames` is every page and a
/// `goto_frame` past them clamps.
#[test]
fn a_run_of_tiffs_is_one_timeline_of_their_pages() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_concat");
    let s = dir.join("s");
    std::fs::create_dir_all(&s).unwrap();
    for k in 0..4 {
        testutil::write_multipage_tiff_u16(&s.join(format!("p_{k:02}.tif")), &[[16, 12]; 3]);
    }
    let still = dir.join("still");
    std::fs::create_dir_all(&still).unwrap();
    let first = testutil::write_png_run(&still, 1, 16, 12).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(first)]);
    let token = format!("{}/p_%02u.tif,0,3", s.display());
    let opened = rig.ask(json!({"op": "open", "args": [token], "discover": true}));
    assert_eq!(opened["panes"], json!([1]), "{opened}");
    let pane = |rig: &mut AgentRig| rig.ask(json!({"op": "state"}))["panes"][1].clone();
    let p = pane(&mut rig);
    assert_eq!(
        (&p["kind"], &p["files"]),
        (&json!("concat"), &json!(4)),
        "{p}"
    );
    let from = Instant::now();
    let p = loop {
        let p = pane(&mut rig);
        if p["frames_known"] == true {
            break p;
        }
        assert_eq!(p["discovering"], true, "{p}");
        assert!(
            from.elapsed() < Duration::from_secs(20),
            "discovery stalled: {p}"
        );
    };
    assert_eq!(p["frames"], 12, "{p}");
    assert_eq!(p["pages"], json!([3, 3, 3, 3]));
    assert_eq!(p["discovering"], false);
    let went = rig.ask(json!({"op": "goto_frame", "frame": 20}));
    assert_eq!(
        (&went["frame"], &went["clamped"]),
        (&json!(11), &json!(true)),
        "{went}"
    );
    assert_eq!(went["frames_known"], true);
}

/// A Compute pane says what it is (F5 of the agent review): its kind, token
/// and sources, and whether its result is there — never the placeholder's
/// size and samples. A capture waits for the result, so state read after it
/// has the real one, named from its sources.
#[test]
fn a_compute_pane_says_what_it_computes() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_compute");
    let (da, db) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    testutil::write_png_run(&da, 3, 40, 30);
    testutil::write_png_run(&db, 3, 40, 30);
    let mut inputs = cli::inputs_for_path(da);
    inputs.extend(cli::inputs_for_path(db));
    let mut rig = AgentRig::new(&dir, inputs);
    let opened = rig.ask(json!({"op": "open", "args": ["compute:sub:0,1", "compute:mean:0"]}));
    assert_eq!(opened["panes"], json!([2, 3]), "{opened}");
    let state = rig.ask(json!({"op": "state"}));
    for pane in &state["panes"].as_array().unwrap()[2..] {
        if pane["compute"]["computed"] == false {
            assert!(pane["size"].is_null() && pane["dtype"].is_null(), "{pane}");
            assert_eq!(pane["decoded"], false);
        }
    }
    let shot = rig.ask(json!({"op": "capture", "height": 64}));
    assert_eq!(shot["ok"], true, "{shot}");
    let state = rig.ask(json!({"op": "state"}));
    let sub = &state["panes"][2];
    assert_eq!(sub["compute"]["kind"], "sub", "{sub}");
    assert_eq!(sub["compute"]["sources"], json!([0, 1]));
    assert_eq!(sub["compute"]["token"], "compute:sub:0,1");
    assert_eq!(sub["compute"]["computed"], true);
    assert_eq!(sub["size"], json!([40, 30]));
    assert_ne!(sub["name"], "Compute");
    let mean = &state["panes"][3];
    assert_eq!(mean["compute"]["kind"], "mean", "{mean}");
    assert_eq!(mean["compute"]["sources"], json!([0]));
    assert_eq!(mean["compute"]["computed"], true);
    assert_eq!(mean["frames"], 1);
    assert!(mean["dtype"].is_string(), "{mean}");
}

/// An agent's layer is hidden, shown and faded through `set_layer` without
/// sending its document again, the layers' display flags act on it, and
/// `get_layer` says what the shown frame draws of it (F6 of the agent
/// review: the filters looked dead). `--layer-off` counts layer files as
/// the view command numbers them, an agent's layer not among them.
#[test]
fn an_agents_layer_reads_back_what_it_draws() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_layer_display");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    let a = testutil::write_png_run(&a, 1, 64, 48).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(a)]);
    let doc = json!({"annotations": [
        {"class_id": "car", "data": {"type": "bbox", "coordinates": [20, 20, 10, 10]}},
        {"class_id": "car", "data": {"type": "cross", "coordinates": [40, 30]}},
        {"class_id": "tree", "data": {"type": "keypoint", "coordinates": [10, 10]},
         "attributes": {"score": 0.2}},
    ]});
    let set = rig.ask(json!({"op": "set_layer", "name": "m", "doc": doc}));
    assert_eq!(set["ok"], true, "{set}");
    let read = |rig: &mut AgentRig| {
        let got = rig.ask(json!({"op": "get_layer", "name": "m"}));
        assert_eq!(got["ok"], true, "{got}");
        got["panes"][0].clone()
    };
    let got = read(&mut rig);
    assert_eq!(
        (&got["items"], &got["on_frame"], &got["shown"]),
        (&json!(3), &json!(3), &json!(3)),
        "{got}"
    );

    assert_eq!(rig.set_view(&["--layer-hide-class", "car"])["ok"], true);
    assert_eq!(read(&mut rig)["shown"], 1, "a class hidden");
    let off = rig.set_view(&["--layer-off", "0=0"]);
    assert_eq!(off["ok"], false, "no layer file to hide: {off}");

    let hidden = rig.ask(json!({"op": "set_layer", "name": "m", "hidden": true, "opacity": 0.5}));
    assert_eq!(hidden["ok"], true, "{hidden}");
    let got = read(&mut rig);
    assert_eq!(
        (&got["hidden"], &got["opacity"], &got["shown"]),
        (&json!(true), &json!(0.5), &json!(0)),
        "{got}"
    );
    assert_eq!(got["items"], 3, "the document kept");
    let shown = rig.ask(json!({"op": "set_layer", "name": "m", "hidden": false}));
    assert_eq!(shown["ok"], true, "{shown}");
    let got = read(&mut rig);
    assert_eq!(
        (&got["hidden"], &got["opacity"]),
        (&json!(false), &json!(0.5)),
        "{got}"
    );
    let bad = rig.ask(json!({"op": "set_layer", "name": "m", "opacity": 2}));
    assert_eq!(bad["ok"], false);
    let none = rig.ask(json!({"op": "set_layer", "name": "nope", "hidden": true}));
    assert_eq!(none["ok"], false);
    // Replacing the document keeps how it is shown.
    let again = rig.ask(json!({"op": "set_layer", "name": "m", "doc": doc}));
    assert_eq!(again["ok"], true);
    assert_eq!(read(&mut rig)["opacity"], 0.5);
}

/// `measure` answers with the source samples' numbers: a region's statistics
/// and histogram, a line's samples, a series over the timeline (decoding what
/// isn't in memory), a probe's — and says what it can't measure.
#[test]
fn an_agent_reads_the_numbers() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_measure");
    let tif = dir.join("run.tif");
    testutil::write_multipage_tiff_u16(&tif, &[[32, 24]; 5]);
    let truth: Vec<crate::media::FrameData> = {
        let mut r = crate::media::SeqReader::open(&tif).unwrap();
        (0..5).map(|f| r.decode(f).unwrap().unwrap()).collect()
    };
    let level = |f: usize, x: usize, y: usize| truth[f].pixel_level(x, y).unwrap() as f64;
    let mean = |f: usize| {
        let mut sum = 0.0;
        for y in 6..10 {
            for x in 4..12 {
                sum += level(f, x, y);
            }
        }
        sum / 32.0
    };
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(tif)]);
    let near = |v: &serde_json::Value, want: f64| {
        let v = v.as_f64().unwrap();
        assert!(
            (v - want).abs() <= want.abs() * 1e-5 + 1e-6,
            "{v} vs {want}"
        );
    };
    let region = json!([4, 6, 8, 4]);

    let one = rig.ask(json!({"op": "measure", "region": region, "histogram": true}));
    let p = &one["panes"][0];
    assert_eq!(
        (&p["count"], &p["dtype"]),
        (&json!(32), &json!("uint16")),
        "{one}"
    );
    near(&p["mean"], mean(0));
    let h = &p["histogram"];
    let counts: Vec<u64> = serde_json::from_value(h["counts"].clone()).unwrap();
    assert_eq!(counts.iter().sum::<u64>(), 32, "{h}");
    assert_eq!(h["first"], p["min"]);

    // The length is found only as frames are reached.
    rig.app.load_offsets();
    while !rig.app.panes[0].media.at_end() {
        rig.ask(json!({"op": "state"}));
    }
    let all = rig.ask(json!({"op": "measure", "region": region, "frames": "all"}));
    assert_eq!(all["frames"], json!([0, 1, 2, 3, 4]), "{all}");
    for f in 0..5 {
        near(&all["panes"][0]["mean"][f], mean(f));
    }
    let some = rig.ask(json!({"op": "measure", "frames": [1, 4], "every": 2}));
    assert_eq!(some["frames"], json!([1, 3]), "{some}");
    assert_eq!(rig.app.shared_frame, 0, "the view stays where it was");

    let line = rig.ask(json!({"op": "measure", "line": [2.5, 3.5, 9.5, 3.5], "frame": 2}));
    let p = &line["panes"][0];
    assert_eq!(p["values"].as_array().unwrap().len(), 8, "{line}");
    near(&p["values"][0], level(2, 2, 3));
    near(&p["values"][7], level(2, 9, 3));
    let px = rig.ask(json!({"op": "measure", "region": [7, 5, 1, 1]}));
    assert_eq!(px["panes"][0]["pixel"]["at"], json!([7, 5]), "{px}");
    near(&px["panes"][0]["mean"], level(0, 7, 5));

    assert_eq!(rig.set_view(&["--stats-region", "4,6,8,4"])["ok"], true);
    let state = rig.ask(json!({"op": "state"}));
    let p = &state["probes"][0];
    assert_eq!(
        (&p["probe"], &p["kind"], &p["region"]),
        (&json!(1), &json!("zone"), &json!([4.0, 6.0, 8.0, 4.0])),
        "state lists the probes: {p}"
    );
    let probe = rig.ask(json!({"op": "measure", "probe": 1}));
    near(&probe["panes"][0]["mean"], mean(0));

    let off = rig.ask(json!({"op": "measure", "region": [500, 500, 4, 4]}));
    assert_eq!(off["panes"][0]["count"], 0, "{off}");
    assert!(off["panes"][0]["error"].is_string());
    for bad in [
        json!({"region": [1, 2, 3]}),
        json!({"region": [1, 2, 0, 3]}),
        json!({"region": region, "probe": 1}),
        json!({"probe": 9}),
        json!({"pane": 3}),
        json!({"frame": 5}),
        json!({"frames": [3, 1]}),
        json!({"frames": [0, 9]}),
        json!({"frames": "all", "histogram": true}),
        json!({"frames": "all", "every": 0}),
    ] {
        let mut req = json!({"op": "measure"});
        req.as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        let answer = rig.ask(req);
        assert_eq!(answer["ok"], false, "{bad}: {answer}");
    }
}

/// A layer file is no black box: the answer to the `--layer` that adds it
/// waits for it to be read and says what wasn't and why, `get_layer` reads it
/// back by its handle, and `set_layer` hides or removes it.
#[test]
fn an_agent_hears_what_a_layer_file_gave() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_layer_file");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    let a = testutil::write_png_run(&a, 1, 64, 48).remove(0);
    let file = dir.join("marks.json");
    let doc = json!({"annotations": [
        {"data": {"type": "bbox", "coordinates": [20, 20, 10, 10]}},
        {"data": {"type": "polygon", "coordinates": "10 10, 20 20, 5 5"}},
        {"t": 4, "data": {"type": "cross", "coordinates": [40, 30]}},
    ]});
    std::fs::write(&file, doc.to_string()).unwrap();
    let handle = file.display().to_string();
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(a)]);

    let set = rig.set_view(&["--layer", &handle]);
    assert_eq!(set["ok"], true, "{set}");
    let l = &set["layers"][0]["layers"][0];
    assert_eq!(
        (&l["handle"], &l["items"], &l["shown"], &l["skipped"]),
        (&json!(handle), &json!(2), &json!(2), &json!(1)),
        "{set}"
    );
    let note = l["notes"][0].as_str().unwrap();
    assert!(
        note.contains("annotations[1]") && note.contains("POLYGON ((") && note.contains("\"t\""),
        "{note}"
    );
    assert!(set["layers_warning"].is_string());

    let by = |op: &str, rest: serde_json::Value| {
        let mut req = json!({"op": op, "name": format!("{handle}@1"), "handle": handle});
        req.as_object_mut()
            .unwrap()
            .extend(rest.as_object().unwrap().clone());
        req
    };
    let got = rig.ask(by("get_layer", json!({})));
    assert_eq!(got["panes"][0]["items"], 2, "{got}");
    assert!(got["panes"][0]["doc"].is_null());

    let hidden = rig.ask(by("set_layer", json!({"hidden": true})));
    assert_eq!(hidden["ok"], true, "{hidden}");
    let state = rig.ask(json!({"op": "state"}));
    let l = &state["panes"][0]["layers"][0];
    assert_eq!(
        (&l["hidden"], &l["shown"]),
        (&json!(true), &json!(0)),
        "{l}"
    );

    let gone = rig.ask(by("set_layer", json!({"doc": null})));
    assert_eq!(gone["removed"], true, "{gone}");
    let state = rig.ask(json!({"op": "state"}));
    assert_eq!(state["panes"][0]["layers"], json!([]));
    assert!(file.exists());
    let none = rig.ask(by("get_layer", json!({})));
    assert_eq!(none["ok"], false);
}

/// A capture says what its picture shows (F1 of the agent review: an agent
/// without eyes got a PNG alone): each pane drawn, where in the picture,
/// its zoom and image rect, tone and layers — in grid and single layouts.
#[test]
fn a_capture_says_what_it_shows() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_capture_text");
    let (da, db) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&da).unwrap();
    std::fs::create_dir_all(&db).unwrap();
    let a = testutil::write_png_run(&da, 1, 64, 48).remove(0);
    let b = testutil::write_png_run(&db, 1, 64, 48).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(a), cli::Input::Single(b)]);
    let doc = json!({"annotations": [{"class_id": 1, "data": {"type": "cross", "coordinates": [10, 10]}}]});
    assert_eq!(
        rig.ask(json!({"op": "set_layer", "name": "m", "pane": 1, "doc": doc}))["ok"],
        true
    );
    let shot = rig.ask(json!({"op": "capture", "height": 200}));
    let shows = &shot["shows"];
    assert_eq!(
        (&shows["mode"], &shows["height"]),
        (&json!("grid"), &json!(200)),
        "{shows}"
    );
    let panes = shows["panes"].as_array().unwrap();
    assert_eq!(panes.len(), 2, "{shows}");
    let (w, h) = (shows["width"].as_f64().unwrap(), 200.0);
    for p in panes {
        let r: Vec<f64> = p["rect"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert!(
            r[0] >= 0.0 && r[1] >= 0.0 && r[0] + r[2] <= w + 1.0 && r[1] + r[3] <= h + 1.0,
            "{p}"
        );
        assert!(p["zoom"].as_f64().unwrap() > 0.0, "{p}");
        assert_eq!(p["tone"]["mode"], "linear");
    }
    assert_eq!(panes[1]["layers"][0]["shown"], 1, "{}", panes[1]);
    assert_eq!(panes[0]["layers"], json!([]));

    let single = rig.set_view(&[
        "--mode", "single", "--pane", "0", "--zoom", "2", "--center", "32,24",
    ]);
    assert_eq!(single["ok"], true, "{single}");
    let shot = rig.ask(json!({"op": "capture"}));
    let shows = &shot["shows"];
    let panes = shows["panes"].as_array().unwrap();
    assert_eq!(panes.len(), 1, "{shows}");
    assert_eq!(panes[0]["pane"], 0);
    let rect = panes[0]["image_rect"].as_array().unwrap();
    let cx = rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() / 2.0;
    assert!((cx - 32.0).abs() < 0.5, "centred on x 32: {}", panes[0]);
}

/// A capture with no height asked is the view's size, its longest side at
/// most 1568 — an image an agent reads whole.
#[test]
fn a_capture_is_at_most_1568_on_its_longest_side() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_capture_side");
    let big = testutil::write_png_run(&dir, 1, 3000, 1500).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(big)]);
    let shot = rig.ask(json!({"op": "capture"}));
    assert_eq!(shot["ok"], true, "{}", shot["error"]);
    let (w, h) = (
        shot["width"].as_u64().unwrap(),
        shot["height"].as_u64().unwrap(),
    );
    assert!((1566..=1568).contains(&w.max(h)), "{w}x{h}");
}

/// A capture of a region, or of a probe's area, shows that part of the
/// images only — the user's view left as it is — and a probe not there or a
/// region off the images is refused, saying why.
#[test]
fn a_capture_takes_a_region_or_a_probe() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_capture_region");
    let png = testutil::write_png_run(&dir, 1, 128, 96).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(png)]);
    let view = rig.app.view_ref(0).zoom;
    let rect_of = |shot: &serde_json::Value| -> Vec<f64> {
        shot["shows"]["panes"][0]["image_rect"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect()
    };

    let shot = rig.ask(json!({"op": "capture", "region": [40, 20, 32, 24]}));
    assert_eq!(shot["ok"], true, "{}", shot["error"]);
    let r = rect_of(&shot);
    assert!(
        (r[0] - 40.0).abs() < 0.6 && (r[1] - 20.0).abs() < 0.6,
        "{r:?}"
    );
    assert!(
        (r[2] - 32.0).abs() < 0.6 && (r[3] - 24.0).abs() < 0.6,
        "{r:?}"
    );
    // Its own shape: 32 x 24, at least 64 high (the export's even width).
    assert_eq!(shot["height"], 64);
    assert!(
        (84..=86).contains(&shot["width"].as_u64().unwrap()),
        "{}",
        shot["width"]
    );
    assert_eq!(rig.app.view_ref(0).zoom, view, "the user's view untouched");
    assert!(rig.app.export.region.is_none());

    // A zone probe: its rect.
    rig.app.set_stats_region(Some(Rect::from_min_max(
        Pos2::new(10.0, 12.0),
        Pos2::new(42.0, 36.0),
    )));
    rig.screen.pass(&mut rig.app, |_, _| {});
    let n = rig.app.probes.zone.expect("a zone probe");
    let shot = rig.ask(json!({"op": "capture", "probe": n}));
    assert_eq!(shot["ok"], true, "{}", shot["error"]);
    let r = rect_of(&shot);
    assert!(
        (r[0] - 10.0).abs() < 0.6 && (r[2] - 32.0).abs() < 0.6,
        "{r:?}"
    );

    let none = rig.ask(json!({"op": "capture", "probe": 9}));
    assert_eq!(none["ok"], false);
    assert!(
        none["error"]
            .as_str()
            .unwrap()
            .contains(&format!("the probes are {n}")),
        "{none}"
    );
    let off = rig.ask(json!({"op": "capture", "region": [500, 500, 10, 10]}));
    assert!(
        off["error"]
            .as_str()
            .unwrap()
            .contains("outside the images"),
        "{off}"
    );
}

/// `capabilities` tells an agent what it can ask for: the version, whether
/// the video tools run, the formats, operators, Compute kinds and every view
/// flag with the value it takes (F7c / F7d of the agent review).
#[test]
fn capabilities_say_what_cim_can_do() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_capabilities");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    let a = testutil::write_png_run(&a, 1, 16, 12).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(a)]);
    let caps = rig.ask(json!({"op": "capabilities"}));
    assert_eq!(caps["ok"], true, "{caps}");
    assert_eq!(caps["version"], env!("CARGO_PKG_VERSION"));
    assert!(caps["tools"]["ffmpeg"].is_boolean(), "{caps}");
    assert!(caps["opens"]["images"]
        .as_array()
        .unwrap()
        .contains(&json!("tif")));
    assert_eq!(caps["operators"].as_array().unwrap().len(), 3);
    let sub = caps["compute"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == "sub")
        .cloned();
    assert_eq!(sub, Some(json!({"kind": "sub", "sources": 2})));
    assert_eq!(caps["view_flags"]["--mode"], "grid|single|ab");
    let types = caps["layer_doc"]["types"].as_object().unwrap();
    assert!(types["bbox"].as_str().unwrap().contains("CENTRE"));
}

/// `playback` plays, pauses and steps the timeline and sets its rate and
/// loop window, refusing values that don't fit.
#[test]
fn an_agent_plays_pauses_and_steps() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_playback");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    testutil::write_png_run(&a, 6, 16, 12);
    let mut rig = AgentRig::new(&dir, cli::inputs_for_path(a));
    let play = |rig: &mut AgentRig, req: serde_json::Value| {
        let mut req = req;
        req["op"] = json!("playback");
        rig.ask(req)
    };
    let s = play(&mut rig, json!({"action": "step", "by": 2}));
    assert_eq!((&s["ok"], &s["frame"]), (&json!(true), &json!(2)), "{s}");
    let s = play(&mut rig, json!({"action": "step", "by": -1}));
    assert_eq!(s["frame"], 1, "{s}");
    let s = play(&mut rig, json!({"fps": 50, "loop": [1, 3]}));
    assert_eq!(
        (&s["fps"], &s["loop"], &s["playing"]),
        (&json!(50.0), &json!([1, 3]), &json!(false)),
        "{s}"
    );
    let s = play(&mut rig, json!({"action": "play"}));
    assert_eq!(s["playing"], true);
    let from = Instant::now();
    let mut seen = std::collections::BTreeSet::new();
    while from.elapsed() < Duration::from_millis(600) {
        rig.screen.pass(&mut rig.app, |_, _| {});
        seen.insert(rig.app.shared_frame);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        seen.len() > 1 && seen.iter().all(|f| (1..=3).contains(f)),
        "{seen:?}"
    );
    let s = play(&mut rig, json!({"action": "pause", "loop": null}));
    assert_eq!(
        (&s["playing"], &s["loop"]),
        (&json!(false), &json!(null)),
        "{s}"
    );
    for bad in [
        json!({"fps": 0}),
        json!({"loop": [3, 1]}),
        json!({"action": "rewind"}),
        json!({"action": "step", "by": 0}),
    ] {
        let s = play(&mut rig, bad.clone());
        assert_eq!(s["ok"], false, "{bad}: {s}");
    }
}

/// `export` writes the view to a file as the panel would — a still, a TIFF
/// stack of a range — with export flags for that export alone: the panel's
/// and the saved settings stay as they were. A view flag or a bad range is
/// refused.
#[test]
fn an_agent_exports_the_view() {
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_export");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    testutil::write_png_run(&a, 4, 32, 24);
    let mut rig = AgentRig::new(&dir, cli::inputs_for_path(a));
    let name = rig.app.export.name.clone();
    let (height, labels) = (rig.app.export.out_height, rig.app.config.export.labels_on);

    let png = dir.join("out.png");
    let done = rig.ask(json!({"op": "export", "path": png.display().to_string(),
        "height": 120, "flags": ["--labels", if labels { "0" } else { "1" }]}));
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(done["path"], png.display().to_string());
    assert!(image::open(&png).is_ok(), "a still written");

    let tif = dir.join("out.tif");
    let done =
        rig.ask(json!({"op": "export", "path": tif.display().to_string(), "frames": [1, 3]}));
    assert_eq!(done["ok"], true, "{done}");
    let pages = tiff::decoder::Decoder::new(std::fs::File::open(&tif).unwrap())
        .unwrap()
        .seek_to_image(2)
        .is_ok();
    assert!(pages, "three pages written");

    assert_eq!(rig.app.export.name, name, "the panel's name kept");
    assert_eq!(rig.app.export.out_height, height);
    assert_eq!(
        rig.app.config.export.labels_on, labels,
        "the saved setting kept"
    );
    for bad in [
        json!({"op": "export", "path": dir.join("x.png").display().to_string(), "flags": ["--mode", "single"]}),
        json!({"op": "export", "path": dir.join("x.tif").display().to_string(), "frames": [3, 1]}),
        json!({"op": "export", "path": dir.join("x.gif").display().to_string()}),
        json!({"op": "export"}),
    ] {
        let answer = rig.ask(bad.clone());
        assert_eq!(answer["ok"], false, "{bad}: {answer}");
    }
}

/// The export preview draws the layers, as the export burns them in: a
/// circle on the image shows in the preview box too, at the image's scale
/// there, and its stroke scaled with it, as the export's is (drawn in the
/// view's units, rasterised at the output's pixels per unit).
#[test]
fn the_export_preview_draws_the_layers() {
    use serde_json::json;
    let dir = testutil::fixture_dir("preview_layers");
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    let a = testutil::write_png_run(&a, 1, 64, 48).remove(0);
    let mut rig = AgentRig::new(&dir, vec![cli::Input::Single(a)]);
    let doc = json!({"annotations": [{"class_id": 3, "data": {"type": "circle", "coordinates": [32, 24, 12]}}]});
    assert_eq!(
        rig.ask(json!({"op": "set_layer", "name": "m", "doc": doc}))["ok"],
        true
    );
    let circles = |rig: &mut AgentRig| -> Vec<(f32, f32)> {
        rig.screen
            .pass_shapes(&mut rig.app, vec![], |_, _| {})
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Circle(s) if s.stroke.color == theme::layer_color(3) => {
                    Some((s.radius, s.stroke.width))
                }
                _ => None,
            })
            .collect()
    };
    rig.app.export.show = false;
    rig.screen.pass(&mut rig.app, |_, _| {});
    let view = circles(&mut rig);
    assert_eq!(view.len(), 1, "the view's: {view:?}");
    let (r, w) = view[0];
    let zoom = rig.app.shared_view.zoom;
    assert!((r - 12.0 * zoom).abs() < 0.5, "{view:?} at zoom {zoom}");

    rig.app.export.show = true;
    rig.screen.pass(&mut rig.app, |_, _| {});
    let both = circles(&mut rig);
    assert_eq!(both.len(), 2, "the view's and the preview's: {both:?}");
    let (pr, pw) = *both
        .iter()
        .find(|&&(rr, _)| (rr - r).abs() > 0.5)
        .unwrap_or_else(|| panic!("a preview circle of another size: {both:?}"));
    assert!(
        ((pw / pr) - (w / r)).abs() < 0.01,
        "its stroke scaled with it: {both:?}"
    );
}

/// The user's chats with the agent, over a channel of the test's own (§19.4):
/// a probe's chat sends its words with the view and the probe's place; the
/// harness's `chat_wait` takes them — at once when queued, else as soon as
/// one is sent while it waits; the agent's requests then show in that chat,
/// and its `chat_reply` lands there. An annotation's right-click finds its
/// chat again after it was closed, draft and messages kept.
#[test]
fn the_user_chats_with_the_agent_over_the_channel() {
    use super::chat::{About, Who};
    use crate::channel::{self, Opened};
    use serde_json::json;
    let dir = testutil::fixture_dir("agent_chat");
    let png = testutil::write_png_run(&dir, 1, 128, 96).remove(0);
    let doc = dir.join("defects.json");
    std::fs::write(
        &doc,
        r#"{"annotations": [{"class_id": "scratch", "data": {"type": "bbox", "coordinates": [90, 60, 20, 16]}}]}"#,
    )
    .unwrap();
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let view = cli::ViewState {
        layer_files: vec![(None, doc.clone())],
        ..Default::default()
    };
    let inputs = vec![cli::Input::Single(png)];
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    let ep = channel::Endpoint::for_test(&dir);
    let Opened::Listening(server) = channel::listen_at(ep.clone(), None) else {
        panic!("the channel opens");
    };
    app.channel = Some(server);
    let ask_in_thread = |req: serde_json::Value| {
        let ep = ep.clone();
        std::thread::spawn(move || channel::request(&ep, &req).unwrap())
    };
    let run = |app: &mut CimApp, asked: std::thread::JoinHandle<serde_json::Value>| {
        let from = Instant::now();
        while !asked.is_finished() {
            assert!(from.elapsed() < Duration::from_secs(20), "no answer");
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
        asked.join().unwrap()
    };

    // A zone probe and its chat, a message queued before anyone listens.
    app.set_stats_region(Some(Rect::from_min_max(
        Pos2::new(10.0, 12.0),
        Pos2::new(40.0, 30.0),
    )));
    screen.pass(&mut app, |_, _| {});
    let n = app.probes.zone.expect("the zone is a probe");
    app.open_probe_chat(n);
    let id = app.chats.find(&About::Probe(n)).unwrap().id;
    assert_eq!(app.chats.active, Some(id));
    assert!(app.chats.show, "the panel opens on it");
    app.chats.get_mut(id).unwrap().draft = "Why is it dark here?".into();
    app.send_chat(id);
    assert_eq!(app.chats.queued(), 1);
    assert!(!app.chats.listening());

    let got = run(&mut app, ask_in_thread(json!({"op": "chat_wait"})));
    assert_eq!(got["ok"], true, "{got}");
    let msg = &got["messages"][0];
    let tag = format!("c{id}");
    assert_eq!(msg["chat"], tag);
    let text = msg["text"].as_str().unwrap();
    assert!(
        text.starts_with(&format!("[cim chat {tag}, about ")),
        "{text}"
    );
    assert!(text.contains("Why is it dark here?"), "{text}");
    assert!(
        text.contains("frame 0")
            && text.contains("fitted to its cell, showing x 0 to 128, y 0 to 96"),
        "the view: {text}"
    );
    assert!(
        text.contains("x 10 to 40, y 12 to 30"),
        "the probe's place: {text}"
    );
    assert!(
        text.contains(&format!("chat \"{tag}\"")),
        "how to answer: {text}"
    );
    let c = app.chats.get(id).unwrap();
    assert!(c.msgs[0].delivered && c.draft.is_empty());
    assert_eq!(app.chats.queued(), 0);

    // While the agent works on it, its requests show in that chat.
    assert!(app.chats.working());
    run(
        &mut app,
        ask_in_thread(json!({"op": "goto_frame", "frame": 0})),
    );
    let last = app.chats.get(id).unwrap().msgs.last().unwrap().clone();
    assert_eq!((last.who, last.text.as_str()), (Who::Tool, "goto_frame  0"));

    // Its answer lands in the chat; a chat that isn't there is refused.
    let bad = run(
        &mut app,
        ask_in_thread(json!({"op": "chat_reply", "chat": "c99", "text": "hi"})),
    );
    assert_eq!(bad["ok"], false);
    assert!(bad["error"].as_str().unwrap().contains(&tag), "{bad}");
    let ok = run(
        &mut app,
        ask_in_thread(json!({"op": "chat_reply", "chat": tag, "text": "A shadow."})),
    );
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["shown"], true);
    let last = app.chats.get(id).unwrap().msgs.last().unwrap().clone();
    assert_eq!((last.who, last.text.as_str()), (Who::Agent, "A shadow."));
    // Answered; its harness says when it is at work on anything else, and
    // when its turn is over.
    assert!(!app.chats.working());
    for busy in [true, false] {
        let ok = run(
            &mut app,
            ask_in_thread(json!({"op": "chat_status", "busy": busy})),
        );
        assert_eq!(ok["ok"], true, "{ok}");
        assert_eq!(app.chats.working(), busy);
    }
    // Now answering nothing: another request logs nowhere.
    let before = app.chats.get(id).unwrap().msgs.len();
    run(
        &mut app,
        ask_in_thread(json!({"op": "goto_frame", "frame": 0})),
    );
    assert_eq!(app.chats.get(id).unwrap().msgs.len(), before);

    // A wait held, then answered as soon as the user sends.
    let waiting = ask_in_thread(json!({"op": "chat_wait"}));
    let from = Instant::now();
    while !app.chats.held() {
        assert!(
            from.elapsed() < Duration::from_secs(20),
            "the wait never came"
        );
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!waiting.is_finished(), "held, with nothing to hand over");
    app.chats.get_mut(id).unwrap().draft = "And here?".into();
    app.send_chat(id);
    let got = run(&mut app, waiting);
    assert!(
        got["messages"][0]["text"]
            .as_str()
            .unwrap()
            .contains("And here?"),
        "{got}"
    );

    // An annotation: right-click finds it; its chat, closed, comes back as it was.
    let at = app.rot_img_to_screen(0, Vec2::new(90.0, 60.0), app.last_area);
    let target = app
        .annotation_at(0, app.last_area, at)
        .expect("the box is hit");
    assert!(target.title.starts_with("scratch"), "{}", target.title);
    assert!(
        target
            .subject
            .contains("a box centred at (90, 60), 20 x 16"),
        "{}",
        target.subject
    );
    let off = app.rot_img_to_screen(0, Vec2::new(5.0, 90.0), app.last_area);
    assert!(app.annotation_at(0, app.last_area, off).is_none());
    app.open_annotation_chat(target.clone());
    let annot = app.chats.active.unwrap();
    assert_ne!(annot, id);
    app.chats.get_mut(annot).unwrap().draft = "kept".into();
    app.chats.close(annot);
    app.open_annotation_chat(app.annotation_at(0, app.last_area, at).unwrap());
    assert_eq!(app.chats.active, Some(annot), "the same chat");
    assert_eq!(app.chats.get(annot).unwrap().draft, "kept");

    // Removing the probe takes its chat with it.
    app.remove_probe(n);
    assert!(app.chats.find(&About::Probe(n)).is_none());
    assert!(app.chats.get(annot).is_some());
}

/// A sequence read by a plugin (§20) is a media like any other: the same frames
/// in a `.cimraw` and in a TIFF give the same export, whichever frame is shown.
#[test]
fn a_plugin_s_sequence_exports_as_a_tiff_of_the_same_frames() {
    use std::io::Write;
    testutil::example_plugins();
    let dir = testutil::fixture_dir("headless_plugin");
    let (tif, raw) = (dir.join("a.tif"), dir.join("a.cimraw"));
    testutil::write_multipage_tiff_u16(&tif, &[[48, 32]; 6]);
    let mut out = std::fs::File::create(&raw).unwrap();
    writeln!(out, "CIMRAW width=48 height=32 sample=u16 frames=6").unwrap();
    let mut pages = crate::media::SeqReader::open(&tif).unwrap();
    for k in 0..6 {
        let f = pages.decode(k).unwrap().unwrap();
        let crate::media::Samples::U16(v) = &f.samples else {
            panic!("not u16")
        };
        assert_eq!(f.channels, 1);
        for s in v {
            out.write_all(&s.to_le_bytes()).unwrap();
        }
    }
    drop(out);
    let shots = |path: PathBuf| -> Vec<_> {
        let screen = Screen::new((400.0, 300.0, 1.0), 1.0);
        // Without the names, which differ.
        let mut config = Config::default();
        config.export.labels_on = false;
        let mut app = CimApp::with_context(
            &screen.ctx,
            config,
            Preload::start(vec![cli::Input::Single(path)]),
            cli::ViewState::default(),
        );
        app.headless = true;
        app.show_chrome = false;
        assert!(screen.prepare(&mut app, false));
        [0, 4, 2]
            .map(|f| {
                app.seek_to(f);
                assert!(screen.prepare(&mut app, false));
                assert_eq!(app.shared_frame, f);
                still(&screen, &mut app)
            })
            .into()
    };
    let (a, b) = (shots(tif), shots(raw));
    assert!(a == b, "the plugin's frames differ");
    assert!(a[0] != a[1], "the frames are not all alike");
}

/// A plugin's layer is drawn on the frame on screen, never on another's, and
/// playback waits for one that asks it to; the export draws it where the view
/// does, the colour map under the arrows; its options replay.
#[test]
fn a_plugin_s_layer_shows_with_its_frame_and_exports_as_shown() {
    testutil::example_plugins();
    let dir = testutil::fixture_dir("headless_vmap");
    let (tif, vmap) = (dir.join("a.tif"), dir.join("flow.vmap"));
    testutil::write_multipage_tiff_u16(&tif, &[[96, 64]; 6]);
    // One long vector per frame, moving a sample a frame; none elsewhere.
    testutil::write_vmap(&vmap, [12, 8], 8, 6, |k, x, y| match (x, y) {
        (x, 3) if x == k + 1 => [40.0, 0.0],
        _ => [f32::NAN; 2],
    });
    let open = |view| {
        let screen = Screen::new(DEFAULT_CANVAS, 1.0);
        let inputs = vec![cli::Input::Single(tif.clone())];
        let mut app =
            CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
        app.headless = true;
        app.show_chrome = false;
        assert!(screen.prepare(&mut app, false));
        (screen, app)
    };
    let (screen, mut app) = open(cli::ViewState {
        layer_files: vec![(None, vmap.clone())],
        layer_options: vec![
            ("layer-vectors".into(), "spacing".into(), 8.0),
            ("layer-vectors".into(), "map".into(), 0.5),
        ],
        ..Default::default()
    });
    let layer = app.panes[0].layers[0].plugin.clone().expect("a plugin's");
    assert!(layer.waits);

    // The arrow's tail as painted, in image pixels, and the frame under it.
    let seen = |app: &mut CimApp| -> (usize, Option<f32>) {
        screen.pass(app, |_, _| {});
        let (clip, frame) = (
            app.last_area,
            app.panes[0].tex.front.as_ref().unwrap().shown,
        );
        let map = |x: f32, y: f32| app.rot_img_to_screen(0, Vec2::new(x, y), clip);
        let tail = app
            .plugin_layer_shapes(0, &map, clip)
            .iter()
            .find_map(|s| match s {
                egui::Shape::LineSegment { points, .. } => Some(points[0]),
                _ => None,
            });
        let x = tail.map(|p| app.rot_screen_to_img(0, p, clip).x);
        (frame, x)
    };
    let of = |frame: usize| (frame as f32 + 1.5) * 8.0;
    let mut settled = false;
    for _ in 0..200 {
        if let (0, Some(x)) = seen(&mut app) {
            assert!((x - of(0)).abs() < 0.01);
            settled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(settled, "the layer was drawn");

    // Playing, every frame shown has its own arrow with it.
    app.playback.fps = 50.0;
    app.playback.playing = true;
    let mut frames = std::collections::BTreeSet::new();
    for _ in 0..200 {
        let (frame, x) = seen(&mut app);
        let x = x.unwrap_or_else(|| panic!("frame {frame} shown without its layer"));
        assert!((x - of(frame)).abs() < 0.01, "frame {frame}: {x}");
        frames.insert(frame);
        if frames.len() == 6 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(frames.len(), 6, "playback went on");
    app.playback.playing = false;

    // The export: arrow and colour map where the view has them, turned too.
    app.export.mode = Mode::Single;
    app.export.out_height = 512;
    app.config.export.labels_on = false;
    for rotation in [0.0, 90.0] {
        app.panes[0].sync_geometry = false;
        app.panes[0].rotation = rotation;
        app.seek_to(2);
        assert!(screen.prepare(&mut app, false));
        let mut shot = |hide: bool| {
            app.panes[0].layer_hidden = hide.then(|| vmap.clone()).into_iter().collect();
            let mut region = None;
            screen.pass(&mut app, |app, ctx| {
                region = Some(app.build_export_plan(ctx).unwrap().region)
            });
            let (w, h, px) = still(&screen, &mut app);
            (w, h as f32 / region.unwrap().height(), region.unwrap(), px)
        };
        let (_, _, _, without) = shot(true);
        let (w, k, region, with) = shot(false);
        let at = |x: f32, y: f32| {
            let s = app.rot_img_to_screen(0, Vec2::new(x, y), app.last_area);
            let o = (s - region.min) * k;
            let i = (o.y as usize * w + o.x as usize) * 4;
            ([with[i], with[i + 1], with[i + 2]], &without[i..i + 3])
        };
        // The one vector is the longest: red. On the arrow, plainly.
        let (red, _) = at(of(2) + 15.0, 28.0);
        assert!(red[0] > 200 && red[1] < 60, "{rotation}: {red:?}");
        // In its cell but off the arrow: red at half opacity over the image.
        let (mixed, base) = at(of(2) - 3.0, 25.0);
        for (c, full) in [(0, 255.0), (1, 0.0)] {
            let want = (base[c] as f32 + full) / 2.0;
            assert!(
                (mixed[c] as f32 - want).abs() <= 2.0,
                "{rotation}: {mixed:?}"
            );
        }
        // Out of both: the image alone.
        let (same, base) = at(of(2), 50.0);
        assert_eq!(same, base, "{rotation}");
    }

    let cmd = app.view_command();
    assert!(
        cmd.contains("--layer-option layer-vectors:map=0.5"),
        "{cmd}"
    );
    let args = cli::split_command(&cmd).into_iter().skip(1).collect();
    let cli::Cli::Run { view, .. } = cli::parse(args) else {
        panic!("the command parses: {cmd}");
    };
    assert_eq!(open(view).1.layer_opts, app.layer_opts, "{cmd}");
}

/// Two media recorded at 50 and 25 Hz, a TIFF each with its times in a csv
/// beside it: opened with `args`, their times landed.
fn timed_pair(tag: &str, slow: &str, args: &[&str]) -> (Screen, CimApp) {
    let dir = testutil::fixture_dir(tag);
    let media = |name: &str, times: String, n: usize| {
        testutil::write_multipage_tiff_u16(
            &dir.join(name).with_extension("tif"),
            &vec![[16, 8]; n],
        );
        std::fs::write(dir.join(name).with_extension("csv"), times).unwrap();
        dir.join(name).with_extension("tif").display().to_string()
    };
    let fast: String = (0..8).map(|k| format!("{};\n", k * 20_000)).collect();
    let n = slow.lines().count();
    let mut cmd = vec![
        media("slow", format!("stampUs;\n{slow}"), n),
        media("fast", format!("stampUs;\n{fast}"), 8),
    ];
    cmd.extend(args.iter().map(|a| a.to_string()));
    let cli::Cli::Run { inputs, view } = cli::parse(cmd) else {
        panic!("a run");
    };
    let screen = Screen::new(DEFAULT_CANVAS, 1.0);
    let mut app =
        CimApp::with_context(&screen.ctx, Config::default(), Preload::start(inputs), view);
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    (screen, app)
}

const SLOW: &str = "0;\n40000;\n80000;\n";

/// The frame each position shows of the first pane, `None` for nothing.
fn positions(app: &mut CimApp) -> Vec<Option<usize>> {
    let len = app.timeline_len();
    let at = |app: &mut CimApp, t| {
        app.shared_frame = t;
        (!app.blank(0)).then(|| app.frame_disp(0))
    };
    (0..len).map(|t| at(app, t)).collect()
}

/// With times, the timeline counts the faster media's frames by itself, and the
/// other shows its last one at each time, then nothing; by number once off.
#[test]
fn two_rates_line_up_by_time() {
    let (screen, mut app) = timed_pair("times_rates", SLOW, &["--export-frames", "all"]);
    assert_eq!((app.loop_control(), app.timeline_len()), (1, 8));
    let by_time = [
        Some(0),
        Some(0),
        Some(1),
        Some(1),
        Some(2),
        Some(2),
        None,
        None,
    ];
    assert_eq!(positions(&mut app), by_time);
    // The export maps the same.
    let input = app.export_input(app.panes[0].id).unwrap();
    let shown = |t: usize| (!input.blank_at(t)).then(|| input.index_at(t));
    assert_eq!((0..8).map(shown).collect::<Vec<_>>(), by_time);

    // The slow one is drawn while it has a frame, and not past its end.
    app.shared_frame = 4;
    let from = Instant::now();
    while app.shown_frame(0).is_none() {
        assert!(from.elapsed() < Duration::from_secs(10), "not decoded");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(app.pane_texture(0).is_some() && app.shown_frame(0).is_some());
    app.shared_frame = 6;
    screen.pass(&mut app, |_, _| {});
    assert!(app.pane_texture(0).is_none() && app.shown_frame(0).is_none());

    // An offset moves it; the position stays on the frame shown.
    app.panes[0].time_offset = 0.04;
    app.shared_frame = 5;
    while !app.times.idle() || app.blank_at(0, 6) {
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.shared_frame, 5);
    assert_eq!(positions(&mut app)[..4], [None, None, Some(0), Some(0)]);

    app.shared_frame = 4;
    app.times.on = Some(false);
    screen.pass(&mut app, |_, _| {});
    assert_eq!((app.loop_control(), app.timeline_len()), (0, 3));
    assert!(!app.blank(0) && app.time_map(0).is_none());
}

/// An exported frame where a media has none leaves its half empty, as on screen.
#[test]
fn nothing_shown_is_exported_as_nothing() {
    let (screen, mut app) = timed_pair("times_export", SLOW, &["--mode", "single"]);
    app.config.export.labels_on = false;
    let mut lit = |t: usize| {
        app.shared_frame = t;
        for _ in 0..3 {
            screen.pass(&mut app, |_, _| {});
        }
        app.export.mode = Mode::Single;
        let mut plan = app.build_export_plan(&screen.ctx).unwrap();
        plan.start = t;
        plan.compose(0).chunks(4).any(|p| p[3] != 0)
    };
    assert!(lit(5));
    assert!(!lit(6), "past its end");
    assert!(lit(2));
}

/// A sum of the two is what they show at each time, and nothing once one is.
#[test]
fn a_compute_pane_follows_its_inputs_by_time() {
    let (screen, mut app) = timed_pair("times_compute", SLOW, &["compute:add:0,1"]);
    assert_eq!(app.panes[2].media.frame_count(), 8);
    app.shared_frame = 3;
    let from = Instant::now();
    while app.shown_frame(2).is_none() {
        assert!(from.elapsed() < Duration::from_secs(10), "not computed");
        screen.pass(&mut app, |_, _| {});
        std::thread::sleep(Duration::from_millis(2));
    }
    let v = |f: &media::FrameData| f.intensity_at(3, 2);
    let (a, b) = (app.shown_frame(0).unwrap(), app.shown_frame(1).unwrap());
    assert_eq!((app.frame_disp(0), app.frame_disp(1)), (1, 3));
    assert_eq!(v(&app.shown_frame(2).unwrap()), v(&a) + v(&b));
    assert!(!app.blank_at(2, 5) && app.blank_at(2, 6));
}

/// Media whose times never meet go on by number, unless the time is asked for.
#[test]
fn times_that_never_meet_are_left_alone() {
    let far = "900000000;\n900040000;\n";
    let (_, app) = timed_pair("times_apart", far, &[]);
    assert!(!app.times.active() && app.times.apart(app.panes[0].id));
    assert!(!app.blank(0));
    let (_, mut app) = timed_pair("times_forced", far, &["--sync-time", "1"]);
    assert!(app.times.active());
    assert_eq!(positions(&mut app), [None; 8]);
    // Backwards: no clock, and nothing to line up.
    let (_, app) = timed_pair("times_back", "5;\n9;\n7;\n", &[]);
    let why = app.times.refused(app.panes[0].id);
    assert_eq!(why, Some(crate::timeline::NoClock::Backwards(2)));
    assert!(!app.times.active());
}

/// The view command puts the timeline back: its position, reference, columns,
/// offsets and pace.
#[test]
fn the_timeline_by_time_round_trips() {
    let args = "--frame 6 --sync-time auto --time-offset 0=0.02 --recorded-timing 1 \
                --time-column 0=stampUs:us --loop 2,6";
    let args: Vec<&str> = args.split_whitespace().collect();
    let (_, app) = timed_pair("times_round", SLOW, &args);
    assert_eq!((app.shared_frame, app.loop_control()), (6, 1));
    assert_eq!(app.playback.loop_range, Some((2, 6)));
    assert_eq!(app.panes[0].time_unit, Some("us"));
    assert!((app.step_secs() - 0.02).abs() < 1e-6, "the recorded pace");
    let cmd = app.view_command();
    for want in [
        "--frame 6",
        "--sync-time auto",
        "--time-offset 0=0.02",
        "--recorded-timing 1",
        "--time-column \"0=stampUs:us\"",
        "--loop 2,6",
    ] {
        assert!(cmd.contains(want), "{want}: {cmd}");
    }
    let (_, mut app) = timed_pair("times_ref", SLOW, &["--time-ref", "0"]);
    assert_eq!((app.loop_control(), app.timeline_len()), (0, 3));
    assert!(app.view_command().contains("--time-ref 0"));
    assert_eq!(positions(&mut app), [Some(0), Some(1), Some(2)]);
    assert_eq!((app.shared_frame, app.frame_disp(1)), (2, 4));
}

/// The bar and the DAI window draw all of it, whichever state it is in.
#[test]
fn the_time_controls_draw() {
    let (screen, mut app) = timed_pair("times_draw", SLOW, &["--recorded-timing", "1"]);
    app.dai_panel.show = true;
    app.show_chrome = true;
    for on in [None, Some(true), Some(false)] {
        app.times.on = on;
        app.shared_frame = app.timeline_len() - 1;
        for _ in 0..4 {
            screen.pass(&mut app, |_, _| {});
        }
    }
}

/// A plugin's measurement on the Probe panel: its values and curve for the frame
/// shown, following the frame, and a value of it along the timeline, broken where
/// it doesn't measure the probe; closing the panel and coming back finishes it.
#[test]
fn a_plugin_s_measurement_shows_on_both_tabs() {
    use super::measure::{Metric, Source};
    testutil::example_plugins();
    let dir = testutil::fixture_dir("headless_plugin_measure");
    let files: Vec<PathBuf> = (0..5)
        .map(|k| {
            // Frame k climbs by k + 1 a pixel.
            let path = dir.join(format!("f_{k}.png"));
            image::GrayImage::from_fn(48, 32, |x, _| image::Luma([(x * (k + 1)) as u8]))
                .save(&path)
                .unwrap();
            path
        })
        .collect();
    let screen = Screen::new((1600.0, 900.0, 1.0), 1.0);
    let mut app = CimApp::with_context(
        &screen.ctx,
        Config::default(),
        Preload::start(vec![cli::Input::Sequence {
            token: dir.display().to_string(),
            files,
        }]),
        cli::ViewState::default(),
    );
    app.headless = true;
    assert!(screen.prepare(&mut app, false));
    app.load_all();
    let until = |app: &mut CimApp, what: &str, done: &dyn Fn(&mut CimApp) -> bool| {
        let from = Instant::now();
        while !done(app) {
            assert!(from.elapsed() < Duration::from_secs(10), "{what}");
            screen.pass(app, |_, _| {});
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    until(&mut app, "load", &|a| {
        a.panes[0].media.resident_count() == 5
    });
    app.show_chrome = true;
    let zone = Rect::from_min_max(Pos2::new(4.0, 4.0), Pos2::new(30.0, 20.0));
    app.stats_region = Some(zone);
    screen.pass(&mut app, |_, _| {});
    let n = app.probes.zone.expect("a probe");
    app.probes.selected = Some(n);
    app.open_probe(ProbeKind::Zone, ProbeTab::Frame);
    until(&mut app, "no measurement", &|a| a.measures.any());
    let id = crate::plugins::measuring()
        .into_iter()
        .find(|p| p.get().name() == "measure-sharpness")
        .unwrap();
    app.measures.frame = Some(id);
    for f in [0, 3] {
        app.seek_to(f);
        until(&mut app, "no reading", &|a| {
            let m = a.measures.get(id).unwrap().clone();
            let shape = super::probes::Shape::Zone(zone);
            let r = a.plugin_reading(0, n, &shape, &m);
            r.is_some_and(|r| {
                let (v, curve) = r.got.as_ref().unwrap();
                v[0] == (f + 1) as f64 && curve.is_some()
            })
        });
    }
    // On a pixel it says it isn't for it, and cim's own graph is back.
    let pixel = Rect::from_min_max(Pos2::new(4.0, 4.0), Pos2::new(5.0, 5.0));
    app.stats_region = Some(pixel);
    for _ in 0..3 {
        screen.pass(&mut app, |_, _| {});
    }
    assert!(matches!(app.frame_measure(), Some(Err(_))));

    app.probe.tab = ProbeTab::Time;
    app.measure.set_metric(Metric::Plugin(id, 0), &mut app.work);
    let series = |app: &mut CimApp, zone| app.measure_series(0, 9, Source::Zone(Some(zone)), 5);
    assert!(series(&mut app, pixel).0.iter().all(|v| v.is_nan()));
    // Asked, then the panel closed and opened again before it all landed.
    series(&mut app, zone);
    app.measure.stop(&mut app.work);
    until(&mut app, "no series", &|a| {
        a.measure.drain(&mut a.work.plugin_measure);
        series(a, zone) == (vec![1.0, 2.0, 3.0, 4.0, 5.0], 5)
    });
    app.measure.set_metric(Metric::Mean, &mut app.work);
    assert_eq!(series(&mut app, zone).1, 0, "cim's own, measured apart");
}
