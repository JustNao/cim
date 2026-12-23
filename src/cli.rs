//! Command-line handling: `--help`, shell completion, and expansion of the
//! compact numbered-sequence token used both on the command line and by the
//! completion suggestions.
//!
//! A numbered run is written `PREFIX%0Xu SUFFIX,START,END` — for example
//! `frame_%05u.tif,0,12` stands for `frame_00000.tif` … `frame_00012.tif`.
//! The GUI never has to enumerate a directory: the token carries the whole
//! range, so the shell offers it on Tab and the app expands it on launch.
//!
//! A bare **directory** argument (`cim folder` / `cim folder/`) is a second way
//! to name a sequence: every loadable file directly inside it, sorted
//! **alphabetically**, is concatenated into one pane. Unlike the numbered token
//! this needs no `%0Xu` range and so works for any file naming; the directory
//! path itself is the token, round-tripped by the view command.

use std::path::{Path, PathBuf};

use rust_i18n::t;

use crate::curve::Curve;
use crate::media::Format;

/// Outcome of parsing argv.
// One of these exists, once, at startup: boxing `Run`'s payload to even out the
// variants would buy an allocation and an indirection for nothing.
#[allow(clippy::large_enum_variant)]
pub enum Cli {
    /// Launch the GUI, opening these inputs at the initial view described by
    /// `view` (empty unless `--mode`/`--zoom`/… were given).
    Run { inputs: Vec<Input>, view: ViewState },
    /// A CLI-only request (help / completion) was handled; exit with this code.
    Exit(i32),
}

/// One thing to open. A bare path becomes a single media; a compact
/// `PREFIX%0Xu SUFFIX,START,END` token that names two or more files becomes **one**
/// image sequence (a single pane), not a pane per file.
///
/// `Clone` so `main` can retry the whole run on a second renderer (see `main::run`).
#[derive(Clone)]
pub enum Input {
    Single(PathBuf),
    /// An argument that names nothing cim can open, and why (a malformed
    /// `compute:` token): reported as the open's error.
    Invalid(String),
    /// A numbered still sequence: `token` is the original compact argument (so
    /// the view-command panel can round-trip it) and `files` are its frames.
    Sequence {
        token: String,
        files: Vec<PathBuf>,
    },
    /// A multi-page TIFF opened at a known IFD byte offset (an offset token,
    /// `FILE,PAGE@OFFSET` or `FILE@OFFSET` — see [`parse_offset_token`]).
    Entry {
        path: PathBuf,
        entry: crate::media::TiffEntry,
    },
    /// A **replica** of the media input at index `0` (`mirror:K`, 0-based over
    /// the pane list; `-r` / `--replicate` adds them): a pane of its own (view,
    /// tone, layers) showing the same media, whose frames are decoded once, for
    /// both (§19.5).
    Mirror(usize),
    /// A Compute pane recreated from a view command (`compute:<kind>:<srcs>`).
    /// Its sources are given as **pane indices** (0-based over the whole pane
    /// list) — resolved to the newly created panes once they all exist. The
    /// binary ops carry two indices, the reductions one.
    Compute {
        kind: crate::media::Reduce,
        a: usize,
        b: Option<usize>,
        /// A Surface pane's options, from the token's `:<opts>` tail; `None`
        /// for the other operations.
        surface: Option<crate::surface::SurfaceOpts>,
        /// An FFT pane's view, from the token's `:<view>` tail
        /// (`crate::fft::FftView::token`); the default when absent and for the
        /// other operations.
        fft: crate::fft::FftView,
        /// A Divide pane's divisor, from the token's `:<divisor>` tail
        /// (`crate::media::Divisor::token`); the default when absent or bad.
        div: crate::media::Divisor,
    },
}

/// Which layout a `--mode` flag selects. Mirrors the app's `Mode` but lives here
/// so the CLI stays decoupled from the GUI module.
#[derive(Clone, Copy, PartialEq)]
pub enum ViewMode {
    Grid,
    Single,
    Ab,
}

/// Per-pane tone mode carried by `--tone`. Mirrors the app's `ContrastMode` but
/// lives here so the CLI stays decoupled from the GUI module.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tone {
    Linear,
    LutAlpha,
    Boost,
    /// The raw 8-bit samples, untouched.
    Raw,
    /// Colormap with the given palette (`colormap:<name>`; bare `colormap` =
    /// the default palette).
    Colormap(crate::palette::Palette),
}

/// Per-pane Linear-clip state carried by `--clip`: the toggle plus, when on, the
/// per-tail percentile. Mirrors the app's `ClipOptions`.
#[derive(Clone, Copy, PartialEq)]
pub enum ClipSpec {
    /// Clip disabled — the plain full-range map.
    Off,
    /// Clip enabled at the given per-tail percentile (percent).
    On(f32),
}

/// A viewpoint captured from a running session and replayed on the next launch.
/// Every field is optional: only the flags actually present on the command line
/// override the app's defaults. Produced by the "View command" panel and parsed
/// back here so a shared command reopens the same files at the same view.
#[derive(Default, Clone)]
pub struct ViewState {
    pub mode: Option<ViewMode>,
    pub cols: Option<usize>,
    pub zoom: Option<f32>,
    pub center: Option<(f32, f32)>,
    pub frame: Option<usize>,
    pub pane: Option<usize>,
    pub ab: Option<(usize, usize, f32)>,
    /// Per-pane tone modes (`--tone`), in pane order.
    pub tones: Option<Vec<Tone>>,
    /// Per-pane Linear clip state (`--clip`), in pane order.
    pub clips: Option<Vec<ClipSpec>>,
    /// The per-pane on/off flags named in [`PANE_FLAGS`], each a list in pane
    /// order — what they mean is the app's (`app::lifecycle`'s table).
    pub pane_flags: Vec<(&'static str, Vec<bool>)>,
    /// Per-pane manual tone curves (`--curve`), in pane order: `None` for an
    /// automatic one.
    pub curves: Option<Vec<Option<Curve>>>,
    /// Per-pane bits turned off (`--bits-off`, hex masks), in pane order.
    pub bits_off: Option<Vec<u16>>,
    /// Per-pane Visualization-sync flags (`--tsync`), in pane order.
    pub tsync: Option<Vec<bool>>,
    /// Per-pane Geometry-sync flags (`--gsync`, rotation), in pane order.
    pub gsync: Option<Vec<bool>>,
    /// Per-pane display rotation in degrees (`--rotate`), in pane order.
    pub rotations: Option<Vec<f32>>,
    /// Per-pane display flip `[horizontal, vertical]` (`--flip`), in pane order.
    pub flips: Option<Vec<[bool; 2]>>,
    /// The Control media: the shared clip-bounds source, and — when it's a
    /// sequence — the timeline / playback driver (`--control`).
    pub control: Option<usize>,
    /// Inclusive playback loop range `LO,HI` (`--loop`), 0-based. `LO,` (no
    /// end) runs to the sequence's last frame, following it as it grows:
    /// `HI == usize::MAX`.
    pub loop_range: Option<(usize, usize)>,
    /// Panes renamed by the user (`--name N=TEXT`, repeatable): pane index and
    /// name. Keyed by index rather than a positional list, since a name may hold
    /// any character — commas included.
    pub names: Vec<(usize, String)>,
    /// Operator construction parameters (`--op-params N=OP:KEY=v/v,KEY=v`, or
    /// from a named preset `N=OP[PRESET]:KEY=v`, repeatable): pane index and
    /// the operator, preset and values by key — resolved against the
    /// library's parameters on apply, since the CLI parses before any library
    /// loads.
    pub op_params: Vec<(usize, crate::op_params::Spec)>,
    /// DAI files named for panes (`--dai N=PATH`, repeatable, for one pane
    /// too), read in place of the lookup by name.
    pub dai_files: Vec<(usize, PathBuf)>,
    /// DAI files for every media (`--dai PATH`, no `N=`).
    pub dai_all: Vec<PathBuf>,
    /// The timeline by time (`--sync-time 1|0|auto`, §20.7): `Some(None)` is
    /// auto, said so that `--frame` counts the reference's frames.
    pub sync_time: Option<Option<bool>>,
    /// The pane whose frames that timeline counts (`--time-ref N`).
    pub time_ref: Option<usize>,
    /// The DAI column of the frames' times and its unit
    /// (`--time-column [N=]NAME[:UNIT]`), the pane or every one.
    pub time_columns: Vec<(Option<usize>, TimeColumn)>,
    /// Seconds added to a media's times (`--time-offset [N=]SECONDS`).
    pub time_offsets: Vec<(Option<usize>, f64)>,
    /// Play at the recorded pace (`--recorded-timing`).
    pub recorded_timing: Option<bool>,
    /// Layer files (`--layer [N=]PATH`, repeatable, §19): the pane
    /// they are for, `None` for every media; a csv or a folder of per-image
    /// csv. A pane may take several, read in order as layers.
    pub layer_files: Vec<(Option<usize>, PathBuf)>,
    /// Hidden layers (`--layer-off N=K`, repeatable): pane N's
    /// K-th layer, counting its `--layer` in order.
    pub layer_off: Vec<(usize, usize)>,
    /// Hidden classes (`--layer-hide-class NAME`, repeatable — a
    /// name is free text; `""` for the items without a class).
    pub layer_hidden_classes: Vec<String>,
    /// `--layer-min-score F`: items scored under F are hidden.
    pub layer_min_score: Option<f64>,
    /// `--layer-vector-scale F`: points' vectors drawn F times their length.
    pub layer_vector_scale: Option<f32>,
    /// `--layer-size KIND=F` (repeatable): a kind of item's outline width
    /// or mark radius, on every layer.
    pub layer_sizes: Vec<(crate::layers::Kind, f32)>,
    /// `--layer-opacity N=K=F` (repeatable): pane N's K-th layer drawn at
    /// opacity F (0 to 1).
    pub layer_opacity: Vec<(usize, usize, f32)>,
    /// `--layer-option PLUGIN:KEY=F` (repeatable): an option of a plugin's
    /// layers (§20.4).
    pub layer_options: Vec<(String, String, f64)>,
    /// `--layer-colour class|object`.
    pub layer_colour: Option<crate::layers::ColourBy>,
    /// `--layer-ontology PATH` / `--layer-mapping PATH`: the classes' names
    /// and groups (§19.2.4).
    pub layer_ontology: Option<PathBuf>,
    pub layer_mapping: Option<PathBuf>,
    /// `--layer-classes id|name|group`: which class the items go by.
    pub layer_classes: Option<crate::layers::ClassSet>,
    /// `-r` / `--replicate [X]`: show the last media in X panes, or — no X —
    /// in one pane per `--layer` given without `N=`, each taking one of them
    /// (§19.5). Turned into `Input::Mirror`s by [`parse`].
    pub replicate: Option<Option<usize>>,
    /// The DAI window's pinned columns, in lane order (`--dai-column NAME`,
    /// repeatable — a name may hold any character, so not a list).
    pub dai_columns: Vec<String>,
    /// The DAI filter's conditions (`--dai-filter K=SPEC`, repeatable), `K`
    /// indexing `dai_columns`.
    pub dai_filters: Vec<(usize, DaiCond)>,
    /// Where the tool windows are docked (`--dock`, repeatable): on a side of
    /// the view, or in one of its cells.
    pub docks: Vec<DockSpec>,
    /// The shared image-space statistics region `X,Y,W,H` (`--stats-region`).
    pub stats_region: Option<[f32; 4]>,
    /// Whether the panes' tone follows that region (`--region-tone 1|0`).
    pub region_tone: Option<bool>,
    /// The export panel's settings (`--export-*`, label flags, `--canvas`), and
    /// the output that makes this a windowless export run (`--export`).
    pub export: ExportArgs,
    /// The flags whose value couldn't be read, each left unset
    /// ([`parse_flag`]). A launch carries on without them; an agent's
    /// `set_view` is refused, naming them.
    pub rejected: Vec<Rejected>,
    /// Every flag read, in order (the agent's `set_view` answers with them).
    pub given: Vec<String>,
}

/// One piece of a DAI filter condition (`--dai-filter K=SPEC`): a column's
/// limits, one value it keeps (a flag per value), or the text it must hold.
#[derive(Clone, Debug, PartialEq)]
pub enum DaiCond {
    /// `inside:LO:HI` / `outside:LO:HI`, either limit possibly empty.
    Range {
        outside: bool,
        lo: String,
        hi: String,
    },
    /// `value:TEXT`.
    Value(String),
    /// `text:TEXT`.
    Text(String),
}

/// Windows docked in the view (`--dock`): `SIDE=THICK:KEY/WEIGHT,KEY/WEIGHT`
/// for a side (`right`, `top`, `bottom`), its thickness and its windows in
/// order along it, each with its share of the side (`/WEIGHT` may be left
/// out: 1); or `view=AT:KEY` for a window in a cell of the view, at place
/// `AT` among the view's items. Windows by their config key; one this build
/// doesn't know is skipped on apply.
#[derive(Clone, Debug, PartialEq)]
pub struct DockSpec {
    /// The side's name, or `view`.
    pub place: String,
    /// A side's thickness, or the cell's place.
    pub at: f32,
    /// The windows, each with its weight.
    pub panels: Vec<(String, f32)>,
}

impl DockSpec {
    /// The flag's argument, as written by [`DockSpec::token`].
    pub fn parse(arg: &str) -> Option<Self> {
        let (head, list) = arg.split_once(':')?;
        let (place, at) = head.split_once('=')?;
        let at: f32 = at
            .trim()
            .parse()
            .ok()
            .filter(|v: &f32| v.is_finite() && *v >= 0.0)?;
        let panels = list
            .split(',')
            .filter(|p| !p.trim().is_empty())
            .map(|p| match p.split_once('/') {
                Some((k, w)) => {
                    let w = w
                        .trim()
                        .parse()
                        .ok()
                        .filter(|w: &f32| w.is_finite() && *w > 0.0)?;
                    Some((k.trim().to_owned(), w))
                }
                None => Some((p.trim().to_owned(), 1.0)),
            })
            .collect::<Option<Vec<_>>>()?;
        (!panels.is_empty()).then(|| DockSpec {
            place: place.trim().to_owned(),
            at,
            panels,
        })
    }

    /// The argument: numbers to at most two decimals, a weight of 1 left out.
    pub fn token(&self) -> String {
        let num = |v: f32| {
            let s = format!("{:.2}", v);
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        };
        let panels: Vec<String> = self
            .panels
            .iter()
            .map(|(k, w)| match num(*w).as_str() {
                "1" => k.clone(),
                w => format!("{k}/{w}"),
            })
            .collect();
        format!("{}={}:{}", self.place, num(self.at), panels.join(","))
    }
}

impl DaiCond {
    /// `SPEC` as written by [`DaiCond::token`].
    pub fn parse(spec: &str) -> Option<Self> {
        let (kind, rest) = spec.split_once(':')?;
        Some(match kind {
            "inside" | "outside" => {
                let (lo, hi) = rest.split_once(':')?;
                DaiCond::Range {
                    outside: kind == "outside",
                    lo: lo.to_owned(),
                    hi: hi.to_owned(),
                }
            }
            "value" => DaiCond::Value(rest.to_owned()),
            "text" => DaiCond::Text(rest.to_owned()),
            _ => return None,
        })
    }

