# Integrating the proprietary C++ image functions

cim calls three proprietary C++ operators — **LUT_ALPHA** and **Boost** (two
alternative auto-contrast tones) and **DETAILS_ENHANCED** (detail/sharpening). Each lives in its **own separately
built shared library** (`.so`) that cim loads **at runtime**, not at build time.
This is a **Linux-only** feature. There is no C++ compiler or `cxx` dependency in
cim's own build — `cargo build` compiles no C++ at all.

Because the libraries are loaded dynamically:

- cim builds and runs with **no** proprietary code present.
- cim loads each library at startup by its **file name** — the one given in
  `proprietary.yaml` (`operators.<op>.library`, with `name` and `symbol` beside it;
  see `proprietary.example.yaml`), else the placeholder in `imageproc::OPS` — resolved
  in the Library folder, else through the OS loader's search path. Put the libraries
  on that path with `LD_LIBRARY_PATH` when launching cim. A missing library is
  **silently** ignored (no startup log).
- Each operator is **independent**: if its library is missing or a symbol doesn't
  resolve, only **that** operator's feature is disabled in the UI (the LUT_ALPHA
  or Boost tone, or the Details toggle); the others keep working and cim otherwise
  behaves as a plain viewer.

## Where the pieces live

| File | Role |
|------|------|
| `src/imageproc.rs` | Runtime loader (`libloading`): hard-coded library names, `init` / `lut_alpha_available` / `boost_available` / `details_available`, the **`ops_active`** gate (when do the operators run), and **`PaneOps`** — one pane's operator instances (create/apply/destroy lifecycle) plus **`render_display`**, the single shared render tail (gray16 → operators → RGBA, else plain LUT) driven by the render pool and export. |
| `cpp/imageproc.h` | The **C ABI** cim resolves by name — the `create`/`apply`/`destroy` triple per operator, plus the full rationale. |
| `cpp/lut_alpha.cpp` | **Integration point** for LUT_ALPHA → `libcim_lut_alpha.so`. Placeholder class to replace with your auto-contrast class; worked wiring example in the header comment. |
| `cpp/boost.cpp` | **Integration point** for Boost → `libcim_boost.so`. Placeholder class (a stretch plus a gamma lift, so it looks different from LUT_ALPHA's) to replace with your class; wired exactly like LUT_ALPHA. |
| `cpp/details_enhanced.cpp` | **Integration point** for DETAILS_ENHANCED → `libcim_details_enhanced.so`. |
| `cpp/CMakeLists.txt` | Example build producing the three operator `.so`. |
| `src/renderer.rs` / `src/export.rs` | Each holds a `PaneOps` and calls `render_display` (live view off-thread per pane; export on its worker), so the two match pixel-for-pixel **by construction** — one implementation, not two mirrored copies. |

## The data contract (do not change without updating both sides)

The operators are **heavy, size-dependent C++ objects**, not stateless functions.
Each library exports a **three-symbol lifecycle**, and cim resolves these exact
names (`extern "C"`, unmangled):

```cpp
// libcim_lut_alpha.so
extern "C" void* cim_lut_alpha_create(size_t width, size_t height);
extern "C" void  cim_lut_alpha_apply(void* handle, uint16_t* data, size_t len);
extern "C" void  cim_lut_alpha_destroy(void* handle);

// libcim_boost.so — same shape and contract as LUT_ALPHA
extern "C" void* cim_boost_create(size_t width, size_t height);
extern "C" void  cim_boost_apply(void* handle, uint16_t* data, size_t len);
extern "C" void  cim_boost_destroy(void* handle);

// libcim_details_enhanced.so
extern "C" void* cim_details_enhanced_create(size_t width, size_t height);
extern "C" void  cim_details_enhanced_apply(void* handle, uint16_t* data,
                                            const uint8_t* lut8, size_t len);
extern "C" void  cim_details_enhanced_destroy(void* handle);
```

**Boost is a tone exactly like LUT_ALPHA**: it gets the frame over its **full
native range** (the clip, Share clip, region-tone and export-crop windows all skip
both — one predicate, `ContrastMode::is_operator`), computes its own contrast, and
a pane runs one or the other, never both. DETAILS_ENHANCED, when on, runs after
whichever it is.

**DETAILS_ENHANCED's `apply` takes a second buffer, `lut8`** — the **after-LUT
8-bit** companion of the same frame: the **current view LUT output**, i.e. the
exact grayscale the pane is showing. Whatever LUT the view is using is the 8-bit
input — **LUT_ALPHA** or **Boost** when that's the active tone, otherwise the
linear/clip map.
`len` samples, one per pixel, row-major, **read-only**. cim builds it in
`PaneOps::apply` (`src/imageproc.rs`) as the 16-bit `data` after any LUT_ALPHA / Boost,
downscaled to 8 bits. Transform the 16-bit `data` in place using `lut8` as
context; never write `lut8`.

- **`create(width, height)`** builds the instance. This is where the **heavy,
  size-dependent construction** goes; cim calls it **once per (pane, image size)**.
  Return an opaque handle, or `NULL` on failure (cim then treats the operator as
  unavailable for that pane and falls back to the plain render).
- **`apply(handle, data, len)`** runs per frame. `data` is a **single-channel
  16-bit** buffer, `len == width * height` samples (one per pixel), row-major.
  Transform it **in place**, keep the same dimensions. cim reuses the instance
  across the pane's frames. **DETAILS_ENHANCED's `apply` additionally takes
  `lut8`** — a read-only `len`-sample 8-bit companion (the after-LUT look) —
  before `len` (see the ABI block above).
- **`destroy(handle)`** frees the instance (pane closed / reloaded / resized).

cim keeps **one instance per pane** in `PaneOps`, rebuilding it only when the
frame dimensions change — so an image sequence with varying page sizes is handled
by transparently reconstructing the operator for the new size. Each pane's
instance lives on that pane's **own worker thread**, so it is only ever touched by
one thread (no thread-safety requirement on the proprietary class).

**Single-channel 16-bit buffers.** cim invokes the operators only for
single-channel (grayscale) images, rendering to a single-channel 16-bit buffer
first so you see full precision. The result is expanded back to grey RGBA and
downscaled to 8 bits for display *after* your operator runs. A native `uint16`
image always qualifies. With the **Force operators on non-uint16** setting on
(the default), `uint8` and float images do too. Their values are scaled to the
16-bit range first: `0..=255` for `uint8`, the image's own min–max for float.
With the setting off they are never called. Multi-channel images are never
called either way, and the UI disables the operators for them.

**Only plain C crosses the boundary.** Inside the `.cpp` you may use any vendor
C++ types (image classes, pixel-format enums, …). If a vendor value must reach cim,
do not leak the vendor type: add a plain C enum/struct to `imageproc.h` and mirror
it in `src/imageproc.rs`. cim passes a raw `uint16_t*` (plus, for
DETAILS_ENHANCED, a read-only `const uint8_t*` companion), so most format/type
handling stays entirely inside the shim.

## Optional: tunable parameters and presets

An operator whose construction takes parameters — typically read from a preset
file next to the library, of which one preset is used — can expose them to cim.
cim then shows a **⚙** button beside the LUT_ALPHA tone in the Transformations
panel, opening a panel docked to its right: a dropdown of the library's presets
(plus the user's own, saved by cim) as starting points, and every parameter below
it to edit. The chosen values reach the operator through `create_with`, in the
live view and in the export alike.

```cpp
typedef struct {
    const char* key;   // stable name, shown in the UI and saved in user presets
    int kind;          // CIM_PARAM_FLOAT or CIM_PARAM_INT
    size_t len;        // 1 = scalar, n = a list "[x1 ... xn]"
    double min, max;   // NaN = unbounded
} cim_param_info;

extern "C" size_t      cim_lut_alpha_param_count(void);
extern "C" int         cim_lut_alpha_param_info(size_t i, cim_param_info* out);
extern "C" size_t      cim_lut_alpha_preset_count(void);
extern "C" const char* cim_lut_alpha_preset_name(size_t preset);
extern "C" size_t      cim_lut_alpha_preset_default(void);
extern "C" int         cim_lut_alpha_preset_values(size_t preset, double* out, size_t n);
extern "C" void*       cim_lut_alpha_create_with(size_t w, size_t h,
                                                 const double* values, size_t n);
```

- **All seven or none.** A library missing any of them loads exactly as before
  (plain `create`, no ⚙ panel). Boost may export the same set under `cim_boost_`.
- **One flat array of doubles** crosses the boundary: the parameters in index
  order, each contributing its `len` values, so `n` is the sum of the `len`s. An
  int parameter's values are whole doubles. cim never parses the preset file — the
  shim does, and serves it through these calls.
- `preset_default` is the preset plain `create` uses (the one used today); cim
  calls plain `create` until the user picks something else, so an untouched pane
  behaves exactly as before.
- **Every parameter is a construction parameter.** cim builds a fresh instance
  (`create_with`) whenever the values change — it commits an edit when the user
  releases the slider, not on every drag step — and keeps instances keyed on
  `(size, values)` like it keys them on size.
- Strings (`key`, preset names) are copied once at load, so they need only stay
  valid while the library is loaded. The `info` / `values` calls return 0 on
  success and non-zero on a bad index or size.
- `cpp/lut_alpha.cpp` implements all of this for its placeholder class (a
  `gamma` float and an `output` int list, three presets) as a worked example.

### Version 2: variable-length and nested parameters

> **Status:** this is the contract, ahead of cim. cim does not read the version-2
> symbols yet; until a cim release says it does, **keep exporting the version-1
> set above as well** (a library may export both — cim will prefer version 2).

Version 1 fixes every parameter's length (`len`) for good, and every preset must
have exactly that many values. Version 2 lets the **number of elements** of a
parameter vary — from preset to preset, and as the user edits — and lets an element
be a vector itself, such as a list of `[lig col]` points written `[l1 c1; l2 c2]`.

**The shape.** A parameter is a list of *elements*; each element is `width` numbers.
`width` is fixed by the library; only the element **count** varies, within
`[min_count, max_count]`. How cim lays it out is the parameter's `shape`:

| Parameter | `shape` | `width` | count bounds | cim shows |
|---|---|---|---|---|
| scalar `x` | `CIM_SHAPE_LIST` | 1 | `1 .. 1` | one row, one value |
| list `[x1 x2 … xn]` | `CIM_SHAPE_LIST` | 1 | e.g. `1 .. 16` | one row of `n` values (+ / − to resize) |
| fixed pair `[lo hi]` | `CIM_SHAPE_LIST` | 1 | `2 .. 2` | one row of 2 values — version 1's `len = 2` |
| points `[l1 c1; l2 c2]` | `CIM_SHAPE_ROWS` | 2 | e.g. `0 .. 0` (unbounded) | **one row per element**: `[l1 c1]`, `[l2 c2]` (+ / − rows) |

`CIM_SHAPE_LIST` requires `width == 1`. `CIM_SHAPE_ROWS` may name its columns
(`col_names`, e.g. `{"lig", "col"}`), shown as a header over the rows.

```cpp
enum { CIM_SHAPE_LIST = 0, CIM_SHAPE_ROWS = 1 };

typedef struct {
    const char* key;               // stable name, shown in the UI and saved in user presets
    int kind;                      // CIM_PARAM_FLOAT or CIM_PARAM_INT (every value)
    int shape;                     // CIM_SHAPE_LIST or CIM_SHAPE_ROWS
    size_t width;                  // numbers per element, >= 1 (1 for CIM_SHAPE_LIST)
    size_t min_count;              // fewest elements allowed
    size_t max_count;              // most elements allowed; 0 = unbounded
    double min, max;               // bounds of every value; NaN = unbounded
    const char* const* col_names;  // CIM_SHAPE_ROWS: `width` column labels, or NULL
} cim_param_info2;

// Shared with version 1, same meaning:
extern "C" size_t      cim_lut_alpha_param_count(void);
extern "C" size_t      cim_lut_alpha_preset_count(void);
extern "C" const char* cim_lut_alpha_preset_name(size_t preset);
extern "C" size_t      cim_lut_alpha_preset_default(void);
// New in version 2:
extern "C" int    cim_lut_alpha_param_info2(size_t i, cim_param_info2* out);
extern "C" size_t cim_lut_alpha_preset_values2(size_t preset,
                                               size_t* counts, size_t nparams,
                                               double* out, size_t cap);
extern "C" void*  cim_lut_alpha_create_with2(size_t w, size_t h,
                                             const size_t* counts, size_t nparams,
                                             const double* values, size_t n);
```

**How values cross.** Still **one flat array of doubles**, parameters in index order,
elements in order within a parameter, an element's `width` numbers in order within it
(row-major: `[l1 c1; l2 c2]` is `l1, c1, l2, c2`). Beside it travels **`counts`**, one
entry per parameter (`nparams == param_count()`): how many elements that parameter has
this time. So `n == Σ counts[i] × width[i]`.

- **`preset_values2`** writes preset `preset`'s element counts into `counts[0 ..
  nparams)` and **returns the total value count `n`** — always, whatever `cap` — and
  writes the values into `out` only when `cap >= n`. cim calls it twice: once with
  `out = NULL, cap = 0` to size the buffer, then to fill it. Return `(size_t)-1` for a
  bad `preset` or `nparams`. Every count must lie within its parameter's bounds.
- **`create_with2`** builds the instance from those counts and values. Return `NULL`
  when `nparams` or `n` doesn't match, or a count is out of its bounds — cim then
  shows the pane without the operator rather than guessing.
- **Plain `create`** is unchanged: it still uses the default preset.

**What changes for the shim**, concretely:

1. **Parse** the preset file's nested values yourself — `;` between elements,
   whitespace between an element's numbers — into a count plus a flat run of values
   per parameter. cim never sees the `[ … ; … ]` text, in either direction.
2. **Describe** each parameter with `cim_param_info2`: pick `shape` / `width` and the
   element-count bounds the class can really take (a `max_count` of 0 promises any
   length — only say so if `create_with2` copes with it).
3. **Serve presets** through the two-call `preset_values2`; presets of one library
   may now differ in their counts.
4. **Build from counts**: `create_with2` must read the counts, not assume the default
   preset's lengths, and validate them.
5. **Keep version 1** exported alongside until cim reads version 2. A parameter whose
   count can vary can't be described in version 1; describe it there at its default
   preset's length (`len = count × width`), so an older cim can still edit its values.
6. **GPU build:** both LUT_ALPHA builds must report identical version-2 info and
   presets — shapes, bounds, counts and values — as they must for version 1 today.

On cim's side (for reference, not the shim's concern): the ⚙ panel draws a
`CIM_SHAPE_ROWS` parameter as one line per element with + / − to add or remove one,
within the bounds; user presets save each parameter's elements as nested lists by key;
the view command writes them as `key=l1/c1;l2/c2`.

## Optional: a GPU build of LUT_ALPHA

A second library, **`libcim_lut_alpha_gpu.so`** (or `proprietary.yaml`'s
`operators.lut_alpha.gpu_library`), may sit beside `libcim_lut_alpha.so`. It exports
the **same** `cim_lut_alpha_*` symbols and the **same** parameters and presets; cim
loads both (`RTLD_LOCAL`, so each binds its own symbols), keeps both for the life of
the process — never unloading either — and each pane picks one with the **GPU**
checkbox under LUT_ALPHA's Preset row (on by default; the last choice is remembered
for new panes and the next start). The two builds share user presets, so their
schemas **must** match: a GPU build whose parameters differ is refused, with a hover
saying so. Either build alone is enough to offer LUT_ALPHA.

```c
extern "C" int cim_lut_alpha_backend_active(void);  // optional: 0 = CPU, 1 = GPU
```

A GPU build that can't use its device runs its CPU code instead and still returns
valid handles, so cim can't tell from `create`. When the build exports
`backend_active`, cim calls it once after the start-up warm-up below and, on `0`,
notes "using CPU" beside the checkbox. The warm-up — one `create(64, 64)` + `apply` +
`destroy` on a thread of its own — runs the first time any pane renders LUT_ALPHA on
the GPU, so a cim instance that never does takes no device memory. It holds the same
construction lock as every `create`.

## Building the library — cim and the shim build separately

Yes: since the C++ build was removed from cim, **you build the shim yourself**,
once, whenever the shim or vendor code changes. cim's `cargo build` never touches
it. The two are fully decoupled — that is the point of runtime loading (swap a
library without rebuilding cim).

```sh
cmake -S cpp -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build
# → build/libcim_lut_alpha.so
# → build/libcim_boost.so
# → build/libcim_details_enhanced.so
```

The key in `CMakeLists.txt` is **`SHARED`** in `add_library(<op> SHARED …)` —
that is what emits a `.so` instead of a static `.a`. There is **one target per
operator**, each exporting only its own `cim_*` symbols and linking only its own
vendor subsystem.

### Where does the compiled code go?

The `.so` are **not** placed anywhere in cim's build tree (`target/…`); they are a
**runtime** dependency. cim loads them by **bare file name** via the OS loader, so
they just need to be on `LD_LIBRARY_PATH` when cim launches. Keep both entry
libraries **and all their vendor `.so` dependencies together in one directory**
(e.g. a `lib/` folder next to the binary) and point the loader at it:

```sh
LD_LIBRARY_PATH=/path/to/lib ./cim
```

The entry libraries must be findable there under the exact names cim expects
(`libcim_lut_alpha.so` / `libcim_boost.so` / `libcim_details_enhanced.so`).
`ldd libcim_lut_alpha.so`
lists what each pulls in — if a dependency is missing, the entry library fails to
load and that operator is silently unavailable.

### Folding in your proprietary project

Each operator's vendor code lives in its own directory of shared libraries. Point
that operator's target at its headers and entry library (see the commented block
in `CMakeLists.txt`); the OS loader pulls in the rest of the subsystem
transitively, helped by the `$ORIGIN` rpath the example sets so sibling vendor
`.so` resolve at runtime.

To fold in a prebuilt **static** archive instead, a `.a` is just an archive of
`.o` objects, so the linker can pull them into a `.so` **without recompiling** —
but the objects must be **position-independent** (`-fPIC`). Rebuild the vendor
project once with `-DCMAKE_POSITION_INDEPENDENT_CODE=ON`, then:

```cmake
target_link_libraries(cim_lut_alpha PRIVATE
    -Wl,--whole-archive /path/to/vendor_alpha/libvendor_alpha.a -Wl,--no-whole-archive)
```

`--whole-archive` forces every object into the `.so` (otherwise the linker drops
objects nothing references yet, and your exported functions come up empty).

*If you see* `relocation R_X86_64_32 … can not be used when making a shared
object; recompile with -fPIC`, the archive wasn't built PIC — rebuild the vendor
project with `-fPIC`.

### Dependency libraries and namespaces

The two subsystems are **non-colliding** and share `.so` from the same vendor
directory, so plain `dlopen` of the two entry libraries is all cim does — no
separate linker namespaces (`dlmopen`) are needed. If two subsystems ever *did*
carry the same dependency SONAME at incompatible versions, the in-process fix
would be to load each entry library into its own link-map namespace via
`dlmopen(LM_ID_NEWLM)`; that is not the case here.

## Filling in the operators

Replace the placeholder classes in `cpp/lut_alpha.cpp` / `cpp/boost.cpp` /
`cpp/details_enhanced.cpp`
with your real ones: do the heavy construction in `create`, convert cim's
single-channel 16-bit buffer to/from your API in `apply`, free in `destroy`. Each
file has a worked wiring example in its header comment. Then build (above) and put
the `.so` on the loader path — no rebuild of cim needed to swap a library later.

## Notes & gotchas

- **Threading.** The live operators run **off the UI thread** on the render pool
  (`src/renderer.rs`), which spawns **one worker thread per pane** (keyed by the
  stable pane `id`). A given pane's renders all run on that one thread, so its
  operator instances are only ever touched by a single thread — **serialised per
  pane, no reliance on the proprietary code being reentrant** — while *different*
  panes render in parallel. The per-pane worker (`renderer::Worker`) owns a
  `PaneOps`: instances are built lazily on the first job that needs them, rebuilt
  when a frame's dimensions change, and destroyed on that thread when the pane is
  closed/reloaded (`RenderPool::forget`). Export runs the operators on its own
  worker thread with its own `PaneOps`. There is no shared operator state across
  panes to guard **at `apply` time**. **`create`/`destroy` are the exception:**
  cim serialises every operator construction and teardown process-wide behind one
  mutex (`CONSTRUCT` in `src/imageproc.rs`), because switching several synced panes
  to LUT_ALPHA / Boost / Details at once fires their per-pane render jobs in the same frame,
  so their worker threads would otherwise enter a vendor `create` **simultaneously**
  — and heavy constructors routinely touch process-global state on first use (FFTW
  planner setup, static-table init, one-time library bring-up) that is not reentrant,
  giving an intermittent segfault. The lock covers only the one-time build/free, not
  the per-frame `apply`, so steady-state rendering keeps its per-pane parallelism.
  (If your vendor `create` is already fully thread-safe this lock is merely
  redundant, not harmful.)
- **Determinism / caching.** cim only re-runs an operator when a frame's texture
  is stale (frame changed, or the user toggled the mode). `apply` must be a pure
  function of its input (given a fixed size) for that cache to stay correct.
- **Precision.** The operators receive full 16-bit precision. The 8-bit downscale
  happens *after* your operator, so it never sees a pre-crushed image.

## Performance: what cim does around the operator, and what is left to the shim

cim's own cost around `apply` is small: the 16-bit input render and the expansion back to
the display image run in parallel on the instance's thread budget, into buffers reused
across frames (`PaneOps`). At roughly 100 ms per megapixel, `apply` itself is the frame.
The remaining gains are on the shim's side, and need its cooperation:

- **Parameters that can change at runtime.** cim treats every parameter as a construction
  parameter, so an edit costs a full `destroy` + `create_with` (tens to over a hundred ms
  at 4096², under the process-wide construction lock). A shim whose parameters can be
  updated in place could export an optional `cim_<op>_set_params(handle, values, n)`;
  cim would then keep one instance per size and update it.
- **Temporal state breaks the caching contract.** If `apply` smooths its LUT across calls,
  its output depends on what it saw before — not only on its input — which the texture
  cache above assumes it doesn't: revisiting a frame, an export, and a freshly built
  instance (after a parameter edit or a size change) can all disagree with what was
  shown. Either make `apply` pure, or export an optional `cim_<op>_reset(handle)` so cim
  can reset that state where its contract needs a pure result.
- **Threading inside `apply`.** cim calls `apply` on one thread per pane and gives the
  operator none of its worker pool. An operator that parallelises internally (for
  example over row bands with a halo) is the largest remaining speed-up; size its pool
  modestly, since several panes may run `apply` at once.

None of these symbols exist yet; cim will gain them once a shim provides them.
