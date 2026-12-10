//! Runtime loader + per-pane instance manager for the optional proprietary C++
//! image-processing operators.
//!
//! The operators live in **separately built** shared libraries, one each:
//! LUT_ALPHA and Boost (two alternative auto-contrast tones) and DETAILS_ENHANCED
//! (detail enhancement). cim does **not** link them at build time: each is loaded
//! on demand at startup by its file name — taken from `proprietary.yaml`
//! ([`crate::proprietary`]), else the placeholder in [`OPS`]. The **directory**
//! that holds them is configured in Settings (`Config::cpp_lib_dir`) and passed
//! to [`init`]; when it's left empty the bare name is used and the system loader
//! resolves it via its search path (`LD_LIBRARY_PATH`, Linux-only), preserving
//! the old behaviour. Each operator is independent: if its library is missing or
//! its symbols don't resolve, only that operator stays unavailable and its feature
//! is disabled in the UI.
//!
//! **The operators are heavy, size-dependent C++ objects, not stateless
//! functions.** Each library exports a three-symbol lifecycle rather than one
//! entry point:
//!
//! ```c
//! void* cim_<op>_create (size_t width, size_t height);        // build the instance
//! void  cim_<op>_apply  (void* handle, uint16_t* data, size_t len); // per frame, in place
//! void  cim_<op>_destroy(void* handle);                       // free the instance
//! ```
//!
//! **DETAILS_ENHANCED takes a second buffer.** Its `apply` additionally receives
//! the **after-LUT 8-bit** companion of the same frame — the display-tone look —
//! so the operator can key its enhancement off it, not just the raw 16-bit data:
//!
//! ```c
//! void  cim_details_enhanced_apply(void* handle, uint16_t* data,
//!                                  const uint8_t* lut8, size_t len);
//! ```
//!
//! `data` is the raw 16-bit buffer (transformed in place); `lut8` is a read-only
//! `len`-sample 8-bit render of the **current view LUT output** — the pane's own
//! tone as it is shown, i.e. `data` after any LUT_ALPHA / Boost (or the linear/clip map)
//! downscaled to 8 bits — built in [`PaneOps::apply`], so it always tracks
//! whichever LUT the view is using.
//!
//! Construction (`create`) is expensive and depends on the image **size** (not
//! its contents), so cim builds an instance **once per (pane, size)** and reuses
//! it across that pane's frames via `apply`, rebuilding only when the dimensions
//! change and destroying it when the pane goes away. [`PaneOps`] holds one pane's
//! instances; it is owned by that pane's render worker thread (see
//! `renderer::Worker`) or its export pane, so a given instance is only ever
//! touched by one thread — the proprietary class need not be reentrant.
//!
//! All operators receive the frame as a **single-channel 16-bit** buffer
//! (`width * height` u16 samples, one per pixel, row-major) and transform it
//! **in place**, keeping the same dimensions. They run on **single-channel**
//! frames only (see [`accepts`], the gate behind `ops_active`). A native
//! `uint16` frame reaches them at genuine 16-bit precision. A `uint8` or float
//! frame does too, as long as the "force operators on non-uint16" setting is on
//! (the default, [`set_force_non_u16`]). Its samples are then scaled across
//! `[0, 65535]` by the same full-range 16-bit render (`render_gray_u16_lut`): a
//! `uint8` frame through its `0..=255` range, a float frame through its value
//! extent. cim expands the operator's output back to grey RGBA for display.
//!
//! See `INTEGRATION_CPP.md` for how to build the libraries and the exact ABI.

use rayon::prelude::*;
use std::os::raw::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

/// The C symbols each operator library exports (see the module docs):
/// `create(width, height) -> handle`, `apply(...)`, `destroy(handle)`.
type CreateFn = unsafe extern "C" fn(usize, usize) -> *mut c_void;
/// LUT_ALPHA's and Boost's `apply`: raw 16-bit buffer, transformed in place.
type ApplyFn = unsafe extern "C" fn(*mut c_void, *mut u16, usize);
/// DETAILS_ENHANCED's `apply`: the raw 16-bit buffer (in place) **plus** the
/// after-LUT 8-bit companion (read-only), both `len` samples.
type DetailsApplyFn = unsafe extern "C" fn(*mut c_void, *mut u16, *const u8, usize);
type DestroyFn = unsafe extern "C" fn(*mut c_void);

/// The optional parameter ABI (`cpp/imageproc.h`, "tunable construction
/// parameters"): mirrors `cim_param_info`.
#[repr(C)]
struct CParamInfo {
    key: *const std::os::raw::c_char,
    kind: std::os::raw::c_int,
    shape: std::os::raw::c_int,
    /// The index of the int scalar driving this one's element count, or -1.
    count_from: std::os::raw::c_int,
    width: usize,
    min_count: usize,
    /// 0 = unbounded.
    max_count: usize,
    min: f64,
    max: f64,
    /// `width` column labels for `CIM_SHAPE_ROWS`, or null.
    col_names: *const *const std::os::raw::c_char,
}
const CIM_PARAM_INT: std::os::raw::c_int = 1;
const CIM_SHAPE_ROWS: std::os::raw::c_int = 1;
type CountFn = unsafe extern "C" fn() -> usize;
type ParamInfoFn = unsafe extern "C" fn(usize, *mut CParamInfo) -> std::os::raw::c_int;
type PresetNameFn = unsafe extern "C" fn(usize) -> *const std::os::raw::c_char;
/// `preset_values(preset, counts, nparams, out, cap) -> n` (`usize::MAX` on error).
type PresetValuesFn = unsafe extern "C" fn(usize, *mut usize, usize, *mut f64, usize) -> usize;
/// `create_with(w, h, counts, nparams, values, n)`.
type CreateWithFn =
    unsafe extern "C" fn(usize, usize, *const usize, usize, *const f64, usize) -> *mut c_void;
/// The optional `<stem>_backend_active()` a GPU build exports: the
/// implementation it uses for new instances, `0` = CPU, `1` = GPU.
type BackendActiveFn = unsafe extern "C" fn() -> std::os::raw::c_int;

/// Which operator — an index into [`OPS`] and `proprietary.yaml`'s `operators`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    LutAlpha,
    Boost,
    Details,
}

/// The placeholder names an operator goes by when `proprietary.yaml` doesn't
/// give its real ones: display name, library file name, C symbol prefix.
struct Placeholder {
    name: &'static str,
    library: &'static str,
    symbol: &'static str,
    /// A GPU build of the same operator: same symbols and parameters, loaded
    /// into its own slot beside the CPU one (see [`GPU`]). `None` = the
    /// operator has no GPU build; naming one here is all a new one needs.
    gpu_library: Option<&'static str>,
}

const OPS: [Placeholder; 3] = [
    Placeholder {
        name: "LUT_ALPHA",
        library: "libcim_lut_alpha.so",
        symbol: "cim_lut_alpha",
        gpu_library: Some("libcim_lut_alpha_gpu.so"),
    },
    Placeholder {
        name: "Boost",
        library: "libcim_boost.so",
        symbol: "cim_boost",
        gpu_library: None,
    },
    Placeholder {
        name: "Details",
        library: "libcim_details_enhanced.so",
        symbol: "cim_details_enhanced",
        gpu_library: Some("libcim_details_enhanced_gpu.so"),
    },
];

impl Op {
    /// Every operator, in [`OPS`] order — what [`Libs`] and the slots index by.
    pub const ALL: [Op; 3] = [Op::LutAlpha, Op::Boost, Op::Details];

    fn index(self) -> usize {
        self as usize
    }

    fn names(self) -> (&'static crate::proprietary::Operator, &'static Placeholder) {
        let p = crate::proprietary::get();
        match self {
            Op::LutAlpha => (&p.lut_alpha, &OPS[0]),
            Op::Boost => (&p.boost, &OPS[1]),
            Op::Details => (&p.details, &OPS[2]),
        }
    }

    /// The name the UI shows for this operator.
    pub fn name(self) -> &'static str {
        let (real, ph) = self.names();
        real.name.as_deref().unwrap_or(ph.name)
    }

    /// Whether `proprietary.yaml` names it (the Details toggle otherwise keeps
    /// its own short label).
    pub fn named(self) -> bool {
        self.names().0.name.is_some()
    }

    /// The library's file name. Resolved inside the configured library
    /// directory (`Config::cpp_lib_dir`) — which defaults to the `LIBS` folder
    /// next to the cim executable when unset (see `cpp_lib_dir`) — or, only when
    /// no directory resolves, via the system loader's search path
    /// (`LD_LIBRARY_PATH`) by bare name.
    fn library(self) -> &'static str {
        let (real, ph) = self.names();
        real.library.as_deref().unwrap_or(ph.library)
    }

    /// The GPU build's file name, resolved like [`library`](Self::library),
    /// for an operator that has one.
    fn gpu_library(self) -> Option<&'static str> {
        let (real, ph) = self.names();
        let placeholder = ph.gpu_library?;
        Some(real.gpu_library.as_deref().unwrap_or(placeholder))
    }

    fn symbol(self) -> &'static str {
        let (real, ph) = self.names();
        real.symbol.as_deref().unwrap_or(ph.symbol)
    }

    /// A stable, non-proprietary id — what user presets are filed under and
    /// the view command names the operator by.
    pub fn id(self) -> &'static str {
        match self {
            Op::LutAlpha => "lut_alpha",
            Op::Boost => "boost",
            Op::Details => "details",
        }
    }

    /// The operator a stable [`id`](Self::id) names.
    pub fn from_id(id: &str) -> Option<Op> {
        Op::ALL.into_iter().find(|o| o.id() == id)
    }

    fn slot(self) -> &'static RwLock<Option<Operator>> {
        match self {
            Op::LutAlpha => &LUT_ALPHA,
            Op::Boost => &BOOST,
            Op::Details => &DETAILS,
        }
    }

    /// The slot its GPU build loads into ([`GPU`]).
    fn gpu_slot(self) -> &'static RwLock<Option<Operator>> {
        &GPU[self.index()]
    }

    /// Whether either build is loaded and callable — what the UI gates the
    /// operator on.
    pub fn available(self) -> bool {
        self.slot().read().unwrap().is_some() || self.gpu_available()
    }

    /// Whether its GPU build is loaded.
    pub fn gpu_available(self) -> bool {
        self.gpu_slot().read().unwrap().is_some()
    }
}

