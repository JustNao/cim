// LUT_ALPHA operator — compiled into libcim_lut_alpha.so (see ../INTEGRATION_CPP.md).
//
// ============================ INTEGRATION POINT ============================
// This file is NOT compiled into cim. It is built into a standalone shared
// library that cim loads at runtime and resolves by symbol name. Replace the
// PLACEHOLDER `LutAlpha` below with your proprietary auto-contrast class.
//
// cim drives the create/apply/destroy lifecycle documented in imageproc.h:
//   * cim_lut_alpha_create(w, h)  — do the HEAVY, size-dependent construction
//                                    here; it runs once per (pane, image size).
//   * cim_lut_alpha_apply(h, ...) — the per-frame call; transform the buffer in
//                                    place, reusing the instance from `create`.
//   * cim_lut_alpha_destroy(h)    — free it (pane closed / reloaded / resized).
//
// ---- Wiring in your proprietary code ----------------------------------------
// Your operator comes from several .so in one vendor directory (non-colliding).
// In THIS file you may freely #include the vendor headers and use their types
// (image classes, pixel-format enums, …) — they stay on this side of the C
// boundary; only plain C (pointers, sizes) crosses to cim. Point the CMake
// target at that directory's headers + entry library (see ../cpp/CMakeLists.txt).
// A real implementation typically looks like:
//
//     #include <vendor_alpha/auto_contrast.h>   // <-- your real header(s)
//     #include <vendor_alpha/image.h>           // Image, PixelFormat, …
//
//     extern "C" void* cim_lut_alpha_create(std::size_t w, std::size_t h) {
//         return new vendor_alpha::AutoContrast(w, h);          // heavy, once
//     }
//     extern "C" void cim_lut_alpha_apply(void* handle, std::uint16_t* data, std::size_t len) {
//         auto* op = static_cast<vendor_alpha::AutoContrast*>(handle);
//         // Wrap cim's raw single-channel 16-bit buffer as the vendor image type
//         // (a zero-copy view if the API allows, else copy in, run, copy back):
//         vendor_alpha::Image img(data, len, vendor_alpha::PixelFormat::Gray16);
//         op->run(img);                                         // transforms in place
//     }
//     extern "C" void cim_lut_alpha_destroy(void* handle) {
//         delete static_cast<vendor_alpha::AutoContrast*>(handle);
//     }
//
// If cim itself must choose/report a vendor value (e.g. a pixel format), do NOT
// leak the vendor type across the boundary: add a plain C enum to imageproc.h,
// map it to the vendor enum here, and mirror the C enum in src/imageproc.rs.
// ==========================================================================
#include "imageproc.h"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <array>
#include <cstdint>
#include <limits>
#include <vector>

namespace {

// PLACEHOLDER for the proprietary LUT_ALPHA class. It keeps the image size (as a
// real size-dependent operator would) and does a per-image min/max contrast
// stretch, so the library builds and cim's whole pipeline — the create/apply/
// destroy lifecycle, per-pane instance reuse, the off-thread render — can be
// exercised end-to-end before the proprietary code is available. Swap it out.
//
// It also demonstrates the OPTIONAL parameter ABI (imageproc.h), with one
// parameter of each shape the ABI has — and three presets standing in for the
// vendor's preset file. A real shim would parse that file once (a function-local
// static, say) and serve its presets and parameter list from it.
//
//   gamma         float scalar          the stretch's gamma
//   output        int list [lo hi]      the stretch's output range (exactly 2)
//   window_count  int scalar, 0..8      how many `windows` there are
//   windows       int rows [lig col]    one row per window; its count IS
//                                       `window_count` (count_from = 2)
//
// `windows` only stands in for a vector-of-vectors parameter: the placeholder
// stretch below doesn't read it.
struct Params {
    double gamma = 1.0;
    double out_lo = 0.0;
    double out_hi = 65535.0;
    std::vector<std::array<double, 2>> windows;
};

enum : std::size_t { P_GAMMA, P_OUTPUT, P_WINDOW_COUNT, P_WINDOWS, N_PARAMS };

// Numbers per element, per parameter.
constexpr std::size_t WIDTH[N_PARAMS] = {1, 1, 1, 2};
constexpr std::size_t MAX_WINDOWS = 8;

// A preset as the shim would hold it after parsing the file: each parameter's
// element count and its flat numbers.
struct Preset {
    const char* name;
    std::size_t counts[N_PARAMS];
    std::vector<double> values;
};

const std::vector<Preset>& presets() {
    static const std::vector<Preset> p = {
        {"Standard", {1, 2, 1, 1}, {1.0, 0.0, 65535.0, 1.0, 16.0, 16.0}},
        {"Bright", {1, 2, 1, 2}, {0.6, 0.0, 65535.0, 2.0, 8.0, 8.0, 32.0, 32.0}},
        {"Soft", {1, 2, 1, 0}, {1.0, 4096.0, 61439.0, 0.0}},
    };
    return p;
}
constexpr std::size_t DEFAULT_PRESET = 0;

// Whether `counts` / `n` describe a valid set: every count within its bounds,
// `windows` as many as `window_count` says, and `n` their total.
bool counts_valid(const std::size_t* counts, std::size_t nparams, const double* v,
                  std::size_t n) {
    if (nparams != N_PARAMS || counts[P_GAMMA] != 1 || counts[P_OUTPUT] != 2 ||
        counts[P_WINDOW_COUNT] != 1 || counts[P_WINDOWS] > MAX_WINDOWS) {
        return false;
    }
    std::size_t total = 0;
    for (std::size_t i = 0; i < N_PARAMS; ++i) {
        total += counts[i] * WIDTH[i];
    }
    // `window_count` is the 4th number (after gamma and the two of output).
    return total == n && v[3] == static_cast<double>(counts[P_WINDOWS]);
}

Params params_from(const std::size_t* counts, const double* v) {
    Params p;
    p.gamma = v[0];
    p.out_lo = v[1];
    p.out_hi = v[2];
    const double* w = v + 4; // past gamma, output and window_count
    for (std::size_t e = 0; e < counts[P_WINDOWS]; ++e) {
        p.windows.push_back({w[2 * e], w[2 * e + 1]});
    }
    return p;
}

Params default_params() {
    const Preset& d = presets()[DEFAULT_PRESET];
    return params_from(d.counts, d.values.data());
}

struct LutAlpha {
    std::size_t width;
    std::size_t height;
    Params params;

