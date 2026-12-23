//! Example **layer** plugin: `.vmap`, a dense map of vectors per frame (an
//! optical flow, a displacement), drawn as arrows over an optional colour map,
//! with the vector under the cursor.
//!
//! One line of text, then per frame `rows * cols` pairs of little-endian `f32`
//! (`dx dy`, in image pixels; NaN = no vector there), row by row:
//!
//! ```text
//! VMAP cols=160 rows=120 cell=4 frames=100\n
//! ```
//!
//! `cell` is the side, in image pixels, of the square each vector stands for.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use cim_plugin::{Canvas, Frame, Layer, LayerInfo, Line, Opt, Options, Result, View};

struct VectorFile {
    file: File,
    /// Where the first frame starts.
    data: u64,
    cols: usize,
    rows: usize,
    cell: f32,
    frames: usize,
}

/// One frame's vectors.
struct VectorMap {
    cols: usize,
    rows: usize,
    cell: f32,
    vectors: Vec<[f32; 2]>,
    /// The longest one's norm, what the colours span.
    longest: f32,
}

impl VectorMap {
    /// The vector of sample `x, y`, unless it has none.
    fn at(&self, x: usize, y: usize) -> Option<[f32; 2]> {
        let v = self.vectors[y * self.cols + x];
        (v[0].is_finite() && v[1].is_finite()).then_some(v)
    }

    /// `v`'s colour: its hue is its direction, or runs from blue to red with its
    /// norm.
    fn color(&self, v: [f32; 2], by: usize, alpha: u8) -> [u8; 4] {
        let turn = match by {
            BY_DIRECTION => v[1].atan2(v[0]) / std::f32::consts::TAU,
            _ => (1.0 - norm(v) / self.longest.max(1e-9)) * 0.66,
        };
        let [r, g, b] = hue(turn);
        [r, g, b, alpha]
    }
}

fn norm(v: [f32; 2]) -> f32 {
    v[0].hypot(v[1])
}

/// The full-saturation colour `turn` of the way round the colour circle.
fn hue(turn: f32) -> [u8; 3] {
    let h = turn.rem_euclid(1.0) * 6.0;
    [0.0, 4.0, 2.0].map(|shift| {
        let d = ((h + shift).rem_euclid(6.0) - 3.0).abs() - 1.0;
        (d.clamp(0.0, 1.0) * 255.0) as u8
    })
}

/// The ranks of the `color` option's choices.
const BY_DIRECTION: usize = 1;

impl Layer for VectorFile {
    type Data = VectorMap;

    const OPTIONS: &'static [Opt] = &[
        Opt::toggle("arrows", "Arrows", true),
        Opt::number("spacing", "Spacing", 24.0, 8.0, 100.0)
            .hover("The least distance between two arrows on screen, in points"),
        Opt::number("length", "Length", 1.0, 0.1, 50.0)
            .hover("How many times its length each vector is drawn at"),
        Opt::choice("color", "Colour by", 0, &["Length", "Direction"]),
        Opt::number("map", "Colour map", 0.0, 0.0, 1.0)
            .hover("The opacity of the colour of every vector, under the arrows"),
    ];

    fn open(path: &Path) -> Result<Self> {
        let mut head = String::new();
        let mut r = BufReader::new(File::open(path)?);
        // Bounded: a file that isn't one may have no line end for gigabytes.
        let data = r.by_ref().take(4096).read_line(&mut head)? as u64;
        let mut words = head.split_whitespace();
        if words.next() != Some("VMAP") || !head.ends_with('\n') {
            return Err("not a VMAP file".into());
        }
        let fields: Vec<(&str, &str)> = words.filter_map(|w| w.split_once('=')).collect();
        let need = |k: &str| {
            let v = fields.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
            v.ok_or_else(|| format!("no {k} in the header"))
        };
        Ok(VectorFile {
            file: r.into_inner(),
            data,
            cols: need("cols")?.parse()?,
            rows: need("rows")?.parse()?,
            cell: need("cell")?.parse()?,
            frames: need("frames")?.parse()?,
        })
    }

    fn info(&self) -> LayerInfo {
        LayerInfo {
            // A vector map is read against its image: they show together.
            waits: true,
            serial: false,
        }
    }

    fn load(&mut self, frame: &Frame) -> Result<Option<VectorMap>> {
        if frame.index >= self.frames {
            return Ok(None);
        }
        let mut bytes = vec![0u8; self.cols * self.rows * 8];
        self.file.seek(SeekFrom::Start(
            self.data + (frame.index * bytes.len()) as u64,
        ))?;
        self.file.read_exact(&mut bytes)?;
        let f = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let vectors: Vec<[f32; 2]> = bytes
            .chunks_exact(8)
            .map(|b| [f(&b[..4]), f(&b[4..])])
            .collect();
        // `max` skips the NaN of the samples without a vector.
        let longest = vectors.iter().map(|v| norm(*v)).fold(0.0, f32::max);
        Ok(Some(VectorMap {
            cols: self.cols,
            rows: self.rows,
            cell: self.cell,
            vectors,
            longest,
        }))
    }

    fn bytes(map: &VectorMap) -> usize {
        std::mem::size_of_val(&map.vectors[..])
    }

    fn draw(map: &VectorMap, view: &View, o: &Options, canvas: &mut Canvas<'_>) -> Result<()> {
        let by = o.choice("color");
        let size = [map.cols, map.rows];
        let opacity = (o.number("map") * 255.0) as u8;
        if opacity > 0 {
            canvas.map(view, size, map.cell, |x, y| match map.at(x, y) {
                Some(v) => map.color(v, by, opacity),
                None => [0; 4],
            });
        }
        if !o.on("arrows") {
            return Ok(());
        }
        let length = o.number("length") as f32;
        let (xs, ys) = view.grid(size, map.cell, o.number("spacing") as f32);
        let mut arrows = Vec::new();
        for y in ys {
            for x in xs.clone() {
                let Some(v) = map.at(x, y) else {
                    continue;
                };
                let a = [x, y].map(|k| (k as f32 + 0.5) * map.cell);
                let b = [a[0] + v[0] * length, a[1] + v[1] * length];
                // A head no longer than its arrow.
                let on_screen = norm(v) * length * view.scale;
                arrows.push(Line {
                    a,
                    b,
                    width: 1.5,
                    head: (on_screen * 0.4).min(7.0),
                    color: map.color(v, by, 255),
                });
            }
        }
        canvas.lines(&arrows);
        Ok(())
    }

    fn value(map: &VectorMap, x: f32, y: f32, _: &Options) -> Option<String> {
        let (x, y) = ((x / map.cell) as usize, (y / map.cell) as usize);
        if x >= map.cols || y >= map.rows {
            return None;
        }
        let [dx, dy] = map.at(x, y)?;
        let (n, a) = (norm([dx, dy]), dy.atan2(dx).to_degrees());
        Some(format!("dx {dx:.2}  dy {dy:.2}\n{n:.2} px, {a:.0}\u{b0}"))
    }
}

cim_plugin::export_plugin! { layer: VectorFile }
