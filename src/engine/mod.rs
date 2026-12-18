pub mod curve;
pub mod decode;
pub mod params;
pub mod pipeline;

use anyhow::{Context, Result};
use decode::LinearImage;
use params::{Analysis, CropRect, EditParams};
use pipeline::Pipeline;
use std::path::{Path, PathBuf};

/// Long edge of the interactive preview proxy.
pub const PROXY_EDGE: u32 = 2400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg { quality: u8 },
    Tiff8,
    Tiff16,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Jpeg { .. } => "jpg",
            _ => "tif",
        }
    }
}

/// Apply quarter-turn rotation and horizontal flip in a single pass.
pub fn orient(img: &LinearImage, rotation: u8, flip: bool) -> LinearImage {
    let mut out = match rotation % 4 {
        0 => return if flip { decode::flip_h(img) } else { img.clone() },
        1 => decode::rotate90(img),
        2 => decode::rotate180(img),
        _ => decode::rotate270(img),
    };
    if flip {
        decode::flip_h_in_place(&mut out);
    }
    out
}

/// Rotate by `degrees` (clockwise) about the centre, keeping the canvas
/// size. Uncovered corners become 65535 (clear film): they read as black in a
/// negative, and analysis ignores clipped values.
pub fn straighten(img: &LinearImage, degrees: f32) -> LinearImage {
    if degrees.abs() < 1e-4 {
        return img.clone();
    }
    straighten_region(img, degrees, (0, 0, img.width, img.height))
}

/// Rotate only `region` `(rx, ry, rw, rh)` of `img` about `img`'s centre.
/// Returns an `rw`×`rh` image (used by full-res export to skip warping pixels
/// outside the crop).
pub fn straighten_region(img: &LinearImage, degrees: f32, region: (u32, u32, u32, u32)) -> LinearImage {
    use rayon::prelude::*;
    let (w, h) = (img.width as usize, img.height as usize);
    let (rx, ry, rw, rh) = (region.0 as usize, region.1 as usize, region.2 as usize, region.3 as usize);
    if w == 0 || h == 0 || rw == 0 || rh == 0 {
        return LinearImage { width: region.2, height: region.3, data: Vec::new() };
    }
    let (s, c) = (degrees as f64).to_radians().sin_cos();
    let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
    let (wf, hf) = (w as f64 - 0.5, h as f64 - 0.5);
    let row_stride = w * 3;
    let mut data = vec![0u16; rw * rh * 3];
    data.par_chunks_mut(rw * 3).enumerate().for_each(|(dy, row)| {
        let qy = (ry + dy) as f64 + 0.5 - cy;
        let qx0 = rx as f64 + 0.5 - cx;
        // source = R(-θ)·q, stepped in f64 so cropped regions match full
        // straighten bit-for-bit with zero accumulated drift.
        let mut sx = c * qx0 + s * qy + cx - 0.5;
        let mut sy = -s * qx0 + c * qy + cy - 0.5;
        for o in row.chunks_exact_mut(3) {
            if sx < -0.5 || sy < -0.5 || sx > wf || sy > hf {
                o.copy_from_slice(&[65535; 3]);
            } else {
                let x0f = sx.floor().max(0.0);
                let y0f = sy.floor().max(0.0);
                let fx = (sx - x0f).clamp(0.0, 1.0) as f32;
                let fy = (sy - y0f).clamp(0.0, 1.0) as f32;
                let (x0, y0) = (x0f as usize, y0f as usize);
                let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
                let r0 = &img.data[y0 * row_stride..];
                let r1 = &img.data[y1 * row_stride..];
                let (i0, i1) = (x0 * 3, x1 * 3);
                let (ifx, ify) = (1.0 - fx, 1.0 - fy);
                let (w00, w10, w01, w11) = (ifx * ify, fx * ify, ifx * fy, fx * fy);
                for k in 0..3 {
                    let v = r0[i0 + k] as f32 * w00
                        + r0[i1 + k] as f32 * w10
                        + r1[i0 + k] as f32 * w01
                        + r1[i1 + k] as f32 * w11;
                    o[k] = (v + 0.5) as u16;
                }
            }
            sx += c;
            sy -= s;
        }
    });
    LinearImage { width: region.2, height: region.3, data }
}

/// Quarter turns, flip and fine angle — the geometry every view starts from.
pub fn geometry(img: &LinearImage, rotation: u8, flip: bool, angle: f32) -> LinearImage {
    let o = orient(img, rotation, flip);
    if angle.abs() < 1e-4 {
        o
    } else {
        straighten(&o, angle)
    }
}