    pub fn token(&self) -> String {
        match self {
            DaiCond::Range { outside, lo, hi } => {
                let kind = if *outside { "outside" } else { "inside" };
                format!("{kind}:{lo}:{hi}")
            }
            DaiCond::Value(v) => format!("value:{v}"),
            DaiCond::Text(t) => format!("text:{t}"),
        }
    }
}

/// The per-pane on/off view flags (`--NAME 1,0,…`), parsed alike into
/// [`ViewState::pane_flags`]. The app gives each its meaning — what it sets,
/// whether it belongs to the Visualization sync, when it is worth emitting —
/// in one table (`app::lifecycle::PANE_FLAGS`), so adding a flag is a name
/// here and a row there.
pub const PANE_FLAGS: &[&str] = &[
    "share-clip",
    "global-stats",
    "invert",
    "detail",
    "show",
    "scale",
    "dai-rotate",
];

impl ViewState {
    /// The values given for the per-pane flag `name` (one of [`PANE_FLAGS`]).
    pub fn pane_flag(&self, name: &str) -> Option<&[bool]> {
        self.pane_flags
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_slice())
    }

    /// Whether applying it reads layers from files: ones it names, or those
    /// open through another ontology or mapping.
    pub fn reads_layers(&self) -> bool {
        !self.layer_files.is_empty()
            || self.layer_ontology.is_some()
            || self.layer_mapping.is_some()
    }
}

/// The export side of a command line, produced by the export panel's
/// **Command** button. Every field is optional, like [`ViewState`]'s: a flag
/// that is absent leaves the app's setting as it is.
///
/// With `output` set, cim does not open a window: it replays the view
/// headlessly, writes the export and exits (`app::headless`).
#[derive(Default, Clone)]
pub struct ExportArgs {
    /// `--export PATH`: export to this file, without a window.
    pub output: Option<String>,
    /// `--open`: open the window with the Export panel showing these settings
    /// instead of exporting — to adjust them before exporting by hand.
    pub open: bool,
    /// `--export-layout grid|single|ab`.
    pub mode: Option<ViewMode>,
    /// `--export-region X,Y,W,H` (image space) or `full`: `Some(None)` = none.
    pub region: Option<Option<[f32; 4]>>,
    /// `--export-lut global|local`: the crop's Local LUT switch.
    pub local: Option<bool>,
    /// `--export-frames FROM,TO` (inclusive, 0-based) or `all`.
    pub range: Option<Option<(usize, usize)>>,
    /// `--export-height N`: output height in pixels.
    pub height: Option<u32>,
    /// `--fps F`.
    pub fps: Option<f32>,
    /// `--crf N`.
    pub crf: Option<u32>,
    /// `--jpeg-quality N`, 1 – 100.
    pub jpeg_quality: Option<u8>,
    /// `--png-bg transparent|black`.
    pub png_transparent: Option<bool>,
    /// `--labels 1|0`: burn the media names in.
    pub labels: Option<bool>,
    /// `--label-size PX`.
    pub label_size: Option<f32>,
    /// `--label-color RRGGBBAA` (premultiplied, as the config stores it).
    pub label_color: Option<[u8; 4]>,
    /// `--label-bg 1|0`: draw the box behind the text.
    pub label_bg: Option<bool>,
    /// `--label-bg-color RRGGBBAA`.
    pub label_bg_color: Option<[u8; 4]>,
    /// `--label-anchor top-left|top|…|bottom-right`.
    pub label_anchor: Option<crate::export::LabelAnchor>,
    /// `--label-margin PX`.
    pub label_margin: Option<f32>,
    /// `--canvas W,H,PPP`: the image area the view was captured in (points)
    /// and its pixels per point. The view's zoom/centre — and so the exported
    /// region — are relative to it; only a windowless run applies it.
    pub canvas: Option<(f32, f32, f32)>,
    /// `--parents N`: parent folders shown in a pane's name, so the burnt-in
    /// labels match.
    pub parents: Option<usize>,
}

/// Parse the arguments after argv[0].
pub fn parse(args: Vec<String>) -> Cli {
    let mut inputs = Vec::new();
    let mut view = ViewState::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{}", help_text());
                return Cli::Exit(0);
            }
            // The agent's MCP server (§19.4): a bridge on stdio to the
            // user's cim, never a window of its own.
            "--mcp" => return Cli::Exit(crate::mcp::run()),
            // Try a plugin without a window (§20), for its author.
            "--plugin-check" => {
                let rest: Vec<PathBuf> = args[i + 1..].iter().map(|a| expand_tilde(a)).collect();
                return Cli::Exit(crate::plugins::check(&rest));
            }
            "-V" | "--version" => {
                println!("cim {}", env!("CARGO_PKG_VERSION"));
                return Cli::Exit(0);
            }
            "--complete" | "--complete-dai" | "--complete-file" => {
                let word = args.get(i + 1).map(String::as_str).unwrap_or("");
                let found = match args[i].as_str() {
                    "--complete" => complete(word),
                    "--complete-dai" => complete_dai(word),
                    _ => complete_file(word),
                };
                for c in found {
                    println!("{c}");
                }
                return Cli::Exit(0);
            }
            "--completions" => {
                let shell = args.get(i + 1).map(String::as_str).unwrap_or("");
                match completion_script(shell) {
                    Some(s) => {
                        print!("{s}");
                        return Cli::Exit(0);
                    }
                    None => {
                        eprintln!("{}", t!("cli.unknown_shell", shell = shell));
                        return Cli::Exit(2);
                    }
                }
            }
            _ => {
                if !parse_flag(&args, &mut i, &mut view) {
                    // PowerShell (and a quoted arg) passes `~` on as is.
                    expand_arg(&expand_tilde(&args[i]).to_string_lossy(), &mut inputs);
                }
            }
        }
        i += 1;
    }
    replicate(&mut inputs, &mut view);
    Cli::Run { inputs, view }
}

/// Read `args` as a command line's media and view flags, without its
/// program, help or completion: what an agent's `open` and `set_view` send
/// (§19.4), read exactly as a launch reads them.
pub fn parse_args(args: &[String]) -> (Vec<Input>, ViewState) {
    let (mut inputs, mut view) = (Vec::new(), ViewState::default());
    let mut i = 0;
    while i < args.len() {
        if !parse_flag(args, &mut i, &mut view) {
            expand_arg(&expand_tilde(&args[i]).to_string_lossy(), &mut inputs);
        }
        i += 1;
    }
    replicate(&mut inputs, &mut view);
    (inputs, view)
}

/// Apply `-r` / `--replicate` (`view.replicate`): the **last** media input is
/// shown in more panes, replicas (`Input::Mirror`) appended after the inputs.
/// With a count X, in X panes in all, the layers going where they say. With
/// none, in one pane per layer given without `N=` — which then each go to one
/// of those panes, in order, instead of to every media.
fn replicate(inputs: &mut Vec<Input>, view: &mut ViewState) {
    let Some(count) = view.replicate.take() else {
        return;
    };
    let Some(last) = inputs.iter().rposition(|i| {
        !matches!(
            i,
            Input::Compute { .. } | Input::Mirror(_) | Input::Invalid(_)
        )
    }) else {
        return;
    };
    let spread = count.is_none();
    let unindexed = view.layer_files.iter().filter(|(n, _)| n.is_none()).count();
    let copies = count.unwrap_or(unindexed).max(1);
    let first = inputs.len();
    inputs.extend((1..copies).map(|_| Input::Mirror(last)));
    if spread {
        let mut panes = std::iter::once(last).chain(first..);
        for (n, _) in view.layer_files.iter_mut().filter(|(n, _)| n.is_none()) {
            *n = panes.next();
        }
    }
}

/// A view / export flag whose value couldn't be read (`ViewState::rejected`):
/// the flag, the value given (`None`: none followed it) and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Rejected {
    pub flag: String,
    pub value: Option<String>,
    pub why: String,
}

impl Rejected {
    pub fn new(flag: &str, value: Option<&str>, why: impl Into<String>) -> Self {
        Rejected {
            flag: flag.to_owned(),
            value: value.map(str::to_owned),
            why: why.into(),
        }
    }
}

/// A `--time-column`'s value: a DAI column and the unit of its numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimeColumn {
    /// `None`: the default one.
    pub name: Option<String>,
    pub unit: Option<&'static str>,
}

impl TimeColumn {
    /// `NAME`, `NAME:UNIT` or `:UNIT` — a name's own colon is kept.
    fn parse(s: &str) -> TimeColumn {
        let known = |u: &str| crate::timeline::UNITS.iter().find(|(n, _)| *n == u);
        let (name, unit) = match s.rsplit_once(':') {
            Some((name, u)) if known(u).is_some() => (name, known(u).map(|(n, _)| *n)),
            _ => (s, None),
        };
        let name = (!name.is_empty()).then(|| name.to_string());
        TimeColumn { name, unit }
    }

    pub fn token(&self) -> String {
        let name = self.name.as_deref().unwrap_or("");
        match self.unit {
            Some(u) => format!("{name}:{u}"),
            None => name.to_string(),
        }
    }
}

/// `N=REST` as pane `N` and the rest, else no pane and the whole argument.
fn split_pane(s: &str) -> (Option<usize>, &str) {
    let pane = s.split_once('=');
    match pane.and_then(|(n, rest)| Some((n.trim().parse().ok()?, rest))) {
        Some((n, rest)) => (Some(n), rest),
        None => (None, s),
    }
}

/// Every view / export flag [`parse_flag`] reads, with the value it takes
/// (`""`: none) — the grammar a rejected value is told, and what an agent's
/// `capabilities` lists. Guarded against [`parse_flag`] by
/// `every_listed_flag_is_read`.
pub const VIEW_FLAGS: &[(&str, &str)] = &[
    ("--mode", "grid|single|ab"),
    ("--cols", "N, 1 to 8"),
    ("--zoom", "F > 0 (image pixels per screen point)"),
    ("--center", "X,Y (image pixels)"),
    ("--frame", "N (0-based)"),
    ("--pane", "N (pane index)"),
    ("--ab", "A,B,SPLIT (pane indices, divider 0 to 1)"),
    (
        "--tone",
        "T,... per pane: linear|lutalpha|boost|raw|colormap[:viridis|turbo|diverging]",
    ),
    ("--clip", "C,... per pane: off or a percentile per tail"),
    (
        "--curve",
        "C,... per pane: auto or VALUE:LEVEL/VALUE:LEVEL...",
    ),
    ("--bits-off", "M,... per pane: hex masks (0x00f0)"),
    ("--share-clip", "1|0,... per pane"),
    ("--global-stats", "1|0,... per pane"),
    ("--invert", "1|0,... per pane"),
    ("--detail", "1|0,... per pane"),
    ("--show", "1|0,... per pane"),
    ("--scale", "1|0,... per pane"),
    ("--dai-rotate", "1|0,... per pane"),
    ("--tsync", "1|0,... per pane"),
    ("--gsync", "1|0,... per pane"),
    ("--rotate", "DEGREES,... per pane"),
    ("--flip", "-|h|v|hv,... per pane"),
    ("--control", "N (pane index)"),
    ("--loop", "LO,HI or LO, (0-based, inclusive)"),
    ("--name", "N=TEXT"),
    ("--op-params", "N=OP[PRESET]:KEY=v/v,KEY=v"),
    ("--dai", "PATH or N=PATH"),
    ("--sync-time", "1|0|auto"),
    ("--time-ref", "N (pane index)"),
    ("--time-column", "NAME[:UNIT] or N=NAME[:UNIT] (s|ms|us|ns)"),
    ("--time-offset", "SECONDS or N=SECONDS"),
    ("--recorded-timing", "1|0"),
    ("--replicate", "[X]"),
    ("--layer", "PATH or N=PATH"),
    ("--layer-off", "N=K (pane N's K-th layer)"),
    ("--layer-hide-class", "NAME"),
    ("--layer-min-score", "F"),
    ("--layer-vector-scale", "F > 0"),
    (
        "--layer-size",
        "KIND=F (box|polygon|line|point|skeleton; F > 0; labels, arrows, crosses, circles and texts have no size to set)",
    ),
    ("--layer-opacity", "N=K=F (F 0 to 1)"),
    ("--layer-option", "PLUGIN:KEY=F (a plugin's layers')"),
    ("--layer-colour", "class|object|layer"),
    ("--layer-ontology", "PATH"),
    ("--layer-mapping", "PATH"),
    ("--layer-classes", "id|name|group"),
    ("--dai-column", "NAME"),
    (
        "--dai-filter",
        "K=inside:LO:HI|outside:LO:HI|value:TEXT|text:TEXT",
    ),
    ("--dock", "SIDE=THICK:KEY/WEIGHT,... or view=AT:KEY"),
    ("--stats-region", "X,Y,W,H (image pixels, W and H > 0)"),
    ("--region-tone", "1|0"),
    ("--export", "PATH"),
    ("--open", ""),
    ("--export-layout", "grid|single|ab"),
    ("--export-region", "X,Y,W,H or full"),
    ("--export-lut", "global|local"),
    ("--export-frames", "FROM,TO or all"),
    ("--export-height", "N (pixels)"),
    ("--fps", "F"),
    ("--crf", "N"),
    ("--jpeg-quality", "N, 1 to 100"),
    ("--png-bg", "transparent|black"),
    ("--labels", "1|0"),
    ("--label-size", "PX"),
    ("--label-color", "RRGGBBAA"),
    ("--label-bg", "1|0"),
    ("--label-bg-color", "RRGGBBAA"),
    (
        "--label-anchor",
        "top-left|top|top-right|left|center|right|bottom-left|bottom|bottom-right",
    ),
    ("--label-margin", "PX"),
    ("--canvas", "W,H[,PPP]"),
    ("--parents", "N"),
];

/// Set `slot` to `v`, a value read; whether there was one.
fn set<T>(slot: &mut Option<T>, v: Option<T>) -> bool {
    let ok = v.is_some();
    *slot = v;
    ok
}

