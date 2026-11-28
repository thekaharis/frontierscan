//! Loading scans into a common linear-light 16-bit RGB buffer.
//!
//! Everything downstream works on *linear transmittance* (0..65535), because
//! film density is defined as `-log10(transmittance)`. JPEG/TIFF scans are
//! assumed to be sRGB-encoded (what virtually every scanner and camera writes)
//! and get linearised; Sony RAW (ARW/SRF/SR2) is developed without a gamma
//! curve so it is already linear.

use anyhow::{anyhow, Context, Result};
use image::{DynamicImage, ImageDecoder, ImageReader};
use rayon::prelude::*;
use std::path::Path;

/// Interleaved linear RGB, 16 bits per channel.
#[derive(Clone)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u16>,
}

impl LinearImage {
    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

pub const RAW_EXTENSIONS: &[&str] = &["arw", "srf", "sr2", "dng", "nef", "cr2", "cr3", "raf", "orf", "rw2"];
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "tif", "tiff", "png", "arw", "srf", "sr2", "dng", "nef", "cr2", "cr3", "raf", "orf", "rw2",
];

pub fn is_supported(path: &Path) -> bool {
    ext_of(path).map(|e| SUPPORTED_EXTENSIONS.contains(&e.as_str())).unwrap_or(false)
}

fn ext_of(path: &Path) -> Option<String> {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

pub fn load(path: &Path) -> Result<LinearImage> {
    let ext = ext_of(path).ok_or_else(|| anyhow!("file has no extension"))?;
    if RAW_EXTENSIONS.contains(&ext.as_str()) {
        load_raw(path)
    } else {
        load_raster(path)
    }
}

fn load_raster(path: &Path) -> Result<LinearImage> {
    let reader = ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).context("decoding image")?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let is_8bit = matches!(
        img,
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageLumaA8(_) | DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_)
    );
    let (width, height) = (img.width(), img.height());

    let data = if is_8bit {
        let lut: Vec<u16> = (0..256)
            .map(|i| (srgb_to_linear(i as f32 / 255.0) * 65535.0).round() as u16)
            .collect();
        let rgb = img.into_rgb8();
        let mut out = vec![0u16; rgb.as_raw().len()];
        out.par_chunks_mut(1 << 16)
            .zip(rgb.as_raw().par_chunks(1 << 16))
            .for_each(|(o, i)| o.iter_mut().zip(i).for_each(|(o, &v)| *o = lut[v as usize]));
        out
    } else {
        let lut: Vec<u16> = (0..65536)
            .map(|i| (srgb_to_linear(i as f32 / 65535.0) * 65535.0).round() as u16)
            .collect();
        let mut rgb = img.into_rgb16().into_raw();
        rgb.par_iter_mut().for_each(|v| *v = lut[*v as usize]);
        rgb
    };
    Ok(LinearImage { width, height, data })
}

fn load_raw(path: &Path) -> Result<LinearImage> {
    use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
    let raw = rawler::decode_file(path).map_err(|e| anyhow!("RAW decode failed: {e}"))?;
    // Develop to linear camera->sRGB primaries, no output gamma.
    let dev = RawDevelop::new_with(&[
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ]);
    let inter = dev.develop_intermediate(&raw).map_err(|e| anyhow!("RAW develop failed: {e}"))?;
    let (w, h) = (inter.dim().w as u32, inter.dim().h as u32);
    let data: Vec<u16> = match inter {
        Intermediate::ThreeColor(px) => px
            .data
            .par_iter()
            .flat_map_iter(|p| p.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16))
            .collect(),
        Intermediate::Monochrome(px) => px
            .data
            .par_iter()
            .flat_map_iter(|&v| {
                let q = (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
                [q, q, q]
            })
            .collect(),
        Intermediate::FourColor(px) => px
            .data
            .par_iter()
            .flat_map_iter(|p| {
                let g = 0.5 * (p[1] + p[3]);
                [p[0], g, p[2]].map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16)
            })
            .collect(),
    };
    let mut img = LinearImage { width: w, height: h, data };
    // Apply EXIF orientation reported by the raw container.
    img = apply_raw_orientation(img, raw.orientation);
    Ok(img)
}

fn apply_raw_orientation(img: LinearImage, o: rawler::Orientation) -> LinearImage {
    use rawler::Orientation as O;
    match o {
        O::Rotate90 => rotate90(&img),
        O::Rotate180 => rotate180(&img),
        O::Rotate270 => rotate270(&img),
        _ => img,
    }
}

