//! The **FFT** Compute mode's maths (§9 "FFT"): the 2D discrete Fourier transform
//! of one frame, shown as its centred log-magnitude spectrum. Pure and
//! unit-tested; the app drives it as a generated sequence like Add / Sub.
//!
//! No FFT crate: an iterative radix-2 transform for power-of-two lengths, and
//! Bluestein's chirp-z algorithm (a power-of-two convolution) for every other
//! length, so any frame size transforms in O(n log n). Accumulation is `f64` —
//! the DC term of a large 16-bit frame is ~10¹¹, and `f32` rounding there would
//! bury the faint high frequencies the spectrum is read for.

use rayon::prelude::*;

use crate::media::{FrameData, Samples};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct C {
    re: f64,
    im: f64,
}

impl C {
    fn new(re: f64, im: f64) -> Self {
        C { re, im }
    }
    /// `e^{-iθ}`, the forward transform's twiddle.
    fn cis_neg(theta: f64) -> Self {
        let (s, c) = theta.sin_cos();
        C::new(c, -s)
    }
    fn mul(self, o: C) -> C {
        C::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
    fn conj(self) -> C {
        C::new(self.re, -self.im)
    }
    fn norm(self) -> f64 {
        self.re.hypot(self.im)
    }
}

/// A forward radix-2 transform of one power-of-two length.
struct Radix2 {
    n: usize,
    /// `e^{-2πik/n}` for `k < n/2`.
    twiddles: Vec<C>,
}

impl Radix2 {
    fn new(n: usize) -> Self {
        debug_assert!(n.is_power_of_two());
        let twiddles = (0..n / 2)
            .map(|k| C::cis_neg(2.0 * std::f64::consts::PI * k as f64 / n as f64))
            .collect();
        Radix2 { n, twiddles }
    }

    /// In place, unnormalised.
    fn forward(&self, x: &mut [C]) {
        let n = self.n;
        debug_assert_eq!(x.len(), n);
        if n <= 1 {
            return;
        }
        let bits = n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if j > i {
                x.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let stride = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..half {
                    let w = self.twiddles[k * stride];
                    let a = x[start + k];
                    let b = x[start + k + half].mul(w);
                    x[start + k] = C::new(a.re + b.re, a.im + b.im);
                    x[start + k + half] = C::new(a.re - b.re, a.im - b.im);
                }
            }
            len *= 2;
        }
    }
}

/// A forward DFT of one length: radix-2 when it is a power of two, otherwise
/// Bluestein's chirp-z (`X_k = w_k · Σ (x_j w_j) · conj(w_{k−j})`, `w_k =
/// e^{−iπk²/n}`, the sum a circular convolution done with a power-of-two FFT).
pub struct Plan {
    n: usize,
    kind: PlanKind,
}

enum PlanKind {
    Radix2(Radix2),
    Bluestein {
        inner: Radix2,
        /// `w_k`, `k < n`.
        chirp: Vec<C>,
        /// The forward transform of the convolution kernel `conj(w)`.
        kernel: Vec<C>,
    },
}

impl Plan {
    pub fn new(n: usize) -> Self {
        let kind = if n.is_power_of_two() {
            PlanKind::Radix2(Radix2::new(n))
        } else {
            let m = (2 * n - 1).next_power_of_two();
            let inner = Radix2::new(m);
            // k² mod 2n keeps the angle small, so it stays exact for large k.
            let chirp: Vec<C> = (0..n)
                .map(|k| {
                    let k2 = (k as u128 * k as u128 % (2 * n as u128)) as f64;
                    C::cis_neg(std::f64::consts::PI * k2 / n as f64)
                })
                .collect();
            let mut kernel = vec![C::default(); m];
            kernel[0] = chirp[0].conj();
            for k in 1..n {
                kernel[k] = chirp[k].conj();
                kernel[m - k] = chirp[k].conj();
            }
            inner.forward(&mut kernel);
            PlanKind::Bluestein {
                inner,
                chirp,
                kernel,
            }
        };
        Plan { n, kind }
    }

    /// The scratch length [`Self::forward`] wants (0 for radix-2).
    fn scratch_len(&self) -> usize {
        match &self.kind {
            PlanKind::Radix2(_) => 0,
            PlanKind::Bluestein { inner, .. } => inner.n,
        }
    }

    /// Transform `x` (length `n`) in place, unnormalised. `scratch` is resized
    /// as needed and may be reused across calls.
    fn forward(&self, x: &mut [C], scratch: &mut Vec<C>) {
        debug_assert_eq!(x.len(), self.n);
        match &self.kind {
            PlanKind::Radix2(r) => r.forward(x),
            PlanKind::Bluestein {
                inner,
                chirp,
                kernel,
            } => {
                let m = inner.n;
                scratch.clear();
                scratch.resize(m, C::default());
                for k in 0..self.n {
                    scratch[k] = x[k].mul(chirp[k]);
                }
                inner.forward(scratch);
                // Inverse via conjugation: ifft(y) = conj(fft(conj(y))) / m.
                for (s, k) in scratch.iter_mut().zip(kernel) {
                    *s = s.mul(*k).conj();
                }
                inner.forward(scratch);
                let inv = 1.0 / m as f64;
                for k in 0..self.n {
                    let c = scratch[k].conj();
                    x[k] = C::new(c.re * inv, c.im * inv).mul(chirp[k]);
                }
            }
        }
    }
}

/// Transform every `n`-long row of `data` in place, rows in parallel.
fn rows_forward(data: &mut [C], n: usize) {
    let plan = Plan::new(n);
    let cap = plan.scratch_len();
    data.par_chunks_mut(n).for_each_init(
        || Vec::with_capacity(cap),
        |scratch, row| plan.forward(row, scratch),
    );
}