/// Apply the view / export flag at `args[*i]` to `view`, advancing `*i` onto
/// its value (the caller steps past it). `false` when `args[*i]` is not such a
/// flag — a positional input. Shared by [`parse`] and [`parse_command`], so a
/// command pasted into a running cim reads exactly as it does on a launch.
/// A value that doesn't read (or is missing) leaves the setting unset, as it
/// always has, and is noted in `view.rejected` for whoever reports it (an
/// agent's `set_view`).
fn parse_flag(args: &[String], i: &mut usize, view: &mut ViewState) -> bool {
    let flag = args[*i].as_str();
    // Flags that take a value read the following argument and skip it.
    let value = args.get(*i + 1).map(String::as_str);
    let ok = match flag {
        "--mode" => set(&mut view.mode, value.and_then(parse_mode)),
        "--cols" => set(
            &mut view.cols,
            value
                .and_then(|s| s.trim().parse().ok())
                .filter(|c| (1..=8).contains(c)),
        ),
        "--zoom" => set(
            &mut view.zoom,
            value
                .and_then(|s| s.trim().parse().ok())
                .filter(|z: &f32| z.is_finite() && *z > 0.0),
        ),
        "--center" => set(&mut view.center, value.and_then(parse_pair)),
        "--frame" => set(&mut view.frame, value.and_then(|s| s.trim().parse().ok())),
        "--pane" => set(&mut view.pane, value.and_then(|s| s.trim().parse().ok())),
        "--ab" => set(&mut view.ab, value.and_then(parse_ab)),
        "--tone" => set(&mut view.tones, value.and_then(parse_tones)),
        "--clip" => set(&mut view.clips, value.and_then(parse_clips)),
        "--curve" => set(&mut view.curves, value.and_then(parse_curves)),
        "--bits-off" => set(&mut view.bits_off, value.and_then(parse_bit_masks)),
        f if f
            .strip_prefix("--")
            .is_some_and(|n| PANE_FLAGS.contains(&n)) =>
        {
            let name = PANE_FLAGS[PANE_FLAGS.iter().position(|n| f[2..] == **n).unwrap()];
            view.pane_flags.retain(|(n, _)| *n != name); // the last one given wins
            let on = value.and_then(parse_details);
            let ok = on.is_some();
            view.pane_flags.extend(on.map(|on| (name, on)));
            ok
        }
        "--tsync" => set(&mut view.tsync, value.and_then(parse_details)),
        "--gsync" => set(&mut view.gsync, value.and_then(parse_details)),
        "--rotate" => set(&mut view.rotations, value.and_then(parse_floats)),
        "--flip" => set(&mut view.flips, value.and_then(parse_flips)),
        "--control" => set(&mut view.control, value.and_then(|s| s.trim().parse().ok())),
        "--loop" => set(&mut view.loop_range, value.and_then(parse_loop)),
        "--name" => {
            let name = value
                .and_then(|s| s.split_once('='))
                .and_then(|(n, name)| Some((n.trim().parse().ok()?, name.to_string())));
            let ok = name.is_some();
            view.names.extend(name);
            ok
        }
        "--op-params" => {
            let spec = value.and_then(|s| s.split_once('=')).and_then(|(n, rest)| {
                Some((
                    n.trim().parse().ok()?,
                    crate::op_params::Spec::parse(rest).ok()?,
                ))
            });
            let ok = spec.is_some();
            view.op_params.extend(spec);
            ok
        }
        "--dai" => {
            // `N=PATH` for pane N, else the whole argument is a path for every
            // media — so a path holding an `=` is still a path.
            if let Some(arg) = value {
                match arg
                    .split_once('=')
                    .and_then(|(n, p)| Some((n.trim().parse().ok()?, p)))
                {
                    Some((n, path)) => view.dai_files.push((n, PathBuf::from(path))),
                    None => view.dai_all.push(PathBuf::from(arg)),
                }
            }
            value.is_some()
        }
        // The timeline by time (§20.7).
        "--sync-time" => set(
            &mut view.sync_time,
            value.and_then(|s| match s.trim() {
                "auto" => Some(None),
                s => parse_switch(s).map(Some),
            }),
        ),
        "--time-ref" => set(
            &mut view.time_ref,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--time-column" => {
            let column = value.map(|s| {
                let (pane, s) = split_pane(s);
                (pane, TimeColumn::parse(s))
            });
            let ok = column.is_some();
            view.time_columns.extend(column);
            ok
        }
        "--time-offset" => {
            let offset = value.and_then(|s| {
                let (pane, s) = split_pane(s);
                let secs = s.trim().parse::<f64>().ok()?;
                secs.is_finite().then_some((pane, secs))
            });
            let ok = offset.is_some();
            view.time_offsets.extend(offset);
            ok
        }
        "--recorded-timing" => set(&mut view.recorded_timing, value.and_then(parse_switch)),
        // Layers (§19).
        "-r" | "--replicate" => {
            // An optional count: the next argument, when it is a number.
            let count = value.and_then(|s| s.trim().parse::<usize>().ok());
            view.replicate = Some(count);
            if count.is_none() {
                view.given.push(flag.to_owned());
                return true; // nothing to step past
            }
            true
        }
        "--layer" => {
            // As `--dai`: `N=PATH` for pane N, else a path for every media.
            if let Some(arg) = value {
                let pane = arg
                    .split_once('=')
                    .and_then(|(n, p)| Some((n.trim().parse().ok()?, p)));
                view.layer_files.push(match pane {
                    Some((n, path)) => (Some(n), PathBuf::from(path)),
                    None => (None, PathBuf::from(arg)),
                });
            }
            value.is_some()
        }
        "--layer-off" => {
            let at = value
                .and_then(|s| s.split_once('='))
                .and_then(|(n, k)| Some((n.trim().parse().ok()?, k.trim().parse().ok()?)));
            let ok = at.is_some();
            view.layer_off.extend(at);
            ok
        }
        "--layer-hide-class" => {
            view.layer_hidden_classes.extend(value.map(str::to_string));
            value.is_some()
        }
        "--layer-min-score" => set(
            &mut view.layer_min_score,
            value
                .and_then(|s| s.trim().parse().ok())
                .filter(|v: &f64| v.is_finite()),
        ),
        "--layer-vector-scale" => set(
            &mut view.layer_vector_scale,
            value
                .and_then(|s| s.trim().parse().ok())
                .filter(|v: &f32| v.is_finite() && *v > 0.0),
        ),
        "--layer-size" => {
            let size = value.and_then(|s| s.split_once('=')).and_then(|(k, v)| {
                let k = crate::layers::Kind::parse(k)?;
                let v: f32 = v.trim().parse().ok()?;
                (k.default_size().is_some() && v.is_finite() && v > 0.0).then_some((k, v))
            });
            let ok = size.is_some();
            view.layer_sizes.extend(size);
            ok
        }
        "--layer-opacity" => {
            let mut parts = value.unwrap_or_default().splitn(3, '=');
            let (n, k, v) = (parts.next(), parts.next(), parts.next());
            let num = |s: Option<&str>| s.and_then(|s| s.trim().parse::<usize>().ok());
            let v = v
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| (0.0..=1.0).contains(v));
            let at = (|| Some((num(n)?, num(k)?, v?)))();
            let ok = at.is_some();
            view.layer_opacity.extend(at);
            ok
        }
        "--layer-option" => {
            let at = value.and_then(|s| {
                let (name, v) = s.rsplit_once('=')?;
                let (plugin, key) = name.rsplit_once(':')?;
                let v: f64 = v.trim().parse().ok()?;
                v.is_finite()
                    .then(|| (plugin.to_string(), key.to_string(), v))
            });
            let ok = at.is_some();
            view.layer_options.extend(at);
            ok
        }
        "--layer-colour" => set(
            &mut view.layer_colour,
            value.and_then(crate::layers::ColourBy::parse),
        ),
        "--layer-ontology" => set(&mut view.layer_ontology, value.map(PathBuf::from)),
        "--layer-mapping" => set(&mut view.layer_mapping, value.map(PathBuf::from)),
        "--layer-classes" => set(
            &mut view.layer_classes,
            value.and_then(crate::layers::ClassSet::parse),
        ),
        "--dai-column" => {
            view.dai_columns.extend(value.map(str::to_string));
            value.is_some()
        }
        "--dai-filter" => {
            let cond = value
                .and_then(|s| s.split_once('='))
                .and_then(|(k, spec)| Some((k.trim().parse().ok()?, DaiCond::parse(spec)?)));
            let ok = cond.is_some();
            view.dai_filters.extend(cond);
            ok
        }
        "--dock" => {
            let spec = value.and_then(DockSpec::parse);
            let ok = spec.is_some();
            view.docks.extend(spec);
            ok
        }
        "--stats-region" => set(&mut view.stats_region, value.and_then(parse_rect)),
        "--region-tone" => set(&mut view.region_tone, value.and_then(parse_switch)),
        "--export" => set(&mut view.export.output, value.map(str::to_owned)),
        "--open" => {
            view.export.open = true;
            view.given.push(flag.to_owned());
            return true;
        }
        "--export-layout" => set(&mut view.export.mode, value.and_then(parse_mode)),
        "--export-region" => set(
            &mut view.export.region,
            value.and_then(|s| match s.trim() {
                "full" | "none" => Some(None),
                s => parse_rect(s).map(Some),
            }),
        ),
        "--export-lut" => set(
            &mut view.export.local,
            value.and_then(|s| match s.trim() {
                "local" => Some(true),
                "global" => Some(false),
                _ => None,
            }),
        ),
        "--export-frames" => set(
            &mut view.export.range,
            value.and_then(|s| match s.trim() {
                "all" => Some(None),
                s => parse_uint_pair(s).map(Some),
            }),
        ),
        "--export-height" => set(
            &mut view.export.height,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--fps" => set(
            &mut view.export.fps,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--crf" => set(
            &mut view.export.crf,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--jpeg-quality" => set(
            &mut view.export.jpeg_quality,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--png-bg" => set(
            &mut view.export.png_transparent,
            value.and_then(|s| match s.trim() {
                "transparent" => Some(true),
                "black" => Some(false),
                _ => None,
            }),
        ),
        "--labels" => set(&mut view.export.labels, value.and_then(parse_switch)),
        "--label-size" => set(
            &mut view.export.label_size,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--label-color" => set(&mut view.export.label_color, value.and_then(parse_rgba)),
        "--label-bg" => set(&mut view.export.label_bg, value.and_then(parse_switch)),
        "--label-bg-color" => set(&mut view.export.label_bg_color, value.and_then(parse_rgba)),
        "--label-anchor" => set(
            &mut view.export.label_anchor,
            value.and_then(crate::export::LabelAnchor::from_token),
        ),
        "--label-margin" => set(
            &mut view.export.label_margin,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        "--canvas" => set(&mut view.export.canvas, value.and_then(parse_canvas)),
        "--parents" => set(
            &mut view.export.parents,
            value.and_then(|s| s.trim().parse().ok()),
        ),
        _ => return false,
    };
    *i += 1;
    view.given.push(flag.to_owned());
    if !ok {
        let takes = VIEW_FLAGS
            .iter()
            .find(|(f, _)| *f == flag)
            .map_or("", |(_, v)| *v);
        let why = match value {
            None => format!("needs a value: {takes}"),
            Some(_) => format!("takes {takes}"),
        };
        view.rejected.push(Rejected::new(flag, value, why));
    }
    true
}

/// Parse a command line copied from the export panel (**Import settings**):
/// the same flags as a launch, read with the same [`parse_flag`]. Positional
/// inputs are skipped — an import applies the view and export settings to the
/// media already open; the count of them is returned so a mismatch can be
/// reported. `None` when the text holds no flag at all.
pub fn parse_command(line: &str) -> Option<(ViewState, usize)> {
    let mut args = split_command(line);
    // The program itself (`cim`, or a path to it), when present.
    if args.first().is_some_and(|a| {
        Path::new(a)
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case("cim"))
    }) {
        args.remove(0);
    }
    let mut view = ViewState::default();
    let (mut inputs, mut flags) = (0, 0);
    let mut i = 0;
    while i < args.len() {
        if parse_flag(&args, &mut i, &mut view) {
            flags += 1;
        } else if !args[i].starts_with('-') || args[i] == "-" {
            inputs += 1;
        }
        i += 1;
    }
    (flags > 0).then_some((view, inputs))
}

/// Split a command line into arguments the way a shell would for the commands
/// cim writes: whitespace separates, double (or single) quotes group, and `\"`
/// inside double quotes is a literal quote. Any other backslash is literal, so
/// Windows paths survive. A PowerShell call operator (`& "…\cim.exe" …`) is
/// dropped.
pub fn split_command(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                started = true;
                while let Some(c) = chars.next() {
                    match c {
                        '\\' if chars.peek() == Some(&'"') => cur.push(chars.next().unwrap()),
                        '"' => break,
                        c => cur.push(c),
                    }
                }
            }
            '\'' => {
                started = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    cur.push(c);
                }
            }
            c if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                started = true;
                cur.push(c);
            }
        }
    }
    if started {
        out.push(cur);
    }
    if out.first().is_some_and(|a| a == "&") {
        out.remove(0);
    }
    out
}

/// Parse `x,y,w,h` (an image-space rect) for `--export-region` / `--stats-region`.
fn parse_rect(s: &str) -> Option<[f32; 4]> {
    let v = parse_floats(s)?;
    let r: [f32; 4] = v.try_into().ok()?;
    (r[2] > 0.0 && r[3] > 0.0).then_some(r)
}

/// Parse `w,h[,ppp]` for `--canvas` (pixels per point default to 1).
fn parse_canvas(s: &str) -> Option<(f32, f32, f32)> {
    let v = parse_floats(s)?;
    let (w, h, ppp) = match v[..] {
        [w, h] => (w, h, 1.0),
        [w, h, ppp] => (w, h, ppp),
        _ => return None,
    };
    (w >= 1.0 && h >= 1.0 && ppp > 0.0).then_some((w, h, ppp))
}

/// Parse `RRGGBBAA` (optionally `#`-prefixed) into bytes.
fn parse_rgba(s: &str) -> Option<[u8; 4]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 8 || !s.is_ascii() {
        return None;
    }
    let byte = |k: usize| u8::from_str_radix(&s[k..k + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?])
}

/// The `RRGGBBAA` token [`parse_rgba`] reads.
pub fn rgba_arg(c: [u8; 4]) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}", c[0], c[1], c[2], c[3])
}

/// Parse a `--mode` value (case-insensitive).
fn parse_mode(s: &str) -> Option<ViewMode> {
    match s.to_ascii_lowercase().as_str() {
        "grid" => Some(ViewMode::Grid),
        "single" => Some(ViewMode::Single),
        "ab" | "a/b" => Some(ViewMode::Ab),
        _ => None,
    }
}

/// Parse `x,y` into a float pair (used by `--center`).
fn parse_pair(s: &str) -> Option<(f32, f32)> {
    let (a, b) = s.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// Parse `a,b,split` (0-based pane indices + 0..1 divider) for `--ab`.
fn parse_ab(s: &str) -> Option<(usize, usize, f32)> {
    let mut it = s.split(',');
    let a = it.next()?.trim().parse().ok()?;
    let b = it.next()?.trim().parse().ok()?;
    let split = it.next()?.trim().parse().ok()?;
    Some((a, b, split))
}

/// Parse `LO,HI` into a `usize` pair (used by `--loop`).
/// Parse `--loop`'s `LO,HI`, or `LO,` for a window open to the sequence's
/// end (`HI = usize::MAX`).
fn parse_loop(s: &str) -> Option<(usize, usize)> {
    match s.split_once(',')? {
        (a, b) if b.trim().is_empty() => Some((a.trim().parse().ok()?, usize::MAX)),
        _ => parse_uint_pair(s),
    }
}

fn parse_uint_pair(s: &str) -> Option<(usize, usize)> {
    let (a, b) = s.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// Parse a comma-separated per-pane tone list for `--tone` (case-insensitive).
/// Any unrecognised token makes the whole flag ignored.
fn parse_tones(s: &str) -> Option<Vec<Tone>> {
    s.split(',')
        .map(|t| match t.trim().to_ascii_lowercase().as_str() {
            // `linearclip`/`clip` are deprecated aliases (the clip is now the
            // separate `--clip` flag); accept them as plain Linear.
            "linear" | "linearclip" | "clip" => Some(Tone::Linear),
            "lutalpha" | "lut_alpha" => Some(Tone::LutAlpha),
            "boost" => Some(Tone::Boost),
            "raw" => Some(Tone::Raw),
            "colormap" => Some(Tone::Colormap(crate::palette::Palette::default())),
            other if other.starts_with("colormap:") => {
                crate::palette::Palette::from_token(&other["colormap:".len()..]).map(Tone::Colormap)
            }
            _ => None,
        })
        .collect()
}

/// Parse a comma-separated per-pane Linear-clip list for `--clip`. Each token is
/// `off` (clip disabled) or a percentile number (clip enabled at that percent,
/// per tail). Any unrecognised token makes the whole flag ignored.
fn parse_clips(s: &str) -> Option<Vec<ClipSpec>> {
    s.split(',')
        .map(|t| match t.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(ClipSpec::Off),
            num => num.parse::<f32>().ok().map(ClipSpec::On),
        })
        .collect()
}

/// Parse a comma-separated per-pane tone-curve list for `--curve`. Each token
/// is `auto` (the automatic curve) or the manual curve's points as
/// `VALUE:LEVEL` joined by `/` (e.g. `100:0/900:180/4000:255`). Any malformed
/// token makes the whole flag ignored.
fn parse_curves(s: &str) -> Option<Vec<Option<Curve>>> {
    s.split(',')
        .map(|t| match t.trim().to_ascii_lowercase().as_str() {
            "auto" | "off" => Some(None),
            pts => {
                let pts: Option<Vec<[f32; 2]>> = pts
                    .split('/')
                    .map(|p| {
                        let (v, l) = p.split_once(':')?;
                        Some([v.trim().parse().ok()?, l.trim().parse().ok()?])
                    })
                    .collect();
                pts.filter(|p| p.len() >= 2)
                    .map(|p| Some(Curve::from_points(&p)))
            }
        })
        .collect()
}

/// The `--curve` token for one pane's manual curve (see [`parse_curves`]).
pub fn curve_arg(curve: Option<&Curve>) -> String {
    match curve {
        None => "auto".into(),
        Some(c) => c
            .points()
            .iter()
            .map(|[v, l]| format!("{v}:{l}"))
            .collect::<Vec<_>>()
            .join("/"),
    }
}

/// Parse a comma-separated per-pane float list for `--rotate` (degrees). Any
/// unparseable token makes the whole flag ignored.
/// `--bits-off`'s per-pane masks: `0x00f0` (hex, the `0x` optional) each.
fn parse_bit_masks(s: &str) -> Option<Vec<u16>> {
    s.split(',')
        .map(|t| {
            let t = t.trim();
            let t = t
                .strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .unwrap_or(t);
            u16::from_str_radix(t, 16).ok()
        })
        .collect()
}

fn parse_floats(s: &str) -> Option<Vec<f32>> {
    s.split(',').map(|t| t.trim().parse().ok()).collect()
}

/// One pane's `--flip` token: `-` (none), `h`, `v` or `hv`.
pub fn flip_token(flip: [bool; 2]) -> &'static str {
    match flip {
        [false, false] => "-",
        [true, false] => "h",
        [false, true] => "v",
        [true, true] => "hv",
    }
}