/// The tunable parameters and presets of `op`, when its library is loaded and
/// exports the optional parameter ABI (`None` otherwise — the ⚙ panel is then
/// not offered).
pub fn schema(op: Op) -> Option<Arc<crate::op_params::Schema>> {
    let of = |slot: &RwLock<Option<Operator>>| {
        slot.read()
            .unwrap()
            .as_ref()
            .map(|o| o.params.as_ref().map(|p| p.schema.clone()))
    };
    // An operator's two builds carry one schema (checked at load), so the CPU
    // build's answers for both — or the GPU build's, when it is alone.
    match of(op.slot()) {
        None => of(op.gpu_slot()).flatten(),
        found => found.flatten(),
    }
}

/// Resolve a library file name against the optional configured directory. With a
/// directory, load exactly `<dir>/<name>`; without one, pass the bare name so the
/// system loader resolves it via its search path (`LD_LIBRARY_PATH`).
fn resolve(dir: Option<&Path>, name: &str) -> PathBuf {
    match dir {
        Some(d) => d.join(name),
        None => PathBuf::from(name),
    }
}

/// A successfully loaded operator library plus its three resolved entry points.
/// The `Library` is kept alive here because the function pointers borrow from it;
/// it unloads when this slot is cleared.
struct Operator {
    /// `None` only for the tests' in-process stand-in operator.
    _lib: Option<libloading::Library>,
    create: CreateFn,
    /// The `<stem>_apply` symbol. LUT_ALPHA / Boost and DETAILS_ENHANCED export different
    /// `apply` signatures ([`ApplyFn`] vs [`DetailsApplyFn`]); it is stored as the
    /// canonical [`ApplyFn`] and the DETAILS call site transmutes it to
    /// [`DetailsApplyFn`] (all fn pointers share a representation, so this is
    /// sound — the resolved symbol address is the same either way).
    apply: ApplyFn,
    destroy: DestroyFn,
    /// The optional parameter ABI, when the library exports all of it.
    params: Option<OperatorParams>,
    /// The optional `<stem>_backend_active` (a GPU build's).
    backend_active: Option<BackendActiveFn>,
}

/// An operator's parameter schema (copied out at load) and its `create_with`.
struct OperatorParams {
    schema: Arc<crate::op_params::Schema>,
    create_with: CreateWithFn,
}

// The handles are only ever called through `&Operator` behind the `RwLock`, and
// both `Library` and bare `fn` pointers are themselves `Send + Sync`.
unsafe impl Send for Operator {}
unsafe impl Sync for Operator {}

/// The process-wide loaded operators (`None` until loaded / when unavailable).
/// Guarded by an `RwLock` so each pane's worker can read them concurrently to
/// build its own instance.
static LUT_ALPHA: RwLock<Option<Operator>> = RwLock::new(None);
static BOOST: RwLock<Option<Operator>> = RwLock::new(None);
static DETAILS: RwLock<Option<Operator>> = RwLock::new(None);
/// Each operator's GPU build (indexed by [`Op`]), loaded beside its CPU one
/// when the file is present. Both builds stay loaded for the life of the
/// process — which one an instance comes from is resolved per render
/// ([`Ops::for_tone`], from [`gpu_operators`]), so switching is a different
/// slot for the next `create`, never a reload. Neither is ever unloaded: a GPU
/// build may deliberately leak its device context, which must not outlive its
/// code.
static GPU: [RwLock<Option<Operator>>; 3] = [const { RwLock::new(None) }; 3];

/// Set when a GPU build loaded but its parameters differ from the CPU build's,
/// so it was refused (one pane's values must build either backend): the first
/// difference found, for the Settings hover. Indexed by [`Op`].
static GPU_MISMATCH: [Mutex<Option<SchemaDiff>>; 3] = [const { Mutex::new(None) }; 3];

/// What each GPU build reported it runs on, once warmed ([`warm_gpu`]):
/// `-1` unknown, `0` CPU (its internal fallback), `1` GPU. Indexed by [`Op`].
static GPU_BACKEND: [AtomicI8; 3] = [const { AtomicI8::new(-1) }; 3];
static GPU_WARMED: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];

/// Whether an operator with a loaded GPU build runs it (else its CPU build).
/// Mirrors `Config::gpu_operators`, pushed here at startup and on every change
/// — process-wide like [`FORCE_NON_U16`], since the render workers and the
/// export resolve [`Ops`] off the UI thread.
static GPU_OPERATORS: AtomicBool = AtomicBool::new(true);

/// Set whether operators run their GPU build when one is loaded.
pub fn set_gpu_operators(on: bool) {
    GPU_OPERATORS.store(on, Ordering::Relaxed);
}

/// Whether operators run their GPU build when one is loaded ([`GPU_OPERATORS`]).
pub fn gpu_operators() -> bool {
    GPU_OPERATORS.load(Ordering::Relaxed)
}

/// Whether the operators also run on single-channel `uint8` / float frames,
/// scaled to the 16-bit range first (see the module docs). Mirrors
/// `Config::force_ops_non_u16`, which the app pushes here at startup and on
/// every change. A process-wide flag, like library availability, because the
/// render workers and the export decide `ops_active` off the UI thread.
static FORCE_NON_U16: AtomicBool = AtomicBool::new(true);

/// Set whether the operators also run on non-`uint16` frames ([`FORCE_NON_U16`]).
pub fn set_force_non_u16(on: bool) {
    FORCE_NON_U16.store(on, Ordering::Relaxed);
}

/// Whether the operators also run on non-`uint16` frames ([`FORCE_NON_U16`]).
pub fn force_non_u16() -> bool {
    FORCE_NON_U16.load(Ordering::Relaxed)
}

/// Whether `frame` is an input the operators take: one channel, never a mask,
/// and native `uint16` unless [`force_non_u16`] lets `uint8` / float through.
pub fn accepts(frame: &crate::media::FrameData) -> bool {
    accepts_with(frame, force_non_u16())
}

/// [`accepts`] with the force setting passed in rather than read globally.
fn accepts_with(frame: &crate::media::FrameData, force: bool) -> bool {
    frame.channels == 1 && !frame.is_mask() && (frame.is_u16() || force)
}

/// Process-wide lock serialising every operator **`create` and `destroy`** call.
///
/// Per-instance `apply` stays fully parallel (each pane owns its instance on its
/// own worker thread — that is the point of the pool), but **construction and
/// teardown are serialised across all panes**. The proprietary operators are only
/// promised to be safe when a single instance is touched by a single thread; they
/// are *not* promised that two threads may enter `create`/`destroy` at once, and
/// heavy size-dependent constructors routinely touch process-global state on first
/// use — FFTW planner setup, static lookup-table init, one-time library bring-up —
/// none of which is guaranteed reentrant. When several synced panes are switched to
/// LUT_ALPHA / Boost / Details in the same frame they each fire a render job at once, so
/// their worker threads call `create` **simultaneously** and race that global init
/// (intermittent segfault); applying the operator to one desynced pane at a time
/// never overlaps two constructions, which is why that path never crashes. This
/// mutex makes the concurrent case behave like the serial one. It is held only for
/// the one-time build/free, not for the per-frame `apply`, so steady-state
/// rendering keeps its per-pane parallelism.
static CONSTRUCT: Mutex<()> = Mutex::new(());

