//! Per-frame document state and the background loading step.

use crate::engine::{self, decode, decode::LinearImage, params::*, pipeline::Pipeline};
use anyhow::Result;
use gpui::RenderImage;
use smallvec::smallvec;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Long edge of filmstrip thumbnails.
pub const THUMB_EDGE: u32 = 240;

pub struct LoadedData {
    pub proxy: LinearImage,
    pub thumb_src: LinearImage,
    pub full_size: (u32, u32),
}

/// Runs on a background thread.
pub fn load_data(path: &Path) -> Result<LoadedData> {
    let full = decode::load(path)?;
    let full_size = (full.width, full.height);
    let proxy = decode::downscale(&full, engine::PROXY_EDGE);
    drop(full);
    let thumb_src = decode::downscale(&proxy, THUMB_EDGE);
    Ok(LoadedData { proxy, thumb_src, full_size })
}

pub struct Frame {
    /// Stable identity within the session (assigned when added to the strip).
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    pub full_size: (u32, u32),
    base_proxy: Arc<LinearImage>,
    base_thumb: Arc<LinearImage>,
    /// Quarter-turn + flip cache so fine-angle scrubbing doesn't re-run orient().
    oriented_proxy: Arc<LinearImage>,
    oriented_key: (u8, bool),
    /// Proxy with the current rotation, flip & fine angle applied.
    pub proxy: Arc<LinearImage>,
    proxy_key: (u8, bool, u32),
    /// Thumbnail source with rotation, flip & fine angle applied (updated lazily).
    pub thumb_src: Arc<LinearImage>,
    thumb_key: (u8, bool, u32),
    pub params: EditParams,
    pub analysis: Analysis,
    analysis_key: Option<String>,
    pub thumb: Option<Arc<RenderImage>>,
    pub undo: Vec<EditParams>,
    pub redo: Vec<EditParams>,
}

