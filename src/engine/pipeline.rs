//! The inversion + editing pipeline.
//!
//! Model (the same one an enlarger + RA-4 paper implements, and the one
//! Negative Lab Pro / negadoctor approximate):
//!
//! 1. Scanner value → transmittance T (linear) → density D = -log10(T).
//! 2. Per channel, normalise density between the scene's deepest shadow
//!    (≈ film base + fog, i.e. the orange mask) and its brightest highlight.
//!    Doing this *per channel in log space* removes the orange mask and the
//!    differing contrast of the three dye layers in one step. The result `x`
//!    is a log-encoded scene value in roughly 0..1.
//! 3. White balance / exposure are additive offsets in that log domain —
//!    exactly like colour-filtration and exposure time on an enlarger.
//! 4. A sigmoid "paper" curve maps x to display values, followed by the
//!    tonal sliders and the gradation curves.
//! 5. Saturation/hue are a single 3×3 matrix.
//!
//! Steps 1–4 are per-channel functions of a 16-bit input value, so for colour
//! film they're baked into three 65536-entry LUTs. Rendering a pixel is three
//! table lookups and (optionally) a matrix multiply, which keeps slider
//! feedback well under a frame even for multi-megapixel previews.

use super::decode::LinearImage;
use super::params::{Analysis, CropRect, FilmType, LookParams};
use rayon::prelude::*;

const TONE_N: usize = 4096;
const X_MIN: f32 = -0.75;
const X_MAX: f32 = 1.75;

/// Log-domain scale of the temperature/tint sliders at ±100.
const TEMP_SCALE: f32 = 0.12;
const TINT_SCALE: f32 = 0.10;
/// Normalised-x shift per stop of exposure.
const EV_SCALE: f32 = 0.13;

/// Baseline applied underneath the sliders, so "everything at 0" already
/// looks right: half a stop brighter than the raw normalisation, and (for
/// colour negatives) slightly warm, like a typical lab print.
pub const BASE_EXPOSURE: f32 = 0.5;
pub const BASE_TEMPERATURE: f32 = 25.0;

/// Temperature baseline for a film type (B&W and slides stay neutral).
pub fn base_temperature(film: FilmType) -> f32 {
    if film == FilmType::ColorNegative {
        BASE_TEMPERATURE
    } else {
        0.0
    }
}

#[inline]
fn density_of(v: u16) -> f32 {
    -((v.max(1) as f32) / 65535.0).log10()
}

fn density_table() -> &'static [f32] {
    use std::sync::OnceLock;
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| (0..65536u32).map(|v| density_of(v as u16)).collect())
}

/// Default analysis area when no crop is set: skip borders, sprocket area and
/// the scanner holder, which would otherwise pollute the percentiles.
pub fn analysis_roi(crop: &CropRect) -> CropRect {
    let inset = if crop.is_full() { 0.07 } else { 0.05 };
    let c = crop.normalized();
    let iw = (c.x1 - c.x0) * inset;
    let ih = (c.y1 - c.y0) * inset;
    CropRect { x0: c.x0 + iw, y0: c.y0 + ih, x1: c.x1 - iw, y1: c.y1 - ih }
}

