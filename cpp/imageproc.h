// C ABI exposed by the optional proprietary image-processing libraries.
//
// cim loads these libraries at **runtime** (not at link time) via `libloading`
// (see src/imageproc.rs) by hard-coded file name, resolved through the loader
// search path (`LD_LIBRARY_PATH`; Linux-only). Each operator lives in its **own**
// shared library (`libcim_lut_alpha.so` / `libcim_boost.so` /
// `libcim_details_enhanced.so`) that exports the three C symbols for that operator. cim resolves them by these exact
// names, so they must be `extern "C"` (unmangled).
//
// ---------- Why three symbols per operator (create / apply / destroy) ----------
// Each operator is a proprietary C++ class whose construction is HEAVY and
// depends on the image SIZE (not its contents). cim therefore does not call a
// stateless function per frame; it drives a lifecycle instead:
//
//     handle = cim_<op>_create(width, height);      // once per (pane, size)
//     cim_<op>_apply(handle, data, len);            // per frame, transforms in place
//     cim_<op>_destroy(handle);                     // on close / reload / resize
//
// cim keeps **one instance per pane** and reuses it across that pane's frames,
// rebuilding only when the dimensions change (see PaneOps in src/imageproc.rs).
// Each pane's instance lives on that pane's own worker thread (src/renderer.rs),
// so a given instance is only ever touched by one thread — the proprietary class
// need not be thread-safe / reentrant.
//
// ---------- Data contract (do not change without updating src/imageproc.rs) -----
//   * `data` is a single-channel 16-bit buffer, `len == width * height` u16
//     samples, one per pixel, row-major (`len` is passed so you can bounds-check).
//   * `apply` transforms it IN PLACE and keeps the same dimensions.
//   * DETAILS_ENHANCED's `apply` takes a SECOND buffer, `lut8`: the after-LUT
//     8-bit companion of the same frame — the CURRENT VIEW LUT output, i.e. the
//     exact grayscale the pane is showing (LUT_ALPHA / Boost applied if that's the
//     active tone, else the linear/clip map). `len` samples, one per pixel, row-major,
//     READ-ONLY (const) context; write your result into `data`, not `lut8`.
//   * The operators are only ever called for single-channel 16-bit images; cim
//     expands the result back to grey RGBA afterwards.
//   * `create` returns an opaque handle, or NULL on failure — cim then treats the
//     operator as unavailable for that pane and falls back to the plain render.
//   * Only plain C crosses this boundary. Vendor C++ types (image classes, pixel
//     formats, …) stay inside the .cpp; if a vendor value must reach cim, add a
//     plain C enum/struct here and mirror it in src/imageproc.rs.
//
// ---------- Optional: tunable construction parameters + presets ---------------
// An operator whose construction takes parameters (read from a preset file next
// to the library, say) may ALSO export the seven `cim_<op>_param_*` /
// `cim_<op>_preset_*` / `cim_<op>_create_with` symbols below — any of the three
// operators, under its own prefix. cim then offers the library's presets as
// starting points and every parameter for editing (a Preset row and its ⚙ button
// in the Transformations panel: under the tone for LUT_ALPHA / Boost, under the
// Details toggle for DETAILS_ENHANCED). All seven or none: a
// library missing any of them loads with no parameter UI (plain `create` only).
// See INTEGRATION_CPP.md, "Optional: tunable parameters and presets".
//
//   * A parameter is a list of ELEMENTS, each `width` numbers, float or int: a
//     scalar is one element of width 1, `[x1 ... xn]` n elements of width 1, and
//     `[l1 c1; l2 c2]` two elements of width 2. The element COUNT may vary — per
//     preset, and as the user edits — within [min_count, max_count], or be set by
//     another parameter: `count_from` names an int scalar (`window_count`) whose
//     value is this one's count (`windows`).
//   * Values cross as ONE flat `double` array — parameters in index order, then
//     elements, then an element's numbers — beside `counts`, one element count per
//     parameter (`nparams == param_count()`): `n == sum of counts[i] * width[i]`.
//     Ints are whole doubles.
//   * `preset_values` writes a preset's counts, returns its total `n` whatever
//     `cap`, and writes the values only when `cap >= n` (cim calls it once with
//     out = NULL to size the buffer); (size_t)-1 on a bad preset or nparams.
//   * `preset_default` is the preset plain `create` uses; `create_with` builds
//     the instance from explicit counts and values, returning NULL when nparams /
//     n disagree or a count is out of bounds. All parameters are construction
//     parameters: cim builds a fresh instance whenever they change.
//   * Strings (`key`, `col_names`, preset names) must stay valid while the library
//     is loaded; cim copies them once, at load.
//   * `param_info` returns 0 on success, non-zero on a bad index.
#pragma once

#include <cstddef>
#include <cstdint>

#if defined(_WIN32)
#define CIM_EXPORT __declspec(dllexport)
#else
#define CIM_EXPORT __attribute__((visibility("default")))
#endif

