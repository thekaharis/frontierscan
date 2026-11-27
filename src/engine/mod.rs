pub mod curve;
pub mod decode;
pub mod params;
pub mod pipeline;

use anyhow::{Context, Result};
use decode::LinearImage;
use params::{Analysis, EditParams};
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

/// Apply quarter-turn rotation and horizontal flip.
pub fn orient(img: &LinearImage, rotation: u8, flip: bool) -> LinearImage {
    let mut out = match rotation % 4 {
        0 => img.clone(),
        1 => decode::rotate90(img),
        2 => decode::rotate90(&decode::rotate90(img)),
        _ => decode::rotate90(&decode::rotate90(&decode::rotate90(img))),
    };
    if flip {
        out = decode::flip_h(&out);
    }
    out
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
    let img = orient(&full, params.rotation, params.flip);
    drop(full);
    let region = params.crop.to_pixels(img.width, img.height);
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