/// Load one operator library and resolve its `create`/`apply`/`destroy` symbols.
/// `stem` is the operator's symbol prefix (e.g. `cim_lut_alpha`), to which
/// `_create` / `_apply` / `_destroy` are appended.
fn load_one(lib_path: &Path, stem: &str) -> anyhow::Result<Operator> {
    // SAFETY: loading a shared library and calling its init routines is
    // inherently unsafe; these are trusted, distributed alongside the binary.
    unsafe {
        let lib = libloading::Library::new(lib_path)?;
        let create: libloading::Symbol<CreateFn> =
            lib.get(format!("{stem}_create\0").as_bytes())?;
        // Resolved as the canonical `ApplyFn`; DETAILS_ENHANCED's call site
        // transmutes it to its own `DetailsApplyFn` (same fn-pointer address).
        let apply: libloading::Symbol<ApplyFn> = lib.get(format!("{stem}_apply\0").as_bytes())?;
        let destroy: libloading::Symbol<DestroyFn> =
            lib.get(format!("{stem}_destroy\0").as_bytes())?;
        let params = load_params(&lib, stem);
        let backend_active = lib
            .get::<BackendActiveFn>(format!("{stem}_backend_active\0").as_bytes())
            .ok()
            .map(|f| *f);
        Ok(Operator {
            create: *create,
            apply: *apply,
            destroy: *destroy,
            params,
            backend_active,
            _lib: Some(lib),
        })
    }
}

/// Resolve the optional parameter ABI of `lib` and copy its schema out. `None`
/// when any of the seven symbols is missing or what they report is inconsistent
/// (see `op_params::Schema::new`) — the operator then loads without parameters,
/// exactly as before.
///
/// # Safety
/// Calls into the library per the documented ABI.
unsafe fn load_params(lib: &libloading::Library, stem: &str) -> Option<OperatorParams> {
    use std::ffi::CStr;
    let sym = |name: &str| format!("{stem}_{name}\0").into_bytes();
    let param_count: CountFn = *lib.get(&sym("param_count")).ok()?;
    let param_info: ParamInfoFn = *lib.get(&sym("param_info")).ok()?;
    let preset_count: CountFn = *lib.get(&sym("preset_count")).ok()?;
    let preset_name: PresetNameFn = *lib.get(&sym("preset_name")).ok()?;
    let preset_default: CountFn = *lib.get(&sym("preset_default")).ok()?;
    let preset_values: PresetValuesFn = *lib.get(&sym("preset_values")).ok()?;
    let create_with: CreateWithFn = *lib.get(&sym("create_with")).ok()?;
    let text = |p: *const std::os::raw::c_char| CStr::from_ptr(p).to_string_lossy().into_owned();
    let nparams = param_count();
    let mut params = Vec::with_capacity(nparams);
    for i in 0..nparams {
        let mut info = CParamInfo {
            key: std::ptr::null(),
            kind: 0,
            shape: 0,
            count_from: -1,
            width: 1,
            min_count: 1,
            max_count: 1,
            min: f64::NAN,
            max: f64::NAN,
            col_names: std::ptr::null(),
        };
        if param_info(i, &mut info) != 0 || info.key.is_null() {
            return None;
        }
        let col_names = if info.col_names.is_null() {
            Vec::new()
        } else {
            let names = std::slice::from_raw_parts(info.col_names, info.width);
            if names.iter().any(|n| n.is_null()) {
                return None;
            }
            names.iter().map(|&n| text(n)).collect()
        };
        params.push(crate::op_params::ParamInfo {
            key: text(info.key),
            int: info.kind == CIM_PARAM_INT,
            shape: if info.shape == CIM_SHAPE_ROWS {
                crate::op_params::Shape::Rows
            } else {
                crate::op_params::Shape::List
            },
            width: info.width,
            min_count: info.min_count,
            max_count: (info.max_count != 0).then_some(info.max_count),
            count_from: usize::try_from(info.count_from).ok(),
            min: info.min,
            max: info.max,
            col_names,
        });
    }
    let mut presets = Vec::new();
    for p in 0..preset_count() {
        let name = preset_name(p);
        let name = if name.is_null() {
            format!("{}", p + 1)
        } else {
            text(name)
        };
        // Twice: once for the counts and the size, then for the values.
        let mut counts = vec![0usize; nparams];
        let n = preset_values(p, counts.as_mut_ptr(), nparams, std::ptr::null_mut(), 0);
        if n == usize::MAX || n > 1 << 24 {
            return None;
        }
        let mut flat = vec![0.0; n];
        if preset_values(p, counts.as_mut_ptr(), nparams, flat.as_mut_ptr(), n) != n {
            return None;
        }
        // Split the flat run back into each parameter's numbers.
        let mut values = Vec::with_capacity(nparams);
        let mut at: usize = 0;
        for (info, &count) in params.iter().zip(&counts) {
            let len = count.checked_mul(info.width)?;
            values.push(flat.get(at..at.checked_add(len)?)?.to_vec());
            at += len;
        }
        if at != n {
            return None;
        }
        presets.push(crate::op_params::Preset { name, values });
    }
    let schema = crate::op_params::Schema::new(params, presets, preset_default())?;
    Some(OperatorParams {
        schema: Arc::new(schema),
        create_with,
    })
}

/// Attempt to load every operator library from `dir` (the configured library
/// folder, or `None` to resolve by bare name via `LD_LIBRARY_PATH`). Call once at
/// startup. A library that's missing or lacking a symbol simply leaves that
/// operator unavailable (its feature disabled in the UI); it never fails startup.
pub fn init(dir: Option<&Path>) {
    // A missing or unresolvable library simply leaves that operator unavailable
    // (its feature disabled in the UI) — silently, with no startup log noise.
    let _ = load_missing(dir);
}

/// Load any operator library that **isn't loaded yet** from `dir`, leaving
/// already-loaded operators untouched, and return which are loaded afterwards.
///
/// This is the safe way to apply a newly configured folder **without a restart**:
/// it only ever *adds* a library, never unloads one, so it cannot invalidate the
/// `apply`/`destroy` function pointers copied into live render/export instances
/// (see the module docs — those bypass the `RwLock`). It therefore fills in only
/// operators that failed to load at startup (empty/wrong folder then); repointing
/// an *already-loaded* operator at a different folder still needs a restart.
pub fn load_missing(dir: Option<&Path>) -> Libs {
    for op in Op::ALL {
        let (lib, stem) = (op.library(), op.symbol());
        // Hold each slot's write lock only while (re)loading it, so the
        // `loaded()` read below takes fresh read locks.
        let mut slot = op.slot().write().unwrap();
        if slot.is_none() {
            if let Ok(op) = load_one(&resolve(dir, lib), stem) {
                *slot = Some(op);
            }
        }
    }
    for op in Op::ALL {
        let Some(lib) = op.gpu_library() else {
            continue;
        };
        let mut gpu = op.gpu_slot().write().unwrap();
        let mut mismatch = GPU_MISMATCH[op.index()].lock().unwrap();
        if gpu.is_none() && mismatch.is_none() {
            if let Ok(loaded) = load_one(&resolve(dir, lib), op.symbol()) {
                match schemas_differ(op.slot().read().unwrap().as_ref(), &loaded) {
                    None => *gpu = Some(loaded),
                    Some(diff) => {
                        if crate::debug::enabled() {
                            crate::debug::log(&format!(
                                "{} GPU build refused: {diff:?}",
                                op.name()
                            ));
                        }
                        *mismatch = Some(diff);
                        // Kept loaded (never unloaded, as everywhere here) but unused.
                        std::mem::forget(loaded);
                    }
                }
            }
        }
    }
    loaded()
}

