// DETAILS_ENHANCED operator — compiled into libcim_details_enhanced.so
// (see ../INTEGRATION_CPP.md).
//
// ============================ INTEGRATION POINT ============================
// This file is NOT compiled into cim. It is built into a standalone shared
// library that cim loads at runtime and resolves by symbol name. Replace the
// PLACEHOLDER `DetailsEnhanced` below with your proprietary detail/sharpening
// class. See lut_alpha.cpp for the fully worked wiring example — the pattern is
// identical, only the vendor header/class and library differ.
//
// cim drives the create/apply/destroy lifecycle documented in imageproc.h:
//   * cim_details_enhanced_create(w, h)  — HEAVY, size-dependent construction,
//                                          once per (pane, image size).
//   * cim_details_enhanced_apply(h, ...) — per frame; transform `data` (16-bit)
//                                          in place, using `lut8` (the after-LUT
//                                          8-bit companion) as read-only context.
//   * cim_details_enhanced_destroy(h)    — free it.
//
// It also exports the OPTIONAL parameter ABI (imageproc.h, "tunable construction
// parameters + presets") exactly as lut_alpha.cpp does, so cim shows a Preset row
// and the ⚙ parameters panel under the Details toggle. Drop those seven symbols
// if your operator has no parameters (all seven or none).
//
// You may #include your vendor headers and use their types here; only plain C
// crosses to cim. Point this operator's CMake target at its own vendor directory
// (headers + entry library) — it is independent of the LUT_ALPHA subsystem.
// ==========================================================================
#include "imageproc.h"

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <vector>

namespace {

// PLACEHOLDER for the proprietary DETAILS_ENHANCED class: an unsharp mask over a
// box blur, so the library builds and both the lifecycle and the parameter ABI
// can be exercised before the real code lands. Swap it out.
//
//   strength  float scalar, 0..4    how much detail is added back (0 = identity)
//   radius    int scalar, 1..16     the box blur's radius, in pixels
//
// The default preset has strength 0, so plain `create` stays the identity the
// placeholder always was.
struct Params {
    double strength = 0.0;
    std::size_t radius = 2;
};

enum : std::size_t { P_STRENGTH, P_RADIUS, N_PARAMS };

struct Preset {
    const char* name;
    double values[N_PARAMS];
};

const std::vector<Preset>& presets() {
    static const std::vector<Preset> p = {
        {"Off", {0.0, 2.0}},
        {"Fine", {0.5, 1.0}},
        {"Strong", {1.5, 4.0}},
    };
    return p;
}
constexpr std::size_t DEFAULT_PRESET = 0;

Params params_from(const double* v) {
    Params p;
    p.strength = v[P_STRENGTH];
    p.radius = static_cast<std::size_t>(v[P_RADIUS]);
    return p;
}

// Every parameter is one number, within its bounds.
bool values_valid(const std::size_t* counts, std::size_t nparams, const double* v,
                  std::size_t n) {
    if (nparams != N_PARAMS || n != N_PARAMS || counts[P_STRENGTH] != 1 ||
        counts[P_RADIUS] != 1) {
        return false;
    }
    return v[P_STRENGTH] >= 0.0 && v[P_STRENGTH] <= 4.0 && v[P_RADIUS] >= 1.0 &&
           v[P_RADIUS] <= 16.0;
}

// One pass of a box blur along rows (`stride` 1) or columns (`stride` width).
void box_pass(const std::vector<double>& src, std::vector<double>& dst, std::size_t lines,
              std::size_t len, std::size_t step, std::size_t stride, std::size_t r) {
    for (std::size_t l = 0; l < lines; ++l) {
        const std::size_t base = l * step;
        for (std::size_t i = 0; i < len; ++i) {
            const std::size_t a = i >= r ? i - r : 0;
            const std::size_t b = std::min(len - 1, i + r);
            double sum = 0.0;
            for (std::size_t k = a; k <= b; ++k) {
                sum += src[base + k * stride];
            }
            dst[base + i * stride] = sum / static_cast<double>(b - a + 1);
        }
    }
}

struct DetailsEnhanced {
    std::size_t width;
    std::size_t height;
    Params params;