/// Parse a comma-separated per-pane `--flip` list (see [`flip_token`]; `vh`
/// is accepted too). Any unknown token makes the whole flag ignored.
fn parse_flips(s: &str) -> Option<Vec<[bool; 2]>> {
    s.split(',')
        .map(|t| match t.trim() {
            "-" | "" | "0" => Some([false, false]),
            "h" => Some([true, false]),
            "v" => Some([false, true]),
            "hv" | "vh" => Some([true, true]),
            _ => None,
        })
        .collect()
}

/// Parse a comma-separated per-pane on/off list (`1`/`0`), shared by the
/// [`PANE_FLAGS`], `--tsync` and `--gsync`.
fn parse_details(s: &str) -> Option<Vec<bool>> {
    s.split(',').map(parse_switch).collect()
}

/// One on/off value: `1` / `true` / `on`, `0` / `false` / `off`.
fn parse_switch(s: &str) -> Option<bool> {
    match s.trim() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// The `--help` page, translated. The body lives in `locales/*.yml` under
/// `cli.help` (one multi-line entry per language) so it stays with the rest of
/// the UI text; only the values it interpolates are computed here.
fn help_text() -> String {
    t!(
        "cli.help",
        ver = env!("CARGO_PKG_VERSION"),
        exts = crate::media::image_exts().join(", "),
        vexts = crate::media::video_exts().join(", ")
    )
    .into_owned()
}

// ---- sequence-token expansion -------------------------------------------

/// Turn one positional argument into an `Input`. A **directory** becomes one
/// concatenated sequence of the loadable files it contains (alphabetical order);
/// a sequence token naming two or more files becomes a single `Sequence`; a token
/// that resolves to one file, or any plain path, becomes a `Single`.
fn expand_arg(arg: &str, out: &mut Vec<Input>) {
    // A `compute:…` token recreates a Compute pane (emitted by the view command
    // for a computed pane). Recognised before any filesystem probing so it's
    // never mistaken for a path. (Deliberately not prefixed with `@`: a leading
    // `@` is PowerShell's splatting operator and would mangle the argument before
    // it reaches us.)
    if let Some(input) = parse_compute_token(arg) {
        out.push(input);
        return;
    }
    // One that doesn't read is no file either: say what the token takes
    // rather than failing to decode a file of that name.
    if arg.starts_with("compute:") {
        out.push(Input::Invalid(
            t!("error.bad_compute", token = arg).into_owned(),
        ));
        return;
    }
    // `mirror:K`: a replica of pane K (the view command's, for `-r`).
    if let Some(k) = arg
        .strip_prefix("mirror:")
        .and_then(|k| k.trim().parse().ok())
    {
        out.push(Input::Mirror(k));
        return;
    }
    // `FILE,PAGE@OFFSET` / `FILE@OFFSET`: a TIFF entered at a known IFD offset.
    // A file that really is named like that still opens as itself.
    if !Path::new(arg).exists() {
        if let Some(input) = parse_offset_token(arg) {
            out.push(input);
            return;
        }
    }
    // A list of media — a `.txt`/`.lst` file, or `-` for stdin — opens as one
    // concatenated pane, exactly like a folder but in the list's own order.
    if arg == "-" {
        out.extend(group_inputs(
            list_files(stdin_list(), Path::new("")),
            arg,
            PathBuf::from(arg),
        ));
        return;
    }
    if is_list(arg) && Path::new(arg).is_file() {
        out.extend(list_inputs(Path::new(arg), arg));
        return;
    }
    // A directory opens all the loadable files directly inside it, sorted
    // alphabetically, as one concatenated pane — the same downstream path as a
    // numbered token, but the frames come from a listing so any naming works.
    // The arg (not a normalised path) is kept as the token so the view command
    // round-trips `cim folder` verbatim.
    if Path::new(arg).is_dir() {
        out.extend(dir_inputs(Path::new(arg), arg));
        return;
    }
    match expand_sequence_token(arg) {
        // A numbered run of videos never becomes a sequence — each video is
        // already a timeline of its own, so open one pane per file.
        Some(files) if files.len() >= 2 && !is_video(&files[0].to_string_lossy()) => {
            out.push(Input::Sequence {
                token: arg.to_string(),
                files,
            })
        }
        Some(files) if files.len() >= 2 => out.extend(files.into_iter().map(Input::Single)),
        Some(mut files) => out.push(Input::Single(files.pop().unwrap_or_default())),
        None => out.push(Input::Single(PathBuf::from(arg))),
    }
}

/// Inputs for a directory argument: the **image** files inside it as one
/// concatenated sequence (`token` names it, so the view command round-trips),
/// plus one `Single` per **video** file (alphabetical, after the sequence).
fn dir_inputs(dir: &Path, token: &str) -> Vec<Input> {
    group_inputs(list_dir_files(dir), token, dir.to_path_buf())
}

/// Group `files` the way a folder opens: the images as one concatenated
/// `Sequence` named `token` (a lone image as a `Single`), plus one `Single` per
/// video, after it. With nothing loadable at all, `fallback` opens as a plain
/// path, so the open reports it rather than silently doing nothing.
fn group_inputs(files: Vec<PathBuf>, token: &str, fallback: PathBuf) -> Vec<Input> {
    let (videos, mut images): (Vec<PathBuf>, Vec<PathBuf>) = files
        .into_iter()
        .partition(|p| is_video(&p.to_string_lossy()));
    let mut out = Vec::new();
    match images.len() {
        // Nothing loadable at all: fall through as a plain path so opening
        // surfaces a clear "failed to open" error rather than silently doing
        // nothing. (Any videos present still open below.)
        0 if videos.is_empty() => out.push(Input::Single(fallback)),
        0 => {}
        1 => out.push(Input::Single(images.pop().unwrap())),
        _ => out.push(Input::Sequence {
            token: token.to_string(),
            files: images,
        }),
    }
    out.extend(videos.into_iter().map(Input::Single));
    out
}

/// Build the `Input`s for one filesystem path (from a drag-and-drop or the file
/// dialog): a **directory** expands to a concatenated sequence of its image
/// files (alphabetical) plus one pane per video, everything else is a plain
/// `Single`. Shares the folder expansion with the CLI's `expand_arg`.
pub fn inputs_for_path(path: PathBuf) -> Vec<Input> {
    let token = path.to_string_lossy().into_owned();
    if path.is_dir() {
        dir_inputs(&path, &token)
    } else if is_list(&token) && path.is_file() {
        list_inputs(&path, &token)
    } else {
        vec![Input::Single(path)]
    }
}

/// List the loadable files directly inside `dir`, sorted **alphabetically** by
/// path (which, all being in the same directory, orders them by file name — the
/// order that defines the concatenated frame sequence). Sub-directories and files
/// whose extension isn't loadable (e.g. a stray `.txt`/`.json`) are skipped.
fn list_dir_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        // `Path::is_file` follows symbolic links (`DirEntry::file_type` does
        // not), so a folder of links to images opens like one of images; a
        // dangling link is left out.
        .filter(|p| p.is_file())
        .filter(|p| {
            // The whole path, so a link named without an extension is judged
            // by its target's (`Format::of`).
            is_loadable(&p.to_string_lossy())
        })
        .collect();
    files.sort();
    files
}

/// Re-list the **folder** a sequence pane was opened from, for a reload: the
/// image files in it now, in the same alphabetical order the open used, so files
/// added or removed since become part of (or leave) the timeline. `None` when
/// `token` doesn't name a directory — a numbered `%0Xu…,START,END` token states
/// its own range, so it is reopened exactly as given (one without its `END`
/// re-expands, so the run's new files join) — or when the folder no
/// longer holds the two-or-more images a concatenated pane needs, in which case
/// the caller keeps the file list it already has rather than breaking the pane.
///
/// Videos are excluded, matching [`dir_inputs`]: they open as their own panes, so
/// they were never part of this pane's timeline.
///
/// A pane opened from a **list file** re-reads it the same way, so a list edited
/// since joins its new lines. Stdin (`-`) can't be read twice: it keeps its files.
pub fn folder_files(token: &str) -> Option<Vec<PathBuf>> {
    let path = Path::new(token);
    let files = if path.is_dir() {
        list_dir_files(path)
    } else if is_open_ended(token) {
        // A run given without its end reaches the last file there is *now*.
        expand_sequence_token(token)?
    } else if token != "-" && is_list(token) && path.is_file() {
        list_files(&read_list(path).ok()?, &list_base(path))
    } else {
        return None;
    };
    let images: Vec<PathBuf> = files
        .into_iter()
        .filter(|p| !is_video(&p.to_string_lossy()))
        .collect();
    (images.len() >= 2).then_some(images)
}

/// `s` with a leading `~` — alone or before a separator — replaced by the home
/// folder, as a shell would; anything else, or a `~…` that names an existing
/// path as typed, unchanged. (`~user` isn't expanded.)
fn expand_tilde(s: &str) -> PathBuf {
    let rest = match s.strip_prefix('~') {
        Some(r) if r.is_empty() || r.starts_with(['/', '\\']) => r,
        _ => return PathBuf::from(s),
    };
    if Path::new(s).exists() {
        return PathBuf::from(s);
    }
    match directories::BaseDirs::new() {
        Some(b) => b.home_dir().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(s),
    }
}

/// Whether `path`, opened as a single media, is really a folder or a list that
/// held nothing loadable — what [`group_inputs`] falls back to.
pub fn names_nothing(path: &Path) -> bool {
    path.is_dir() || path == Path::new("-") || (is_list(&path.to_string_lossy()) && path.is_file())
}

/// Extensions of a **list file**: media to concatenate, one per line.
const LIST_EXTS: &[&str] = &["txt", "lst"];

/// Whether `name` is a list file by its extension ([`LIST_EXTS`]).
pub fn is_list(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| LIST_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// The inputs a list file opens as (see [`list_files`]): one concatenated pane
/// named `token`, plus a pane per video. An unreadable list opens as a plain
/// path, so the open reports the error.
fn list_inputs(path: &Path, token: &str) -> Vec<Input> {
    let files = read_list(path)
        .map(|text| list_files(&text, &list_base(path)))
        .unwrap_or_default();
    group_inputs(files, token, path.to_path_buf())
}

/// A list file's text, decoded like a DAI csv (UTF-8, UTF-16 — what a Windows
/// "Unicode" save writes — or Latin-1).
fn read_list(path: &Path) -> std::io::Result<String> {
    std::fs::read(path).map(|b| crate::dai::decode_text(&b))
}

/// What a list file's relative lines are relative to: its own folder.
fn list_base(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The list piped on stdin (`cim -`), read once: a second `-` on the command
/// line gets the same list rather than an exhausted stream.
fn stdin_list() -> &'static str {
    static LIST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        use std::io::Read;
        let mut bytes = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut bytes);
        crate::dai::decode_text(&bytes)
    })
}

/// The files a list names, in its order: one entry per line — an image or
/// video, a numbered `PREFIX%0Xu…,START,END` token, or a folder (its images,
/// alphabetically, as a folder opens). Blank lines, `#` comments and files of
/// a kind cim can't open are skipped, surrounding quotes dropped (a pasted
/// "Copy as path"), and relative paths taken from `base`. A line naming nothing that exists is kept as a
/// path, so its frame reports the error rather than vanishing from the timeline.
fn list_files(text: &str, base: &Path) -> Vec<PathBuf> {
    list_entries(text, base).into_iter().flatten().collect()
}

/// [`list_files`] by line: the files each entry of the list gave.
fn list_entries(text: &str, base: &Path) -> Vec<Vec<PathBuf>> {
    list_lines(text, base)
        .map(|path| {
            let mut out = Vec::new();
            list_entry(path, &mut out);
            out
        })
        .collect()
}

/// The paths a list's lines name, in order: blank lines and `#` comments
/// skipped, surrounding quotes dropped, `~` expanded and relative paths taken
/// from `base` — as the media's lists read them, and the layers' list
/// whose lines go with them by rank (§19.5.1).
pub fn list_lines<'a>(text: &'a str, base: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
    text.lines().filter_map(move |line| {
        let line = line.trim();
        let line = line
            .strip_prefix('"')
            .and_then(|l| l.strip_suffix('"'))
            .unwrap_or(line)
            .trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        // Nothing expands `~` inside a file but us.
        Some(base.join(expand_tilde(line)))
    })
}

/// How many of a list-opened pane's files each line of its list `token` gave
/// (videos left out: they open as panes of their own), or `None` when `token`
/// isn't a list that can be read — what a layer list binds by rank.
pub fn list_entry_sizes(token: &str) -> Option<Vec<usize>> {
    let path = Path::new(token);
    let entries = if token == "-" {
        list_entries(stdin_list(), Path::new(""))
    } else if is_list(token) && path.is_file() {
        list_entries(&read_list(path).ok()?, &list_base(path))
    } else {
        return None;
    };
    let images = |e: &Vec<PathBuf>| e.iter().filter(|p| !is_video(&p.to_string_lossy())).count();
    Some(entries.iter().map(images).collect())
}

/// The files one list line `path` names, appended to `out` (see [`list_files`]).
fn list_entry(path: PathBuf, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        out.extend(list_dir_files(&path));
    } else if path.exists() {
        // A file cim can't open (`ls` lists `notes.md` beside the images)
        // is skipped, as a folder skips it.
        if is_loadable(&path.to_string_lossy()) {
            out.push(path);
        }
    } else if let Some(files) = expand_sequence_token(&path.to_string_lossy()) {
        out.extend(files);
    } else {
        out.push(path);
    }
}