/// Measure per-channel shadow/highlight densities inside `roi`.
pub fn analyze(img: &LinearImage, roi: &CropRect, look: &LookParams, film_base: Option<[f32; 3]>) -> Analysis {
    // Robust end-point estimation:
    //  * rank pixels by total density (a luminance proxy that is immune to a
    //    single noisy channel),
    //  * take the densest / thinnest `clip` percent as the highlight / shadow
    //    reference patches,
    //  * average those patches in *linear* transmittance and only then convert
    //    to density. Averaging in linear space keeps the near-zero, heavily
    //    quantised values of a dense blue layer from exploding in log space.
    const BINS: usize = 4096;
    const SMAX: f32 = 12.0;
    let dt = density_table();
    let (rx, ry, rw, rh) = roi.to_pixels(img.width, img.height);
    let total = rw as usize * rh as usize;
    let step = ((total as f32 / 600_000.0).sqrt().ceil() as usize).max(1);
    let w = img.width as usize;
    let rows: Vec<usize> = (ry as usize..(ry + rh) as usize).step_by(step).collect();
    let xs = (rx as usize, (rx + rw) as usize);
    // Pixels with a channel at the scanner's noise floor or clipped white
    // carry no density information for that channel — leave them out.
    const FLOOR: u16 = 60; // ≈ 8-bit code 3 after linearisation
    const CEIL: u16 = 65200;
    let sbin = |p: &[u16]| -> usize {
        if p.iter().any(|&v| v < FLOOR || v > CEIL) {
            return usize::MAX;
        }
        let s = dt[p[0] as usize] + dt[p[1] as usize] + dt[p[2] as usize];
        ((s / SMAX) * BINS as f32).clamp(0.0, (BINS - 1) as f32) as usize
    };

    let hist = rows
        .par_iter()
        .fold(
            || vec![0u32; BINS],
            |mut h, &y| {
                let row = &img.data[y * w * 3..(y + 1) * w * 3];
                let mut x = xs.0;
                while x < xs.1 {
                    let b = sbin(&row[x * 3..x * 3 + 3]);
                    if b != usize::MAX {
                        h[b] += 1;
                    }
                    x += step;
                }
                h
            },
        )
        .reduce(|| vec![0u32; BINS], |mut a, b| {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
            a
        });
    let n: u64 = hist.iter().map(|&v| v as u64).sum();
    let bin_at = |p: f32| -> usize {
        let target = ((p / 100.0) * n as f32) as u64;
        let mut acc = 0u64;
        for (i, &v) in hist.iter().enumerate() {
            acc += v as u64;
            if acc > target {
                return i;
            }
        }
        BINS - 1
    };
    let cb = look.clip_black.clamp(0.01, 20.0);
    let cw = look.clip_white.clamp(0.01, 20.0);
    // thin = low density, dense = high density
    let positive = look.film == FilmType::Positive;
    let (thin_p, dense_p) = if positive { (cw, cb) } else { (cb, cw) };
    let thin_bin = bin_at(thin_p);
    let dense_bin = bin_at(100.0 - dense_p);

    let acc = rows
        .par_iter()
        .fold(
            || [0f64; 12],
            |mut a, &y| {
                let row = &img.data[y * w * 3..(y + 1) * w * 3];
                let mut x = xs.0;
                while x < xs.1 {
                    let p = &row[x * 3..x * 3 + 3];
                    let b = sbin(p);
                    if b == usize::MAX {
                        x += step;
                        continue;
                    }
                    if b <= thin_bin {
                        for c in 0..3 {
                            a[c] += p[c] as f64;
                        }
                        a[3] += 1.0;
                    }
                    if b >= dense_bin {
                        for c in 0..3 {
                            a[4 + c] += p[c] as f64;
                        }
                        a[7] += 1.0;
                    }
                    if b > thin_bin && b < dense_bin {
                        for c in 0..3 {
                            a[8 + c] += dt[p[c] as usize] as f64;
                        }
                        a[11] += 1.0;
                    }
                    x += step;
                }
                a
            },
        )
        .reduce(|| [0f64; 12], |mut a, b| {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
            a
        });
    let dens = |sum: f64, cnt: f64| -> f32 { -((sum / cnt.max(1.0) / 65535.0).max(1e-5) as f32).log10() };
    let mut thin = [0f32; 3];
    let mut dense = [0f32; 3];
    for c in 0..3 {
        thin[c] = dens(acc[c], acc[3]);
        dense[c] = dens(acc[4 + c], acc[7]);
    }
    if look.film == FilmType::BwNegative {
        let t = (thin[0] + thin[1] + thin[2]) / 3.0;
        let d = (dense[0] + dense[1] + dense[2]) / 3.0;
        thin = [t; 3];
        dense = [d; 3];
    }
    let (mut lo, mut hi) = (thin, dense);
    let mut mid = [0f32; 3];
    for c in 0..3 {
        mid[c] = (acc[8 + c] / acc[11].max(1.0)) as f32;
    }
    if look.film == FilmType::BwNegative {
        let m = (mid[0] + mid[1] + mid[2]) / 3.0;
        mid = [m; 3];
    }

    // With a measured film base, shadows are referenced to the base so they
    // stay neutral even when the frame has no true black.
    if let (Some(base), FilmType::ColorNegative) = (film_base, look.film) {
        let bd = base.map(|b| -(b.max(1e-5)).log10());
        let fog = (0..3).map(|c| lo[c] - bd[c]).fold(f32::INFINITY, f32::min).max(0.0);
        for c in 0..3 {
            lo[c] = bd[c] + fog;
        }
    }
    for c in 0..3 {
        if hi[c] - lo[c] < 0.05 {
            hi[c] = lo[c] + 0.05;
        }
    }
    Analysis { lo, hi, mid }
}