/// Clockwise 90° rotation.
pub fn rotate90(img: &LinearImage) -> LinearImage {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = vec![0u16; img.data.len()];
    // new width = h, new height = w ; dst(x', y') = src(x = y', y = h-1-x')
    out.par_chunks_mut(h * 3).enumerate().for_each(|(ny, row)| {
        for nx in 0..h {
            let sx = ny;
            let sy = h - 1 - nx;
            let s = (sy * w + sx) * 3;
            row[nx * 3..nx * 3 + 3].copy_from_slice(&img.data[s..s + 3]);
        }
    });
    LinearImage { width: h as u32, height: w as u32, data: out }
}

/// 180° rotation in a single pass.
pub fn rotate180(img: &LinearImage) -> LinearImage {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = vec![0u16; img.data.len()];
    out.par_chunks_mut(w * 3).enumerate().for_each(|(ny, row)| {
        let src_row = &img.data[(h - 1 - ny) * w * 3..(h - ny) * w * 3];
        for nx in 0..w {
            let s = (w - 1 - nx) * 3;
            row[nx * 3..nx * 3 + 3].copy_from_slice(&src_row[s..s + 3]);
        }
    });
    LinearImage { width: img.width, height: img.height, data: out }
}

/// Clockwise 270° (90° CCW) rotation in a single pass.
pub fn rotate270(img: &LinearImage) -> LinearImage {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut out = vec![0u16; img.data.len()];
    // new width = h, new height = w ; dst(x', y') = src(x = w-1-y', y = x')
    out.par_chunks_mut(h * 3).enumerate().for_each(|(ny, row)| {
        let sx = w - 1 - ny;
        for nx in 0..h {
            let s = (nx * w + sx) * 3;
            row[nx * 3..nx * 3 + 3].copy_from_slice(&img.data[s..s + 3]);
        }
    });
    LinearImage { width: h as u32, height: w as u32, data: out }
}

pub fn flip_h(img: &LinearImage) -> LinearImage {
    let w = img.width as usize;
    let mut out = img.data.clone();
    out.par_chunks_mut(w * 3).for_each(|row| {
        for x in 0..w / 2 {
            for c in 0..3 {
                row.swap(x * 3 + c, (w - 1 - x) * 3 + c);
            }
        }
    });
    LinearImage { width: img.width, height: img.height, data: out }
}

/// Flip horizontally in place (avoids an extra full-image clone after rotating).
pub fn flip_h_in_place(img: &mut LinearImage) {
    let w = img.width as usize;
    img.data.par_chunks_mut(w * 3).for_each(|row| {
        for x in 0..w / 2 {
            for c in 0..3 {
                row.swap(x * 3 + c, (w - 1 - x) * 3 + c);
            }
        }
    });
}

/// Area-average downscale so the long edge is at most `max_edge`.
pub fn downscale(img: &LinearImage, max_edge: u32) -> LinearImage {
    let long = img.width.max(img.height);
    if long <= max_edge {
        return img.clone();
    }
    let scale = max_edge as f64 / long as f64;
    let nw = ((img.width as f64 * scale).round() as usize).max(1);
    let nh = ((img.height as f64 * scale).round() as usize).max(1);
    let (w, h) = (img.width as usize, img.height as usize);
    let fx = w as f64 / nw as f64;
    let fy = h as f64 / nh as f64;
    let mut out = vec![0u16; nw * nh * 3];
    out.par_chunks_mut(nw * 3).enumerate().for_each(|(oy, row)| {
        let y0 = (oy as f64 * fy) as usize;
        let y1 = (((oy + 1) as f64 * fy) as usize).clamp(y0 + 1, h);
        for ox in 0..nw {
            let x0 = (ox as f64 * fx) as usize;
            let x1 = (((ox + 1) as f64 * fx) as usize).clamp(x0 + 1, w);
            let mut acc = [0u64; 3];
            for y in y0..y1 {
                let base = (y * w) * 3;
                for x in x0..x1 {
                    let i = base + x * 3;
                    acc[0] += img.data[i] as u64;
                    acc[1] += img.data[i + 1] as u64;
                    acc[2] += img.data[i + 2] as u64;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            for c in 0..3 {
                row[ox * 3 + c] = (acc[c] / n) as u16;
            }
        }
    });
    LinearImage { width: nw as u32, height: nh as u32, data: out }
}