/// Parse a `compute:<kind>:<srcs>` token into an `Input::Compute`, or `None`
/// when `arg` isn't such a token. `<kind>` is `mean`/`median`/`std`/`add`/`sub`/
/// `surface`/`fft`; `<srcs>` is `A,B` for the binary ops, else one pane index.
/// Indices are 0-based over the pane list and resolved to panes once they all
/// exist. A trailing `:auto` from an older view command is accepted and ignored
/// — Compute panes now always refresh automatically. `surface` takes one source
/// and an optional `:<opts>` tail (`crate::surface::SurfaceOpts::token`); `fft`
/// an optional `:<view>` tail (`mag`/`phase`/`domain`, `crate::fft::FftView`);
/// `div` a `:<divisor>` tail (`c2.5` or `p3` = 2^3, `crate::media::Divisor`).
fn parse_compute_token(arg: &str) -> Option<Input> {
    let rest = arg.strip_prefix("compute:")?;
    let mut segs = rest.split(':');
    let kind = crate::media::Reduce::from_token(segs.next()?)?;
    let srcs = segs.next()?;
    let (a, b) = if kind.is_binary() {
        let (a, b) = srcs.split_once(',')?;
        (a.trim().parse().ok()?, Some(b.trim().parse().ok()?))
    } else {
        (srcs.trim().parse().ok()?, None)
    };
    let surface = kind
        .is_surface()
        .then(|| crate::surface::SurfaceOpts::parse(segs.next().unwrap_or("")));
    let fft = match kind {
        crate::media::Reduce::Fft => segs
            .next()
            .and_then(crate::fft::FftView::from_token)
            .unwrap_or_default(),
        _ => crate::fft::FftView::default(),
    };
    let div = match kind {
        crate::media::Reduce::Divide => segs
            .next()
            .and_then(crate::media::Divisor::from_token)
            .unwrap_or_default(),
        _ => Default::default(),
    };
    Some(Input::Compute {
        kind,
        a,
        b,
        surface,
        fft,
        div,
    })
}

/// Parse an **offset token** — a multi-page TIFF entered at a page whose IFD
/// byte offset is known, typically from a database of offsets:
///
/// - `FILE,PAGE@OFFSET` — page `PAGE` (0-based, the file's own numbering) is
///   at `OFFSET`: it is read from there without walking the pages before it,
///   and the pane lands on it.
/// - `FILE@OFFSET` — the page at `OFFSET` becomes **frame 0**: the sequence is
///   the file read onward from there (so looping comes back to it), for when
///   the page's index isn't known.
///
/// `OFFSET` is decimal or `0x`-hex. Both forms pass through PowerShell
/// unquoted: a comma (not a colon) keeps a Windows drive letter out of the
/// way, and an `@` right after a comma would be read as splatting, which is why
/// the page-less form has none. `None` when `arg` isn't one.
fn parse_offset_token(arg: &str) -> Option<Input> {
    let (head, offset) = arg.rsplit_once('@')?;
    let offset = match offset
        .strip_prefix("0x")
        .or_else(|| offset.strip_prefix("0X"))
    {
        Some(hex) => u64::from_str_radix(hex, 16).ok()?,
        None => offset.parse().ok()?,
    };
    let page = head
        .rsplit_once(',')
        .and_then(|(path, page)| Some((path, page.parse::<usize>().ok()?)));
    let (path, entry) = match page {
        Some((path, page)) => (
            path,
            crate::media::TiffEntry {
                origin: None,
                known: Some((page, offset)),
            },
        ),
        None => (
            head,
            crate::media::TiffEntry {
                origin: Some(offset),
                known: None,
            },
        ),
    };
    if path.is_empty() {
        return None;
    }
    Some(Input::Entry {
        path: PathBuf::from(path),
        entry,
    })
}

/// The offset token that reopens `path` entered as `entry` — the inverse of
/// [`parse_offset_token`], for the view command.
pub fn offset_token(path: &Path, entry: crate::media::TiffEntry) -> String {
    let path = path.display();
    match (entry.known, entry.origin) {
        (Some((page, offset)), _) => format!("{path},{page}@{offset}"),
        (None, Some(offset)) => format!("{path}@{offset}"),
        (None, None) => path.to_string(),
    }
}

/// Expand a `PREFIX%0Xu SUFFIX,START,END` token into the files it stands for, or
/// return `None` when `arg` isn't a well-formed sequence token. The printf-style
/// file name (including any suffix and extension) comes first, then the inclusive
/// range — e.g. `sequences_%05u.tif,4,15` → `sequences_00004.tif` …
/// `sequences_00015.tif`.
///
/// Without the end (`sequences_%05u.tif,4`, or `…,4,`) the run goes on to the
/// last file that exists — every file from `START` up to the first missing
/// one. When not even `START` exists, that one file is returned, so opening it
/// reports what is missing.
pub fn expand_sequence_token(arg: &str) -> Option<Vec<PathBuf>> {
    let (prefix, width, rest) = split_at_specifier(arg)?;
    let file = |suffix: &str, n: usize| PathBuf::from(format!("{prefix}{n:0width$}{suffix}"));
    // `rest` is `SUFFIX,START,END`: the last two comma fields are the range, and
    // everything before them is the file-name suffix (which may be empty).
    let (head, end) = rest.rsplit_once(',')?;
    if let Some((suffix, start)) = head.rsplit_once(',') {
        if let Ok(start) = start.parse::<usize>() {
            if end.is_empty() {
                return Some(open_ended(start, |n| file(suffix, n)));
            }
            let end: usize = end.parse().ok()?;
            if end < start {
                return None;
            }
            return Some((start..=end).map(|n| file(suffix, n)).collect());
        }
    }
    // `SUFFIX,START`: open-ended.
    let start: usize = end.parse().ok()?;
    Some(open_ended(start, |n| file(head, n)))
}

/// The files `file(start)`, `file(start + 1)`, … up to the first that doesn't
/// exist; just `file(start)` when none does.
fn open_ended(start: usize, file: impl Fn(usize) -> PathBuf) -> Vec<PathBuf> {
    let files: Vec<PathBuf> = (start..).map(&file).take_while(|p| p.exists()).collect();
    if files.is_empty() {
        vec![file(start)]
    } else {
        files
    }
}

/// Whether `token` is a numbered token without its end, which a reload
/// re-expands (the run may have grown).
fn is_open_ended(token: &str) -> bool {
    split_at_specifier(token).is_some_and(|(_, _, rest)| match rest.rsplit_once(',') {
        Some((_, "")) => true,
        Some((head, end)) => {
            end.parse::<usize>().is_ok()
                && head
                    .rsplit_once(',')
                    .is_none_or(|(_, s)| s.parse::<usize>().is_err())
        }
        None => false,
    })
}

/// Split at a `%0Xu` (or `%Xu` / `%u`) conversion, returning
/// `(prefix, pad_width, rest_after_the_u)`.
fn split_at_specifier(s: &str) -> Option<(&str, usize, &str)> {
    let pct = s.find('%')?;
    let prefix = &s[..pct];
    let after = &s[pct + 1..];
    let bytes = after.as_bytes();
    let mut j = 0;
    if bytes.first() == Some(&b'0') {
        j += 1; // zero-pad flag
    }
    let wstart = j;
    while bytes.get(j).is_some_and(u8::is_ascii_digit) {
        j += 1;
    }
    let width = if j > wstart {
        after[wstart..j].parse().ok()?
    } else {
        0
    };
    if bytes.get(j) != Some(&b'u') {
        return None;
    }
    Some((prefix, width, &after[j + 1..]))
}

// ---- completion ----------------------------------------------------------

/// Completion candidates for the partial word `word`: loadable files (with
/// consecutive numbered runs collapsed into a compact token), plus directories
/// so the user can descend into them.
pub fn complete(word: &str) -> Vec<String> {
    complete_as(word, Want::Media)
}

/// Completion candidates for `--dai`'s argument: DAI files (`.csv`, `.yaml`…,
/// or the extensions `proprietary.yaml`'s `dai.extensions` lists),
/// numbered runs collapsed into a `%0Xu` token as media files are (one DAI
/// file per media file, `dai::load_file`), plus directories. A leading `N=`
/// (pane `N`'s DAI) is kept on every candidate.
pub fn complete_dai(word: &str) -> Vec<String> {
    complete_for_pane(word, Want::Dai)
}

/// Completion candidates for a layer file (`--layer`, `--layer-ontology`,
/// `--layer-mapping`): any file — a layer is read by its content — or those
/// of the extensions `proprietary.yaml`'s `layers.extensions` lists, listed
/// literally, plus directories. A leading `N=` is kept.
pub fn complete_file(word: &str) -> Vec<String> {
    complete_for_pane(word, Want::Any)
}

/// [`complete_as`] for an argument that may start with `N=` (pane `N`'s),
/// kept on every candidate.
fn complete_for_pane(word: &str, want: Want) -> Vec<String> {
    let pane = word
        .split_once('=')
        .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    match pane {
        Some((n, rest)) => complete_as(rest, want)
            .into_iter()
            .map(|c| format!("{n}={c}"))
            .collect(),
        None => complete_as(word, want),
    }
}

/// The files a completion offers.
#[derive(Clone, Copy, PartialEq)]
enum Want {
    /// Loadable media, numbered runs collapsed into tokens.
    Media,
    /// DAI files, numbered runs collapsed into tokens.
    Dai,
    /// Every file, literally.
    Any,
}

/// [`complete`], [`complete_dai`] or [`complete_file`] (without its `N=`).
fn complete_as(word: &str, want: Want) -> Vec<String> {
    // Split the typed word into the directory part (kept verbatim so the shell
    // replaces the whole word) and the partial base name we match against.
    let sep = word.rfind(['/', '\\']);
    let dir_disp = match sep {
        Some(i) => &word[..=i],
        None => "",
    };
    let partial = match sep {
        Some(i) => &word[i + 1..],
        None => word,
    };
    // A bare `~` completes to the home folder itself.
    if word == "~" {
        return vec![format!("~{}", std::path::MAIN_SEPARATOR)];
    }
    // The shell hands the word over unexpanded: read `~/…` from the home folder,
    // but keep the `~` in what is offered (the shell expands it on the run).
    let read_root = if dir_disp.is_empty() {
        PathBuf::from(".")
    } else {
        expand_tilde(dir_disp)
    };

    let Ok(entries) = std::fs::read_dir(&read_root) else {
        return Vec::new();
    };

    // A partly typed numbered token (`seq_%05u.tif,` — what a first Tab leaves
    // when the run has several ranges) names no file: files are picked by the
    // part before its `%`, and the tokens they group into by the whole word.
    let literal = partial.find('%').map_or(partial, |i| &partial[..i]);

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut videos = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !starts_with_ci(&name, literal) {
            continue;
        }
        // Following symbolic links, so a linked folder is offered for descent
        // and a link named without an extension is judged by its target.
        let path = entry.path();
        let full = path.to_string_lossy();
        if path.is_dir() {
            dirs.push(format!("{dir_disp}{name}{}", std::path::MAIN_SEPARATOR));
        } else if want == Want::Any {
            let exts = &crate::proprietary::get().layer_extensions;
            if exts.is_empty()
                || crate::proprietary::has_extension(&path, exts)
                || crate::plugins::draws(&path)
            {
                videos.push(format!("{dir_disp}{name}"));
            }
        } else if want == Want::Dai {
            if crate::dai::named_dai(&path) {
                files.push(name);
            }
        } else if is_video(&full) {
            // Videos are never grouped into a `%0Xu` token (each is its own
            // timeline), so list them literally.
            videos.push(format!("{dir_disp}{name}"));
        } else if is_loadable(&full) {
            files.push(name);
        } else if is_list(&name) {
            // A list opens as one pane of its own: listed literally.
            videos.push(format!("{dir_disp}{name}"));
        }
    }

    let mut out = group_files(&files, dir_disp, None);
    if literal.len() < partial.len() {
        out.retain(|c| starts_with_ci(c, word));
    } else if out.len() + videos.len() + dirs.len() > 1
        && out.iter().any(|c| !starts_with_ci(c, word))
    {
        // The word runs into a run's number (`img_585` beside `img_5850`…
        // `img_5859`): its token starts before what was typed, and the shell
        // would put the candidates' common start — without the typed digits —
        // in the word's place. Such a run is then listed file by file.
        out = group_files(&files, dir_disp, Some(word));
    }
    out.append(&mut videos);
    out.append(&mut dirs);
    out.sort();
    out
}

/// Collapse consecutive numbered files into compact tokens; anything else is
/// listed literally (with the typed directory prefix re-attached). With
/// `word`, a run whose token wouldn't start with it is listed literally too.
fn group_files(files: &[String], dir_disp: &str, word: Option<&str>) -> Vec<String> {
    use std::collections::BTreeMap;

    // Bucket by (prefix, pad width, suffix); anything without a trailing number
    // is emitted as-is.
    let mut buckets: BTreeMap<(String, usize, String), Vec<usize>> = BTreeMap::new();
    let mut out = Vec::new();
    for name in files {
        match split_index(name) {
            Some((prefix, idx, width, suffix)) => {
                buckets
                    .entry((prefix, width, suffix))
                    .or_default()
                    .push(idx);
            }
            None => out.push(format!("{dir_disp}{name}")),
        }
    }

    for ((prefix, width, suffix), mut idxs) in buckets {
        idxs.sort_unstable();
        idxs.dedup();
        // Emit each maximal contiguous run: length >= 2 -> compact token,
        // singletons -> the plain file name.
        let mut i = 0;
        while i < idxs.len() {
            let start = idxs[i];
            let mut j = i;
            while j + 1 < idxs.len() && idxs[j + 1] == idxs[j] + 1 {
                j += 1;
            }
            let end = idxs[j];
            let token = format!("{dir_disp}{prefix}%0{width}u{suffix},{start},{end}");
            if end > start && word.is_none_or(|w| starts_with_ci(&token, w)) {
                out.push(token);
            } else if end > start {
                out.extend(
                    idxs[i..=j]
                        .iter()
                        .map(|n| format!("{dir_disp}{prefix}{n:0width$}{suffix}")),
                );
            } else {
                out.push(format!("{dir_disp}{prefix}{start:0width$}{suffix}"));
            }
            i = j + 1;
        }
    }
    out
}

/// Split a file name at its last run of digits: `(prefix, index, width, suffix)`.
/// `suffix` keeps the extension, so `frame_00012.tif` → (`frame_`, 12, 5, `.tif`).
fn split_index(name: &str) -> Option<(String, usize, usize, String)> {
    let bytes = name.as_bytes();
    let mut end = bytes.len();
    while end > 0 && !bytes[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end == 0 {
        return None; // no digits at all
    }
    let mut start = end;
    while start > 0 && bytes[start - 1].is_ascii_digit() {
        start -= 1;
    }
    let digits = &name[start..end];
    let idx = digits.parse().ok()?;
    Some((
        name[..start].to_string(),
        idx,
        digits.len(),
        name[end..].to_string(),
    ))
}

fn is_loadable(name: &str) -> bool {
    Format::of(Path::new(name)).is_some()
}

/// A file that opens as a media of its own: a video, a plugin's sequence.
fn is_video(name: &str) -> bool {
    Format::of(Path::new(name)).is_some_and(Format::stands_alone)
}

/// Case-insensitive prefix test (Windows file names are case-insensitive).
fn starts_with_ci(name: &str, prefix: &str) -> bool {
    name.len() >= prefix.len()
        && name
            .chars()
            .zip(prefix.chars())
            .all(|(a, b)| a.eq_ignore_ascii_case(&b))
}

// ---- completion scripts --------------------------------------------------

fn completion_script(shell: &str) -> Option<&'static str> {
    match shell {
        "bash" => Some(BASH_COMPLETION),
        "powershell" | "pwsh" => Some(POWERSHELL_COMPLETION),
        _ => None,
    }
}