impl Frame {
    fn from_loaded(path: PathBuf, data: LoadedData, params: EditParams) -> Self {
        let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let base_proxy = Arc::new(data.proxy);
        let base_thumb = Arc::new(data.thumb_src);
        Self {
            id: 0,
            path,
            name,
            full_size: data.full_size,
            oriented_proxy: base_proxy.clone(),
            oriented_key: (0, false),
            proxy: base_proxy.clone(),
            proxy_key: (0, false, 0f32.to_bits()),
            thumb_src: base_thumb.clone(),
            thumb_key: (0, false, 0f32.to_bits()),
            base_proxy,
            base_thumb,
            params,
            analysis: Analysis::default(),
            analysis_key: None,
            thumb: None,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn new(path: PathBuf, data: LoadedData, look: LookParams) -> Self {
        let mut f = Self::from_loaded(path, data, EditParams { look, ..Default::default() });
        // Default to landscape: portrait scans are turned 90° counter-clockwise
        // (film scanners typically write landscape frames with the top on the
        // right). Undo / the rotate buttons restore a genuine portrait frame.
        if f.base_proxy.height > f.base_proxy.width {
            f.params.rotation = 3;
        }
        f.ensure_oriented();
        // Trim rebate & holder automatically on import.
        let crop = engine::pipeline::detect_frame(&f.proxy, &f.params.look);
        if !crop.is_full() {
            f.params.crop = crop;
        }
        f.update_analysis();
        f
    }

    /// A frame from a catalogue: its saved settings are used as they are
    /// (no landscape default, no auto-crop).
    pub fn restore(path: PathBuf, data: LoadedData, params: EditParams) -> Self {
        let mut f = Self::from_loaded(path, data, params);
        f.update_analysis();
        f
    }

    pub fn ensure_oriented(&mut self) {
        let rot = self.params.rotation % 4;
        let flip = self.params.flip;
        let angle = self.params.angle;
        let okey = (rot, flip);
        if okey != self.oriented_key {
            self.oriented_proxy = if okey == (0, false) {
                self.base_proxy.clone()
            } else {
                Arc::new(engine::orient(&self.base_proxy, rot, flip))
            };
            self.oriented_key = okey;
        }
        let pkey = (rot, flip, angle.to_bits());
        if pkey != self.proxy_key {
            self.proxy = if angle.abs() < 1e-4 {
                self.oriented_proxy.clone()
            } else {
                Arc::new(engine::straighten(&self.oriented_proxy, angle))
            };
            self.proxy_key = pkey;
        }
    }

    fn ensure_thumb_oriented(&mut self) {
        let rot = self.params.rotation % 4;
        let flip = self.params.flip;
        let angle = self.params.angle;
        let tkey = (rot, flip, angle.to_bits());
        if tkey != self.thumb_key {
            self.thumb_src = if rot == 0 && !flip && angle.abs() < 1e-4 {
                self.base_thumb.clone()
            } else {
                Arc::new(engine::geometry(&self.base_thumb, rot, flip, angle))
            };
            self.thumb_key = tkey;
        }
    }

    /// Recompute analysis only when something it depends on changed.
    pub fn update_analysis(&mut self) {
        self.ensure_oriented();
        let p = &self.params;
        let key = format!(
            "{:?}|{:?}|{}|{}|{:?}|{:?}|{}|{}|{}",
            p.look.film, p.crop, p.look.clip_black, p.look.clip_white, p.film_base, p.locked_analysis, p.rotation, p.flip, p.angle
        );
        if self.analysis_key.as_deref() != Some(key.as_str()) {
            self.analysis = engine::analysis_for(&self.proxy, &self.params);
            self.analysis_key = Some(key);
        }
    }

    pub fn render_thumb(&mut self) -> Option<Arc<RenderImage>> {
        self.update_analysis();
        self.render_thumb_cached_analysis()
    }

    /// Re-render the thumbnail without re-orienting the 2400 px proxy or
    /// re-running density analysis (safe when only orientation/look changed).
    pub fn render_thumb_cached_analysis(&mut self) -> Option<Arc<RenderImage>> {
        self.ensure_thumb_oriented();
        let pipe = Pipeline::for_thumb(&self.params.look, &self.analysis);
        let region = self.params.crop.to_pixels(self.thumb_src.width, self.thumb_src.height);
        let buf = pipe.render_bgra8(&self.thumb_src, region);
        self.thumb.replace(bgra_to_render_image(buf, region.2, region.3))
    }
}

pub fn bgra_to_render_image(buf: Vec<u8>, w: u32, h: u32) -> Arc<RenderImage> {
    let img = image::RgbaImage::from_raw(w, h, buf).expect("buffer size");
    Arc::new(RenderImage::new(smallvec![image::Frame::new(img)]))
}

/// Raw negative as it was scanned (for the before/after toggle).
pub fn render_negative(img: &LinearImage, region: (u32, u32, u32, u32)) -> Vec<u8> {
    use rayon::prelude::*;
    use std::sync::OnceLock;
    static LUT: OnceLock<Vec<u8>> = OnceLock::new();
    let lut = LUT.get_or_init(|| {
        (0..65536u32).map(|v| (decode::linear_to_srgb(v as f32 / 65535.0) * 255.0 + 0.5) as u8).collect()
    });
    let (rx, ry, rw, rh) = region;
    let w = img.width as usize;
    let mut out = vec![0u8; rw as usize * rh as usize * 4];
    out.par_chunks_mut(rw as usize * 4).enumerate().for_each(|(y, row)| {
        let sy = ry as usize + y;
        let src = &img.data[(sy * w + rx as usize) * 3..(sy * w + (rx + rw) as usize) * 3];
        for (o, p) in row.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
            o[0] = lut[p[2] as usize];
            o[1] = lut[p[1] as usize];
            o[2] = lut[p[0] as usize];
            o[3] = 255;
        }
    });
    out
}