/// The first way a GPU build's parameters differ from the CPU build's: which
/// part (`what`, its index `n`), and the two sides as text.
#[derive(Clone, Debug, PartialEq)]
struct SchemaDiff {
    what: DiffWhat,
    n: usize,
    cpu: String,
    gpu: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DiffWhat {
    /// One build exports the parameter ABI and the other doesn't.
    Abi,
    ParamCount,
    Param,
    PresetCount,
    Preset,
    Default,
}

/// Why a GPU build can't stand in for the CPU one, or `None` when it can: the
/// same parameter schema (or no CPU build to disagree with), since a pane's
/// values build either.
fn schemas_differ(cpu: Option<&Operator>, gpu: &Operator) -> Option<SchemaDiff> {
    let schema = |o: &Operator| o.params.as_ref().map(|p| p.schema.clone());
    match (schema(cpu?), schema(gpu)) {
        (None, None) => None,
        (Some(c), Some(g)) => schema_diff(&c, &g),
        (c, g) => Some(SchemaDiff {
            what: DiffWhat::Abi,
            n: 0,
            cpu: c.is_some().to_string(),
            gpu: g.is_some().to_string(),
        }),
    }
}

/// [`schemas_differ`] on two schemas. Floats compare by **bits**, not `==`: an
/// unbounded `min` / `max` is `NaN` by the ABI, and `NaN != NaN` would refuse
/// two identical libraries.
fn schema_diff(c: &crate::op_params::Schema, g: &crate::op_params::Schema) -> Option<SchemaDiff> {
    let diff = |what, n, cpu: String, gpu: String| Some(SchemaDiff { what, n, cpu, gpu });
    let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    if c.params.len() != g.params.len() {
        return diff(
            DiffWhat::ParamCount,
            0,
            c.params.len().to_string(),
            g.params.len().to_string(),
        );
    }
    for (n, (a, b)) in c.params.iter().zip(&g.params).enumerate() {
        let shape = |p: &crate::op_params::ParamInfo| {
            (
                p.key.clone(),
                p.int,
                p.shape,
                p.width,
                p.min_count,
                p.max_count,
                p.count_from,
                bits(&[p.min, p.max]),
                p.col_names.clone(),
            )
        };
        if shape(a) != shape(b) {
            let text = |p: &crate::op_params::ParamInfo| {
                format!(
                    "{} {} {:?}×{} count {}..{} [{}, {}]",
                    p.key,
                    if p.int { "int" } else { "float" },
                    p.shape,
                    p.width,
                    p.min_count,
                    p.max_count.map_or("∞".into(), |m| m.to_string()),
                    p.min,
                    p.max
                )
            };
            return diff(DiffWhat::Param, n, text(a), text(b));
        }
    }
    if c.presets.len() != g.presets.len() {
        return diff(
            DiffWhat::PresetCount,
            0,
            c.presets.len().to_string(),
            g.presets.len().to_string(),
        );
    }
    for (n, (a, b)) in c.presets.iter().zip(&g.presets).enumerate() {
        let all =
            |p: &crate::op_params::Preset| p.values.iter().map(|v| bits(v)).collect::<Vec<_>>();
        if a.name != b.name || all(a) != all(b) {
            let text = |p: &crate::op_params::Preset| format!("{} {:?}", p.name, p.values);
            return diff(DiffWhat::Preset, n, text(a), text(b));
        }
    }
    if c.default != g.default {
        return diff(
            DiffWhat::Default,
            0,
            c.default.to_string(),
            g.default.to_string(),
        );
    }
    None
}

/// Why `op`'s GPU build was found but refused — the first way its parameters
/// differ from the CPU build's — for the Settings hover.
pub fn gpu_mismatch(op: Op) -> Option<String> {
    use rust_i18n::t;
    let d = GPU_MISMATCH[op.index()].lock().unwrap().clone()?;
    let n = d.n + 1;
    let what = match d.what {
        DiffWhat::Abi => t!("settings.gpu_diff_abi"),
        DiffWhat::ParamCount => t!("settings.gpu_diff_param_count"),
        DiffWhat::Param => t!("settings.gpu_diff_param", n = n),
        DiffWhat::PresetCount => t!("settings.gpu_diff_preset_count"),
        DiffWhat::Preset => t!("settings.gpu_diff_preset", n = n),
        DiffWhat::Default => t!("settings.gpu_diff_default"),
    };
    Some(
        t!(
            "settings.gpu_mismatch",
            op = op.name(),
            what = what,
            cpu = d.cpu,
            gpu = d.gpu
        )
        .into_owned(),
    )
}

/// One flag per operator library, indexed by [`Op`] — which are present in a
/// folder ([`libs_present`]) or loaded ([`loaded`]): each operator's CPU build
/// and its optional GPU build. Indexed rather than one named bool per library
/// so a further operator, or a further GPU build, needs no new field.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Libs {
    pub cpu: [bool; 3],
    pub gpu: [bool; 3],
}

impl Libs {
    /// Every operator's CPU build, no GPU build — the full list, for naming.
    pub const EVERY_OPERATOR: Libs = Libs {
        cpu: [true; 3],
        gpu: [false; 3],
    };

    /// Whether every operator's library is set. The GPU builds are optional,
    /// so they don't count.
    pub fn all(self) -> bool {
        self.cpu.iter().all(|&f| f)
    }

    /// Whether no operator's library is set.
    pub fn none(self) -> bool {
        !self.cpu.iter().chain(&self.gpu).any(|&f| f)
    }

    /// What `self` has that `before` didn't.
    pub fn added_since(self, before: Libs) -> Libs {
        let new = |a: [bool; 3], b: [bool; 3]| std::array::from_fn(|i| a[i] && !b[i]);
        Libs {
            cpu: new(self.cpu, before.cpu),
            gpu: new(self.gpu, before.gpu),
        }
    }

    /// The set libraries' names, comma-separated, each GPU build right after
    /// its CPU one (`"LUT_ALPHA, LUT_ALPHA (GPU), Details"`), for the Settings
    /// indicators and the toolbar note.
    pub fn names(self) -> String {
        let mut names = Vec::new();
        for op in Op::ALL {
            if self.cpu[op.index()] {
                names.push(op.name().to_string());
            }
            if self.gpu[op.index()] {
                names.push(gpu_name(op));
            }
        }
        names.join(", ")
    }
}

/// `op`'s GPU build as the UI names it (`"LUT_ALPHA (GPU)"`).
pub fn gpu_name(op: Op) -> String {
    rust_i18n::t!("settings.gpu_library", op = op.name()).into_owned()
}

/// Which operator library **files** are present in `dir` (or, with no directory,
/// resolvable next to the working directory by bare name). Used by Settings to
/// show a found / not-found indicator for the configured folder — a pure
/// filesystem check that doesn't load anything, so it can run live as the user
/// edits the path.
pub fn libs_present(dir: Option<&Path>) -> Libs {
    Libs {
        cpu: Op::ALL.map(|op| resolve(dir, op.library()).is_file()),
        gpu: Op::ALL.map(|op| op.gpu_library().is_some_and(|l| resolve(dir, l).is_file())),
    }
}

/// Which operators are loaded and callable right now.
pub fn loaded() -> Libs {
    Libs {
        cpu: Op::ALL.map(|op| op.slot().read().unwrap().is_some()),
        gpu: Op::ALL.map(Op::gpu_available),
    }
}

/// Whether the LUT_ALPHA operator is loaded and callable, by either build. The
/// UI gates the LUT_ALPHA contrast mode on this.
pub fn lut_alpha_available() -> bool {
    Op::LutAlpha.available()
}

/// Which build an operator runs: the GPU one when GPU operators are on and it
/// is loaded, or when it is the only one loaded.
fn use_gpu(want: bool, cpu: bool, gpu: bool) -> bool {
    gpu && (want || !cpu)
}

/// What an operator's GPU build runs on, as far as cim can tell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GpuBackend {
    /// Not known yet (not warmed), or the build doesn't say.
    Unknown,
    /// The build fell back to its CPU implementation (no usable device).
    Cpu,
    Gpu,
}

/// What `op`'s GPU build reported when warmed ([`warm_gpu`]).
pub fn gpu_backend(op: Op) -> GpuBackend {
    match GPU_BACKEND[op.index()].load(Ordering::Relaxed) {
        0 => GpuBackend::Cpu,
        1 => GpuBackend::Gpu,
        _ => GpuBackend::Unknown,
    }
}

/// Pay `op`'s GPU build's one-time start-up (device context, kernel load — a
/// few hundred ms on its first `create`) once, on a thread of its own, rather
/// than on a pane's first render; then ask the build what it runs on and call
/// `done`. Idempotent per operator: only the first call does anything. Called
/// the first time a pane renders the operator on the GPU, so an instance that
/// never does never pays for the device at all. It holds `CONSTRUCT` for that
/// build, like any `create`.
pub fn warm_gpu(op: Op, done: impl FnOnce() + Send + 'static) {
    if !op.gpu_available() || GPU_WARMED[op.index()].swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let mut slot = Vec::new();
        // `apply` too: it loads the device code, which is part of the cost.
        if let Some(inst) = PaneOps::ensure(&mut slot, op.gpu_slot(), true, 64, 64, None) {
            let mut gray = vec![0u16; 64 * 64];
            match op {
                Op::Details => run_details(inst, &mut gray, &[0u8; 64 * 64]),
                _ => run(inst, &mut gray),
            }
        }
        drop(slot);
        let active = op
            .gpu_slot()
            .read()
            .unwrap()
            .as_ref()
            .and_then(|o| o.backend_active)
            // SAFETY: the optional ABI symbol; takes nothing and never fails.
            .map(|f| unsafe { f() });
        if let Some(v) = active {
            GPU_BACKEND[op.index()].store(i8::from(v == 1), Ordering::Relaxed);
        }
        done();
    });
}

/// Whether the Boost operator is loaded and callable. The UI gates the Boost
/// contrast mode on this.
pub fn boost_available() -> bool {
    Op::Boost.available()
}

/// Whether the Details (detail-enhancement) operator is loaded and callable. The
/// UI gates the RC/Details toggle on this.
pub fn details_available() -> bool {
    Op::Details.available()
}

/// Whether a proprietary operator actually runs on `frame` for the given tone.
/// The operators only accept a single-channel non-mask frame, native 16-bit
/// unless the force setting is on ([`accepts`]), and only when the wanted
/// operator's library is loaded —
/// otherwise the render falls back to the plain LUT. This is the one predicate
/// the three render paths (live sync `stage`, the render worker, and export)
/// share, so "when do operators run" is decided in a single place.
pub fn ops_active(frame: &crate::media::FrameData, ops: Ops) -> bool {
    accepts(frame)
        && ((ops.lut_alpha && lut_alpha_available())
            || (ops.boost && boost_available())
            || (ops.details && details_available()))
}

/// How to turn a frame's samples into display pixels: the window, the optional
/// Colormap palette, and which proprietary operators to run.
///
/// One value rather than four loose parameters because every render path needs
/// the whole set and they must stay together — `palette` going missing on the
/// way to the render pool is exactly how a Colormap pane came back grey.
#[derive(Clone, Copy, Debug)]
pub struct Display {
    /// The tone curve `value -> [0, 255]` (the display bounds, or the pane's
    /// manual curve), computed on the UI thread.
    pub curve: crate::curve::Curve,
    /// The Colormap tone: false-colour through this palette instead of grey.
    /// Mutually exclusive with the operators in practice — `uses_colormap` and
    /// `ops_active` can't both hold for one pane — and [`PaneOps::render_display`]
    /// takes the palette branch first regardless.
    pub palette: Option<crate::palette::Palette>,
    pub ops: Ops,
    /// Invert the result (`255 - v`), after everything above.
    pub invert: bool,
}