extern "C" {

// One tunable parameter (see "Optional: tunable construction parameters").
enum { CIM_PARAM_FLOAT = 0, CIM_PARAM_INT = 1 };
// How cim lays a parameter out: its elements on one row (width must be 1), or one
// row per element (`[l1 c1; l2 c2]` is two rows).
enum { CIM_SHAPE_LIST = 0, CIM_SHAPE_ROWS = 1 };

typedef struct {
    const char* key;               // stable name, shown in the UI and saved in presets
    int kind;                      // CIM_PARAM_FLOAT or CIM_PARAM_INT (every number)
    int shape;                     // CIM_SHAPE_LIST or CIM_SHAPE_ROWS
    int count_from;                // index of the int scalar setting the count, or -1
    std::size_t width;             // numbers per element, >= 1
    std::size_t min_count;         // fewest elements (a scalar: 1)
    std::size_t max_count;         // most elements (a scalar: 1); 0 = unbounded
    double min;                    // every number's bound; NaN = unbounded
    double max;                    // NaN = unbounded
    const char* const* col_names;  // CIM_SHAPE_ROWS: `width` column labels, or NULL
} cim_param_info;

// ---- LUT_ALPHA: auto-contrast tone mapping (libcim_lut_alpha.so) -----------
CIM_EXPORT void* cim_lut_alpha_create(std::size_t width, std::size_t height);
CIM_EXPORT void cim_lut_alpha_apply(void* handle, std::uint16_t* data, std::size_t len);
CIM_EXPORT void cim_lut_alpha_destroy(void* handle);
// Optional (all or none) — LUT_ALPHA's tunable parameters and presets. Boost may
// export the same set under its own `cim_boost_` prefix.
CIM_EXPORT std::size_t cim_lut_alpha_param_count(void);
CIM_EXPORT int cim_lut_alpha_param_info(std::size_t i, cim_param_info* out);
CIM_EXPORT std::size_t cim_lut_alpha_preset_count(void);
CIM_EXPORT const char* cim_lut_alpha_preset_name(std::size_t preset);
CIM_EXPORT std::size_t cim_lut_alpha_preset_default(void);
CIM_EXPORT std::size_t cim_lut_alpha_preset_values(std::size_t preset, std::size_t* counts,
                                                   std::size_t nparams, double* out,
                                                   std::size_t cap);
CIM_EXPORT void* cim_lut_alpha_create_with(std::size_t width, std::size_t height,
                                           const std::size_t* counts, std::size_t nparams,
                                           const double* values, std::size_t n);
// Optional, exported by a GPU build (libcim_lut_alpha_gpu.so — same symbols and
// parameters as the CPU build). Reports the implementation this library is
// actually using for new instances: 0 = CPU, 1 = GPU. Absent means unknown; a
// library that exports it must return 0 or 1. Never fails.
CIM_EXPORT int cim_lut_alpha_backend_active(void);

// ---- Boost: alternative auto-contrast tone mapping (libcim_boost.so) --------
// Same contract as LUT_ALPHA (full native range in, its own contrast out); a
// pane uses one or the other, never both.
CIM_EXPORT void* cim_boost_create(std::size_t width, std::size_t height);
CIM_EXPORT void cim_boost_apply(void* handle, std::uint16_t* data, std::size_t len);
CIM_EXPORT void cim_boost_destroy(void* handle);

// ---- DETAILS_ENHANCED: local detail / sharpness (libcim_details_enhanced.so) --
// `apply` additionally receives `lut8`, the after-LUT 8-bit companion of the same
// frame (read-only). Transform `data` (16-bit) in place; `lut8` is context only.
CIM_EXPORT void* cim_details_enhanced_create(std::size_t width, std::size_t height);
CIM_EXPORT void cim_details_enhanced_apply(void* handle, std::uint16_t* data,
                                           const std::uint8_t* lut8, std::size_t len);
CIM_EXPORT void cim_details_enhanced_destroy(void* handle);
// Optional (all or none) — DETAILS_ENHANCED's tunable parameters and presets,
// the same contract as LUT_ALPHA's above. cim then shows a Preset row and the ⚙
// parameters panel under the Details toggle. `create_with` builds the instance
// `apply` above then drives, exactly like one from `create`.
CIM_EXPORT std::size_t cim_details_enhanced_param_count(void);
CIM_EXPORT int cim_details_enhanced_param_info(std::size_t i, cim_param_info* out);
CIM_EXPORT std::size_t cim_details_enhanced_preset_count(void);
CIM_EXPORT const char* cim_details_enhanced_preset_name(std::size_t preset);
CIM_EXPORT std::size_t cim_details_enhanced_preset_default(void);
CIM_EXPORT std::size_t cim_details_enhanced_preset_values(std::size_t preset,
                                                          std::size_t* counts,
                                                          std::size_t nparams, double* out,
                                                          std::size_t cap);
CIM_EXPORT void* cim_details_enhanced_create_with(std::size_t width, std::size_t height,
                                                  const std::size_t* counts,
                                                  std::size_t nparams, const double* values,
                                                  std::size_t n);
// Optional, exported by a GPU build (libcim_details_enhanced_gpu.so — same
// symbols, `apply` signature and parameters as the CPU build). Same contract
// as cim_lut_alpha_backend_active: 0 = CPU, 1 = GPU.
CIM_EXPORT int cim_details_enhanced_backend_active(void);

} // extern "C"