/// Compiled, ready-to-run pipeline for one set of parameters.
pub struct Pipeline {
    film: FilmType,
    /// Colour/slide: input u16 → display value, per channel (empty in thumb mode).
    lut: [Vec<f32>; 3],
    /// Normalised x → display value, per channel (B&W + direct thumbnail mode).
    tone: [Vec<f32>; 3],
    lo: [f32; 3],
    inv: [f32; 3],
    bw_lo: f32,
    bw_inv: f32,
    matrix: Option<[[f32; 3]; 3]>,
}

fn smooth_logistic(x: f32, k: f32, mid: f32) -> f32 {
    let l = |t: f32| 1.0 / (1.0 + (-k * (t - mid)).exp());
    let (a, b) = (l(0.0), l(1.0));
    (l(x) - a) / (b - a)
}

/// Normalised scene value → display value for one channel, before curves.
fn tone_fn(x: f32, look: &LookParams) -> f32 {
    let k = look.tone.slope() * 2f32.powf(look.contrast / 100.0);
    let mut y = smooth_logistic(x, k, 0.5).clamp(0.0, 1.0);

    // Whites / blacks: move the end points.
    let wp = 1.0 - look.whites / 100.0 * 0.25;
    let bp = -look.blacks / 100.0 * 0.12;
    y = ((y - bp) / (wp - bp)).clamp(0.0, 1.0);

    // Brightness: a mid-tone gamma. Unlike exposure (a shift in log space
    // that pushes highlights into clipping), the end points stay fixed.
    if look.brightness.abs() > 1e-4 {
        let g = 2f32.powf(-look.brightness / 100.0 * 0.8);
        y = y.powf(g);
    }

    // Highlights / shadows: weighted bumps that leave the end points fixed.
    let s = (look.shadows / 100.0).clamp(-1.0, 1.0) * 0.9;
    let h = (look.highlights / 100.0).clamp(-1.0, 1.0) * 0.9;
    let one = 1.0 - y;
    y += s * 1.8 * y * one * one;
    y += h * 1.8 * y * y * one;
    y.clamp(0.0, 1.0)
}

impl Pipeline {
    pub fn new(look: &LookParams, analysis: &Analysis) -> Self {
        Self::build(look, analysis, true)
    }

    /// Lightweight pipeline for thumbnails: skips building the 3 × 65,536 LUTs
    /// (768 KB) and samples the 4,096-entry tone curves directly per pixel.
    pub fn for_thumb(look: &LookParams, analysis: &Analysis) -> Self {
        Self::build(look, analysis, false)
    }

    fn build(look: &LookParams, analysis: &Analysis, build_u16_lut: bool) -> Self {
        let film = look.film;
        // White balance as log-domain filtration.
        let t = (look.temperature + base_temperature(look.film)) / 100.0 * TEMP_SCALE;
        let g = look.tint / 100.0 * TINT_SCALE;
        let ev = (look.exposure + BASE_EXPOSURE) * EV_SCALE;
        let offs = [t + ev, -g + ev, -t + ev];

        let master = look.curves.rgb.bake(TONE_N);
        let chan = [look.curves.r.bake(TONE_N), look.curves.g.bake(TONE_N), look.curves.b.bake(TONE_N)];
        let sample = |lut: &[f32], v: f32| -> f32 {
            let f = v.clamp(0.0, 1.0) * (TONE_N - 1) as f32;
            let i = f as usize;
            let j = (i + 1).min(TONE_N - 1);
            let t = f - i as f32;
            lut[i] * (1.0 - t) + lut[j] * t
        };

        // Tone tables over x ∈ [X_MIN, X_MAX].
        let tone: [Vec<f32>; 3] = std::array::from_fn(|c| {
            let map_i = |i: usize| {
                let x = X_MIN + (X_MAX - X_MIN) * i as f32 / (TONE_N - 1) as f32;
                let y = tone_fn(x + offs[c], look);
                sample(&chan[c], sample(&master, y))
            };
            if build_u16_lut {
                (0..TONE_N).into_par_iter().map(map_i).collect()
            } else {
                (0..TONE_N).map(map_i).collect()
            }
        });

        let ranges = channel_ranges(look, analysis);
        let inv = std::array::from_fn(|c| 1.0 / ranges[c].max(0.02));
        let dt = density_table();

        let lut: [Vec<f32>; 3] = if film == FilmType::BwNegative || !build_u16_lut {
            [Vec::new(), Vec::new(), Vec::new()]
        } else {
            std::array::from_fn(|c| {
                let inv_c = inv[c];
                let lo = analysis.lo[c];
                let tone = &tone[c];
                dt.par_iter()
                    .map(|&d| {
                        let mut x = (d - lo) * inv_c;
                        if film == FilmType::Positive {
                            x = 1.0 - x;
                        }
                        let f = ((x - X_MIN) / (X_MAX - X_MIN)).clamp(0.0, 1.0) * (TONE_N - 1) as f32;
                        let i = f as usize;
                        let j = (i + 1).min(TONE_N - 1);
                        let t = f - i as f32;
                        tone[i] * (1.0 - t) + tone[j] * t
                    })
                    .collect()
            })
        };

        let matrix = color_matrix(look);
        Self {
            film,
            lut,
            tone,
            lo: analysis.lo,
            inv,
            bw_lo: analysis.lo[0],
            bw_inv: 1.0 / (analysis.hi[0] - analysis.lo[0]).max(0.02),
            matrix,
        }
    }