/// Which proprietary operators a render should run. The two travel together
/// everywhere — the pane's tone decides both, `ops_active` weighs both, and a
/// render job carries both — so they travel as one value rather than as a pair
/// of bare bools that can be swapped at a call site without complaint.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Ops {
    /// Run LUT_ALPHA (only a LUT_ALPHA-tone pane sets it; masks never do).
    pub lut_alpha: bool,
    /// Run Boost (only a Boost-tone pane sets it). An alternative tone to
    /// LUT_ALPHA, so the two are never both set.
    pub boost: bool,
    /// Run the detail enhancement.
    pub details: bool,
    /// Each operator's construction parameters (`None` = the library's
    /// default preset, plain `create`). Part of the instance key: other values
    /// build another instance through `create_with`.
    pub lut_alpha_params: Option<crate::op_params::ParamsRef>,
    pub boost_params: Option<crate::op_params::ParamsRef>,
    pub details_params: Option<crate::op_params::ParamsRef>,
    /// Which operators run their **GPU** build, indexed by [`Op`]. The build
    /// that will actually run, not the setting's wish ([`Ops::for_tone`]
    /// resolves it against what is loaded), so the toggle changes nothing
    /// downstream for an operator with no GPU build. Part of the instance key
    /// and of the pane's tone signature.
    pub gpu: [bool; 3],
}

impl Ops {
    /// The operators a pane's tone asks for: its contrast mode, Details toggle
    /// and parameter selections, each on the build [`gpu_operators`] picks. The
    /// one mapping the live view (`ops_of`) and the export (`ExportPane`)
    /// share, so they cannot ask for different ones.
    pub fn for_tone(
        contrast: crate::settings::ContrastMode,
        details: bool,
        params: crate::op_params::OpParamSel,
    ) -> Ops {
        Self::for_tone_with(contrast, details, params, gpu_operators())
    }

    /// [`for_tone`](Self::for_tone) with the GPU setting passed in.
    fn for_tone_with(
        contrast: crate::settings::ContrastMode,
        details: bool,
        params: crate::op_params::OpParamSel,
        gpu: bool,
    ) -> Ops {
        use crate::settings::ContrastMode;
        let lut_alpha = contrast == ContrastMode::LutAlpha;
        let boost = contrast == ContrastMode::Boost;
        // Raw shows the samples untouched, so not even Details runs.
        let details = details && contrast != ContrastMode::Raw;
        Ops {
            lut_alpha,
            boost,
            details,
            lut_alpha_params: params.lut_alpha.filter(|_| lut_alpha).map(|s| s.values),
            boost_params: params.boost.filter(|_| boost).map(|s| s.values),
            details_params: params.details.filter(|_| details).map(|s| s.values),
            gpu: Op::ALL.map(|op| {
                let runs = match op {
                    Op::LutAlpha => lut_alpha,
                    Op::Boost => boost,
                    Op::Details => details,
                };
                runs && use_gpu(gpu, op.slot().read().unwrap().is_some(), op.gpu_available())
            }),
        }
    }

    /// Whether `op` runs its GPU build.
    pub fn on_gpu(self, op: Op) -> bool {
        self.gpu[op.index()]
    }

    /// The slot `op`'s instances come from: its GPU build's or its CPU one's.
    fn build(self, op: Op) -> &'static RwLock<Option<Operator>> {
        if self.on_gpu(op) {
            op.gpu_slot()
        } else {
            op.slot()
        }
    }
}

/// Where [`PaneOps::render_display`]'s time went, for the `CIM_DEBUG` profiler:
/// the tone map (`lut` — the 8-bit render, or the operators' 16-bit input),
/// the operators' `apply`, and the expansion of their 16-bit grey back to the
/// display RGBA. The last two are zero when no operator ran.
#[derive(Clone, Copy, Default, Debug)]
pub struct TailTimes {
    pub lut: std::time::Duration,
    pub ops: std::time::Duration,
    pub expand: std::time::Duration,
}

/// One live proprietary operator instance: the opaque C++ handle from `create`,
/// the `(width, height)` it was built for, and the fn pointers to drive/free it.
/// Owned by a single pane's worker thread; `Drop` frees the handle on that thread.
struct Instance {
    dims: (usize, usize),
    /// The construction parameters it was built with (`None` = plain `create`).
    params: Option<crate::op_params::ParamsRef>,
    /// Built by the operator's GPU build rather than its CPU one.
    gpu: bool,
    handle: *mut c_void,
    apply: ApplyFn,
    destroy: DestroyFn,
}

impl Drop for Instance {
    fn drop(&mut self) {
        // Serialise teardown against other panes' `create`/`destroy` for the same
        // reason those are serialised (see `CONSTRUCT`): the vendor destructor may
        // touch shared global state that construction also mutates. Recover a
        // poisoned guard rather than double-panic while unwinding a drop.
        let _guard = CONSTRUCT.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: `handle` came from the matching `create` and is freed exactly
        // once, here, on the owning worker thread.
        unsafe { (self.destroy)(self.handle) };
    }
}

// An `Instance` is only ever touched through `&mut` on its owning thread; the
// raw handle is opaque and never shared.
unsafe impl Send for Instance {}

/// How many differently-sized instances of one operator a pane keeps alive at
/// once. Adaptive rendering makes a pane alternate between two input sizes —
/// its decimated whole-image base and its viewport region — every frame; with a
/// single slot that alternation would destroy/create the heavy C++ object twice
/// per frame. Small, because instances are heavy: enough for base + region +
/// one transitional size, evicted least-recently-used.
const INSTANCES_PER_OP: usize = 3;

/// The proprietary operator instances for **one pane**, owned by that pane's
/// render worker thread (`renderer::Worker`) or its export pane. Each operator
/// keeps a small most-recent-first list of instances keyed by input size
/// ([`INSTANCES_PER_OP`]): one is created lazily the first time a size is
/// rendered and reused across that pane's frames, so the heavy size-dependent
/// construction is paid once per size — and a pane alternating between its
/// adaptive base and region sizes reuses both instead of rebuilding.
#[derive(Default)]
pub struct PaneOps {
    lut_alpha: Vec<Instance>,
    boost: Vec<Instance>,
    details: Vec<Instance>,
    /// The operators' 16-bit input/output buffer, reused across this pane's
    /// frames: a fresh one per frame meant re-faulting tens of MB of pages on
    /// every render, which costs about as much as filling them.
    gray: Vec<u16>,
    /// DETAILS_ENHANCED's 8-bit companion buffer, reused the same way.
    companion: Vec<u8>,
}

impl PaneOps {
    /// Apply the tone operators to an already-rendered **single-channel 16-bit**
    /// buffer (`width * height` samples) in place: the optional tone operator —
    /// LUT_ALPHA or Boost, whichever `ops` asks for — followed by the optional
    /// details enhancement. Each stage is a no-op when its library isn't loaded
    /// (callers also gate on `ops_active`). Reuses this pane's cached
    /// instances, building one only for a `(width, height)` it doesn't hold.
    ///
    /// DETAILS_ENHANCED additionally receives the **after-LUT 8-bit companion** of
    /// the frame — the current view's tone output. That is exactly `gray` as it
    /// stands here (LUT_ALPHA / Boost already applied if that is the pane's tone, and the
    /// linear/clip window already baked into the render) downscaled to 8 bits, i.e.
    /// the very pixels the pane would show without details. It is built here, so the
    /// operator always sees whichever LUT the view is currently using.
    ///
    /// This is the operator step of the render tail; [`PaneOps::render_display`]
    /// wraps it (render the 16-bit input, `apply`, expand to RGBA) and is what the
    /// live render worker and the export worker both call, so the two match
    /// pixel-for-pixel.
    pub fn apply(&mut self, gray: &mut [u16], width: usize, height: usize, ops: Ops) {
        if ops.lut_alpha {
            if let Some(inst) = Self::ensure(
                &mut self.lut_alpha,
                ops.build(Op::LutAlpha),
                ops.on_gpu(Op::LutAlpha),
                width,
                height,
                ops.lut_alpha_params,
            ) {
                run(inst, gray);
            }
        }
        if ops.boost {
            if let Some(inst) = Self::ensure(
                &mut self.boost,
                ops.build(Op::Boost),
                ops.on_gpu(Op::Boost),
                width,
                height,
                ops.boost_params,
            ) {
                run(inst, gray);
            }
        }
        if ops.details {
            if let Some(inst) = Self::ensure(
                &mut self.details,
                ops.build(Op::Details),
                ops.on_gpu(Op::Details),
                width,
                height,
                ops.details_params,
            ) {
                // The 8-bit companion is the current view LUT output: `gray`
                // (post LUT_ALPHA / Boost if used, else the linear/clip map) downscaled
                // to 8 bits.
                gray.par_iter()
                    .map(|&s| (s >> 8) as u8)
                    .collect_into_vec(&mut self.companion);
                run_details(inst, gray, &self.companion);
            }
        }
    }

