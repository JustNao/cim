//! Test-support fixture generators — `#[cfg(test)]` only.
//!
//! The suite used to depend on real capture files in `examples/` and silently
//! skipped when they were absent (i.e. everywhere but one dev machine). These
//! helpers write small **deterministic, synthetic** fixtures into a fresh temp
//! dir instead, so every fixture-driven test actually runs, on any machine,
//! with ground truth the test can compute for itself.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use tiff::encoder::{colortype, TiffEncoder};

/// This run's fixture root, `<temp>/cim_fixtures/<pid>`. A test process can't
/// clean up after itself (there is no hook after the last test), so the first
/// call of each run removes what earlier runs left — any other run's folder
/// untouched for an hour, so a suite running alongside keeps its own.
fn run_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let base = std::env::temp_dir().join("cim_fixtures");
        let stale = |e: &std::fs::DirEntry| {
            e.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(3600))
        };
        for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            if stale(&e) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        let root = base.join(std::process::id().to_string());
        let _ = std::fs::remove_dir_all(&root); // a recycled pid's leftovers
        root
    })
}

/// A fresh, unique directory for one test's fixtures, under this run's root.
/// Unique per call (a counter) so parallel tests never share.
pub fn fixture_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = run_root().join(format!("{tag}_{}", N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

/// The 10-frame 64×48 `testsrc` clip (`ext` picks the container), made once
/// per run and shared by every test that reads it — or `None` without the
/// ffmpeg CLI, where those tests skip.
pub fn test_video(ext: &'static str) -> Option<PathBuf> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static MADE: Mutex<Option<HashMap<&'static str, Option<PathBuf>>>> = Mutex::new(None);
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    made.get_or_insert_with(HashMap::new)
        .entry(ext)
        .or_insert_with(|| {
            let path = fixture_dir("video").join(format!("clip.{ext}"));
            std::process::Command::new("ffmpeg")
                .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
                .arg("testsrc=size=64x48:rate=10:duration=1")
                .args(["-pix_fmt", "yuv420p"])
                .arg(&path)
                .stdin(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
                .then_some(path)
        })
        .clone()
}

/// Deterministic 16-bit grayscale page: a value ramp offset by `seed` so every
/// page of a sequence is distinct and any pixel's value is predictable.
pub fn gray16_page(w: usize, h: usize, seed: u16) -> Vec<u16> {
    (0..w * h)
        .map(|i| seed.wrapping_add((i as u16).wrapping_mul(97)))
        .collect()
}

/// Write a multi-page 16-bit grayscale TIFF, one page per entry of `sizes`
/// (pages may differ in resolution, like real capture sequences). Page `k`
/// uses `gray16_page(w, h, k * 1000)`.
pub fn write_multipage_tiff_u16(path: &Path, sizes: &[[usize; 2]]) {
    let mut file = File::create(path).expect("create tiff");
    let mut enc = TiffEncoder::new(&mut file).expect("tiff encoder");
    for (k, &[w, h]) in sizes.iter().enumerate() {
        let data = gray16_page(w, h, (k as u16).wrapping_mul(1000)); // wraps past page 65
        enc.write_image::<colortype::Gray16>(w as u32, h as u32, &data)
            .expect("write tiff page");
    }
}

/// Like [`write_multipage_tiff_u16`] but **LZW-compressed** — the case the raw
/// fast-scan reader can never decode (strip bytes aren't samples) and stride
/// prediction refuses outright, so it is what the layout-free paths (the chain
/// walk, `offset_jump`, `fast_jump_to_file`) have to carry. Pages are otherwise
/// identical to the uncompressed writer's, so the two can be compared.
pub fn write_multipage_tiff_u16_lzw(path: &Path, sizes: &[[usize; 2]]) {
    let mut file = File::create(path).expect("create tiff");
    let mut enc = TiffEncoder::new(&mut file)
        .expect("tiff encoder")
        .with_compression(tiff::encoder::Compression::Lzw);
    for (k, &[w, h]) in sizes.iter().enumerate() {
        let data = gray16_page(w, h, (k as u16).wrapping_mul(1000));
        enc.write_image::<colortype::Gray16>(w as u32, h as u32, &data)
            .expect("write lzw tiff page");
    }
}

/// Like [`write_multipage_tiff_u16`] but writes a **BigTIFF** (64-bit offsets,
/// wider IFDs) via the encoder's `new_big`, so the fast-scan reader's BigTIFF
/// path has ground truth to validate against.
pub fn write_multipage_bigtiff_u16(path: &Path, sizes: &[[usize; 2]]) {
    let mut file = File::create(path).expect("create bigtiff");
    let mut enc = TiffEncoder::new_big(&mut file).expect("bigtiff encoder");
    for (k, &[w, h]) in sizes.iter().enumerate() {
        let data = gray16_page(w, h, (k as u16).wrapping_mul(1000));
        enc.write_image::<colortype::Gray16>(w as u32, h as u32, &data)
            .expect("write bigtiff page");
    }
}

/// Write a numbered 8-bit grayscale PNG run (`frame_000.png`, …) into `dir`,
/// returning the paths in order. Frame `k` is a ramp offset by `k * 10`.
pub fn write_png_run(dir: &Path, count: usize, w: usize, h: usize) -> Vec<PathBuf> {
    (0..count)
        .map(|k| {
            let path = dir.join(format!("frame_{k:03}.png"));
            let data: Vec<u8> = (0..w * h)
                .map(|i| ((i as u8).wrapping_mul(31)).wrapping_add((k as u8) * 10))
                .collect();
            image::save_buffer(&path, &data, w as u32, h as u32, image::ColorType::L8)
                .expect("write png");
            path
        })
        .collect()
}

/// Write a minimal **1-bit bilevel** TIFF by hand (uncompressed, MSB-first,
/// rows byte-padded — the baseline layout). The `tiff` crate's encoder can't
/// emit 1-bit images, but its decoder reads them, which is exactly what the
/// mask pipeline consumes.
///
/// `bits` holds the **stored** truth per pixel (what an array author set, one
/// 0/1 byte each, row-major) — i.e. the value `mask_bits` must recover.
/// `white_is_zero` picks PhotometricInterpretation 0 (the TIFF default, what
/// `tifffile` writes for a bool array) vs 1 (BlackIsZero).
pub fn write_bilevel_tiff(path: &Path, w: usize, h: usize, bits: &[u8], white_is_zero: bool) {
    assert_eq!(bits.len(), w * h);
    // Pack the stored bits MSB-first, each row padded to a whole byte.
    let stride = w.div_ceil(8);
    let mut data = vec![0u8; stride * h];
    for y in 0..h {
        for x in 0..w {
            if bits[y * w + x] != 0 {
                data[y * stride + x / 8] |= 1 << (7 - (x % 8));
            }
        }
    }

    // Little-endian classic TIFF: header, pixel data, then one IFD.
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"II\x2a\x00"); // byte order + magic 42
    let data_off = 8u32;
    let mut ifd_off = data_off + data.len() as u32;
    if ifd_off % 2 == 1 {
        ifd_off += 1; // IFDs must sit on a word boundary
    }
    out.extend_from_slice(&ifd_off.to_le_bytes());
    out.extend_from_slice(&data);
    out.resize(ifd_off as usize, 0);

    // (tag, type, count, value) — type 3 = SHORT, 4 = LONG. A SHORT value is
    // left-justified in the 4-byte field, which little-endian gives for free.
    let entries: [(u16, u16, u32, u32); 9] = [
        (256, 4, 1, w as u32),                          // ImageWidth
        (257, 4, 1, h as u32),                          // ImageLength
        (258, 3, 1, 1),                                 // BitsPerSample
        (259, 3, 1, 1),                                 // Compression: none
        (262, 3, 1, if white_is_zero { 0 } else { 1 }), // Photometric
        (273, 4, 1, data_off),                          // StripOffsets
        (277, 3, 1, 1),                                 // SamplesPerPixel
        (278, 4, 1, h as u32),                          // RowsPerStrip
        (279, 4, 1, data.len() as u32),                 // StripByteCounts
    ];
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, ty, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // no next IFD

    File::create(path)
        .expect("create bilevel tiff")
        .write_all(&out)
        .expect("write bilevel tiff");
}

/// The example plugins (`plugins/examples`), built once per run and installed as
/// a user's would be — a folder each, its `plugin.json` beside its library — then
/// added to this process's plugins. The folder holding them.
pub fn example_plugins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let examples = root.join("plugins/examples");
        // A target folder of their own: the one in use is locked by the `cargo`
        // running these tests.
        let target = root.join("target/plugins");
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "--quiet", "--offline", "--manifest-path"])
            .arg(examples.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .status()
            .expect("run cargo");
        assert!(status.success(), "the example plugins don't build");
        let dir = fixture_dir("plugins");
        for e in std::fs::read_dir(&examples).unwrap().flatten() {
            let json = e.path().join("plugin.json");
            if !json.is_file() {
                continue;
            }
            let to = dir.join(e.file_name());
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(&json, to.join("plugin.json")).unwrap();
            let m = crate::plugins::Manifest::read(&to).unwrap();
            let lib = m.library(&to).expect("a library for this system");
            let built = target.join("debug").join(lib.file_name().unwrap());
            std::fs::copy(built, &lib).unwrap();
        }
        crate::plugins::add_folder(&dir, &[], &[]);
        dir
    })
}