    #[inline(always)]
    fn pixel(&self, p: &[u16], dt: &[f32]) -> [f32; 3] {
        let mut v = if self.film == FilmType::BwNegative {
            let d = (dt[p[0] as usize] + dt[p[1] as usize] + dt[p[2] as usize]) * (1.0 / 3.0);
            let x = (d - self.bw_lo) * self.bw_inv;
            let f = ((x - X_MIN) / (X_MAX - X_MIN)).clamp(0.0, 1.0) * (TONE_N - 1) as f32;
            let i = f as usize;
            [self.tone[0][i], self.tone[1][i], self.tone[2][i]]
        } else if !self.lut[0].is_empty() {
            [self.lut[0][p[0] as usize], self.lut[1][p[1] as usize], self.lut[2][p[2] as usize]]
        } else {
            let positive = self.film == FilmType::Positive;
            std::array::from_fn(|c| {
                let mut x = (dt[p[c] as usize] - self.lo[c]) * self.inv[c];
                if positive {
                    x = 1.0 - x;
                }
                let f = ((x - X_MIN) / (X_MAX - X_MIN)).clamp(0.0, 1.0) * (TONE_N - 1) as f32;
                let i = f as usize;
                self.tone[c][i]
            })
        };
        if let Some(m) = &self.matrix {
            let [r, g, b] = v;
            v = [
                m[0][0] * r + m[0][1] * g + m[0][2] * b,
                m[1][0] * r + m[1][1] * g + m[1][2] * b,
                m[2][0] * r + m[2][1] * g + m[2][2] * b,
            ];
        }
        v
    }