    /// Build the 8-bit display RGBA of `region` into `out` for the display
    /// `tone`, running the proprietary operators when they're active for this
    /// frame/tone (`ops_active`): render a single-channel 16-bit buffer at full
    /// precision, `apply` the operators in place, then expand the grey back to
    /// RGBA. A Colormap `tone` false-colours through its palette; otherwise, with
    /// no operator active, this is the plain LUT render.
    ///
    /// Returns the stage timings for the `CIM_DEBUG` profiler ([`TailTimes`];
    /// `ops` and `expand` are zero on the plain path). This is the **one** implementation of the
    /// heavy render tail, shared by the live render worker
    /// (`renderer::Worker::render`) and export (`export::ExportPane::render`), so
    /// the two produce identical pixels.
    ///
    /// The crop and decimation happen **before** the operators run, so under
    /// adaptive rendering they see the visible region rather than the whole
    /// image and their output (e.g. LUT_ALPHA's auto-contrast) adapts to the
    /// view. Their instance is keyed on `region.out`, which the region geometry
    /// deliberately keeps stable while panning (see `app::roi`). Export renders
    /// whole-image regions, so the two are expected to differ under adaptive
    /// rendering — the Settings hover says so.
    pub fn render_display<S: crate::media::RgbaSink>(
        &mut self,
        frame: &crate::media::FrameData,
        tone: Display,
        region: crate::media::Region,
        lut: &mut crate::media::ToneLut,
        out: &mut S,
    ) -> TailTimes {
        let times = self.render_display_tone(frame, tone, region, lut, out);
        if tone.invert {
            out.invert();
        }
        times
    }

    /// [`render_display`](Self::render_display) before the **Invert**.
    fn render_display_tone<S: crate::media::RgbaSink>(
        &mut self,
        frame: &crate::media::FrameData,
        tone: Display,
        region: crate::media::Region,
        lut: &mut crate::media::ToneLut,
        out: &mut S,
    ) -> TailTimes {
        use std::time::Instant;
        let Display { curve, ops, .. } = tone;
        // Colormap first: it is a display-only tone, so no operator runs under
        // it. The caller has already checked `uses_colormap` (mono, non-mask),
        // which is what `render_cmap` requires.
        if let Some(pal) = tone.palette {
            let t = Instant::now();
            frame.render_cmap(curve, region, pal, lut, out);
            return TailTimes {
                lut: t.elapsed(),
                ..TailTimes::default()
            };
        }
        if !ops_active(frame, ops) {
            let t = Instant::now();
            frame.render_lut(curve, region, lut, out);
            return TailTimes {
                lut: t.elapsed(),
                ..TailTimes::default()
            };
        }
        let [w, h] = region.out;
        // Taken out of `self` (and put back below) only so `apply` can borrow
        // `self` mutably alongside it; the allocation is what is reused.
        let mut gray = std::mem::take(&mut self.gray);
        let t = Instant::now();
        frame.render_gray_u16_lut(curve, region, lut, &mut gray);
        let lut_time = t.elapsed();
        let t = Instant::now();
        self.apply(&mut gray, w, h, ops);
        let ops_time = t.elapsed();
        // Expand the processed grey back to 8-bit RGBA for the texture.
        let t = Instant::now();
        crate::media::expand_gray16(&gray, out);
        self.gray = gray;
        TailTimes {
            lut: lut_time,
            ops: ops_time,
            expand: t.elapsed(),
        }
    }

    /// [`render_display`](Self::render_display) at **16-bit**, for a
    /// high-depth TIFF export: the same tone, palette and operators, written as
    /// three samples (R, G, B) per pixel into `out`. The operators already run
    /// on a 16-bit buffer, so this keeps their output before the 8-bit
    /// downscale; a plain render maps straight to 16 bits
    /// (`render_rgb_u16_lut`); a Colormap palette has only 8-bit entries, which
    /// are widened (×257).
    pub fn render_display16(
        &mut self,
        frame: &crate::media::FrameData,
        tone: Display,
        region: crate::media::Region,
        lut: &mut crate::media::ToneLut,
        out: &mut Vec<u16>,
    ) {
        let Display { curve, ops, .. } = tone;
        out.clear();
        if let Some(pal) = tone.palette {
            let mut rgba: Vec<u8> = Vec::new();
            frame.render_cmap(curve, region, pal, lut, &mut rgba);
            out.extend(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2]].map(|c| c as u16 * 257)),
            );
            if tone.invert {
                out.iter_mut().for_each(|c| *c = u16::MAX - *c);
            }
            return;
        }
        if !ops_active(frame, ops) {
            frame.render_rgb_u16_lut(curve, region, lut, out);
        } else {
            let [w, h] = region.out;
            let mut gray = std::mem::take(&mut self.gray);
            frame.render_gray_u16_lut(curve, region, lut, &mut gray);
            self.apply(&mut gray, w, h, ops);
            out.resize(gray.len() * 3, 0);
            out.par_chunks_exact_mut(3)
                .zip(&gray[..])
                .for_each(|(px, &g)| px.fill(g));
            self.gray = gray;
        }
        if tone.invert {
            out.par_iter_mut().for_each(|c| *c = u16::MAX - *c);
        }
    }

    /// The instance of `op` built for `(w, h)` and `params` — by the
    /// operator's GPU build when `gpu`, which `op` must then be — reusing a cached
    /// one (moved to the front, most recently used) or creating it — evicting the
    /// least-recently-used instance beyond [`INSTANCES_PER_OP`] *before* the
    /// build, so a heavy rebuild never holds an extra instance. `params` builds
    /// through `create_with` (every parameter is a construction parameter),
    /// `None` through plain `create`. `None` if the library is absent, the
    /// values can't be resolved, or the constructor returned null.
    fn ensure<'a>(
        slot: &'a mut Vec<Instance>,
        op: &RwLock<Option<Operator>>,
        gpu: bool,
        w: usize,
        h: usize,
        params: Option<crate::op_params::ParamsRef>,
    ) -> Option<&'a Instance> {
        if let Some(pos) = slot
            .iter()
            .position(|i| i.dims == (w, h) && i.params == params && i.gpu == gpu)
        {
            // Cache hit: move to the front (most recently used).
            let inst = slot.remove(pos);
            slot.insert(0, inst);
            return slot.first();
        }
        if let Some(operator) = op.read().unwrap().as_ref() {
            // Make room first (frees on this thread) so the build below never
            // holds more than the cap's worth of heavy instances.
            slot.truncate(INSTANCES_PER_OP.saturating_sub(1));
            // Serialise construction across all panes: two worker threads must
            // not enter a vendor `create` at once (see `CONSTRUCT`). This is
            // the one-time, size-dependent build, not the per-frame `apply`, so
            // parallel steady-state rendering is unaffected.
            let _guard = CONSTRUCT.lock().unwrap_or_else(PoisonError::into_inner);
            let handle = match params {
                // SAFETY: `create` per the documented ABI; the returned handle
                // is freed exactly once in `Instance::drop`.
                None => unsafe { (operator.create)(w, h) },
                Some(r) => match (&operator.params, crate::op_params::get(r)) {
                    // Only a set the library's own schema accepts crosses.
                    (Some(p), Some(v)) if p.schema.fits(&v) => {
                        let (counts, flat) = crate::op_params::flatten(&p.schema, &v);
                        // SAFETY: `create_with` per the ABI: one count per
                        // parameter, and exactly the numbers they add up to.
                        unsafe {
                            (p.create_with)(
                                w,
                                h,
                                counts.as_ptr(),
                                counts.len(),
                                flat.as_ptr(),
                                flat.len(),
                            )
                        }
                    }
                    _ => std::ptr::null_mut(),
                },
            };
            if !handle.is_null() {
                slot.insert(
                    0,
                    Instance {
                        dims: (w, h),
                        params,
                        gpu,
                        handle,
                        apply: operator.apply,
                        destroy: operator.destroy,
                    },
                );
                return slot.first();
            }
        }
        None
    }
}

/// Run one instance's LUT_ALPHA-style operator (LUT_ALPHA or Boost) over `gray`
/// in place.
fn run(inst: &Instance, gray: &mut [u16]) {
    // SAFETY: `gray` is a valid `len`-element buffer; the callee only reads/writes
    // within it and keeps the dimensions (per the ABI). `handle` matches `apply`.
    unsafe { (inst.apply)(inst.handle, gray.as_mut_ptr(), gray.len()) };
}