    DetailsEnhanced(std::size_t w, std::size_t h, Params p) : width(w), height(h), params(p) {}

    // `data`  — raw 16-bit grayscale, transformed IN PLACE (kept same size).
    // `lut8`  — the after-LUT 8-bit companion of the same frame (read-only): the
    //           current view LUT output — exactly what the pane shows (LUT_ALPHA
    //           if that's the active tone, else the linear/clip map). Use it to
    //           steer the enhancement; do not write to it.
    void apply(std::uint16_t* data, const std::uint8_t* lut8, std::size_t len) const {
        (void)lut8;
        const std::size_t px = width * height;
        if (params.strength == 0.0 || px == 0 || len < px) {
            return; // Identity.
        }
        std::vector<double> img(data, data + px), tmp(px), blur(px);
        box_pass(img, tmp, height, width, width, 1, params.radius);
        box_pass(tmp, blur, width, height, 1, width, params.radius);
        for (std::size_t i = 0; i < px; ++i) {
            const double v = img[i] + params.strength * (img[i] - blur[i]);
            data[i] = static_cast<std::uint16_t>(std::clamp(v, 0.0, 65535.0) + 0.5);
        }
    }
};

} // namespace

extern "C" void* cim_details_enhanced_create(std::size_t width, std::size_t height) {
    return new DetailsEnhanced(width, height,
                               params_from(presets()[DEFAULT_PRESET].values));
}

extern "C" void cim_details_enhanced_apply(void* handle, std::uint16_t* data,
                                           const std::uint8_t* lut8, std::size_t len) {
    static_cast<DetailsEnhanced*>(handle)->apply(data, lut8, len);
}

extern "C" void cim_details_enhanced_destroy(void* handle) {
    delete static_cast<DetailsEnhanced*>(handle);
}

// ---- Optional parameter ABI (see imageproc.h) -------------------------------

extern "C" std::size_t cim_details_enhanced_param_count(void) { return N_PARAMS; }

extern "C" int cim_details_enhanced_param_info(std::size_t i, cim_param_info* out) {
    switch (i) {
    case P_STRENGTH:
        *out = {"strength", CIM_PARAM_FLOAT, CIM_SHAPE_LIST, -1, 1, 1, 1, 0.0, 4.0, nullptr};
        return 0;
    case P_RADIUS:
        *out = {"radius", CIM_PARAM_INT, CIM_SHAPE_LIST, -1, 1, 1, 1, 1.0, 16.0, nullptr};
        return 0;
    default:
        return 1;
    }
}

extern "C" std::size_t cim_details_enhanced_preset_count(void) { return presets().size(); }

extern "C" const char* cim_details_enhanced_preset_name(std::size_t preset) {
    return preset < presets().size() ? presets()[preset].name : nullptr;
}

extern "C" std::size_t cim_details_enhanced_preset_default(void) { return DEFAULT_PRESET; }

extern "C" std::size_t cim_details_enhanced_preset_values(std::size_t preset,
                                                          std::size_t* counts,
                                                          std::size_t nparams, double* out,
                                                          std::size_t cap) {
    if (preset >= presets().size() || nparams != N_PARAMS) {
        return static_cast<std::size_t>(-1);
    }
    std::fill(counts, counts + N_PARAMS, std::size_t{1});
    if (out != nullptr && cap >= N_PARAMS) {
        std::copy(presets()[preset].values, presets()[preset].values + N_PARAMS, out);
    }
    return N_PARAMS;
}

extern "C" void* cim_details_enhanced_create_with(std::size_t width, std::size_t height,
                                                  const std::size_t* counts,
                                                  std::size_t nparams, const double* values,
                                                  std::size_t n) {
    if (!values_valid(counts, nparams, values, n)) {
        return nullptr;
    }
    return new DetailsEnhanced(width, height, params_from(values));
}