/// Shrink `crop` (normalised, on a `w`×`h` canvas rotated by `degrees`) until
/// it lies entirely inside the rotated picture. It keeps its aspect ratio and
/// moves towards the centre only as far as needed.
pub fn fit_crop(crop: CropRect, degrees: f32, w: u32, h: u32) -> CropRect {
    let crop = crop.normalized();
    if degrees.abs() < 1e-4 || w < 4 || h < 4 {
        return crop;
    }
    let (wf, hf) = (w as f32, h as f32);
    let (lim_x, lim_y) = (wf / 2.0 - 1.0, hf / 2.0 - 1.0);
    let (s, c) = degrees.to_radians().sin_cos();
    // Scaling both offset-from-centre and half-size by k scales every corner's
    // rotated (sx, sy) linearly by k, so the exact maximum k is closed-form.
    let mut k = 1.0f32;
    for (nx, ny) in [(crop.x0, crop.y0), (crop.x1, crop.y0), (crop.x0, crop.y1), (crop.x1, crop.y1)] {
        let (qx, qy) = ((nx - 0.5) * wf, (ny - 0.5) * hf);
        let sx = (c * qx + s * qy).abs();
        let sy = (-s * qx + c * qy).abs();
        if sx > lim_x {
            k = k.min(lim_x / sx);
        }
        if sy > lim_y {
            k = k.min(lim_y / sy);
        }
    }
    if k >= 1.0 {
        return crop;
    }
    // Tiny epsilon guards against f32 rounding pushing a corner 1 ULP past lim.
    let k = (k * (1.0 - 1e-5)).max(0.0);
    let (mx, my) = ((crop.x0 + crop.x1) / 2.0, (crop.y0 + crop.y1) / 2.0);
    let (mx, my) = (0.5 + (mx - 0.5) * k, 0.5 + (my - 0.5) * k);
    let (hw, hh) = ((crop.x1 - crop.x0) / 2.0 * k, (crop.y1 - crop.y0) / 2.0 * k);
    CropRect { x0: mx - hw, y0: my - hh, x1: mx + hw, y1: my + hh }
}

/// Analysis for a frame: locked roll analysis, or measured on the proxy.
pub fn analysis_for(proxy_oriented: &LinearImage, params: &EditParams) -> Analysis {
    params.locked_analysis.unwrap_or_else(|| {
        let roi = pipeline::analysis_roi(&params.crop);
        pipeline::analyze(proxy_oriented, &roi, &params.look, params.film_base)
    })
}

/// Full-resolution export. `analysis` should be the one used for the preview
/// so the file matches what was on screen.
pub fn export(src_path: &Path, params: &EditParams, analysis: &Analysis, out: &Path, fmt: ExportFormat) -> Result<()> {
    let full = decode::load(src_path)?;
    let oriented = if params.rotation % 4 == 0 && !params.flip {
        full
    } else {
        let o = orient(&full, params.rotation, params.flip);
        drop(full);
        o
    };
    let mut region = params.crop.to_pixels(oriented.width, oriented.height);
    let img = if params.angle.abs() < 1e-4 {
        oriented
    } else {
        let warped = straighten_region(&oriented, params.angle, region);
        drop(oriented);
        region = (0, 0, warped.width, warped.height);
        warped
    };
    let pipe = Pipeline::new(&params.look, analysis);
    let (w, h) = (region.2, region.3);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    match fmt {
        ExportFormat::Jpeg { quality } => {
            let buf = pipe.render_rgb8(&img, region);
            let file = std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?;
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), quality);
            enc.encode(&buf, w, h, image::ExtendedColorType::Rgb8)?;
        }
        ExportFormat::Tiff8 => {
            let buf = pipe.render_rgb8(&img, region);
            image::RgbImage::from_raw(w, h, buf).unwrap().save_with_format(out, image::ImageFormat::Tiff)?;
        }
        ExportFormat::Tiff16 => {
            let buf = pipe.render_rgb16(&img, region);
            image::ImageBuffer::<image::Rgb<u16>, _>::from_raw(w, h, buf)
                .unwrap()
                .save_with_format(out, image::ImageFormat::Tiff)?;
        }
    }
    Ok(())
}

/// `<dir>/<stem>_positive.<ext>`
pub fn default_export_path(src: &Path, dir: Option<&Path>, fmt: ExportFormat) -> PathBuf {
    let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "scan".into());
    let dir = dir.map(Path::to_path_buf).or_else(|| src.parent().map(Path::to_path_buf)).unwrap_or_default();
    dir.join(format!("{stem}_positive.{}", fmt.extension()))
}

pub fn profiles_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("FrontierScan").join("profiles")
}

pub fn load_profiles() -> Vec<params::Profile> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(profiles_dir()) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "json") {
                if let Ok(s) = std::fs::read_to_string(e.path()) {
                    if let Ok(p) = serde_json::from_str::<params::Profile>(&s) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn save_profile(p: &params::Profile) -> Result<PathBuf> {
    let dir = profiles_dir();
    std::fs::create_dir_all(&dir)?;
    let safe: String = p.name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    let path = dir.join(format!("{}.json", safe.trim()));
    std::fs::write(&path, serde_json::to_string_pretty(p)?)?;
    Ok(path)
}

pub fn delete_profile(name: &str) {
    if let Ok(rd) = std::fs::read_dir(profiles_dir()) {
        for e in rd.flatten() {
            if let Ok(s) = std::fs::read_to_string(e.path()) {
                if let Ok(p) = serde_json::from_str::<params::Profile>(&s) {
                    if p.name == name {
                        std::fs::remove_file(e.path()).ok();
                    }
                }
            }
        }
    }
}