/// Run DETAILS_ENHANCED over `gray` in place, passing the read-only after-LUT
/// 8-bit `companion` of the same frame (same length) as a second buffer.
fn run_details(inst: &Instance, gray: &mut [u16], companion: &[u8]) {
    // SAFETY: `gray` and `companion` are valid buffers of the same `len`; the
    // callee writes only `gray` (in place, keeping dimensions) and reads only
    // `companion`, per the DETAILS_ENHANCED ABI. `handle` matches `apply`. The
    // stored `apply` is the same symbol address for either signature; DETAILS was
    // loaded from a library exporting the `DetailsApplyFn` shape, so this
    // transmute recovers the correct type.
    unsafe {
        let apply: DetailsApplyFn = std::mem::transmute(inst.apply);
        apply(
            inst.handle,
            gray.as_mut_ptr(),
            companion.as_ptr(),
            gray.len(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{FrameData, Region, Samples, ToneLut};

    /// The force setting lets single-channel `uint8` / float frames through the
    /// gate; colour frames never pass, and native `uint16` always does.
    #[test]
    fn force_setting_widens_the_operator_gate() {
        let u16f = FrameData::new([2, 1], 1, Samples::U16(vec![0, 65535]));
        let u8f = FrameData::new([2, 1], 1, Samples::U8(vec![0, 255]));
        let f32f = FrameData::new([2, 1], 1, Samples::F32(vec![-1.0, 3.0]));
        let rgb = FrameData::new([1, 1], 3, Samples::U16(vec![0, 0, 0]));
        for force in [false, true] {
            assert!(accepts_with(&u16f, force));
            assert_eq!(accepts_with(&u8f, force), force);
            assert_eq!(accepts_with(&f32f, force), force);
            assert!(!accepts_with(&rgb, force));
        }
    }

    /// Under an operator tone's full-range bounds, a forced `uint8` or float
    /// frame reaches the operators spread across the whole 16-bit range.
    #[test]
    fn forced_inputs_are_scaled_to_the_u16_range() {
        let mut lut = ToneLut::default();
        let mut gray = Vec::new();
        for f in [
            FrameData::new([3, 1], 1, Samples::U8(vec![0, 128, 255])),
            FrameData::new([3, 1], 1, Samples::F32(vec![-2.0, 0.5, 6.0])),
        ] {
            let (lo, hi) = crate::tone::frame_bounds(&f, crate::tone::Stretch::Full, None);
            f.render_gray_u16_lut(
                crate::curve::Curve::linear(lo, hi),
                Region::whole(f.size, 1),
                &mut lut,
                &mut gray,
            );
            assert_eq!(gray.first(), Some(&0));
            assert_eq!(gray.last(), Some(&u16::MAX));
            assert!(gray[1] > 0 && gray[1] < u16::MAX);
        }
    }

    #[test]
    fn libs_names_list_the_set_operators_in_order() {
        let none = Libs::default();
        assert!(none.none() && !none.all());
        assert_eq!(none.names(), "");
        let some = Libs {
            cpu: [true, false, true],
            ..none
        };
        assert!(!some.none() && !some.all());
        assert_eq!(some.names(), "LUT_ALPHA, Details");
        let all = Libs::EVERY_OPERATOR;
        assert!(all.all());
        assert_eq!(all.names(), "LUT_ALPHA, Boost, Details");
        // The GPU builds are optional: each listed after its CPU one, not
        // needed for all.
        let gpu = Libs {
            gpu: [true, false, true],
            ..all
        };
        assert!(gpu.all());
        assert_eq!(
            gpu.names(),
            "LUT_ALPHA, LUT_ALPHA (GPU), Boost, Details, Details (GPU)"
        );
        let only_gpu = Libs {
            gpu: [false, false, true],
            ..none
        };
        assert!(!only_gpu.none());
        assert_eq!(only_gpu.names(), "Details (GPU)");
        // What a load added: only the libraries new since the one before.
        assert_eq!(
            gpu.added_since(all),
            Libs {
                gpu: [true, false, true],
                ..none
            }
        );
    }

    /// A stand-in operator built from Rust `extern "C"` fns, counting how its
    /// instances are built: plain `create`, or `create_with` and with what.
    mod mock {
        use super::*;
        use std::sync::atomic::AtomicUsize;
        pub static PLAIN: AtomicUsize = AtomicUsize::new(0);
        pub static WITH: AtomicUsize = AtomicUsize::new(0);
        pub static LAST_GAMMA: Mutex<f64> = Mutex::new(0.0);
        pub static LAST_COUNTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        unsafe extern "C" fn create(_: usize, _: usize) -> *mut c_void {
            PLAIN.fetch_add(1, Ordering::SeqCst);
            Box::into_raw(Box::new(0u8)) as *mut c_void
        }
        unsafe extern "C" fn create_with(
            _: usize,
            _: usize,
            counts: *const usize,
            nparams: usize,
            v: *const f64,
            n: usize,
        ) -> *mut c_void {
            WITH.fetch_add(1, Ordering::SeqCst);
            *LAST_COUNTS.lock().unwrap() = std::slice::from_raw_parts(counts, nparams).to_vec();
            *LAST_GAMMA.lock().unwrap() = std::slice::from_raw_parts(v, n)[0];
            Box::into_raw(Box::new(0u8)) as *mut c_void
        }
        unsafe extern "C" fn apply(_: *mut c_void, _: *mut u16, _: usize) {}
        unsafe extern "C" fn destroy(h: *mut c_void) {
            drop(Box::from_raw(h as *mut u8));
        }
        pub fn operator() -> Operator {
            Operator {
                _lib: None,
                create,
                apply,
                destroy,
                params: Some(OperatorParams {
                    schema: Arc::new(crate::op_params::test_schema()),
                    create_with,
                }),
                backend_active: None,
            }
        }
    }

    /// Instances are keyed on their parameters as well as their size: the same
    /// values reuse one, other values build another through `create_with`, and
    /// no parameters at all builds through plain `create`.
    #[test]
    fn instances_are_keyed_on_their_parameters() {
        use mock::*;
        let op = RwLock::new(Some(operator()));
        let mut slot = Vec::new();
        let schema = crate::op_params::test_schema();
        let with_gamma = |g: f64| {
            let mut v = schema.presets[1].values.clone();
            v[0] = vec![g];
            crate::op_params::intern(&v)
        };
        let (a, b) = (with_gamma(0.5), with_gamma(2.0));
        let built = || (PLAIN.load(Ordering::SeqCst), WITH.load(Ordering::SeqCst));
        assert!(PaneOps::ensure(&mut slot, &op, false, 4, 4, None).is_some());
        assert_eq!(built(), (1, 0));
        assert!(PaneOps::ensure(&mut slot, &op, false, 4, 4, Some(a)).is_some());
        assert_eq!(built(), (1, 1));
        assert_eq!(*LAST_GAMMA.lock().unwrap(), 0.5);
        // Each parameter's element count crosses beside the flat numbers.
        assert_eq!(*LAST_COUNTS.lock().unwrap(), vec![1, 2, 1, 2]);
        assert!(PaneOps::ensure(&mut slot, &op, false, 4, 4, Some(b)).is_some());
        assert_eq!(built(), (1, 2));
        assert_eq!(*LAST_GAMMA.lock().unwrap(), 2.0);
        // All three are cached: going back builds nothing.
        PaneOps::ensure(&mut slot, &op, false, 4, 4, Some(a));
        PaneOps::ensure(&mut slot, &op, false, 4, 4, None);
        assert_eq!(built(), (1, 2));
        // Values the schema doesn't accept build nothing: too few parameters,
        // or a driven count that disagrees with its driver.
        let bad = crate::op_params::intern(&vec![vec![1.0]]);
        assert!(PaneOps::ensure(&mut slot, &op, false, 4, 4, Some(bad)).is_none());
        let mut v = schema.presets[1].values.clone();
        v[2] = vec![3.0];
        let bad = crate::op_params::intern(&v);
        assert!(PaneOps::ensure(&mut slot, &op, false, 4, 4, Some(bad)).is_none());
        assert_eq!(built(), (1, 2));
    }

    /// Two stand-in builds of one operator whose `apply` writes its own value,
    /// so which build an instance came from shows in the pixels.
    mod builds {
        use super::*;
        unsafe extern "C" fn create(_: usize, _: usize) -> *mut c_void {
            Box::into_raw(Box::new(0u8)) as *mut c_void
        }
        unsafe extern "C" fn destroy(h: *mut c_void) {
            drop(Box::from_raw(h as *mut u8));
        }
        unsafe extern "C" fn cpu(_: *mut c_void, d: *mut u16, n: usize) {
            std::slice::from_raw_parts_mut(d, n).fill(1);
        }
        unsafe extern "C" fn gpu(_: *mut c_void, d: *mut u16, n: usize) {
            std::slice::from_raw_parts_mut(d, n).fill(2);
        }
        pub fn operator(gpu_build: bool) -> Operator {
            Operator {
                _lib: None,
                create,
                apply: if gpu_build { gpu } else { cpu },
                destroy,
                params: None,
                backend_active: None,
            }
        }
    }

    /// The backend is part of an instance's identity: asking for the other
    /// build at the same size and parameters builds from the other library —
    /// never reusing the first build's instance, which would make the toggle
    /// silently do nothing — and switching back reuses the cached one.
    #[test]
    fn instances_are_keyed_on_the_backend() {
        let cpu = RwLock::new(Some(builds::operator(false)));
        let gpu = RwLock::new(Some(builds::operator(true)));
        let mut slot = Vec::new();
        let out = |slot: &mut Vec<Instance>, op, on| {
            let mut px = vec![0u16; 4];
            run(PaneOps::ensure(slot, op, on, 2, 2, None).unwrap(), &mut px);
            px[0]
        };
        assert_eq!(out(&mut slot, &cpu, false), 1);
        assert_eq!(out(&mut slot, &gpu, true), 2);
        assert_eq!(slot.len(), 2);
        assert_eq!(out(&mut slot, &cpu, false), 1);
        assert_eq!(slot.len(), 2, "switching back reuses the cached instance");
    }

    /// A pane's Details selection reaches the render only while Details runs,
    /// beside the tone operator's own — the two are independent selections.
    #[test]
    fn details_parameters_follow_the_details_toggle() {
        use crate::op_params::{intern, OpParamSel, Origin, Sel};
        use crate::settings::ContrastMode;
        let sel = |x: f64| Sel {
            values: intern(&vec![vec![x]]),
            origin: Origin::Library(1),
        };
        let params = OpParamSel {
            boost: Some(sel(1.0)),
            details: Some(sel(2.0)),
            ..Default::default()
        };
        let ops = Ops::for_tone_with(ContrastMode::Boost, true, params, false);
        assert_eq!(ops.details_params, Some(sel(2.0).values));
        assert_eq!(ops.boost_params, Some(sel(1.0).values));
        let off = Ops::for_tone_with(ContrastMode::Linear, false, params, false);
        assert_eq!((off.details_params, off.boost_params), (None, None));
        // Raw runs no operator, Details included.
        let raw = Ops::for_tone_with(ContrastMode::Raw, true, params, false);
        assert_eq!(raw.details_params, None);
        let linear = Ops::for_tone_with(ContrastMode::Linear, true, params, false);
        assert_eq!(linear.details_params, Some(sel(2.0).values));
    }

    /// An operator's GPU build runs when GPU operators are on and it is
    /// loaded, or when it is the only build; otherwise the CPU build does.
    #[test]
    fn the_gpu_build_runs_only_when_wanted_and_loaded() {
        for (want, cpu, gpu, runs_gpu) in [
            (true, true, true, true),
            (false, true, true, false),
            (true, true, false, false),
            (true, false, true, true),
            (false, false, true, true),
            (false, true, false, false),
        ] {
            assert_eq!(use_gpu(want, cpu, gpu), runs_gpu, "{want} {cpu} {gpu}");
        }
        // With no library loaded (the test process), the toggle changes nothing.
        let ops = |gpu| {
            Ops::for_tone_with(
                crate::settings::ContrastMode::LutAlpha,
                true,
                Default::default(),
                gpu,
            )
        };
        assert_eq!(ops(true), ops(false));
    }

    /// A GPU build stands in for the CPU one only with the same parameters, and
    /// the first difference is named.
    #[test]
    fn a_gpu_build_with_other_parameters_is_refused() {
        let with = |schema: Option<crate::op_params::Schema>| Operator {
            params: schema.map(|schema| OperatorParams {
                schema: Arc::new(schema),
                create_with: mock::operator().params.unwrap().create_with,
            }),
            ..builds::operator(true)
        };
        let mut base = crate::op_params::test_schema();
        // An unbounded parameter: `NaN` by the ABI, on both sides. Two identical
        // libraries must still agree (`NaN != NaN` refused them).
        base.params[0].max = f64::NAN;
        let cpu = with(Some(base.clone()));
        let differ = |g: Option<crate::op_params::Schema>| schemas_differ(Some(&cpu), &with(g));
        assert_eq!(differ(Some(base.clone())), None);
        let mut fewer = base.clone();
        fewer.presets.pop();
        assert_eq!(differ(Some(fewer)).unwrap().what, DiffWhat::PresetCount);
        let mut bounded = base.clone();
        bounded.params[0].max = 10.0;
        let d = differ(Some(bounded)).unwrap();
        assert_eq!((d.what, d.n), (DiffWhat::Param, 0));
        assert_eq!(d.cpu, "gamma float List×1 count 1..1 [0.1, NaN]");
        let mut renamed = base.clone();
        renamed.presets[1].name = "Other".into();
        assert_eq!(differ(Some(renamed)).unwrap().what, DiffWhat::Preset);
        assert_eq!(differ(None).unwrap().what, DiffWhat::Abi);
        assert_eq!(schemas_differ(None, &with(None)), None);
    }

    /// The real placeholder library (`cpp/lut_alpha.cpp`, built into the folder
    /// `CIM_TEST_OPS_DIR` names; skipped when unset): its parameters load with
    /// their shapes and links, its presets with per-preset counts, and values
    /// cim makes valid — a driver changed, the driven rows following — build an
    /// instance through `create_with`, which the library itself validates.
    #[test]
    fn the_placeholder_library_s_parameters_round_trip() {
        use crate::op_params::{flatten, Shape};
        let Some(dir) = std::env::var_os("CIM_TEST_OPS_DIR") else {
            return;
        };
        let lib = Path::new(&dir).join("libcim_lut_alpha.so");
        let op = load_one(&lib, "cim_lut_alpha").expect("the library loads");
        let schema = op
            .params
            .as_ref()
            .expect("it exports the parameter ABI")
            .schema
            .clone();
        let keys: Vec<_> = schema.params.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["gamma", "output", "window_count", "windows"]);
        let w = &schema.params[3];
        assert_eq!((w.shape, w.width, w.count_from), (Shape::Rows, 2, Some(2)));
        assert_eq!(w.col_names, ["lig", "col"]);
        assert_eq!((w.min_count, w.max_count), (0, Some(8)));
        assert!(w.max.is_nan(), "an unbounded bound stays NaN");
        // Presets of one library differ in their counts.
        let counts: Vec<_> = schema
            .presets
            .iter()
            .map(|p| p.values[3].len() / 2)
            .collect();
        assert_eq!(counts, [1, 2, 0]);
        assert_eq!(schema.presets[1].values[3], vec![8.0, 8.0, 32.0, 32.0]);

        // Three windows: the driver set, the rows following it.
        let mut v = schema.presets[1].values.clone();
        v[2] = vec![3.0];
        let v = schema.normalize(v);
        assert_eq!(v[3].len(), 6);
        let slot = RwLock::new(Some(op));
        let mut cache = Vec::new();
        let inst = PaneOps::ensure(
            &mut cache,
            &slot,
            false,
            8,
            8,
            Some(crate::op_params::intern(&v)),
        );
        let inst = inst.expect("the library accepts the set");
        let mut px: Vec<u16> = (0..64).map(|i| i * 1000).collect();
        run(inst, &mut px);
        assert_eq!(px[63], 65535, "the stretch ran");

        // The library refuses a set whose driver disagrees with its rows.
        let op = slot.read().unwrap();
        let p = op.as_ref().unwrap().params.as_ref().unwrap();
        let (mut counts, flat) = flatten(&schema, &v);
        counts[3] = 2;
        let bad = unsafe {
            (p.create_with)(
                8,
                8,
                counts.as_ptr(),
                counts.len(),
                flat.as_ptr(),
                flat.len(),
            )
        };
        assert!(bad.is_null());
    }

    /// The placeholder DETAILS_ENHANCED library (`cpp/details_enhanced.cpp`,
    /// built into `CIM_TEST_OPS_DIR`; skipped when unset) exports the same
    /// parameter ABI as LUT_ALPHA: its schema loads, its default preset keeps the
    /// identity plain `create` gives, and another preset built through
    /// `create_with` drives the two-buffer `apply` — the instance a pane's
    /// Details selection builds ([`Ops::details_params`]).
    #[test]
    fn the_placeholder_details_library_takes_parameters() {
        let Some(dir) = std::env::var_os("CIM_TEST_OPS_DIR") else {
            return;
        };
        let lib = Path::new(&dir).join("libcim_details_enhanced.so");
        let op = load_one(&lib, "cim_details_enhanced").expect("the library loads");
        let schema = op
            .params
            .as_ref()
            .expect("it exports the parameter ABI")
            .schema
            .clone();
        let keys: Vec<_> = schema.params.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["strength", "radius"]);
        let names: Vec<_> = schema.presets.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Off", "Fine", "Strong"]);
        assert_eq!(schema.default, 0);

        // A ramp with a step: the unsharp mask overshoots at the edge.
        let src: Vec<u16> = (0..64)
            .map(|i| if i % 8 < 4 { 10_000 } else { 30_000 })
            .collect();
        let companion: Vec<u8> = src.iter().map(|&s| (s >> 8) as u8).collect();
        let slot = RwLock::new(Some(op));
        let mut cache = Vec::new();
        let mut render = |params| {
            let inst = PaneOps::ensure(&mut cache, &slot, false, 8, 8, params)
                .expect("the library builds the instance");
            let mut px = src.clone();
            run_details(inst, &mut px, &companion);
            px
        };
        assert_eq!(render(None), src, "plain `create` is the identity");
        let default = crate::op_params::intern(schema.default_values());
        assert_eq!(render(Some(default)), src, "so is the default preset");
        let strong = crate::op_params::intern(&schema.presets[2].values);
        let out = render(Some(strong));
        assert_ne!(out, src, "another preset changes the output");
        assert!(out[4] > 30_000 && out[3] < 10_000, "it sharpens the edge");
        // The instances are keyed on their values: three built, three kept.
        assert_eq!(cache.len(), 3);
    }
}
