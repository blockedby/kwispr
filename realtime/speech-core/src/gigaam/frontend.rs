//! 64x5 mixed-radix FFT power spectrum with the torchaudio periodic Hann window and HTK
//! filterbank. Precision (f32 or f64) of every operation follows the Java engine.

use std::f64::consts::PI;

pub(super) const FFT: usize = 320;
pub(super) const HOP: usize = 160;
pub(super) const MELS: usize = 64;
pub(super) const BINS: usize = 161;

pub(super) struct Frontend {
    window: Vec<f32>,
    bank: Vec<f32>,
    cos64: [f64; 32],
    sin64: [f64; 32],
    tw320: [[(f64, f64); 64]; 5],
    tw5: [[(f64, f64); 5]; 5],
    re: [[f64; 64]; 5],
    im: [[f64; 64]; 5],
}

fn twiddle(angle: f64) -> (f64, f64) {
    (angle.cos(), angle.sin())
}

impl Frontend {
    pub fn new(window: Vec<f32>, bank: Vec<f32>) -> Self {
        let angle64 = |i: usize| -2.0 * PI * i as f64 / 64.0;
        Self {
            window,
            bank,
            cos64: std::array::from_fn(|i| angle64(i).cos()),
            sin64: std::array::from_fn(|i| angle64(i).sin()),
            tw320: std::array::from_fn(|r| {
                std::array::from_fn(|k| twiddle(-2.0 * PI * r as f64 * k as f64 / FFT as f64))
            }),
            tw5: std::array::from_fn(|r| {
                std::array::from_fn(|k| twiddle(-2.0 * PI * r as f64 * k as f64 / 5.0))
            }),
            re: [[0.0; 64]; 5],
            im: [[0.0; 64]; 5],
        }
    }

    /// Features of the frame starting at `x[0]`; `x` holds at least `FFT` samples.
    pub fn mel(&mut self, x: &[f32]) -> [f32; MELS] {
        for r in 0..5 {
            let (re, im) = (&mut self.re[r], &mut self.im[r]);
            for m in 0..64 {
                let index = 5 * m + r;
                let reversed = ((m as u32).reverse_bits() >> 26) as usize;
                re[reversed] = f64::from(x[index] * self.window[index]);
                im[reversed] = 0.0;
            }
            let mut len = 2;
            while len <= 64 {
                let (half, step) = (len >> 1, 64 / len);
                for i in (0..64).step_by(len) {
                    for j in 0..half {
                        let (wr, wi) = (self.cos64[j * step], self.sin64[j * step]);
                        let (u, v) = (i + j, i + j + half);
                        let tr = re[v] * wr - im[v] * wi;
                        let ti = re[v] * wi + im[v] * wr;
                        re[v] = re[u] - tr;
                        im[v] = im[u] - ti;
                        re[u] += tr;
                        im[u] += ti;
                    }
                }
                len <<= 1;
            }
        }
        let mut powers = [0.0f32; BINS];
        for (k, power) in powers.iter_mut().enumerate() {
            let (k1, k2) = (k & 63, k >> 6);
            let (mut sr, mut si) = (self.re[0][k1], self.im[0][k1]);
            for r in 1..5 {
                let (xr, xi) = (self.re[r][k1], self.im[r][k1]);
                let (wr, wi) = self.tw320[r][k1];
                let (tr, ti) = (xr * wr - xi * wi, xr * wi + xi * wr);
                let (pr, pi) = self.tw5[r][k2];
                sr += tr * pr - ti * pi;
                si += tr * pi + ti * pr;
            }
            *power = (sr * sr + si * si) as f32;
        }
        std::array::from_fn(|m| {
            let mut sum = 0.0f32;
            for k in 0..BINS {
                sum += powers[k] * self.bank[k * MELS + m];
            }
            f64::from(sum.clamp(1e-9, 1e9)).ln() as f32
        })
    }
}