/// The unnormalised 2D DFT of a `w × h` row-major grid, returned **transposed**
/// (`out[u * h + v]` = frequency `(u, v)`, `u` along x).
fn dft2_transposed(mut data: Vec<C>, w: usize, h: usize) -> Vec<C> {
    rows_forward(&mut data, w);
    let mut t = vec![C::default(); w * h];
    t.par_chunks_mut(h).enumerate().for_each(|(u, col)| {
        for (v, c) in col.iter_mut().enumerate() {
            *c = data[v * w + u];
        }
    });
    drop(data);
    rows_forward(&mut t, h);
    t
}

/// The FFT result frame of `f`: `log10(1 + |F(u, v)|)` of the unnormalised 2D
/// DFT of its intensity (a colour frame's mean of R, G, B — the line profile's
/// rule), **centred** (zero frequency at pixel `(w/2, h/2)`, as `fftshift`
/// places it), one `f32` channel, the frame's size. A non-finite pixel counts
/// as the mean of the finite ones, so one NaN doesn't blank the spectrum.
pub fn fft_frame(f: &FrameData) -> FrameData {
    let [w, h] = f.size;
    let n = w * h;
    if n == 0 {
        return FrameData::new(f.size, 1, Samples::F32(Vec::new()));
    }
    let mut vals: Vec<f64> = (0..n)
        .into_par_iter()
        .map(|i| f.intensity_at(i % w, i / w) as f64)
        .collect();
    let (sum, cnt) = vals
        .iter()
        .filter(|v| v.is_finite())
        .fold((0.0, 0usize), |(s, c), v| (s + v, c + 1));
    if cnt < n {
        let fill = if cnt > 0 { sum / cnt as f64 } else { 0.0 };
        for v in vals.iter_mut().filter(|v| !v.is_finite()) {
            *v = fill;
        }
    }
    let data: Vec<C> = vals.into_iter().map(|v| C::new(v, 0.0)).collect();
    let t = dft2_transposed(data, w, h);
    let (hw, hh) = (w / 2, h / 2);
    let out: Vec<f32> = (0..n)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            // Undo the shift: output pixel (x, y) shows frequency (u, v).
            let u = (x + w - hw) % w;
            let v = (y + h - hh) % h;
            (1.0 + t[u * h + v].norm()).log10() as f32
        })
        .collect();
    FrameData::new(f.size, 1, Samples::F32(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(f: &FrameData) -> &[f32] {
        match &f.samples {
            Samples::F32(v) => v,
            _ => panic!("an FFT frame is f32"),
        }
    }

    fn naive(x: &[C]) -> Vec<C> {
        let n = x.len();
        (0..n)
            .map(|k| {
                x.iter().enumerate().fold(C::default(), |acc, (j, &v)| {
                    let w =
                        C::cis_neg(2.0 * std::f64::consts::PI * ((j * k) % n) as f64 / n as f64);
                    let p = v.mul(w);
                    C::new(acc.re + p.re, acc.im + p.im)
                })
            })
            .collect()
    }

    #[test]
    fn plan_matches_naive_dft() {
        for n in [1, 2, 3, 5, 8, 12, 17, 64, 100] {
            let x: Vec<C> = (0..n)
                .map(|i| C::new((i as f64 * 0.7).sin() + 0.3, (i as f64 * 1.3).cos()))
                .collect();
            let want = naive(&x);
            let mut got = x.clone();
            Plan::new(n).forward(&mut got, &mut Vec::new());
            for (a, b) in got.iter().zip(&want) {
                assert!(
                    (a.re - b.re).abs() < 1e-9 && (a.im - b.im).abs() < 1e-9,
                    "n={n}: {a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn spectrum_is_centred_and_finds_the_frequency() {
        // A cosine of 3 cycles along x over a 16 × 10 frame, plus a constant.
        let (w, h) = (16usize, 10usize);
        let px: Vec<f32> = (0..w * h)
            .map(|i| {
                let x = (i % w) as f64;
                (5.0 + (2.0 * std::f64::consts::PI * 3.0 * x / w as f64).cos()) as f32
            })
            .collect();
        let f = FrameData::new([w, h], 1, Samples::F32(px));
        let s = fft_frame(&f);
        assert_eq!((s.size, s.channels), ([w, h], 1));
        let at = |x: usize, y: usize| vals(&s)[y * w + x];
        let n = (w * h) as f32;
        // DC = sum = 5·n at the centre; the cosine's two peaks at ±3 along x,
        // n/2 each; everything else ~0.
        assert!((at(8, 5) - (1.0 + 5.0 * n).log10()).abs() < 1e-4);
        assert!((at(11, 5) - (1.0 + n / 2.0).log10()).abs() < 1e-4);
        assert!((at(5, 5) - (1.0 + n / 2.0).log10()).abs() < 1e-4);
        assert!(at(9, 5) < 1e-4 && at(8, 6) < 1e-4);
    }

    #[test]
    fn non_finite_pixels_take_the_mean() {
        let f = FrameData::new([4, 1], 1, Samples::F32(vec![2.0, f32::NAN, 2.0, 2.0]));
        let s = fft_frame(&f);
        // A constant 2 → only DC (8), at x = 2.
        let v = vals(&s);
        assert!((v[2] - 9f32.log10()).abs() < 1e-5);
        assert!(v[0] < 1e-5 && v[1] < 1e-5 && v[3] < 1e-5);
    }
}