    /// Render a region of `img` into a BGRA8 buffer (GPU-ready), returning it.
    pub fn render_bgra8(&self, img: &LinearImage, region: (u32, u32, u32, u32)) -> Vec<u8> {
        let (rx, ry, rw, rh) = region;
        let w = img.width as usize;
        let dt = density_table();
        let mut out = vec![0u8; rw as usize * rh as usize * 4];
        if rw as usize * rh as usize <= 65_536 {
            for (y, row) in out.chunks_exact_mut(rw as usize * 4).enumerate() {
                let sy = ry as usize + y;
                let src = &img.data[(sy * w + rx as usize) * 3..(sy * w + (rx + rw) as usize) * 3];
                for (o, p) in row.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                    let v = self.pixel(p, dt);
                    o[0] = (v[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    o[1] = (v[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    o[2] = (v[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    o[3] = 255;
                }
            }
            return out;
        }
        out.par_chunks_mut(rw as usize * 4).enumerate().for_each(|(y, row)| {
            let sy = ry as usize + y;
            let src = &img.data[(sy * w + rx as usize) * 3..(sy * w + (rx + rw) as usize) * 3];
            for (o, p) in row.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                let v = self.pixel(p, dt);
                o[0] = (v[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                o[1] = (v[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                o[2] = (v[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                o[3] = 255;
            }
        });
        out
    }

    /// Render a region into BGRA8 and accumulate its per-channel RGB histogram
    /// in the same pass (avoids a second full-buffer read).
    pub fn render_bgra8_with_histogram(&self, img: &LinearImage, region: (u32, u32, u32, u32)) -> (Vec<u8>, [[u32; 256]; 3]) {
        let (rx, ry, rw, rh) = region;
        let w = img.width as usize;
        let dt = density_table();
        let mut out = vec![0u8; rw as usize * rh as usize * 4];
        let hist = out
            .par_chunks_mut(rw as usize * 4)
            .enumerate()
            .fold(
                || [[0u32; 256]; 3],
                |mut h, (y, row)| {
                    let sy = ry as usize + y;
                    let src = &img.data[(sy * w + rx as usize) * 3..(sy * w + (rx + rw) as usize) * 3];
                    for (o, p) in row.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                        let v = self.pixel(p, dt);
                        let r = (v[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        let g = (v[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        let b = (v[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        o[0] = b;
                        o[1] = g;
                        o[2] = r;
                        o[3] = 255;
                        h[0][r as usize] += 1;
                        h[1][g as usize] += 1;
                        h[2][b as usize] += 1;
                    }
                    h
                },
            )
            .reduce(
                || [[0u32; 256]; 3],
                |mut a, b| {
                    for c in 0..3 {
                        for i in 0..256 {
                            a[c][i] += b[c][i];
                        }
                    }
                    a
                },
            );
        (out, hist)
    }

    pub fn render_rgb8(&self, img: &LinearImage, region: (u32, u32, u32, u32)) -> Vec<u8> {
        let (rx, ry, rw, rh) = region;
        let w = img.width as usize;
        let dt = density_table();
        let mut out = vec![0u8; rw as usize * rh as usize * 3];
        out.par_chunks_mut(rw as usize * 3).enumerate().for_each(|(y, row)| {
            let sy = ry as usize + y;
            let src = &img.data[(sy * w + rx as usize) * 3..(sy * w + (rx + rw) as usize) * 3];
            for (o, p) in row.chunks_exact_mut(3).zip(src.chunks_exact(3)) {
                let v = self.pixel(p, dt);
                for c in 0..3 {
                    o[c] = (v[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
        });
        out
    }

    pub fn render_rgb16(&self, img: &LinearImage, region: (u32, u32, u32, u32)) -> Vec<u16> {
        let (rx, ry, rw, rh) = region;
        let w = img.width as usize;
        let dt = density_table();
        let mut out = vec![0u16; rw as usize * rh as usize * 3];
        out.par_chunks_mut(rw as usize * 3).enumerate().for_each(|(y, row)| {
            let sy = ry as usize + y;
            let src = &img.data[(sy * w + rx as usize) * 3..(sy * w + (rx + rw) as usize) * 3];
            for (o, p) in row.chunks_exact_mut(3).zip(src.chunks_exact(3)) {
                let v = self.pixel(p, dt);
                for c in 0..3 {
                    o[c] = (v[c].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                }
            }
        });
        out
    }

    /// Normalised (pre-tone) x values of a pixel — used by the neutral picker.
    pub fn normalized_x(look: &LookParams, analysis: &Analysis, p: [f32; 3]) -> [f32; 3] {
        let ranges = channel_ranges(look, analysis);
        std::array::from_fn(|c| {
            let d = -(p[c].max(1e-5)).log10();
            let x = (d - analysis.lo[c]) / ranges[c].max(0.02);
            if look.film == FilmType::Positive {
                1.0 - x
            } else {
                x
            }
        })
    }

    /// Temperature/tint slider values that make the pixel with normalised
    /// values `x` neutral (the slider sits on top of the film's baseline).
    pub fn neutralize(x: [f32; 3], film: FilmType) -> (f32, f32) {
        // Want x_c + off_c equal for all c. off = [T*ts, -G*gs, -T*ts] + const.
        let o = [-x[0], -x[1], -x[2]];
        let temp = (o[0] - o[2]) / (2.0 * TEMP_SCALE) * 100.0 - base_temperature(film);
        let common = (o[0] + o[2]) / 2.0;
        let tint = -(o[1] - common) / TINT_SCALE * 100.0;
        (temp.clamp(-100.0, 100.0), tint.clamp(-100.0, 100.0))
    }
}

/// Per-channel density span that maps to x = 0..1.
///
/// Two estimates are blended:
///  * highlight-referenced: the densest patch becomes neutral white;
///  * average-referenced ("grey world" in log space): the mean mid-tone
///    density becomes neutral, keeping the overall span of the first.
/// `auto_color` then fades between a common span (keep film colour) and the
/// per-channel result.
pub fn channel_ranges(look: &LookParams, a: &Analysis) -> [f32; 3] {
    let hl: [f32; 3] = std::array::from_fn(|c| (a.hi[c] - a.lo[c]).max(0.02));
    let g = (0..3).map(|c| (a.mid[c] - a.lo[c]) / hl[c]).sum::<f32>() / 3.0;
    let gw: [f32; 3] = std::array::from_fn(|c| {
        if g > 0.05 && a.mid[c] > a.lo[c] {
            (a.mid[c] - a.lo[c]) / g
        } else {
            hl[c]
        }
    });
    let w = look.balance.weight();
    let per: [f32; 3] = std::array::from_fn(|c| (hl[c].ln() * (1.0 - w) + gw[c].ln() * w).exp());
    let mean = per.iter().sum::<f32>() / 3.0;
    let ac = (look.auto_color / 100.0).clamp(0.0, 1.0);
    std::array::from_fn(|c| mean + (per[c] - mean) * ac)
}

/// Saturation + hue rotation as one matrix in display space.
fn color_matrix(look: &LookParams) -> Option<[[f32; 3]; 3]> {
    let sat = 1.0 + look.saturation / 100.0;
    let hue = look.hue / 100.0 * 60f32.to_radians();
    let bw = look.film == FilmType::BwNegative;
    if (sat - 1.0).abs() < 1e-4 && hue.abs() < 1e-5 || bw && hue.abs() < 1e-5 {
        return None;
    }
    let (s, c) = hue.sin_cos();
    let k = (1.0 - c) / 3.0;
    let q = (1.0f32 / 3.0).sqrt() * s;
    let h = [[c + k, k - q, k + q], [k + q, c + k, k - q], [k - q, k + q, c + k]];
    let l = [0.2126f32, 0.7152, 0.0722];
    let mut sm = [[0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            sm[i][j] = (1.0 - sat) * l[j] + if i == j { sat } else { 0.0 };
        }
    }
    let mut m = [[0f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] = (0..3).map(|k| sm[i][k] * h[k][j]).sum();
        }
    }
    Some(m)
}

/// Per-channel 256-bin histogram of a BGRA8 buffer (returned as R, G, B).
pub fn histogram_bgra(buf: &[u8]) -> [[u32; 256]; 3] {
    buf.par_chunks(4 * 4096)
        .fold(
            || [[0u32; 256]; 3],
            |mut h, chunk| {
                for p in chunk.chunks_exact(4) {
                    h[0][p[2] as usize] += 1;
                    h[1][p[1] as usize] += 1;
                    h[2][p[0] as usize] += 1;
                }
                h
            },
        )
        .reduce(
            || [[0u32; 256]; 3],
            |mut a, b| {
                for c in 0..3 {
                    for i in 0..256 {
                        a[c][i] += b[c][i];
                    }
                }
                a
            },
        )
}

/// Average linear value in a small box around a normalised point.
pub fn sample_linear(img: &LinearImage, nx: f32, ny: f32, radius: u32) -> [f32; 3] {
    let cx = (nx.clamp(0.0, 1.0) * (img.width - 1) as f32) as i64;
    let cy = (ny.clamp(0.0, 1.0) * (img.height - 1) as f32) as i64;
    let r = radius as i64;
    let mut acc = [0f64; 3];
    let mut n = 0f64;
    for y in (cy - r).max(0)..=(cy + r).min(img.height as i64 - 1) {
        for x in (cx - r).max(0)..=(cx + r).min(img.width as i64 - 1) {
            let i = (y as usize * img.width as usize + x as usize) * 3;
            for c in 0..3 {
                acc[c] += img.data[i + c] as f64;
            }
            n += 1.0;
        }
    }
    acc.map(|a| (a / n.max(1.0) / 65535.0) as f32)
}

/// Detect the exposed frame inside a scan that includes film rebate and/or
/// a holder / mask around it (flatbed holders, camera-scanning masks).
///
/// The reference densities come from the *centre* of the scan, which is
/// almost always picture: measured over the whole scan, a large holder would
/// itself become the "densest highlight" and stop being recognised as border.
/// Pixels much denser than the picture (opaque holder, its soft edge) or
/// thinner than its shadows (clear rebate, light leaks) count as border, and
/// rows/columns dominated by border are trimmed from each edge.
pub fn detect_frame(img: &LinearImage, look: &LookParams) -> CropRect {
    let centre = CropRect { x0: 0.25, y0: 0.25, x1: 0.75, y1: 0.75 };
    let analysis = analyze(img, &centre, look, None);
    let dt = density_table();
    let (w, h) = (img.width as usize, img.height as usize);
    let lo_sum: f32 = analysis.lo.iter().sum();
    let hi_sum: f32 = analysis.hi.iter().sum();
    let span = (hi_sum - lo_sum).max(0.1);
    let is_border = |s: f32| -> bool { s < lo_sum - 0.02 * span || s > hi_sum + 0.35 * span };
    // Single cache-friendly row-major pass computing per-row and per-column
    // border counts plus density mean/variance (to recognise flat opaque masks
    // whose black level sits slightly below hi_sum + 0.35 * span).
    let (row_stats, col_stats) = (0..h)
        .into_par_iter()
        .fold(
            || (Vec::new(), vec![(0u32, 0f64, 0f64); w]),
            |(mut rows, mut cols), y| {
                let r = &img.data[y * w * 3..(y + 1) * w * 3];
                let mut rc = 0u32;
                let (mut rsum, mut rsq) = (0f64, 0f64);
                for (x, p) in r.chunks_exact(3).enumerate() {
                    let s = dt[p[0] as usize] + dt[p[1] as usize] + dt[p[2] as usize];
                    let sd = s as f64;
                    rsum += sd;
                    rsq += sd * sd;
                    let c = &mut cols[x];
                    c.1 += sd;
                    c.2 += sd * sd;
                    if is_border(s) {
                        rc += 1;
                        c.0 += 1;
                    }
                }
                rows.push((y, rc, rsum, rsq));
                (rows, cols)
            },
        )
        .reduce(
            || (Vec::new(), vec![(0u32, 0f64, 0f64); w]),
            |(mut r1, mut c1), (r2, c2)| {
                r1.extend(r2);
                c1.iter_mut().zip(c2).for_each(|(a, b)| {
                    a.0 += b.0;
                    a.1 += b.1;
                    a.2 += b.2;
                });
                (r1, c1)
            },
        );
    let line_is_border = |cnt: u32, sum: f64, sq: f64, len: usize| -> bool {
        let n = (len as f64).max(1.0);
        if cnt as f32 / n as f32 > 0.45 {
            return true;
        }
        // Uniform opaque mask/holder (denser than picture highlights, flat).
        let mean = sum / n;
        let var = (sq / n - mean * mean).max(0.0);
        mean as f32 > hi_sum && (var.sqrt() as f32) < 0.08 * span
    };
    let mut row_border = vec![false; h];
    for (y, rc, rsum, rsq) in row_stats {
        row_border[y] = line_is_border(rc, rsum, rsq, w);
    }
    let col_border: Vec<bool> = col_stats
        .into_iter()
        .map(|(cc, csum, csq)| line_is_border(cc, csum, csq, h))
        .collect();
    // Walk inwards while the line is border. Camera scans can have a wide
    // surround, so up to 35% per side may go, but stop once we are firmly
    // inside the picture (allowing a small gap for the soft transition between
    // an opaque holder and the clear film rebate).
    let trim = |f: &[bool], rev: bool| -> usize {
        let len = f.len();
        let max = (len as f32 * 0.35) as usize;
        let gap_limit = (len / 40).max(12);
        let mut last = 0;
        let mut non_border_run = 0;
        for i in 0..max {
            let b = if rev { f[len - 1 - i] } else { f[i] };
            if b {
                last = i + 1;
                non_border_run = 0;
            } else {
                non_border_run += 1;
                if non_border_run > gap_limit {
                    break;
                }
            }
        }
        // small safety margin to swallow the soft edge of the rebate
        if last > 0 {
            (last + len / 200).min(max)
        } else {
            0
        }
    };
    let t = trim(&row_border, false);
    let b = trim(&row_border, true);
    let l = trim(&col_border, false);
    let r = trim(&col_border, true);
    CropRect {
        x0: l as f32 / w as f32,
        y0: t as f32 / h as f32,
        x1: 1.0 - r as f32 / w as f32,
        y1: 1.0 - b as f32 / h as f32,
    }
}