// The two `compopt` options are a pair, and both are load-bearing:
//
// - `filenames` is what makes the candidate list readable — readline then shows
//   only each candidate's **last component** (`aaa/`, not `imgs/aaa/`), which is
//   the whole point of emitting whole paths the shell can substitute verbatim.
// - `noquote` is what stops it *quoting* those candidates as filenames on
//   insertion. A directory separator is a shell metacharacter on Windows, so
//   quoting escaped the one a folder candidate ends with and `imgs\` landed on
//   the command line as `imgs\\`.
//
// `filenames` also marks each folder with a `/` when the candidates are
// *listed*, so a folder listed with its own `/` showed as `aaa//`: with more than
// one candidate the trailing `/` is dropped and readline's mark is the one
// shown. A lone candidate keeps it — that one is inserted, not listed, and is
// what lets Tab descend into the folder (`nospace`).
//
// A partly typed numbered token (`seq_%05u.tif,`, left by a Tab over a run
// with several ranges) lists only what is left to type (`1,10  20,30`): the
// rest is the same on every line. Safe because nothing more is common to them
// (`lcp == cur`), so readline has nothing to insert and keeps the word.
//
// Only spaces then need protecting, which this does itself on the way out (and
// undoes on the way in, since the word being completed carries the escapes from
// a previous Tab).
const BASH_COMPLETION: &str = r#"_cim() {
    local cur="${COMP_WORDS[COMP_CWORD]//\\ / }"
    local IFS=$'\n' what=--complete opt eq=
    # `--dai` completes DAI files, `--layer` (and its class files) any file;
    # readline splits `--dai N=PATH` at the `=`.
    if [[ ${COMP_WORDS[COMP_CWORD-1]} == = ]]; then
        opt=${COMP_WORDS[COMP_CWORD-3]}
    elif [[ $cur == = ]]; then
        opt=${COMP_WORDS[COMP_CWORD-2]}
        eq=1
    else
        opt=${COMP_WORDS[COMP_CWORD-1]}
    fi
    case $opt in
        --dai) what=--complete-dai ;;
        --layer | --layer-ontology | --layer-mapping) what=--complete-file ;;
    esac
    [[ $eq && $what != --complete ]] && cur=""
    COMPREPLY=( $(cim $what "$cur") )
    compopt -o filenames -o noquote
    if [[ ${#COMPREPLY[@]} -eq 1 && "${COMPREPLY[0]}" == *[/\\] ]]; then
        compopt -o nospace
    elif [[ ${#COMPREPLY[@]} -gt 1 ]]; then
        COMPREPLY=( "${COMPREPLY[@]%/}" )
        if [[ "$cur" == *%* ]]; then
            local lcp="${COMPREPLY[0]}" c i
            for c in "${COMPREPLY[@]}"; do
                while [[ "${c:0:${#lcp}}" != "$lcp" ]]; do lcp="${lcp:0:${#lcp}-1}"; done
            done
            if (( ${#lcp} == ${#cur} )); then
                for i in "${!COMPREPLY[@]}"; do COMPREPLY[i]="${COMPREPLY[i]:${#cur}}"; done
            fi
        fi
    fi
    COMPREPLY=( "${COMPREPLY[@]// /\\ }" )
}
complete -F _cim cim
"#;

const POWERSHELL_COMPLETION: &str = r#"Register-ArgumentCompleter -Native -CommandName cim -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)
    # The word before the one completed: after `--dai`, DAI files; after
    # `--layer` (and its class files), any file.
    $prev = $null
    foreach ($e in $commandAst.CommandElements) {
        if ($e.Extent.EndOffset -lt $cursorPosition) { $prev = $e.Extent.Text }
    }
    $what = switch ($prev) {
        '--dai' { '--complete-dai' }
        { $_ -in '--layer', '--layer-ontology', '--layer-mapping' } { '--complete-file' }
        default { '--complete' }
    }
    cim $what "$wordToComplete" | ForEach-Object {
        $full = $_
        $leaf = $full.TrimEnd('\', '/') -replace '.*[\\/]', ''
        if ($full -match '[\\/]$') {
            $leaf = "$leaf/"
            $type = 'ProviderContainer'
        } else {
            $type = 'ParameterValue'
        }
        if ($wordToComplete.Contains('%') -and $full.Length -gt $wordToComplete.Length) {
            $leaf = $full.Substring($wordToComplete.Length)
        }
        [System.Management.Automation.CompletionResult]::new($full, $leaf, $type, $full)
    }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::fixture_dir;

    /// The bash completer lists folders without their own `/` (readline's
    /// `filenames` marks them, and two showed as `aaa//`), but keeps it on a
    /// lone folder, which is inserted and descended. The script's logic is run
    /// in bash with the completion list stubbed in; skipped without bash.
    #[cfg(unix)]
    #[test]
    fn bash_lists_folders_with_one_slash() {
        let run_at = |cur: &str, reply: &str| -> Option<String> {
            let script =
                BASH_COMPLETION.replace("$(cim $what \"$cur\")", &format!("$(printf '{reply}')"));
            let out = std::process::Command::new("bash")
                .arg("-c")
                .arg(format!(
                    "{script}\ncompopt() {{ :; }}; COMP_WORDS=(cim '{cur}'); COMP_CWORD=1; _cim; \
                     printf '%s|' \"${{COMPREPLY[@]}}\""
                ))
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let run = |reply: &str| run_at("x", reply);
        let Some(many) = run("d/aaa/\\nd/abb/\\nd/a.tif") else {
            return;
        };
        assert_eq!(many, "d/aaa|d/abb|d/a.tif|");
        assert_eq!(run("d/aaa/").unwrap(), "d/aaa/|");
        // A partly typed token lists only what is left of each range.
        let cur = "d/s_%02u.tif,";
        let reply = "d/s_%%02u.tif,1,5\\nd/s_%%02u.tif,20,30"; // `printf` format
        assert_eq!(run_at(cur, reply).unwrap(), "1,5|20,30|");
    }

    /// Parse a command line split on single spaces (so no argument may hold
    /// one), expecting a run.
    fn run(args: &str) -> (Vec<Input>, ViewState) {
        match parse(args.split(' ').map(String::from).collect()) {
            Cli::Run { inputs, view } => (inputs, view),
            _ => panic!("expected Run: {args}"),
        }
    }

    /// Every flag [`VIEW_FLAGS`] lists is one [`parse_flag`] reads, and the
    /// ones taking a value say so when it is missing — so an agent told a
    /// flag's grammar is told one cim reads.
    #[test]
    fn every_listed_flag_is_read() {
        for (flag, takes) in VIEW_FLAGS {
            let args = vec![flag.to_string()];
            let mut view = ViewState::default();
            let mut i = 0;
            assert!(parse_flag(&args, &mut i, &mut view), "{flag} is read");
            assert_eq!(view.given, vec![flag.to_string()]);
            let wants = !takes.is_empty() && !takes.starts_with('[');
            assert_eq!(view.rejected.len(), wants as usize, "{flag}");
        }
    }

    /// A value that doesn't read leaves its setting unset, as it always has,
    /// and is noted with the flag, the value and the grammar it takes.
    #[test]
    fn a_value_that_does_not_read_is_noted() {
        let (_, view) = run("--mode banana --cols abc --zoom -3 --show maybe --name x --cols 9");
        let flags: Vec<&str> = view.rejected.iter().map(|r| r.flag.as_str()).collect();
        assert_eq!(
            flags,
            ["--mode", "--cols", "--zoom", "--show", "--name", "--cols"]
        );
        assert!(view.mode.is_none() && view.cols.is_none() && view.zoom.is_none());
        assert_eq!(view.rejected[0].value.as_deref(), Some("banana"));
        assert!(view.rejected[0].why.contains("grid|single|ab"));
        let (_, view) = run("--mode ab --cols 2 --zoom 1.5 --show 1,off,true");
        assert!(view.rejected.is_empty());
        assert_eq!(view.pane_flag("show"), Some(&[true, false, true][..]));
        let (inputs, _) = run("compute:mean:0,1");
        assert!(matches!(&inputs[..], [Input::Invalid(_)]));
    }

    /// Parse arguments given one by one, expecting a run.
    fn run_args(args: &[&str]) -> (Vec<Input>, ViewState) {
        match parse(args.iter().map(|s| s.to_string()).collect()) {
            Cli::Run { inputs, view } => (inputs, view),
            _ => panic!("expected Run: {args:?}"),
        }
    }

    /// Create empty files named `names` in `dir`.
    fn touch(dir: &Path, names: &[&str]) {
        for n in names {
            std::fs::write(dir.join(n), b"").unwrap();
        }
    }

    /// A `NAME_%0Nu.EXT,FIRST,LAST` token names its run (and a plain path is
    /// not a token); each token on the command line opens as one sequence, so
    /// a video split into parts opens as one pane per part.
    #[test]
    fn sequence_tokens_expand_into_one_input_each() {
        let files = expand_sequence_token("frame_%05u.tif,0,12").unwrap();
        assert_eq!(files.len(), 13);
        assert_eq!(files[0], PathBuf::from("frame_00000.tif"));
        assert_eq!(files[12], PathBuf::from("frame_00012.tif"));
        assert!(expand_sequence_token("plain.png").is_none());
        assert!(expand_sequence_token("C:\\imgs\\a.tif").is_none());
        assert_eq!(
            split_index("frame_00012.tif"),
            Some(("frame_".into(), 12, 5, ".tif".into()))
        );

        let (inputs, _) = run("partA_%03u.png,0,49 partB_%03u.png,0,99 solo.png");
        assert_eq!(inputs.len(), 3);
        match (&inputs[0], &inputs[1]) {
            (
                Input::Sequence {
                    token: t0,
                    files: f0,
                },
                Input::Sequence {
                    token: t1,
                    files: f1,
                },
            ) => {
                assert_eq!((t0.as_str(), f0.len()), ("partA_%03u.png,0,49", 50));
                assert_eq!((t1.as_str(), f1.len()), ("partB_%03u.png,0,99", 100));
            }
            _ => panic!("both tokens should be sequences"),
        }
        assert!(matches!(inputs[2], Input::Single(_)));
    }

    #[test]
    fn groups_contiguous_run() {
        let files = vec![
            "f_000.tif".to_string(),
            "f_001.tif".to_string(),
            "f_002.tif".to_string(),
            "solo.png".to_string(),
        ];
        let mut out = group_files(&files, "", None);
        out.sort();
        assert_eq!(
            out,
            vec!["f_%03u.tif,0,2".to_string(), "solo.png".to_string()]
        );
    }

    #[test]
    fn parses_view_flags() {
        let (inputs, view) = run("a.tif b.tif --mode ab --cols 3 --zoom 2.5 --center 10,20 \
             --frame 4 --pane 1 --ab 0,1,0.25 --rotate -90,45.5 --flip h,-");
        assert_eq!(inputs.len(), 2);
        assert!(matches!(view.mode, Some(ViewMode::Ab)));
        assert_eq!(view.cols, Some(3));
        assert_eq!(view.zoom, Some(2.5));
        assert_eq!(view.center, Some((10.0, 20.0)));
        assert_eq!(view.frame, Some(4));
        assert_eq!(view.pane, Some(1));
        assert_eq!(view.ab, Some((0, 1, 0.25)));
        assert_eq!(view.rotations, Some(vec![-90.0, 45.5]));
        assert_eq!(view.flips, Some(vec![[true, false], [false, false]]));
        // Every flip round-trips through its token; a bad token drops the flag.
        for f in [[false, false], [true, false], [false, true], [true, true]] {
            assert_eq!(parse_flips(flip_token(f)), Some(vec![f]));
        }
        assert_eq!(parse_flips("h,x"), None);
        // Flags left out stay unset.
        let (inputs, view) = run("a.tif");
        assert_eq!(inputs.len(), 1);
        assert!(view.mode.is_none() && view.zoom.is_none() && view.ab.is_none());
    }

    /// Tone, clip and loop flags. (The per-pane boolean flags — `--detail`,
    /// `--share-clip`, `--show` and the rest — are round-tripped as a table by
    /// `pane_flags_round_trip_through_the_view_command`.)
    #[test]
    fn parses_tone_clip_loop() {
        use crate::palette::Palette;
        let (_, view) = run("a.tif b.tif --tone linear,lutalpha --clip 0.02,off --loop 3,9");
        assert!(matches!(
            view.tones.as_deref(),
            Some([Tone::Linear, Tone::LutAlpha])
        ));
        assert!(matches!(
            view.clips.as_deref(),
            Some([ClipSpec::On(p), ClipSpec::Off]) if (p - 0.02).abs() < 1e-6
        ));
        assert_eq!(view.loop_range, Some((3, 9)));
        let (_, view) = run("a.tif --loop 3,");
        assert_eq!(view.loop_range, Some((3, usize::MAX)));

        let (_, view) = run(
            "a.tif b.tif c.tif d.tif e.tif --tone colormap,colormap:viridis,lutalpha,boost,raw",
        );
        assert_eq!(
            view.tones.as_deref(),
            Some(
                [
                    Tone::Colormap(Palette::Turbo), // bare = default palette
                    Tone::Colormap(Palette::Viridis),
                    Tone::LutAlpha,
                    Tone::Boost,
                    Tone::Raw,
                ]
                .as_slice()
            )
        );
        // An unknown palette drops the whole flag.
        assert!(run("a.tif --tone colormap:bogus").1.tones.is_none());
        // The deprecated `linearclip` reads as Linear.
        assert!(matches!(
            run("a.tif --tone linearclip").1.tones.as_deref(),
            Some([Tone::Linear])
        ));
    }

    #[test]
    fn parses_curves_and_round_trips_them() {
        let (_, view) = run("a.tif b.tif --curve auto,100:0/900:180.5/4000:255");
        let want = Curve::from_points(&[[100.0, 0.0], [900.0, 180.5], [4000.0, 255.0]]);
        assert_eq!(view.curves, Some(vec![None, Some(want)]));
        assert_eq!(curve_arg(Some(&want)), "100:0/900:180.5/4000:255");
        assert_eq!(
            parse_curves(&curve_arg(Some(&want))),
            Some(vec![Some(want)])
        );
        // A malformed or one-point curve drops the flag.
        assert_eq!(parse_curves("auto,5:x"), None);
        assert_eq!(parse_curves("5:1"), None);
    }

    /// What the LUT editor writes — table edits (`+ Add`, typed In / Out
    /// values, a removal) — comes back unchanged through `--curve`.
    #[test]
    fn lut_editor_curves_round_trip() {
        use crate::histo::add_point;
        let mut c = Curve::linear(620.0, 9800.0);
        for _ in 0..4 {
            c.insert(add_point(&c, true).unwrap()).unwrap();
        }
        assert!(c.remove(3));
        let i = c.insert(add_point(&c, true).unwrap()).unwrap();
        c.set(i, [c.points()[i][0], 201.3]);
        c.set(0, [700.0, 0.0]);
        let f = Curve::from_points(&[[0.0, 0.0], [0.004, 60.7], [0.3, 190.1], [1.0, 255.0]]);
        for curve in [c, f] {
            assert_eq!(
                parse_curves(&curve_arg(Some(&curve))),
                Some(vec![Some(curve)]),
                "{}",
                curve_arg(Some(&curve))
            );
        }
    }

    #[test]
    fn parses_sync_control_and_dai() {
        let (_, view) = run("a.tif b.tif --tsync 0,1 --gsync 1,0 --control 1");
        assert_eq!(view.tsync, Some(vec![false, true]));
        assert_eq!(view.gsync, Some(vec![true, false]));
        assert_eq!(view.control, Some(1));
        let (_, view) = run_args(&[
            "a.tif",
            "b.tif",
            "--dai",
            "1=raw/a.csv",
            "--dai",
            "0=c:\\x=y.dai2",
        ]);
        assert_eq!(
            view.dai_files,
            [
                (1, PathBuf::from("raw/a.csv")),
                (0, PathBuf::from("c:\\x=y.dai2"))
            ]
        );
        assert!(view.dai_all.is_empty());
        let (_, view) = run("a.tif --dai shared/run=2.csv");
        assert_eq!(view.dai_all, [PathBuf::from("shared/run=2.csv")]);
        assert!(view.dai_files.is_empty());
    }

    #[test]
    fn parses_layer_display() {
        let (_, view) = run_args(&[
            "a.tif",
            "--layer-off",
            "0=1",
            "--layer-hide-class",
            "big car",
            "--layer-hide-class",
            "",
            "--layer-min-score",
            "0.5",
            "--layer-vector-scale",
            "4",
            "--layer-size",
            "box=2.5",
            "--layer-size",
            "label=3",
            "--layer-opacity",
            "1=2=0.4",
            "--layer-opacity",
            "1=3=1.5",
            "--layer-option",
            "my-flow:spacing=12.5",
            "--layer-option",
            "my-flow:spacing=wide",
            "--layer-colour",
            "layer",
            "--layer-ontology",
            "onto.csv",
            "--layer-mapping",
            "groups.csv",
            "--layer-classes",
            "group",
        ]);
        assert_eq!(view.layer_off, [(0, 1)]);
        assert_eq!(view.layer_hidden_classes, ["big car", ""]);
        assert_eq!(view.layer_min_score, Some(0.5));
        assert_eq!(view.layer_vector_scale, Some(4.0));
        // A label has no size; an opacity is at most 1.
        assert_eq!(view.layer_sizes, [(crate::layers::Kind::Box, 2.5)]);
        assert_eq!(view.layer_opacity, [(1, 2, 0.4)]);
        let option = ("my-flow".to_string(), "spacing".to_string(), 12.5);
        assert_eq!(view.layer_options, [option]);
        assert_eq!(view.layer_colour, Some(crate::layers::ColourBy::Layer));
        assert_eq!(view.layer_ontology, Some(PathBuf::from("onto.csv")));
        assert_eq!(view.layer_mapping, Some(PathBuf::from("groups.csv")));
        assert_eq!(view.layer_classes, Some(crate::layers::ClassSet::Group));
    }

    /// `-r` shows the last media in one pane per layer given without `N=`,
    /// each taking one; `-r X` in X panes, the layers where they say; the
    /// replicas are `mirror:K` inputs after the others.
    #[test]
    fn replicate_spreads_the_layers_over_copies_of_the_last_media() {
        let mirrors = |inputs: &[Input]| -> Vec<usize> {
            inputs
                .iter()
                .filter_map(|i| match i {
                    Input::Mirror(k) => Some(*k),
                    _ => None,
                })
                .collect()
        };
        let (inputs, view) = run("a.tif b.tif -r --layer gt.csv --layer 0=x.csv --layer pred.csv");
        assert_eq!(inputs.len(), 3);
        assert_eq!(mirrors(&inputs), [1]);
        let at: Vec<_> = view.layer_files.iter().map(|(n, _)| *n).collect();
        assert_eq!(at, [Some(1), Some(0), Some(2)]);
        assert_eq!(view.replicate, None, "consumed");

        let (inputs, view) = run("img.png --replicate 3 --layer gt.csv");
        assert_eq!(mirrors(&inputs), [0, 0]);
        assert_eq!(view.layer_files[0].0, None, "on every pane");

        let (inputs, _) = run("img.png -r");
        assert_eq!(inputs.len(), 1, "no layer, nothing to replicate");
        let (inputs, _) = run("img.png mirror:0");
        assert_eq!(mirrors(&inputs), [0]);
    }

    #[test]
    fn parses_layer_files() {
        let (_, view) = run("a.tif b.tif --layer gt --layer 1=pred/b=2.csv");
        assert_eq!(
            view.layer_files,
            [
                (None, PathBuf::from("gt")),
                (Some(1), PathBuf::from("pred/b=2.csv"))
            ]
        );
    }

    #[test]
    fn parses_compute_tokens() {
        use crate::media::Reduce;
        // The legacy `diff` kind and its `:auto` suffix still replay.
        let (inputs, _) = run("a.tif b.tif compute:diff:0,1:auto compute:mean:0 compute:add:1,0");
        assert_eq!(inputs.len(), 5);
        assert!(matches!(
            inputs[2],
            Input::Compute {
                kind: Reduce::Sub,
                a: 0,
                b: Some(1),
                surface: None,
                ..
            }
        ));
        assert!(matches!(
            inputs[3],
            Input::Compute {
                kind: Reduce::Mean,
                a: 0,
                b: None,
                surface: None,
                ..
            }
        ));
        assert!(matches!(
            inputs[4],
            Input::Compute {
                kind: Reduce::Add,
                a: 1,
                b: Some(0),
                surface: None,
                ..
            }
        ));
        let (inputs, _) = run("a.tif compute:FFT:0");
        assert!(matches!(
            inputs[1],
            Input::Compute {
                kind: Reduce::Fft,
                a: 0,
                b: None,
                surface: None,
                fft: crate::fft::FftView::Magnitude,
                div: crate::media::Divisor::Pow2(1),
            }
        ));
        // An FFT's view rides in a third segment; an unknown one is the default.
        let (inputs, _) = run("a.tif compute:fft:0:phase compute:fft:0:domain compute:fft:0:nope");
        let views: Vec<_> = inputs[1..]
            .iter()
            .map(|i| match i {
                Input::Compute { fft, .. } => *fft,
                _ => panic!("not a compute"),
            })
            .collect();
        use crate::fft::FftView;
        assert_eq!(views, [FftView::Phase, FftView::Domain, FftView::Magnitude]);
        // A Divide's divisor likewise; a bad one (zero) is the default.
        let (inputs, _) = run("a.tif compute:div:0:c2.5 compute:div:0:p3 compute:div:0:c0");
        let divs: Vec<_> = inputs[1..]
            .iter()
            .map(|i| match i {
                Input::Compute { kind, div, .. } => {
                    assert_eq!(*kind, Reduce::Divide);
                    *div
                }
                _ => panic!("not a compute"),
            })
            .collect();
        use crate::media::Divisor;
        assert_eq!(
            divs,
            [Divisor::Constant(2.5), Divisor::Pow2(3), Divisor::default()]
        );
        // A Surface pane: one source, its options in a third segment.
        // `fr3` (a pinned frame, from before every surface followed playback)
        // is ignored.
        let (inputs, _) = run("a.tif compute:surface:0 compute:surface:0:max,g8,fr3");
        assert!(matches!(
            inputs[1],
            Input::Compute { kind: Reduce::Surface, a: 0, b: None, surface: Some(o), .. }
                if o == crate::surface::SurfaceOpts::default()
        ));
        match &inputs[2] {
            Input::Compute {
                surface: Some(o), ..
            } => {
                assert_eq!(o.cell, crate::surface::CellValue::Max);
                assert_eq!(o.grid, crate::surface::GridSel::Fixed(8));
                assert_eq!(o.token(), "max,g8");
            }
            _ => panic!("not a surface"),
        }
        // A malformed token isn't silently turned into a phantom pane, nor
        // tried as a file: it is an input that fails, saying what it takes.
        assert!(matches!(run("compute:bogus:0").0[0], Input::Invalid(_)));
    }

    /// `--op-params` and `--name` take one `N=…` value each, may repeat, and
    /// drop a malformed one without dropping the rest.
    #[test]
    fn parses_op_params_and_names() {
        let (_, view) = run_args(&[
            "a.tif",
            "--op-params",
            "0=lut_alpha:gamma=0.6,output=12/65535",
            "--op-params",
            "bogus",
        ]);
        assert_eq!(view.op_params.len(), 1);
        let (n, spec) = &view.op_params[0];
        assert_eq!(
            (*n, spec.op.as_str(), spec.preset.as_deref()),
            (0, "lut_alpha", None)
        );
        assert_eq!(spec.params["gamma"], vec![0.6]);
        assert_eq!(spec.params["output"], vec![12.0, 65535.0]);

        // From a named preset: its name alone, or with what was changed.
        let (_, view) = run_args(&[
            "a.tif",
            "--op-params",
            "0=boost[Soft, wide]",
            "--op-params",
            "0=lut_alpha[a:b]]:gamma=0.5",
        ]);
        let (_, soft) = &view.op_params[0];
        assert_eq!(
            (soft.op.as_str(), soft.preset.as_deref()),
            ("boost", Some("Soft, wide"))
        );
        assert!(soft.params.is_empty());
        let (_, odd) = &view.op_params[1];
        assert_eq!(odd.preset.as_deref(), Some("a:b]"));
        assert_eq!(odd.params["gamma"], vec![0.5]);

        let (_, view) = run_args(&[
            "a.tif",
            "b.tif",
            "--name",
            "1=left, cam = 2",
            "--name",
            "bogus",
            "--name",
            "0=ref",
        ]);
        assert_eq!(
            view.names,
            vec![(1, "left, cam = 2".to_string()), (0, "ref".to_string())]
        );
    }

    #[test]
    fn dock_specs_parse_and_round_trip() {
        let spec = DockSpec::parse("right=420:dai/1.5,probe").unwrap();
        assert_eq!(spec.place, "right");
        assert_eq!(spec.at, 420.0);
        assert_eq!(
            spec.panels,
            vec![("dai".to_owned(), 1.5), ("probe".to_owned(), 1.0)]
        );
        assert_eq!(spec.token(), "right=420:dai/1.5,probe");
        let cell = DockSpec::parse("view=2:transform").unwrap();
        assert_eq!(cell.token(), "view=2:transform");
        assert_eq!(DockSpec::parse("right=420:"), None);
        assert_eq!(DockSpec::parse("right=x:dai"), None);
        assert_eq!(DockSpec::parse("right=420:dai/0"), None);
        let (_, view) = run_args(&["a.tif", "--dock", "bottom=200.25:help/0.333"]);
        assert_eq!(view.docks[0].token(), "bottom=200.25:help/0.33");
    }

    #[test]
    fn parses_dai_columns_and_filters() {
        let (_, view) = run_args(&[
            "a.tif",
            "--dai-column",
            "temp = c, ok",
            "--dai-column",
            "mode",
            "--dai-filter",
            "0=outside:-1.5:",
            "--dai-filter",
            "1=value:ON = 1",
            "--dai-filter",
            "1=text:a:b",
            "--dai-filter",
            "x=value:bogus",
            "--dai-filter",
            "0=sideways:1",
        ]);
        assert_eq!(view.dai_columns, vec!["temp = c, ok", "mode"]);
        let range = DaiCond::Range {
            outside: true,
            lo: "-1.5".into(),
            hi: String::new(),
        };
        assert_eq!(
            view.dai_filters,
            vec![
                (0, range.clone()),
                (1, DaiCond::Value("ON = 1".into())),
                (1, DaiCond::Text("a:b".into())),
            ]
        );
        for c in [
            range,
            DaiCond::Value("x:y".into()),
            DaiCond::Text(String::new()),
        ] {
            assert_eq!(DaiCond::parse(&c.token()), Some(c));
        }
    }

    #[test]
    fn parses_export_flags() {
        let (inputs, view) = run_args(&[
            "--export-layout",
            "ab",
            "--export-region",
            "10,20,300,200",
            "--export-lut",
            "local",
            "--export-frames",
            "3,9",
            "--export-height",
            "480",
            "--fps",
            "12.5",
            "--crf",
            "18",
            "--jpeg-quality",
            "70",
            "--png-bg",
            "black",
            "--labels",
            "0",
            "--label-size",
            "30",
            "--label-color",
            "ff8000ff",
            "--label-bg",
            "1",
            "--label-bg-color",
            "#00000080",
            "--label-anchor",
            "top-right",
            "--label-margin",
            "4",
            "--canvas",
            "1600,900,1.25",
            "--parents",
            "2",
            "--stats-region",
            "1,2,3,4",
            "--region-tone",
            "1",
            "--export",
            r"C:\out dir\clip.mp4",
        ]);
        assert!(inputs.is_empty());
        let e = &view.export;
        assert!(e.mode == Some(ViewMode::Ab));
        assert_eq!(e.region, Some(Some([10.0, 20.0, 300.0, 200.0])));
        assert_eq!(e.local, Some(true));
        assert_eq!(e.range, Some(Some((3, 9))));
        assert_eq!(e.height, Some(480));
        assert_eq!(e.fps, Some(12.5));
        assert_eq!(e.crf, Some(18));
        assert_eq!(e.jpeg_quality, Some(70));
        assert_eq!(e.png_transparent, Some(false));
        assert_eq!(e.labels, Some(false));
        assert_eq!(e.label_size, Some(30.0));
        assert_eq!(e.label_color, Some([255, 128, 0, 255]));
        assert_eq!(e.label_bg, Some(true));
        assert_eq!(e.label_bg_color, Some([0, 0, 0, 128]));
        assert!(e.label_anchor == Some(crate::export::LabelAnchor::TopRight));
        assert_eq!(e.label_margin, Some(4.0));
        assert_eq!(e.canvas, Some((1600.0, 900.0, 1.25)));
        assert_eq!(e.parents, Some(2));
        assert_eq!(e.output.as_deref(), Some(r"C:\out dir\clip.mp4"));
        assert_eq!(view.stats_region, Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(view.region_tone, Some(true));
        // The "whole" spellings.
        let (_, view) = run("--export-region full --export-frames all");
        assert_eq!(view.export.region, Some(None));
        assert_eq!(view.export.range, Some(None));
        assert!(!view.export.open);
    }

    #[test]
    fn open_takes_no_value_and_keeps_the_export_settings() {
        let (inputs, view) = run("a.png --open --export out.mp4 --fps 12");
        // `--open` consumed nothing: `a.png` is still the one input.
        assert_eq!(inputs.len(), 1);
        assert!(view.export.open);
        assert_eq!(view.export.output.as_deref(), Some("out.mp4"));
        assert_eq!(view.export.fps, Some(12.0));
        // And it is recognised as a flag by an import too.
        let (view, n) = parse_command("cim a.png --open").expect("a command");
        assert!(view.export.open && n == 1);
    }

    #[test]
    fn every_label_anchor_round_trips_its_token() {
        for a in crate::export::LabelAnchor::ALL {
            assert!(crate::export::LabelAnchor::from_token(a.token()) == Some(a));
        }
        assert!(crate::export::LabelAnchor::from_token("nowhere").is_none());
    }

    #[test]
    fn splits_commands_like_a_shell() {
        assert_eq!(
            split_command(r#"cim "C:\my dir\a.tif" b.png --name "0=say \"hi\"" --zoom 2"#),
            [
                "cim",
                r"C:\my dir\a.tif",
                "b.png",
                "--name",
                r#"0=say "hi""#,
                "--zoom",
                "2"
            ]
        );
        // PowerShell's call operator and single quotes.
        assert_eq!(
            split_command(r"& 'C:\bin\cim.exe' x.png"),
            [r"C:\bin\cim.exe", "x.png"]
        );
        assert!(split_command("   ").is_empty());
    }

    #[test]
    fn parse_command_reads_flags_and_counts_inputs() {
        let (view, inputs) = parse_command(
            r#"cim "C:\a b\x.tif" y.png --zoom 1.5 --center 10,20 --export-height 600 --export "D:\o u t.mp4""#,
        )
        .expect("a command");
        assert_eq!(inputs, 2);
        assert_eq!(view.zoom, Some(1.5));
        assert_eq!(view.center, Some((10.0, 20.0)));
        assert_eq!(view.export.height, Some(600));
        assert_eq!(view.export.output.as_deref(), Some(r"D:\o u t.mp4"));
        // Text that isn't a command.
        assert!(parse_command("hello world").is_none());
    }

    /// A folder opens by what it holds: its images as one sequence, sorted by
    /// name, with other files ignored and each video a pane of its own; a lone
    /// image as a single; and nothing loadable is reported as such, not
    /// decoded as an image.
    #[test]
    fn a_folder_opens_by_what_it_holds() {
        let expand = |dir: &Path| {
            let mut out = Vec::new();
            expand_arg(dir.to_str().unwrap(), &mut out);
            out
        };

        let mixed = fixture_dir("folder_mixed");
        touch(
            &mixed,
            &[
                "b_002.tif",
                "a_001.tif",
                "c.png",
                "notes.txt",
                "clip.mp4",
                "other.avi",
            ],
        );
        let out = expand(&mixed);
        assert_eq!(out.len(), 3);
        match &out[0] {
            Input::Sequence { token, files } => {
                assert_eq!(token, mixed.to_str().unwrap());
                let names: Vec<_> = files.iter().map(|f| f.file_name().unwrap()).collect();
                assert_eq!(names, ["a_001.tif", "b_002.tif", "c.png"]);
            }
            _ => panic!("the images should open as one sequence"),
        }
        assert!(matches!(&out[1], Input::Single(p) if p.ends_with("clip.mp4")));
        assert!(matches!(&out[2], Input::Single(p) if p.ends_with("other.avi")));

        let solo = fixture_dir("folder_solo");
        touch(&solo, &["only.tif", "readme.md"]);
        assert!(matches!(&expand(&solo)[..], [Input::Single(p)] if p.ends_with("only.tif")));

        let empty = fixture_dir("folder_empty");
        touch(&empty, &["notes.md"]);
        assert!(matches!(&expand(&empty)[..], [Input::Single(p)] if names_nothing(p)));
        assert!(!names_nothing(&empty.join("notes.md")));
    }

    /// A reload re-lists the folder a pane was opened from, so files that
    /// appeared or vanished since join or leave its timeline — in the same
    /// alphabetical order the open used, and still without the videos (they are
    /// panes of their own).
    #[test]
    fn folder_files_relists_a_directory_but_not_a_token() {
        let dir = fixture_dir("relist");
        touch(&dir, &["b.tif", "c.tif", "clip.mp4"]);
        let token = dir.to_str().unwrap();

        let listed = folder_files(token).expect("a folder re-lists");
        assert_eq!(listed, vec![dir.join("b.tif"), dir.join("c.tif")]);

        // A file added ahead of them joins the run, in order.
        touch(&dir, &["a.tif"]);
        assert_eq!(
            folder_files(token).unwrap(),
            vec![dir.join("a.tif"), dir.join("b.tif"), dir.join("c.tif")]
        );

        // Down to one image: no longer a sequence, so the caller keeps the list
        // it has rather than breaking the pane.
        std::fs::remove_file(dir.join("a.tif")).unwrap();
        std::fs::remove_file(dir.join("b.tif")).unwrap();
        assert_eq!(folder_files(token), None);

        // A numbered token names its own range and is never re-listed.
        assert_eq!(folder_files("frame_%05u.tif,0,12"), None);
        assert!(!is_open_ended("frame_%05u.tif,0,12"));
        assert!(is_open_ended("frame_%05u.tif,3"));
        assert!(is_open_ended("frame_%05u.tif,3,"));
        assert!(!is_open_ended("plain.tif"));
    }

    /// A list file opens every line as one concatenated pane, in the list's
    /// order: files relative to the list, a folder's images, a numbered token,
    /// with comments, blanks and quotes ignored and videos split off. Reload
    /// re-reads it.
    #[test]
    fn a_list_file_concatenates_its_lines() {
        let dir = fixture_dir("list");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        touch(
            &dir,
            &[
                "z.tif",
                "f_001.tif",
                "f_002.tif",
                "sub/b.tif",
                "sub/a.tif",
                "clip.mp4",
            ],
        );
        let list = dir.join("seq.txt");
        let abs = dir.join("z.tif");
        std::fs::write(
            &list,
            format!(
                "# a comment\n\nf_%03u.tif,1,2\n  \"{}\"  \nsub\nclip.mp4\n",
                abs.display()
            ),
        )
        .unwrap();
        let token = list.to_str().unwrap();
        let mut inputs = Vec::new();
        expand_arg(token, &mut inputs);
        let expected = vec![
            dir.join("f_001.tif"),
            dir.join("f_002.tif"),
            abs.clone(),
            dir.join("sub").join("a.tif"),
            dir.join("sub").join("b.tif"),
        ];
        assert_eq!(inputs.len(), 2);
        match &inputs[0] {
            Input::Sequence { token: t, files } => {
                assert_eq!(t, token);
                assert_eq!(files, &expected);
            }
            _ => panic!("expected one sequence"),
        }
        assert!(matches!(&inputs[1], Input::Single(p) if *p == dir.join("clip.mp4")));

        // A drop goes the same way, and a reload re-reads the edited list.
        assert_eq!(inputs_for_path(list.clone()).len(), 2);
        std::fs::write(&list, "sub\nz.tif\nmissing.tif\n").unwrap();
        assert_eq!(
            folder_files(token).unwrap(),
            vec![
                dir.join("sub").join("a.tif"),
                dir.join("sub").join("b.tif"),
                abs,
                // Kept, so its frame reports the error.
                dir.join("missing.tif"),
            ]
        );
        // Stdin can't be read twice: it keeps its files.
        assert_eq!(folder_files("-"), None);
    }

    /// The lines of a piped list are relative to the working directory.
    #[test]
    fn list_lines_resolve_against_the_base() {
        let files = list_files("a.png\r\n  b.png\n#c.png\n", Path::new(""));
        assert_eq!(files, vec![PathBuf::from("a.png"), PathBuf::from("b.png")]);
        assert!(is_list("x.TXT") && is_list("y.lst") && !is_list("z.tif"));
    }

    /// A folder whose images are symbolic links opens as one sequence of them
    /// (the links' own names, in order); a dangling link is left out.
    #[cfg(unix)]
    #[test]
    fn a_folder_of_symlinks_opens_as_a_sequence() {
        use std::os::unix::fs::symlink;
        let root = fixture_dir("links");
        let (real, links) = (root.join("real"), root.join("links"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&links).unwrap();
        touch(&real, &["x.tif", "y.tif"]);
        symlink(real.join("y.tif"), links.join("a.tif")).unwrap();
        symlink(real.join("x.tif"), links.join("b.tif")).unwrap();
        symlink(real.join("gone.tif"), links.join("c.tif")).unwrap();
        // A linked folder is followed too.
        symlink(&real, root.join("linked")).unwrap();

        let mut out = Vec::new();
        expand_arg(links.to_str().unwrap(), &mut out);
        assert!(matches!(
            &out[..],
            [Input::Sequence { files, .. }] if *files == [links.join("a.tif"), links.join("b.tif")]
        ));
        let mut out = Vec::new();
        expand_arg(root.join("linked").to_str().unwrap(), &mut out);
        assert!(matches!(&out[..], [Input::Sequence { files, .. }] if files.len() == 2));
    }

    /// A leading `~` is the home folder, as a shell would expand it — for the
    /// shells and list files that don't; `~user` and a mid-path `~` are not.
    #[test]
    fn a_leading_tilde_is_the_home_folder() {
        let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) else {
            return;
        };
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/a/b.tif"), home.join("a").join("b.tif"));
        assert_eq!(expand_tilde("~user/a"), PathBuf::from("~user/a"));
        assert_eq!(expand_tilde("a/~/b"), PathBuf::from("a/~/b"));
        assert_eq!(
            list_files("~/x.png\n", Path::new("base")),
            vec![home.join("x.png")]
        );
        // Offered back with the `~` kept, for the shell to expand on the run.
        assert_eq!(
            complete("~"),
            vec![format!("~{}", std::path::MAIN_SEPARATOR)]
        );
        assert!(complete("~/").iter().all(|c| c.starts_with("~/")));
    }

    /// A numbered token without its end runs to the last file that exists,
    /// and a reload picks up the files added since.
    #[test]
    fn an_open_ended_token_runs_to_the_last_file() {
        let dir = fixture_dir("open_ended");
        touch(&dir, &["f_002.png", "f_003.png", "f_004.png", "f_006.png"]);
        let tok = |t: &str| format!("{}{}{t}", dir.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        let names = |files: Vec<PathBuf>| -> Vec<String> {
            files
                .iter()
                .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        for t in ["f_%03u.png,2", "f_%03u.png,2,"] {
            let files = expand_sequence_token(&tok(t)).unwrap();
            assert_eq!(names(files), ["f_002.png", "f_003.png", "f_004.png"], "{t}");
        }
        // Nothing at START: that file alone, so the open reports it.
        let files = expand_sequence_token(&tok("f_%03u.png,5")).unwrap();
        assert_eq!(names(files), ["f_005.png"]);
        let mut inputs = Vec::new();
        expand_arg(&tok("f_%03u.png,2"), &mut inputs);
        assert!(matches!(&inputs[..], [Input::Sequence { files, .. }] if files.len() == 3));

        touch(&dir, &["f_005.png"]);
        let fresh = folder_files(&tok("f_%03u.png,2")).unwrap();
        assert_eq!(fresh.len(), 5);
    }

    /// A numbered token typed only part way — what a Tab leaves when a run has
    /// several ranges — still completes, to the ranges it can become.
    #[test]
    fn a_partly_typed_token_completes() {
        let dir = fixture_dir("complete_token");
        let names: Vec<String> = (1..=3)
            .chain(20..=22)
            .map(|i| format!("seq_{i:05}.tif"))
            .collect();
        touch(&dir, &names.iter().map(String::as_str).collect::<Vec<_>>());
        touch(&dir, &["seq_x.png"]);
        let d = format!("{}{}", dir.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        let at = |w: &str| -> Vec<String> {
            complete(&format!("{d}{w}"))
                .into_iter()
                .map(|c| c[d.len()..].to_string())
                .collect()
        };
        assert_eq!(
            at("seq"),
            ["seq_%05u.tif,1,3", "seq_%05u.tif,20,22", "seq_x.png"]
        );
        assert_eq!(
            at("seq_%05u.tif,"),
            ["seq_%05u.tif,1,3", "seq_%05u.tif,20,22"]
        );
        assert_eq!(at("seq_%0"), ["seq_%05u.tif,1,3", "seq_%05u.tif,20,22"]);
        assert_eq!(at("SEQ_%05U.TIF,2"), ["seq_%05u.tif,20,22"]);
        assert!(at("seq_%04u").is_empty());
    }

    /// `--dai` completes DAI files only, numbered runs as one token, and keeps
    /// a pane's `N=`.
    #[test]
    fn dai_completion_offers_dai_files_and_runs() {
        let dir = fixture_dir("complete_dai");
        touch(
            &dir,
            &[
                "d_001.csv",
                "d_002.csv",
                "d_003.csv",
                "d.yaml",
                "d_001.tif",
                "d.txt",
            ],
        );
        let d = format!("{}{}", dir.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        let strip = |v: Vec<String>, at: usize| -> Vec<String> {
            v.into_iter().map(|c| c[at..].to_string()).collect()
        };
        assert_eq!(
            strip(complete_dai(&format!("{d}d")), d.len()),
            ["d.yaml", "d_%03u.csv,1,3"]
        );
        let with_pane = complete_dai(&format!("2={d}d_"));
        assert_eq!(with_pane, [format!("2={d}d_%03u.csv,1,3")]);
    }

    /// A word typed into a run's number keeps what was typed: `img_585`
    /// beside `img_5850`…`img_5859` offers those files, not their token (the
    /// shell would replace the word by the candidates' common `img_`). A
    /// single run is still offered as its token.
    #[test]
    fn digits_typed_into_a_run_are_kept() {
        let dir = fixture_dir("complete_digits");
        let names: Vec<String> = (580..=590)
            .chain(5850..=5859)
            .map(|i| format!("img_{i}.tif"))
            .collect();
        touch(&dir, &names.iter().map(String::as_str).collect::<Vec<_>>());
        let d = format!("{}{}", dir.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        let at = |w: &str| -> Vec<String> {
            complete(&format!("{d}{w}"))
                .into_iter()
                .map(|c| c[d.len()..].to_string())
                .collect()
        };
        let typed = at("img_585");
        assert_eq!(typed.len(), 11, "{typed:?}");
        assert!(typed.iter().all(|c| c.starts_with("img_585")), "{typed:?}");
        let typed = at("img_58");
        assert_eq!(typed.len(), 20, "{typed:?}");
        assert!(typed.iter().all(|c| c.starts_with("img_58")), "{typed:?}");
        assert_eq!(
            at("img_"),
            ["img_%03u.tif,580,590", "img_%04u.tif,5850,5859"]
        );
    }

    /// A layer's file completes whatever its extension (a csv may be named
    /// anything), literally, and keeps a pane's `N=`.
    #[test]
    fn layer_completion_offers_any_file() {
        let dir = fixture_dir("complete_layer");
        touch(&dir, &["det.out", "det_001.csv", "det_002.csv", "det.tif"]);
        let d = format!("{}{}", dir.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        let out: Vec<String> = complete_file(&format!("1={d}det"))
            .into_iter()
            .map(|c| c.replace(&d, ""))
            .collect();
        assert_eq!(
            out,
            ["1=det.out", "1=det.tif", "1=det_001.csv", "1=det_002.csv"]
        );
    }

    /// Videos are never a sequence: a numbered video token opens one pane per
    /// file, and completion offers each video file literally, never as a token.
    #[test]
    fn videos_are_panes_and_complete_literally() {
        let mut out = Vec::new();
        expand_arg("clip_%02u.mp4,0,2", &mut out);
        assert_eq!(out.len(), 3);
        for (i, input) in out.iter().enumerate() {
            match input {
                Input::Single(p) => assert!(p.ends_with(format!("clip_{i:02}.mp4"))),
                _ => panic!("a video run must never become a sequence"),
            }
        }

        let dir = fixture_dir("complete_video");
        touch(&dir, &["clip_001.mp4", "clip_002.mp4"]);
        let word = format!("{}{}cl", dir.to_str().unwrap(), std::path::MAIN_SEPARATOR);
        let out = complete(&word);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out.iter().any(|c| c.ends_with("clip_001.mp4")));
        assert!(out.iter().any(|c| c.ends_with("clip_002.mp4")));
        assert!(out.iter().all(|c| !c.contains("%0")), "{out:?}");
    }

    #[test]
    fn offset_tokens_parse_and_round_trip() {
        use crate::media::TiffEntry;
        let (inputs, _) = run(
            r"C:\data\run.tif,40000@734521088 C:\data\run.tif@0x2BC7A000 plain.tif bad.tif,x@12",
        );
        let entry = |i: usize| match &inputs[i] {
            Input::Entry { path, entry } => (path.clone(), *entry),
            _ => panic!("input {i} isn't an offset token"),
        };
        let (path, known) = entry(0);
        assert_eq!(path, PathBuf::from(r"C:\data\run.tif"));
        assert_eq!(
            known,
            TiffEntry {
                origin: None,
                known: Some((40000, 734521088)),
            }
        );
        let (path, origin) = entry(1);
        assert_eq!(path, PathBuf::from(r"C:\data\run.tif"));
        assert_eq!(origin.origin, Some(0x2BC7A000));
        assert!(matches!(inputs[2], Input::Single(_)));
        // `x` isn't a page, so the comma is part of the path.
        assert_eq!(entry(3).0, PathBuf::from("bad.tif,x"));

        for (p, e) in [(path.clone(), known), (path, origin)] {
            let tok = offset_token(&p, e);
            let (inputs, _) = run_args(&[&tok]);
            assert!(
                matches!(&inputs[0], Input::Entry { path, entry } if *path == p && *entry == e),
                "{tok} round-trips"
            );
        }
    }

    /// A file whose real name looks like a token opens as that file.
    #[test]
    fn an_existing_file_named_like_a_token_wins() {
        let path = fixture_dir("token_name").join("odd.tif,3@5");
        std::fs::write(&path, b"x").unwrap();
        let (inputs, _) = run_args(&[&path.display().to_string()]);
        assert!(matches!(&inputs[0], Input::Single(p) if *p == path));
    }
}