/// A `.cimraw` sequence (the `format-raw` example's): `frames` u16 frames whose
/// samples are `frame * 1000 + x + y * w`, with each frame's time when `times`.
pub fn write_cimraw(path: &Path, [w, h]: [usize; 2], frames: usize, times: Option<&[i64]>) {
    let mut f = std::io::BufWriter::new(File::create(path).unwrap());
    let has = times.is_some() as u8;
    writeln!(
        f,
        "CIMRAW width={w} height={h} channels=1 sample=u16 frames={frames} fps=25 times={has}"
    )
    .unwrap();
    for k in 0..frames {
        for i in 0..w * h {
            f.write_all(&((k * 1000 + i) as u16).to_le_bytes()).unwrap();
        }
    }
    for t in times.unwrap_or_default() {
        f.write_all(&t.to_le_bytes()).unwrap();
    }
}

/// A `.vmap` (the `layer-vectors` example's): `frames` frames of `cols * rows`
/// vectors, each standing for `cell` image pixels; `v(frame, x, y)`.
pub fn write_vmap(
    path: &Path,
    [cols, rows]: [usize; 2],
    cell: usize,
    frames: usize,
    v: impl Fn(usize, usize, usize) -> [f32; 2],
) {
    let mut f = std::io::BufWriter::new(File::create(path).unwrap());
    writeln!(
        f,
        "VMAP cols={cols} rows={rows} cell={cell} frames={frames}"
    )
    .unwrap();
    for k in 0..frames {
        for i in 0..cols * rows {
            for c in v(k, i % cols, i / cols) {
                f.write_all(&c.to_le_bytes()).unwrap();
            }
        }
    }
}