    LutAlpha(std::size_t w, std::size_t h, Params p) : width(w), height(h), params(p) {}

    void apply(std::uint16_t* data, std::size_t len) const {
        const std::size_t px = width * height;
        if (px == 0 || len < px) {
            return;
        }
        std::uint16_t lo = 65535, hi = 0;
        for (std::size_t i = 0; i < px; ++i) {
            lo = std::min(lo, data[i]);
            hi = std::max(hi, data[i]);
        }
        if (hi <= lo) {
            return; // flat image, nothing to stretch
        }
        const bool plain = params.gamma == 1.0 && params.out_lo == 0.0 && params.out_hi == 65535.0;
        const float scale = 65535.0f / static_cast<float>(hi - lo);
        for (std::size_t i = 0; i < px; ++i) {
            float v = (static_cast<float>(data[i]) - lo) * scale;
            if (!plain) {
                // Normalise, bend by gamma, then map into the output range.
                const double t = std::pow(std::clamp(v / 65535.0f, 0.0f, 1.0f), params.gamma);
                v = static_cast<float>(params.out_lo + t * (params.out_hi - params.out_lo));
            }
            data[i] = static_cast<std::uint16_t>(std::clamp(v, 0.0f, 65535.0f));
        }
    }
};

} // namespace

extern "C" void* cim_lut_alpha_create(std::size_t width, std::size_t height) {
    return new LutAlpha(width, height, default_params());
}

extern "C" void cim_lut_alpha_apply(void* handle, std::uint16_t* data, std::size_t len) {
    static_cast<LutAlpha*>(handle)->apply(data, len);
}

extern "C" void cim_lut_alpha_destroy(void* handle) {
    delete static_cast<LutAlpha*>(handle);
}

// ---- Optional parameter ABI (see imageproc.h) -------------------------------

extern "C" std::size_t cim_lut_alpha_param_count(void) { return N_PARAMS; }

extern "C" int cim_lut_alpha_param_info(std::size_t i, cim_param_info* out) {
    static const char* const WINDOW_COLS[] = {"lig", "col"};
    const double unbounded = std::numeric_limits<double>::quiet_NaN();
    switch (i) {
    case P_GAMMA:
        *out = {"gamma", CIM_PARAM_FLOAT, CIM_SHAPE_LIST, -1, 1, 1, 1, 0.1, 10.0, nullptr};
        return 0;
    case P_OUTPUT:
        *out = {"output", CIM_PARAM_INT, CIM_SHAPE_LIST, -1, 1, 2, 2, 0.0, 65535.0, nullptr};
        return 0;
    case P_WINDOW_COUNT:
        *out = {"window_count", CIM_PARAM_INT, CIM_SHAPE_LIST, -1, 1, 1, 1, 0.0,
                static_cast<double>(MAX_WINDOWS), nullptr};
        return 0;
    case P_WINDOWS:
        *out = {"windows", CIM_PARAM_INT, CIM_SHAPE_ROWS, P_WINDOW_COUNT, 2, 0, MAX_WINDOWS,
                0.0, unbounded, WINDOW_COLS};
        return 0;
    default:
        return 1;
    }
}

extern "C" std::size_t cim_lut_alpha_preset_count(void) { return presets().size(); }

extern "C" const char* cim_lut_alpha_preset_name(std::size_t preset) {
    return preset < presets().size() ? presets()[preset].name : nullptr;
}

extern "C" std::size_t cim_lut_alpha_preset_default(void) { return DEFAULT_PRESET; }

extern "C" std::size_t cim_lut_alpha_preset_values(std::size_t preset, std::size_t* counts,
                                                   std::size_t nparams, double* out,
                                                   std::size_t cap) {
    if (preset >= presets().size() || nparams != N_PARAMS) {
        return static_cast<std::size_t>(-1);
    }
    const Preset& p = presets()[preset];
    std::copy(p.counts, p.counts + N_PARAMS, counts);
    const std::size_t n = p.values.size();
    if (out != nullptr && cap >= n) {
        std::copy(p.values.begin(), p.values.end(), out);
    }
    return n;
}

extern "C" void* cim_lut_alpha_create_with(std::size_t width, std::size_t height,
                                           const std::size_t* counts, std::size_t nparams,
                                           const double* values, std::size_t n) {
    if (!counts_valid(counts, nparams, values, n)) {
        return nullptr;
    }
    return new LutAlpha(width, height, params_from(counts, values));
}
