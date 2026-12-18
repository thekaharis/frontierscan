//! The editor window.

use super::controls::SliderId;
use super::state::{self, Frame};
use super::theme as t;
use crate::engine::curve::Curve;
use crate::engine::{
    self,
    params::*,
    pipeline::{self, Pipeline},
    ExportFormat,
};
use gpui::{
    actions, canvas, div, point, prelude::*, px, quad, size, App, BorderStyle, Bounds, ContentMask, Context, Corners,
    CursorStyle, DispatchPhase, ElementId, Entity, ExternalPaths, FocusHandle, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathPromptOptions, Pixels, Point, RenderImage,
    ScrollWheelEvent, SharedString, Window,
};
#[path = "strip.rs"]
mod strip;
use strip::*;
#[path = "catalog_ui.rs"]
mod catalog_ui;
#[path = "update_ui.rs"]
mod update_ui;
use super::text_edit::TextEdit;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

actions!(
    frontierscan,
    [
        Open,
        Export,
        ExportAll,
        Undo,
        Redo,
        CopySettings,
        PasteSettings,
        SyncAll,
        ToggleBefore,
        ZoomIn,
        ZoomOut,
        ZoomFit,
        RotateLeft,
        RotateRight,
        SaveCatalogue,
        SaveCatalogueAs,
        CheckForUpdates,
        Quit
    ]
);

fn f(p: Pixels) -> f32 {
    f32::from(p)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    None,
    Crop,
    PickBase,
    PickNeutral,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CropHandle {
    New,
    Move,
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    Slider(SliderId),
    CurvePoint(usize),
    Pan { start: Point<Pixels>, pan: (f32, f32) },
    Crop { handle: CropHandle, start: (f32, f32), orig: CropRect },
    /// Drawing a horizon line (normalised image coordinates).
    Horizon { start: (f32, f32) },
    /// Selecting text with the mouse held down.
    TextSelect(Field),
}

/// Where a text field's line was painted, for mapping clicks to the caret
/// and detecting clicks outside the field.
struct FieldGeom {
    line: gpui::ShapedLine,
    /// Outer hit box of the text field (including padding/border).
    bounds: Bounds<Pixels>,
    /// Window x of the text's start (after scrolling).
    text_x: f32,
    scroll: f32,
    /// False when the field shows its placeholder.
    is_text: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BeforeKey {
    frame_id: FrameId,
    region: (u32, u32, u32, u32),
    rotation: u8,
    flip: bool,
    angle_bits: u32,
}

/// Precomputed histogram normalisations so `paint()` never allocates or sorts.
#[derive(Clone)]
struct HistogramCache {
    rgb_max: f32,
    lum: [f32; 256],
    lum_max: f32,
}

impl Default for HistogramCache {
    fn default() -> Self {
        Self { rgb_max: 1.0, lum: [0.0; 256], lum_max: 1.0 }
    }
}

impl HistogramCache {
    fn from_histogram(hist: &[[u32; 256]; 3]) -> Self {
        let mut bins = [0u32; 3 * 254];
        for c in 0..3 {
            bins[c * 254..(c + 1) * 254].copy_from_slice(&hist[c][1..255]);
        }
        bins.sort_unstable();
        let rgb_max = (bins[bins.len() * 97 / 100] as f32 * 1.15).max(1.0);

        let mut lum = [0f32; 256];
        for i in 0..256 {
            lum[i] = 0.2126 * hist[0][i] as f32 + 0.7152 * hist[1][i] as f32 + 0.0722 * hist[2][i] as f32;
        }
        let mut sorted = [0f32; 254];
        sorted.copy_from_slice(&lum[1..255]);
        sorted.sort_unstable_by(|a, b| a.total_cmp(b));
        let lum_max = (sorted[sorted.len() * 97 / 100] * 1.15).max(1.0);
        Self { rgb_max, lum, lum_max }
    }
}

/// Element geometry captured during paint, used to map mouse positions.
#[derive(Default)]
struct Layout {
    sliders: HashMap<SliderId, Bounds<Pixels>>,
    curve: Option<Bounds<Pixels>>,
    image_rect: Option<Bounds<Pixels>>,
    viewer: Option<Bounds<Pixels>>,
    /// Centre and size of the image at 100% ("fit"), before zoom and pan.
    fit: Option<(Point<Pixels>, (f32, f32))>,
    fields: HashMap<Field, FieldGeom>,
}

/// How far the viewer can zoom out (a fraction of the fitted size).
const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 8.0;
/// Space kept free below the image for the floating toolbar, and for the
/// toolbar plus the straighten bar while cropping, so that at 100% the
/// whole image is visible and nothing covers it.
const TOOLBAR_SPACE: f32 = 64.0;
const CROP_BARS_SPACE: f32 = 122.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Jpeg,
    Tiff8,
    Tiff16,
}

pub struct FrontierApp {
    frames: Vec<Frame>,
    frame_idx: HashMap<FrameId, usize>,
    current: usize,
    preview: Option<Arc<RenderImage>>,
    before: Option<Arc<RenderImage>>,
    before_key: Option<BeforeKey>,
    show_before: bool,
    histogram: [[u32; 256]; 3],
    hist_cache: HistogramCache,
    drag: Option<Drag>,
    layout: Rc<RefCell<Layout>>,
    tool: Tool,
    zoom: f32,
    pan: (f32, f32),
    curve_channel: CurveChannel,
    profiles: Vec<Profile>,
    builtin: Vec<Profile>,
    editing: Option<(Field, TextEdit)>,
    /// Sidebar sections folded closed (remembered between launches).
    collapsed: HashSet<&'static str>,
    model: Strip,
    selected: Vec<FrameId>,
    anchor: Option<FrameId>,
    roll_focus: Option<RollId>,
    drop_target: Option<DropTarget>,
    thumbs_dirty: HashSet<FrameId>,
    focus: FocusHandle,
    export_kind: ExportKind,
    jpeg_quality: f32,
    status: Option<(String, Instant)>,
    loading: usize,
    exporting: usize,
    clipboard: Option<LookParams>,
    pending_drop: Vec<Arc<RenderImage>>,
    render_ms: f32,
    focused_once: bool,
    look_for_new: LookParams,
    last_mouse: Point<Pixels>,
    window: Option<gpui::AnyWindowHandle>,
    /// Crop tool sub-mode: the next drag draws a horizon line.
    leveling: bool,
    /// Horizon line being drawn (normalised image coordinates).
    horizon: Option<((f32, f32), (f32, f32))>,
    /// Crop when the current straighten gesture started; the fitted crop is
    /// always derived from it, so scrubbing back towards 0° restores it.
    angle_origin: Option<CropRect>,
    /// Remembered briefly across a mouse-up so double-clicking the Straighten
    /// slider restores the pre-click crop instead of keeping click 1's shrink.
    last_angle_origin: Option<(Instant, CropRect)>,
    /// Catalogue file this session was opened from / last saved to.
    catalog_path: Option<PathBuf>,
    /// Bumped when the session is replaced, so stale background loads stop.
    session_gen: u64,
    /// New releases on GitHub (see `update_ui`).
    updates: update_ui::Updates,
}

impl FrontierApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            frames: Vec::new(),
            frame_idx: HashMap::new(),
            current: 0,
            preview: None,
            before: None,
            before_key: None,
            show_before: false,
            histogram: [[0; 256]; 3],
            hist_cache: HistogramCache::default(),
            drag: None,
            layout: Rc::new(RefCell::new(Layout::default())),
            tool: Tool::None,
            zoom: 1.0,
            pan: (0.0, 0.0),
            curve_channel: CurveChannel::Rgb,
            profiles: engine::load_profiles(),
            builtin: builtin_profiles(),
            editing: None,
            collapsed: load_collapsed(),
            model: Strip::default(),
            selected: Vec::new(),
            anchor: None,
            roll_focus: None,
            drop_target: None,
            thumbs_dirty: HashSet::new(),
            focus: cx.focus_handle(),
            export_kind: ExportKind::Jpeg,
            jpeg_quality: 95.0,
            status: None,
            loading: 0,
            exporting: 0,
            clipboard: None,
            pending_drop: Vec::new(),
            render_ms: 0.0,
            focused_once: false,
            look_for_new: LookParams::default(),
            last_mouse: Point::default(),
            window: None,
            leveling: false,
            horizon: None,
            angle_origin: None,
            last_angle_origin: None,
            catalog_path: None,
            session_gen: 0,
            updates: Default::default(),
        }
    }

    /// Needed for dialogs started outside a render (e.g. files passed at launch).
    pub fn set_window(&mut self, handle: gpui::AnyWindowHandle) {
        self.window = Some(handle);
    }

    /// Open files handed over by macOS (Finder "Open With", Dock drops).
    pub fn listen_for_opened_files(&mut self, mut rx: futures::channel::mpsc::UnboundedReceiver<Vec<PathBuf>>, cx: &mut Context<Self>) {
        use futures::StreamExt;
        cx.spawn(async move |this, cx| {
            while let Some(paths) = rx.next().await {
                if this.update(cx, |this, cx| this.open_paths(paths, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Subscribe to trackpad pinch gestures.
    pub fn start_pinch(&mut self, cx: &mut Context<Self>) {
        use futures::StreamExt;
        let Some(mut rx) = super::pinch::install() else { return };
        cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                // Coalesce everything that arrived since the last frame.
                let mut factor = 1.0 + first;
                while let Ok(m) = rx.try_recv() {
                    factor *= 1.0 + m;
                }
                if this.update(cx, |this, cx| this.pinch(factor as f32, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn pinch(&mut self, factor: f32, cx: &mut Context<Self>) {
        if self.frames.is_empty() || !factor.is_finite() {
            return;
        }
        let pos = self.last_mouse;
        let over_viewer = self.layout.borrow().viewer.is_some_and(|v| v.contains(&pos));
        if !over_viewer {
            return;
        }
        self.zoom_at(self.zoom * factor, pos);
        cx.notify();
    }

    // ───────────────────────────── document ops ─────────────────────────────

    fn frame(&self) -> Option<&Frame> {
        self.frames.get(self.current)
    }
    fn frame_mut(&mut self) -> Option<&mut Frame> {
        self.frames.get_mut(self.current)
    }

    fn set_status(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), Instant::now()));
    }

    /// Developer hook: FS_DEBUG="crop|curve|bw|before" preconfigures the
    /// first frame so UI states can be inspected without interaction.
    fn apply_debug_env(&mut self) {
        let Ok(v) = std::env::var("FS_DEBUG") else { return };
        for k in v.split(',') {
            match k {
                "crop" => self.tool = Tool::Crop,
                "bw" => {
                    if let Some(f) = self.frame_mut() {
                        f.params.look.film = FilmType::BwNegative;
                    }
                }
                "before" => self.show_before = true,
                "roll" => {
                    if let Some(r) = self.model.rolls.first_mut() {
                        r.film = "Kodak Portra".into();
                        r.iso = "400".into();
                        r.push = 1;
                    }
                }
                "multi" => self.selected = self.order(),
                "zoomout" => self.zoom = 0.5,
                "collapse" => {
                    self.collapsed.insert("Film");
                    self.collapsed.insert("Color");
                }
                "field" => {
                    if let Some(r) = self.model.rolls.first().map(|r| r.id) {
                        self.start_field(Field::RollNotes(r));
                    }
                }
                "fieldsel" => {
                    if let Some(r) = self.model.rolls.first().map(|r| r.id) {
                        self.start_field(Field::RollFilm(r));
                        if let Some((_, e)) = self.editing.as_mut() {
                            e.set_cursor(6, false);
                            e.set_cursor(12, true);
                        }
                    }
                }
                "straighten" => {
                    self.tool = Tool::Crop;
                    self.leveling = true;
                    if let Some(f) = self.frame_mut() {
                        f.params.angle = 3.5;
                        f.params.crop = engine::fit_crop(f.params.crop, 3.5, f.proxy.width, f.proxy.height);
                    }
                    self.horizon = Some(((0.12, 0.62), (0.86, 0.55)));
                }
                "curve" => {
                    if let Some(f) = self.frame_mut() {
                        f.params.look.curves.rgb.points = vec![(0.0, 0.0), (0.25, 0.2), (0.75, 0.82), (1.0, 1.0)];
                        f.params.look.curves.b.points = vec![(0.0, 0.04), (0.5, 0.46), (1.0, 1.0)];
                    }
                }
                _ => {}
            }
        }
        self.refresh(true);
    }

    pub fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        // Loose files go to the focused roll (if a folder is selected) or the
        // top level; an opened folder becomes a roll named after it.
        let mut files: Vec<(PathBuf, Option<RollId>)> = Vec::new();
        let loose_roll = self.roll_focus.filter(|r| self.roll(*r).is_some());
        for p in paths {
            if crate::catalog::is_catalogue(&p) {
                self.open_catalogue(p, cx);
                return;
            }
            if p.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&p) {
                    let mut v: Vec<PathBuf> = rd
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| engine::decode::is_supported(p) && !self.frames.iter().any(|f| &f.path == p))
                        .collect();
                    v.sort();
                    if !v.is_empty() {
                        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Roll".into());
                        let rid = self.create_roll(&name, Vec::new(), None);
                        files.extend(v.into_iter().map(|f| (f, Some(rid))));
                    }
                }
            } else if engine::decode::is_supported(&p) && !self.frames.iter().any(|f| f.path == p) {
                files.push((p, loose_roll));
            }
        }
        if files.is_empty() {
            return;
        }
        self.loading += files.len();
        cx.notify();
        let look = self.look_for_new.clone();
        let gen = self.session_gen;
        cx.spawn(async move |this, cx| {
            for (p, roll) in files {
                let p2 = p.clone();
                let look = look.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        state::load_data(&p2).map(|d| {
                            let mut frame = Frame::new(p2.clone(), d, look);
                            let _ = frame.render_thumb();
                            frame
                        })
                    })
                    .await;
                let ok = this
                    .update(cx, |this, cx| {
                        if this.session_gen != gen {
                            return false;
                        }
                        this.loading -= 1;
                        match res {
                            Ok(frame) => {
                                let first = this.frames.is_empty();
                                let id = this.add_frame(frame, roll);
                                if first {
                                    this.selected = vec![id];
                                    this.anchor = Some(id);
                                    this.select(0, cx);
                                    this.apply_debug_env();
                                }
                            }
                            Err(e) => this.set_status(format!("Could not open {}: {e}", p.display())),
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !ok {
                    break;
                }
            }
        })
        .detach();
    }

    fn prompt_open(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                this.update(cx, |this, cx| this.open_paths(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn select(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.frames.len() {
            return;
        }
        self.commit_thumb();
        self.current = idx;
        let id = self.frames[idx].id;
        if !self.selected.contains(&id) {
            self.selected = vec![id];
            self.anchor = Some(id);
        }
        self.tool = Tool::None;
        self.leveling = false;
        self.horizon = None;
        self.angle_origin = None;
        self.last_angle_origin = None;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.refresh(true);
        cx.notify();
    }

    fn close_current(&mut self, cx: &mut Context<Self>) {
        let ids = self.targets();
        self.remove_frames(&ids, cx);
    }

    /// Re-render the preview from the current parameters.
    fn refresh(&mut self, analysis_may_change: bool) {
        let tool = self.tool;
        let Some(frame) = self.frames.get_mut(self.current) else { return };
        let t0 = Instant::now();
        if analysis_may_change {
            frame.update_analysis();
        } else {
            frame.ensure_oriented();
        }
        let proxy = frame.proxy.clone();
        let region = if tool == Tool::Crop {
            (0, 0, proxy.width, proxy.height)
        } else {
            frame.params.crop.to_pixels(proxy.width, proxy.height)
        };
        let pipe = Pipeline::new(&frame.params.look, &frame.analysis);
        let (buf, hist) = pipe.render_bgra8_with_histogram(&proxy, region);
        self.histogram = hist;
        self.hist_cache = HistogramCache::from_histogram(&hist);
        let img = state::bgra_to_render_image(buf, region.2, region.3);
        if let Some(old) = self.preview.replace(img) {
            self.pending_drop.push(old);
        }
        self.render_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if self.show_before {
            self.update_before();
        }
    }

    fn update_before(&mut self) {
        let tool = self.tool;
        let cur = self.current;
        let Some(frame) = self.frames.get_mut(cur) else { return };
        frame.ensure_oriented();
        let proxy = frame.proxy.clone();
        let region = if tool == Tool::Crop {
            (0, 0, proxy.width, proxy.height)
        } else {
            frame.params.crop.to_pixels(proxy.width, proxy.height)
        };
        let key = BeforeKey {
            frame_id: frame.id,
            region,
            rotation: frame.params.rotation,
            flip: frame.params.flip,
            angle_bits: frame.params.angle.to_bits(),
        };
        if self.before_key == Some(key) && self.before.is_some() {
            return;
        }
        let buf = state::render_negative(&proxy, region);
        if let Some(old) = self.before.replace(state::bgra_to_render_image(buf, region.2, region.3)) {
            self.pending_drop.push(old);
        }
        self.before_key = Some(key);
    }

    fn commit_thumb(&mut self) {
        if let Some(frame) = self.frames.get_mut(self.current) {
            if let Some(old) = frame.render_thumb() {
                self.pending_drop.push(old);
            }
        }
        let dirty: Vec<FrameId> = self.thumbs_dirty.drain().collect();
        for id in dirty {
            if let Some(i) = self.idx_of(id) {
                if let Some(old) = self.frames[i].render_thumb() {
                    self.pending_drop.push(old);
                }
            }
        }
    }

    /// Snapshot for undo before a change.
    fn snapshot(&mut self) {
        for id in self.targets() {
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            let p = fr.params.clone();
            if fr.undo.last() != Some(&p) {
                fr.undo.push(p);
                if fr.undo.len() > 200 {
                    fr.undo.remove(0);
                }
            }
            fr.redo.clear();
        }
    }

    /// Apply a discrete edit with undo + refresh.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut EditParams)) {
        if self.frames.is_empty() {
            return;
        }
        self.snapshot();
        let before = self.frame().map(|f| f.params.clone()).unwrap_or_default();
        if let Some(fr) = self.frame_mut() {
            f(&mut fr.params);
        }
        self.propagate(&before);
        self.refresh(true);
        self.commit_thumb();
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let cur_id = self.current_id();
        for id in self.targets() {
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            if let Some(p) = fr.undo.pop() {
                let cur = std::mem::replace(&mut fr.params, p);
                fr.redo.push(cur);
                if Some(id) != cur_id {
                    self.thumbs_dirty.insert(id);
                }
            }
        }
        self.refresh(true);
        self.commit_thumb();
        cx.notify();
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        let cur_id = self.current_id();
        for id in self.targets() {
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            if let Some(p) = fr.redo.pop() {
                let cur = std::mem::replace(&mut fr.params, p);
                fr.undo.push(cur);
                if Some(id) != cur_id {
                    self.thumbs_dirty.insert(id);
                }
            }
        }
        self.refresh(true);
        self.commit_thumb();
        cx.notify();
    }

    fn apply_look(&mut self, look: LookParams, cx: &mut Context<Self>) {
        self.look_for_new = look.clone();
        self.edit(cx, |p| p.look = look);
    }

    fn sync_all(&mut self, cx: &mut Context<Self>) {
        let Some(cur) = self.frame() else { return };
        let look = cur.params.look.clone();
        let lock = cur.params.locked_analysis;
        let base = cur.params.film_base;
        let n = self.frames.len();
        for (i, fr) in self.frames.iter_mut().enumerate() {
            if i == self.current {
                continue;
            }
            fr.undo.push(fr.params.clone());
            fr.params.look = look.clone();
            fr.params.locked_analysis = lock;
            fr.params.film_base = base;
            if let Some(old) = fr.render_thumb() {
                self.pending_drop.push(old);
            }
        }
        self.set_status(format!("Synced settings to {} frames", n.saturating_sub(1)));
        cx.notify();
    }

    // ───────────────────────────── export ─────────────────────────────

    fn export_format(&self) -> ExportFormat {
        match self.export_kind {
            ExportKind::Jpeg => ExportFormat::Jpeg { quality: self.jpeg_quality.round() as u8 },
            ExportKind::Tiff8 => ExportFormat::Tiff8,
            ExportKind::Tiff16 => ExportFormat::Tiff16,
        }
    }

    fn export_current(&mut self, cx: &mut Context<Self>) {
        let Some(fr) = self.frame() else { return };
        let fmt = self.export_format();
        let suggested = engine::default_export_path(&fr.path, None, fmt);
        let dir = suggested.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let name = suggested.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let job = (fr.path.clone(), fr.params.clone(), fr.analysis);
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut out))) = rx.await else { return };
            // Respect an extension typed by the user.
            let fmt = match out.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) {
                Some(e) if e == "tif" || e == "tiff" => match fmt {
                    ExportFormat::Jpeg { .. } => ExportFormat::Tiff16,
                    f => f,
                },
                Some(e) if e == "jpg" || e == "jpeg" => match fmt {
                    ExportFormat::Jpeg { .. } => fmt,
                    _ => ExportFormat::Jpeg { quality: 95 },
                },
                _ => {
                    out.set_extension(fmt.extension());
                    fmt
                }
            };
            Self::run_exports(this, cx, vec![(job.0, job.1, job.2, out)], fmt).await;
        })
        .detach();
    }

    fn export_all(&mut self, cx: &mut Context<Self>) {
        if self.frames.is_empty() {
            return;
        }
        let fmt = self.export_format();
        let jobs: Vec<_> = self.frames.iter().map(|f| (f.path.clone(), f.params.clone(), f.analysis)).collect();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Export here".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dirs))) = rx.await else { return };
            let Some(dir) = dirs.into_iter().next() else { return };
            let jobs = jobs
                .into_iter()
                .map(|(p, params, a)| {
                    let out = engine::default_export_path(&p, Some(&dir), fmt);
                    (p, params, a, out)
                })
                .collect();
            Self::run_exports(this, cx, jobs, fmt).await;
        })
        .detach();
    }

    async fn run_exports(
        this: gpui::WeakEntity<Self>,
        cx: &mut gpui::AsyncApp,
        jobs: Vec<(PathBuf, EditParams, Analysis, PathBuf)>,
        fmt: ExportFormat,
    ) {
        let n = jobs.len();
        this.update(cx, |this, cx| {
            this.exporting += n;
            cx.notify();
        })
        .ok();
        let mut done = 0;
        let mut last = PathBuf::new();
        for (src, params, analysis, out) in jobs {
            let out2 = out.clone();
            let t0 = Instant::now();
            let res = cx
                .background_executor()
                .spawn(async move { engine::export(&src, &params, &analysis, &out2, fmt) })
                .await;
            let secs = t0.elapsed().as_secs_f32();
            this.update(cx, |this, cx| {
                this.exporting -= 1;
                match &res {
                    Ok(()) => this.set_status(format!(
                        "Exported {} ({:.1}s)",
                        out.file_name().unwrap_or_default().to_string_lossy(),
                        secs
                    )),
                    Err(e) => this.set_status(format!("Export failed: {e}")),
                }
                cx.notify();
            })
            .ok();
            if res.is_ok() {
                done += 1;
                last = out;
            }
        }
        if n > 1 {
            this.update(cx, |this, cx| {
                this.set_status(format!("Exported {done} of {n} frames to {}", last.parent().unwrap_or(&last).display()));
                cx.notify();
            })
            .ok();
        }
    }

    // ───────────────────────────── profiles ─────────────────────────────

    fn save_profile(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(fr) = self.frame() else { return };
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let p = Profile { name: name.clone(), look: fr.params.look.clone() };
        match engine::save_profile(&p) {
            Ok(_) => {
                self.profiles = engine::load_profiles();
                self.set_status(format!("Saved profile \u{201c}{name}\u{201d}"));
            }
            Err(e) => self.set_status(format!("Could not save profile: {e}")),
        }
        cx.notify();
    }

    // ───────────────────────────── mouse ─────────────────────────────

    fn begin_slider(&mut self, id: SliderId, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        if ev.click_count >= 2 {
            // Double-click: reset to default. For Straighten, restore the crop
            // saved before click 1 so click 1's temporary shrink doesn't stick.
            if id == SliderId::Angle {
                if let Some((at, orig)) = self.last_angle_origin.take() {
                    if at.elapsed().as_millis() < 700 {
                        self.angle_origin = Some(orig);
                    }
                }
            }
            self.set_slider(id, id.spec().default, cx);
            self.drag = None;
            self.end_gesture(cx);
            return;
        }
        if id != SliderId::JpegQuality {
            self.snapshot();
        }
        if id == SliderId::Angle {
            let orig = self.frame().map(|f| f.params.crop);
            self.angle_origin = orig;
            self.last_angle_origin = orig.map(|c| (Instant::now(), c));
        }
        self.drag = Some(Drag::Slider(id));
        self.drag_slider(id, ev.position, cx);
    }

    fn drag_slider(&mut self, id: SliderId, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(b) = self.layout.borrow().sliders.get(&id).copied() else { return };
        let s = id.spec();
        let frac = ((f(pos.x) - f(b.origin.x)) / f(b.size.width).max(1.0)).clamp(0.0, 1.0);
        let mut v = s.min + frac * (s.max - s.min);
        v = (v / s.step).round() * s.step;
        // gentle detent at the default
        if (v - s.default).abs() < (s.max - s.min) * 0.012 {
            v = s.default;
        }
        self.set_slider(id, v, cx);
    }

    fn set_slider(&mut self, id: SliderId, v: f32, cx: &mut Context<Self>) {
        if id == SliderId::JpegQuality {
            self.jpeg_quality = v.clamp(50.0, 100.0);
            cx.notify();
            return;
        }
        if id == SliderId::Angle {
            let dragging = matches!(self.drag, Some(Drag::Slider(SliderId::Angle)));
            self.set_angle(v, !dragging, cx);
            return;
        }
        let Some(fr) = self.frame_mut() else { return };
        if (id.get(&fr.params.look) - v).abs() < 1e-6 {
            return;
        }
        let before = fr.params.clone();
        id.set(&mut fr.params.look, v);
        self.propagate(&before);
        self.refresh(id.affects_analysis());
        cx.notify();
    }

    /// Straighten the current photo, keeping the crop inside the picture.
    fn set_angle(&mut self, v: f32, recompute_analysis: bool, cx: &mut Context<Self>) {
        let origin = self.angle_origin;
        let Some(fr) = self.frame_mut() else { return };
        let v = v.clamp(-45.0, 45.0);
        if (fr.params.angle - v).abs() < 1e-6 && origin.is_none() {
            return;
        }
        fr.params.angle = v;
        fr.params.crop = engine::fit_crop(origin.unwrap_or(fr.params.crop), v, fr.proxy.width, fr.proxy.height);
        self.refresh(recompute_analysis);
        cx.notify();
    }

    /// Turn the drawn line into a straighten angle: lines closer to
    /// horizontal become level, steeper ones become plumb.
    fn finish_horizon(&mut self, cx: &mut Context<Self>) {
        let Some(((x0, y0), (x1, y1))) = self.horizon.take() else { return };
        self.leveling = false;
        let Some(r) = self.layout.borrow().image_rect else { return };
        let (dx, dy) = ((x1 - x0) * f(r.size.width), (y1 - y0) * f(r.size.height));
        if dx.hypot(dy) < 8.0 {
            cx.notify();
            return;
        }
        // screen y points down, so a positive angle tilts clockwise
        let mut phi = dy.atan2(dx).to_degrees();
        if phi > 90.0 {
            phi -= 180.0;
        } else if phi <= -90.0 {
            phi += 180.0;
        }
        if phi.abs() > 45.0 {
            phi -= 90.0 * phi.signum();
        }
        let Some(cur) = self.frame().map(|f| f.params.angle) else { return };
        let target = ((cur - phi) * 100.0).round() / 100.0;
        if target.abs() > 45.0 {
            self.set_status("That line is tilted more than 45° — draw along the horizon or a vertical edge");
            cx.notify();
            return;
        }
        self.snapshot();
        self.angle_origin = None;
        self.set_angle(target, true, cx);
        self.commit_thumb();
        self.set_status(format!("Straightened to {}", SliderId::Angle.format(target)));
        cx.notify();
    }

    fn toggle_leveling(&mut self, cx: &mut Context<Self>) {
        if self.tool != Tool::Crop {
            self.set_tool(Tool::Crop, cx);
        }
        self.leveling = !self.leveling;
        self.horizon = None;
        if self.leveling {
            self.set_status("Draw a line along the horizon (or a vertical edge)");
        }
        cx.notify();
    }

    fn end_gesture(&mut self, cx: &mut Context<Self>) {
        let was_angle = self.angle_origin.take().is_some();
        if was_angle {
            self.refresh(true);
        }
        self.commit_thumb();
        cx.notify();
    }

    fn finish_drag(&mut self, d: Drag, cx: &mut Context<Self>) {
        match d {
            Drag::Crop { .. } => {
                if let Some(fr) = self.frame_mut() {
                    fr.params.crop = engine::fit_crop(fr.params.crop.normalized(), fr.params.angle, fr.proxy.width, fr.proxy.height);
                }
                self.refresh(true);
                self.commit_thumb();
                cx.notify();
            }
            Drag::Horizon { .. } => self.finish_horizon(cx),
            Drag::Pan { .. } => cx.notify(),
            Drag::TextSelect(_) => {}
            _ => self.end_gesture(cx),
        }
    }

    fn on_window_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.last_mouse = ev.position;
        let Some(drag) = self.drag else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            if let Some(d) = self.drag.take() {
                self.finish_drag(d, cx);
            }
            return;
        }
        match drag {
            Drag::Slider(id) => self.drag_slider(id, ev.position, cx),
            Drag::CurvePoint(idx) => self.drag_curve_point(idx, ev.position, cx),
            Drag::Pan { start, pan } => {
                self.pan = (pan.0 + f(ev.position.x - start.x), pan.1 + f(ev.position.y - start.y));
                self.clamp_pan();
                cx.notify();
            }
            Drag::Crop { handle, start, orig } => self.drag_crop(handle, start, orig, ev.position, cx),
            Drag::Horizon { start } => {
                if let Some(p) = self.image_coords(ev.position) {
                    self.horizon = Some((start, (p.0.clamp(0.0, 1.0), p.1.clamp(0.0, 1.0))));
                    cx.notify();
                }
            }
            Drag::TextSelect(field) => self.field_drag(field, ev.position, cx),
        }
    }

    fn on_window_mouse_up(&mut self, _ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some(d) = self.drag.take() {
            self.finish_drag(d, cx);
        }
    }

    /// Normalised image coordinates for a window position, if over the image.
    fn image_coords(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let r = self.layout.borrow().image_rect?;
        let x = (f(pos.x) - f(r.origin.x)) / f(r.size.width);
        let y = (f(pos.y) - f(r.origin.y)) / f(r.size.height);
        Some((x, y))
    }

    /// Map normalised coordinates of the *displayed* image back into the
    /// full oriented proxy (the display may be cropped).
    fn display_to_full(&self, (x, y): (f32, f32)) -> (f32, f32) {
        let Some(fr) = self.frame() else { return (x, y) };
        if self.tool == Tool::Crop {
            return (x, y);
        }
        let c = fr.params.crop.normalized();
        (c.x0 + x * (c.x1 - c.x0), c.y0 + y * (c.y1 - c.y0))
    }

    fn viewer_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.commit_field();
        if self.frames.is_empty() {
            self.prompt_open(cx);
            return;
        }
        let Some((x, y)) = self.image_coords(ev.position) else { return };
        let inside = (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y);
        match self.tool {
            Tool::PickBase if inside => {
                let (fx, fy) = self.display_to_full((x, y));
                let fr = self.frame().unwrap();
                let s = pipeline::sample_linear(&fr.proxy, fx, fy, 4);
                self.edit(cx, |p| p.film_base = Some(s));
                self.tool = Tool::None;
                self.set_status("Film base sampled — shadows now referenced to the base");
            }
            Tool::PickNeutral if inside => {
                let (fx, fy) = self.display_to_full((x, y));
                let fr = self.frame().unwrap();
                let s = pipeline::sample_linear(&fr.proxy, fx, fy, 3);
                let mut look = fr.params.look.clone();
                look.temperature = 0.0;
                look.tint = 0.0;
                let nx = Pipeline::normalized_x(&look, &fr.analysis, s);
                let (temp, tint) = Pipeline::neutralize(nx, look.film);
                self.edit(cx, |p| {
                    p.look.temperature = temp.round();
                    p.look.tint = tint.round();
                });
                self.tool = Tool::None;
            }
            Tool::Crop if self.leveling => {
                let p = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
                self.horizon = Some((p, p));
                self.drag = Some(Drag::Horizon { start: p });
                cx.notify();
            }
            Tool::Crop => {
                let fr = self.frame().unwrap();
                let c = fr.params.crop.normalized();
                let r = self.layout.borrow().image_rect.unwrap();
                let (w, h) = (f(r.size.width), f(r.size.height));
                let tol = 10.0;
                let near = |a: f32, b: f32, scale: f32| ((a - b) * scale).abs() < tol;
                let in_x = x > c.x0 - tol / w && x < c.x1 + tol / w;
                let in_y = y > c.y0 - tol / h && y < c.y1 + tol / h;
                let (l, rr, tp, bt) = (near(x, c.x0, w) && in_y, near(x, c.x1, w) && in_y, near(y, c.y0, h) && in_x, near(y, c.y1, h) && in_x);
                let handle = match (l, rr, tp, bt) {
                    (true, _, true, _) => CropHandle::NW,
                    (_, true, true, _) => CropHandle::NE,
                    (true, _, _, true) => CropHandle::SW,
                    (_, true, _, true) => CropHandle::SE,
                    (true, ..) => CropHandle::W,
                    (_, true, ..) => CropHandle::E,
                    (_, _, true, _) => CropHandle::N,
                    (.., true) => CropHandle::S,
                    _ if x > c.x0 && x < c.x1 && y > c.y0 && y < c.y1 => CropHandle::Move,
                    _ => CropHandle::New,
                };
                self.snapshot();
                self.drag = Some(Drag::Crop { handle, start: (x, y), orig: c });
            }
            _ => {
                // The background is a canvas: drag anywhere to move the image.
                if ev.click_count >= 2 {
                    if self.zoom != 1.0 || self.pan != (0.0, 0.0) {
                        self.zoom = 1.0;
                        self.pan = (0.0, 0.0);
                    } else {
                        self.zoom_at(2.5, ev.position);
                    }
                    cx.notify();
                } else {
                    self.drag = Some(Drag::Pan { start: ev.position, pan: self.pan });
                    cx.notify();
                }
            }
        }
    }

    fn drag_crop(&mut self, handle: CropHandle, start: (f32, f32), o: CropRect, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((x, y)) = self.image_coords(pos) else { return };
        let (x, y) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        let mut c = o;
        match handle {
            CropHandle::New => c = CropRect { x0: start.0.clamp(0.0, 1.0), y0: start.1.clamp(0.0, 1.0), x1: x, y1: y },
            CropHandle::Move => {
                let w = o.x1 - o.x0;
                let h = o.y1 - o.y0;
                let nx = (o.x0 + x - start.0).clamp(0.0, 1.0 - w);
                let ny = (o.y0 + y - start.1).clamp(0.0, 1.0 - h);
                c = CropRect { x0: nx, y0: ny, x1: nx + w, y1: ny + h };
            }
            CropHandle::N => c.y0 = y,
            CropHandle::S => c.y1 = y,
            CropHandle::W => c.x0 = x,
            CropHandle::E => c.x1 = x,
            CropHandle::NW => (c.x0, c.y0) = (x, y),
            CropHandle::NE => (c.x1, c.y0) = (x, y),
            CropHandle::SW => (c.x0, c.y1) = (x, y),
            CropHandle::SE => (c.x1, c.y1) = (x, y),
        }
        if let Some(fr) = self.frame_mut() {
            fr.params.crop = c;
        }
        cx.notify();
    }

    fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        let was = self.tool;
        self.tool = if self.tool == tool { Tool::None } else { tool };
        if self.tool != Tool::Crop {
            self.leveling = false;
            self.horizon = None;
        }
        if was == Tool::Crop || self.tool == Tool::Crop {
            if let Some(fr) = self.frame_mut() {
                fr.params.crop = fr.params.crop.normalized();
            }
            self.zoom = 1.0;
            self.pan = (0.0, 0.0);
            self.refresh(true);
            self.commit_thumb();
        }
        cx.notify();
    }

    fn zoom_at(&mut self, new_zoom: f32, pos: Point<Pixels>) {
        let new_zoom = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        // snap to exactly 100% when passing through it
        let new_zoom = if (new_zoom - 1.0).abs() < 0.02 { 1.0 } else { new_zoom };
        if let Some((c, _)) = self.layout.borrow().fit {
            // keep the point under the cursor fixed
            let k = new_zoom / self.zoom;
            let dx = f(pos.x) - (f(c.x) + self.pan.0);
            let dy = f(pos.y) - (f(c.y) + self.pan.1);
            self.pan.0 -= dx * (k - 1.0);
            self.pan.1 -= dy * (k - 1.0);
        }
        self.zoom = new_zoom;
        self.clamp_pan();
    }

    /// Keep part of the image on screen however far it is moved.
    fn clamp_pan(&mut self) {
        let l = self.layout.borrow();
        let (Some(v), Some((c, (fw, fh)))) = (l.viewer, l.fit) else { return };
        let keep: f32 = 80.0;
        let (w, h) = (fw * self.zoom, fh * self.zoom);
        // distance from the fit centre to the viewer edges
        let (left, right) = (f(c.x) - f(v.origin.x), f(v.origin.x) + f(v.size.width) - f(c.x));
        let (top, bottom) = (f(c.y) - f(v.origin.y), f(v.origin.y) + f(v.size.height) - f(c.y));
        let lim = |lo: f32, hi: f32, half: f32| (-(lo + half - keep.min(half * 2.0)).max(0.0), (hi + half - keep.min(half * 2.0)).max(0.0));
        let (x0, x1) = lim(left, right, w / 2.0);
        let (y0, y1) = lim(top, bottom, h / 2.0);
        self.pan = (self.pan.0.clamp(x0, x1), self.pan.1.clamp(y0, y1));
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, cx: &mut Context<Self>) {
        if self.frames.is_empty() {
            return;
        }
        let precise = matches!(ev.delta, gpui::ScrollDelta::Pixels(_));
        let d = ev.delta.pixel_delta(px(16.0));
        // On Windows, GPUI emits WM_MOUSEWHEEL as ScrollDelta::Lines where
        // positive y = wheel up / touchpad pinch-out (zoom in), and horizontal
        // / Shift+wheel puts the delta in x. On macOS, precise trackpad deltas
        // pan unless ⌘/Ctrl is held, and negative y zooms in.
        if cfg!(target_os = "windows") {
            if f(d.y).abs() > 1e-4 {
                let factor = (1.0 + f(d.y) * 0.004).clamp(0.8, 1.25);
                self.zoom_at(self.zoom * factor, ev.position);
            } else if f(d.x).abs() > 1e-4 {
                self.pan.0 += f(d.x);
                self.clamp_pan();
            }
        } else if ev.modifiers.platform || ev.modifiers.control || !precise {
            let factor = (1.0 - f(d.y) * 0.004).clamp(0.8, 1.25);
            self.zoom_at(self.zoom * factor, ev.position);
        } else {
            self.pan.0 += f(d.x);
            self.pan.1 += f(d.y);
            self.clamp_pan();
        }
        cx.notify();
    }

    // ───────────────────────────── curve ─────────────────────────────

    fn curve_coords(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let b = self.layout.borrow().curve?;
        let x = (f(pos.x) - f(b.origin.x)) / f(b.size.width);
        let y = 1.0 - (f(pos.y) - f(b.origin.y)) / f(b.size.height);
        Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
    }

    fn curve_mouse_down(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some((x, y)) = self.curve_coords(ev.position) else { return };
        let Some(b) = self.layout.borrow().curve else { return };
        let ch = self.curve_channel;
        let Some(fr) = self.frame() else { return };
        let pts = fr.params.look.curves.get(ch).points.clone();
        let (w, h) = (f(b.size.width), f(b.size.height));
        let hit = pts
            .iter()
            .enumerate()
            .map(|(i, p)| (i, ((p.0 - x) * w).hypot((p.1 - y) * h)))
            .filter(|(_, d)| *d < 9.0)
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .map(|(i, _)| i);
        self.snapshot();
        let before = self.frame().map(|f| f.params.clone()).unwrap_or_default();
        match hit {
            Some(i) if ev.click_count >= 2 || ev.button == MouseButton::Right => {
                if i != 0 && i != pts.len() - 1 {
                    if let Some(fr) = self.frame_mut() {
                        fr.params.look.curves.get_mut(ch).points.remove(i);
                    }
                    self.propagate(&before);
                    self.refresh(false);
                    self.end_gesture(cx);
                }
            }
            Some(i) => self.drag = Some(Drag::CurvePoint(i)),
            None => {
                if let Some(fr) = self.frame_mut() {
                    let c = fr.params.look.curves.get_mut(ch);
                    c.points.push((x, y));
                    c.sort();
                    let idx = c.points.iter().position(|p| *p == (x, y)).unwrap_or(0);
                    self.drag = Some(Drag::CurvePoint(idx));
                }
                self.propagate(&before);
                self.refresh(false);
                cx.notify();
            }
        }
    }

    fn drag_curve_point(&mut self, idx: usize, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((x, y)) = self.curve_coords(pos) else { return };
        let ch = self.curve_channel;
        let Some(fr) = self.frame_mut() else { return };
        let before = fr.params.clone();
        let c = fr.params.look.curves.get_mut(ch);
        let n = c.points.len();
        if idx >= n {
            return;
        }
        let lo = if idx == 0 { 0.0 } else { c.points[idx - 1].0 + 0.01 };
        let hi = if idx == n - 1 { 1.0 } else { c.points[idx + 1].0 - 0.01 };
        let nx = if idx == 0 || idx == n - 1 { x.clamp(lo.min(hi), hi.max(lo)) } else { x.clamp(lo, hi) };
        c.points[idx] = (nx, y);
        self.propagate(&before);
        self.refresh(false);
        cx.notify();
    }

    // ───────────────────────────── keys ─────────────────────────────

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if self.editing.is_some() {
            self.field_key(k, cx);
            cx.stop_propagation();
            return;
        }
        if k.modifiers.secondary() && k.key == "a" {
            self.select_all(cx);
            return;
        }
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        match k.key.as_str() {
            "\\" => {
                self.show_before = !self.show_before;
                if self.show_before {
                    self.update_before();
                }
            }
            "right" | "down" => self.step(1, cx),
            "left" | "up" => self.step(-1, cx),
            "c" => self.set_tool(Tool::Crop, cx),
            "l" => self.toggle_leveling(cx),
            "b" => self.set_tool(Tool::PickBase, cx),
            "w" => self.set_tool(Tool::PickNeutral, cx),
            "escape" | "enter" => {
                if k.key == "escape" && self.tool == Tool::None && self.selected.len() > 1 {
                    if let Some(c) = self.current_id() {
                        self.selected = vec![c];
                    }
                    self.roll_focus = None;
                } else if self.leveling && k.key == "escape" {
                    self.leveling = false;
                    self.horizon = None;
                } else if self.tool != Tool::None {
                    self.set_tool(self.tool, cx)
                }
            }
            "delete" | "backspace" => self.close_current(cx),
            _ => return,
        }
        let _ = window;
        cx.notify();
    }
}

// ───────────────────────────── widgets ─────────────────────────────

fn ui_state_path() -> PathBuf {
    engine::profiles_dir().with_file_name("sidebar.json")
}

fn load_collapsed() -> HashSet<&'static str> {
    let names: Vec<String> = std::fs::read_to_string(ui_state_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    SECTIONS.iter().copied().filter(|s| names.iter().any(|n| n == s)).collect()
}

fn save_collapsed(c: &HashSet<&'static str>) {
    let names: Vec<&str> = SECTIONS.iter().copied().filter(|s| c.contains(s)).collect();
    let p = ui_state_path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    std::fs::write(p, serde_json::to_string(&names).unwrap_or_default()).ok();
}

fn label(s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(11.5)).text_color(t::text_muted()).child(s.into())
}

/// Contents of a sidebar section (wrapped by `FrontierApp::section`).
fn section_body() -> gpui::Div {
    div().flex().flex_col().gap(px(10.0))
}

/// Sidebar sections, in order, for solo mode (⌥-click a header).
const SECTIONS: [&str; 7] = ["Roll", "Film", "Light", "Color", "Curve", "Profiles", "Export"];

fn button(id: impl Into<ElementId>, text: impl Into<SharedString>, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .text_size(px(12.0))
        .cursor_pointer()
        .when(active, |d| d.bg(t::accent_soft()).text_color(t::accent()))
        .when(!active, |d| d.bg(t::panel_raised()).text_color(t::text()).hover(|s| s.bg(t::hover())))
        .child(text.into())
}

fn primary_button(id: impl Into<ElementId>, text: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .h(px(28.0))
        .px(px(14.0))
        .rounded(px(6.0))
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(t::accent())
        .text_color(gpui::rgb(0x1a1208))
        .hover(|s| s.opacity(0.9))
        .child(text.into())
}

fn hsla(c: u32) -> Hsla {
    gpui::rgb(c).into()
}

impl FrontierApp {
    fn segmented<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        items: &[(T, &'static str)],
        current: T,
        cx: &mut Context<Self>,
        on_pick: impl Fn(&mut Self, T, &mut Context<Self>) + Copy + 'static,
    ) -> impl IntoElement {
        div()
            .flex()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(7.0))
            .bg(t::bg())
            .border_1()
            .border_color(t::border())
            .children(items.iter().enumerate().map(|(i, (v, text))| {
                let v = *v;
                let sel = v == current;
                div()
                    .id((id, i))
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .h(px(22.0))
                    .rounded(px(5.0))
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .when(sel, |d| d.bg(t::hover()).text_color(t::text()))
                    .when(!sel, |d| d.text_color(t::text_muted()).hover(|s| s.text_color(t::text())))
                    .child(*text)
                    .on_click(cx.listener(move |this, _, _, cx| on_pick(this, v, cx)))
            }))
    }

    /// A collapsible sidebar section. Click the header to fold it;
    /// ⌥/Alt-click keeps only this one open (like Lightroom's solo mode).
    /// Takes a closure so collapsed sections don't build unused element trees.
    fn section<E: IntoElement>(&self, title: &'static str, body: impl FnOnce(&mut Context<Self>) -> E, cx: &mut Context<Self>) -> gpui::Div {
        let open = !self.collapsed.contains(title);
        div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .id(SharedString::from(format!("section-{title}")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(38.0))
                    .px(px(16.0))
                    .cursor_pointer()
                    .text_color(t::text_faint())
                    .hover(|s| s.text_color(t::text_muted()))
                    .child(div().text_size(px(10.0)).font_weight(gpui::FontWeight::SEMIBOLD).child(title.to_uppercase()))
                    .child(div().text_size(px(9.0)).child(if open { "\u{25BC}" } else { "\u{25C0}" }))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        this.commit_field();
                        if ev.modifiers().alt {
                            let solo = SECTIONS.iter().all(|s| *s == title || this.collapsed.contains(s)) && !this.collapsed.contains(title);
                            this.collapsed = if solo { HashSet::new() } else { SECTIONS.iter().copied().filter(|s| *s != title).collect() };
                        } else if !this.collapsed.remove(title) {
                            this.collapsed.insert(title);
                        }
                        save_collapsed(&this.collapsed);
                        cx.notify();
                    })),
            )
            .when(open, |d| d.child(div().px(px(16.0)).pb(px(16.0)).child(body(cx))))
    }

    fn slider(&self, id: SliderId, value: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let s = id.spec();
        let frac = ((value - s.min) / (s.max - s.min)).clamp(0.0, 1.0);
        let def_frac = ((s.default - s.min) / (s.max - s.min)).clamp(0.0, 1.0);
        let layout = self.layout.clone();
        let active = matches!(self.drag, Some(Drag::Slider(d)) if d == id);
        let changed = (value - s.default).abs() > 1e-4;
        let gradient = s.gradient;
        let bipolar = s.bipolar;
        div()
            .id(SharedString::from(id.key()))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.begin_slider(id, ev, cx)))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(12.0))
                    .child(div().text_color(if active { t::text() } else { t::text_muted() }).child(s.label))
                    .child(
                        div()
                            .text_color(if changed { t::text() } else { t::text_faint() })
                            .child(id.format(value)),
                    ),
            )
            .child(
                div().h(px(12.0)).w_full().relative().child(
                    canvas(
                        move |bounds, _, _| {
                            layout.borrow_mut().sliders.insert(id, bounds);
                        },
                        move |bounds, _, window, _| {
                            let y = f(bounds.origin.y) + f(bounds.size.height) / 2.0;
                            let x0 = f(bounds.origin.x);
                            let w = f(bounds.size.width);
                            let track = Bounds::new(point(px(x0), px(y - 1.0)), size(px(w), px(2.0)));
                            match gradient {
                                Some((a, b)) => {
                                    let mut ca = hsla(a);
                                    ca.a = 0.55;
                                    let mut cb = hsla(b);
                                    cb.a = 0.55;
                                    let bg = gpui::linear_gradient(
                                        90.0,
                                        gpui::linear_color_stop(ca, 0.0),
                                        gpui::linear_color_stop(cb, 1.0),
                                    );
                                    window.paint_quad(quad(track, px(1.0), bg, px(0.0), gpui::transparent_black(), BorderStyle::Solid));
                                }
                                None => {
                                    window.paint_quad(quad(track, px(1.0), t::track(), px(0.0), gpui::transparent_black(), BorderStyle::Solid));
                                    let (a, b) = if bipolar { (def_frac.min(frac), def_frac.max(frac)) } else { (0.0, frac) };
                                    let fill = Bounds::new(point(px(x0 + a * w), px(y - 1.0)), size(px((b - a) * w), px(2.0)));
                                    window.paint_quad(quad(fill, px(1.0), t::accent(), px(0.0), gpui::transparent_black(), BorderStyle::Solid));
                                }
                            }
                            if bipolar {
                                let tick = Bounds::new(point(px(x0 + def_frac * w - 0.5), px(y - 4.0)), size(px(1.0), px(8.0)));
                                window.paint_quad(gpui::fill(tick, t::text_faint()));
                            }
                            let r = if active { 6.0 } else { 5.0 };
                            let knob = Bounds::new(point(px(x0 + frac * w - r), px(y - r)), size(px(2.0 * r), px(2.0 * r)));
                            window.paint_quad(quad(knob, px(r), t::text(), px(0.0), gpui::transparent_black(), BorderStyle::Solid));
                        },
                    )
                    .absolute()
                    .size_full(),
                ),
            )
    }

    fn histogram_view(&self) -> impl IntoElement {
        let hist = self.histogram;
        let max = self.hist_cache.rgb_max;
        let ms = self.render_ms;
        div()
            .h(px(92.0))
            .w_full()
            .relative()
            .rounded(px(6.0))
            .bg(t::bg())
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        let colors = [0xff5a4f, 0x58d06a, 0x4f8cff];
                        let (x0, y0, w, h) = (f(b.origin.x), f(b.origin.y), f(b.size.width), f(b.size.height));
                        for (c, &hex) in colors.iter().enumerate() {
                            let mut pb = PathBuilder::fill();
                            pb.move_to(point(px(x0), px(y0 + h)));
                            for (i, &count) in hist[c].iter().enumerate() {
                                let v = (count as f32 / max).sqrt().min(1.0);
                                pb.line_to(point(px(x0 + i as f32 / 255.0 * w), px(y0 + h - v * (h - 6.0))));
                            }
                            pb.line_to(point(px(x0 + w), px(y0 + h)));
                            pb.close();
                            if let Ok(path) = pb.build() {
                                let mut col = hsla(hex);
                                col.a = 0.38;
                                window.paint_path(path, col);
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(5.0))
                    .right(px(7.0))
                    .text_size(px(9.5))
                    .text_color(t::text_faint())
                    .child(if ms > 0.0 { format!("{ms:.1} ms") } else { String::new() }),
            )
    }

    fn curve_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = self.layout.clone();
        let ch = self.curve_channel;
        let curves = self.frame().map(|f| f.params.look.curves.clone()).unwrap_or_default();
        let lum = self.hist_cache.lum;
        let max = self.hist_cache.lum_max;
        let color = match ch {
            CurveChannel::Rgb => 0xe8e6e3,
            CurveChannel::Red => 0xff6b5e,
            CurveChannel::Green => 0x63d27a,
            CurveChannel::Blue => 0x5b95ff,
        };
        div()
            .id("curve")
            .h(px(220.0))
            .w_full()
            .relative()
            .rounded(px(6.0))
            .bg(t::bg())
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.curve_mouse_down(ev, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.curve_mouse_down(ev, cx)))
            .child(
                canvas(
                    move |b, _, _| {
                        // inset so end points remain grabbable
                        let inner = Bounds::new(
                            point(b.origin.x + px(8.0), b.origin.y + px(8.0)),
                            size(b.size.width - px(16.0), b.size.height - px(16.0)),
                        );
                        layout.borrow_mut().curve = Some(inner);
                        inner
                    },
                    move |_, b, window, _| {
                        let (x0, y0, w, h) = (f(b.origin.x), f(b.origin.y), f(b.size.width), f(b.size.height));
                        // luminance histogram backdrop (precomputed in refresh)
                        let mut pb = PathBuilder::fill();
                        pb.move_to(point(px(x0), px(y0 + h)));
                        for (i, &v) in lum.iter().enumerate() {
                            let v = (v / max).sqrt().min(1.0);
                            pb.line_to(point(px(x0 + i as f32 / 255.0 * w), px(y0 + h - v * h * 0.9)));
                        }
                        pb.line_to(point(px(x0 + w), px(y0 + h)));
                        pb.close();
                        if let Ok(p) = pb.build() {
                            window.paint_path(p, t::white_a(0.05));
                        }
                        // grid
                        for i in 1..4 {
                            let fx = x0 + w * i as f32 / 4.0;
                            let fy = y0 + h * i as f32 / 4.0;
                            window.paint_quad(gpui::fill(Bounds::new(point(px(fx), px(y0)), size(px(1.0), px(h))), t::white_a(0.05)));
                            window.paint_quad(gpui::fill(Bounds::new(point(px(x0), px(fy)), size(px(w), px(1.0))), t::white_a(0.05)));
                        }
                        // diagonal reference
                        let mut d = PathBuilder::stroke(px(1.0));
                        d.move_to(point(px(x0), px(y0 + h)));
                        d.line_to(point(px(x0 + w), px(y0)));
                        if let Ok(p) = d.build() {
                            window.paint_path(p, t::white_a(0.1));
                        }
                        // other channels faintly
                        let draw = |window: &mut Window, curve: &Curve, col: Hsla, width: f32| {
                            let lut = curve.bake(128);
                            let mut pb = PathBuilder::stroke(px(width));
                            for (i, v) in lut.iter().enumerate() {
                                let p = point(px(x0 + i as f32 / 127.0 * w), px(y0 + h - v * h));
                                if i == 0 {
                                    pb.move_to(p)
                                } else {
                                    pb.line_to(p)
                                }
                            }
                            if let Ok(p) = pb.build() {
                                window.paint_path(p, col);
                            }
                        };
                        for (c, cc, col) in [
                            (CurveChannel::Red, &curves.r, 0xff6b5e),
                            (CurveChannel::Green, &curves.g, 0x63d27a),
                            (CurveChannel::Blue, &curves.b, 0x5b95ff),
                        ] {
                            if c != ch && !cc.is_identity() {
                                let mut k = hsla(col);
                                k.a = 0.35;
                                draw(window, cc, k, 1.0);
                            }
                        }
                        let cur = curves.get(ch);
                        draw(window, cur, hsla(color), 1.6);
                        for p in &cur.points {
                            let r = 4.0;
                            let bb = Bounds::new(point(px(x0 + p.0 * w - r), px(y0 + h - p.1 * h - r)), size(px(2.0 * r), px(2.0 * r)));
                            window.paint_quad(quad(bb, px(r), t::bg(), px(1.5), hsla(color), BorderStyle::Solid));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
    }

    fn viewer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = self.layout.clone();
        let img = if self.show_before { self.before.clone().or(self.preview.clone()) } else { self.preview.clone() };
        let zoom = self.zoom;
        let pan = self.pan;
        let crop_overlay = if self.tool == Tool::Crop { self.frame().map(|f| f.params.crop) } else { None };
        let empty = self.frames.is_empty();
        let tool = self.tool;
        // While straightening, the thirds become a dashed 3×3 grid to align to.
        let rotating = tool == Tool::Crop && (self.leveling || matches!(self.drag, Some(Drag::Slider(SliderId::Angle))));
        let horizon = self.horizon;
        let bottom_bars = !empty;
        let bottom_space = if tool == Tool::Crop { CROP_BARS_SPACE } else { TOOLBAR_SPACE };

        div()
            .id("viewer")
            .flex_1()
            .relative()
            .overflow_hidden()
            .bg(t::viewer_bg())
            .when(tool == Tool::PickBase || tool == Tool::PickNeutral || self.leveling, |d| d.cursor(CursorStyle::Crosshair))
            .when(tool == Tool::None && !empty, |d| d.cursor(if matches!(self.drag, Some(Drag::Pan { .. })) { CursorStyle::ClosedHand } else { CursorStyle::OpenHand }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| this.viewer_mouse_down(ev, window, cx)))
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| this.on_scroll(ev, cx)))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        layout.borrow_mut().viewer = Some(bounds);
                        let Some(img) = img else {
                            layout.borrow_mut().image_rect = None;
                            return;
                        };
                        let isz = img.size(0);
                        let (iw, ih) = (isz.width.0 as f32, isz.height.0 as f32);
                        let (pad, pad_bottom) = (28.0, if bottom_bars { bottom_space } else { 28.0 });
                        let aw = (f(bounds.size.width) - 2.0 * pad).max(10.0);
                        let ah = (f(bounds.size.height) - pad - pad_bottom).max(10.0);
                        let fit = (aw / iw).min(ah / ih);
                        let center = point(bounds.origin.x + bounds.size.width / 2.0, bounds.origin.y + px(pad + ah / 2.0));
                        layout.borrow_mut().fit = Some((center, (iw * fit, ih * fit)));
                        let scale = fit * zoom;
                        let (w, h) = (iw * scale, ih * scale);
                        // Clamp pan against current viewer bounds so resizing
                        // smaller never strands the image off-screen.
                        let keep: f32 = 80.0;
                        let (left, right) = (f(center.x) - f(bounds.origin.x), f(bounds.origin.x) + f(bounds.size.width) - f(center.x));
                        let (top, bottom) = (f(center.y) - f(bounds.origin.y), f(bounds.origin.y) + f(bounds.size.height) - f(center.y));
                        let lim = |lo: f32, hi: f32, half: f32| (-(lo + half - keep.min(half * 2.0)).max(0.0), (hi + half - keep.min(half * 2.0)).max(0.0));
                        let (x0l, x1l) = lim(left, right, w / 2.0);
                        let (y0l, y1l) = lim(top, bottom, h / 2.0);
                        let cxp = f(center.x) + pan.0.clamp(x0l, x1l);
                        let cyp = f(center.y) + pan.1.clamp(y0l, y1l);
                        let rect = Bounds::new(point(px(cxp - w / 2.0), px(cyp - h / 2.0)), size(px(w), px(h)));
                        layout.borrow_mut().image_rect = Some(rect);
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            window.paint_image(rect, Corners::default(), img, 0, false).ok();
                            if let Some(c) = crop_overlay {
                                let c = c.normalized();
                                let (x0, y0) = (f(rect.origin.x), f(rect.origin.y));
                                let cr = Bounds::new(
                                    point(px(x0 + c.x0 * w), px(y0 + c.y0 * h)),
                                    size(px((c.x1 - c.x0) * w), px((c.y1 - c.y0) * h)),
                                );
                                let shade = t::black_a(0.62);
                                let (cl, ct, crr, cb) = (f(cr.origin.x), f(cr.origin.y), f(cr.origin.x) + f(cr.size.width), f(cr.origin.y) + f(cr.size.height));
                                for (a, b2, c2, d2) in [
                                    (x0, y0, x0 + w, ct),
                                    (x0, cb, x0 + w, y0 + h),
                                    (x0, ct, cl, cb),
                                    (crr, ct, x0 + w, cb),
                                ] {
                                    if c2 > a && d2 > b2 {
                                        window.paint_quad(gpui::fill(Bounds::new(point(px(a), px(b2)), size(px(c2 - a), px(d2 - b2))), shade));
                                    }
                                }
                                // rule of thirds; dashed and brighter while straightening
                                for i in 1..3 {
                                    let fx = cl + (crr - cl) * i as f32 / 3.0;
                                    let fy = ct + (cb - ct) * i as f32 / 3.0;
                                    if rotating {
                                        dashed_line(window, (fx, ct), (fx, cb));
                                        dashed_line(window, (cl, fy), (crr, fy));
                                    } else {
                                        window.paint_quad(gpui::fill(Bounds::new(point(px(fx), px(ct)), size(px(1.0), px(cb - ct))), t::white_a(0.25)));
                                        window.paint_quad(gpui::fill(Bounds::new(point(px(cl), px(fy)), size(px(crr - cl), px(1.0))), t::white_a(0.25)));
                                    }
                                }
                                window.paint_quad(quad(cr, px(0.0), gpui::transparent_black(), px(1.0), t::white_a(0.9), BorderStyle::Solid));
                                let hs = 7.0;
                                for (hx, hy) in [(cl, ct), (crr, ct), (cl, cb), (crr, cb), ((cl + crr) / 2.0, ct), ((cl + crr) / 2.0, cb), (cl, (ct + cb) / 2.0), (crr, (ct + cb) / 2.0)] {
                                    let hb = Bounds::new(point(px(hx - hs / 2.0), px(hy - hs / 2.0)), size(px(hs), px(hs)));
                                    window.paint_quad(quad(hb, px(1.5), t::text(), px(0.0), gpui::transparent_black(), BorderStyle::Solid));
                                }
                            }
                            // the horizon line being drawn
                            if let Some(((ax, ay), (bx, by))) = horizon {
                                let (x0, y0) = (f(rect.origin.x), f(rect.origin.y));
                                let a = point(px(x0 + ax * w), px(y0 + ay * h));
                                let b = point(px(x0 + bx * w), px(y0 + by * h));
                                for (width, col) in [(3.0, t::black_a(0.45)), (1.5, t::accent().into())] {
                                    let mut pb = PathBuilder::stroke(px(width));
                                    pb.move_to(a);
                                    pb.line_to(b);
                                    if let Ok(p) = pb.build() {
                                        window.paint_path(p, col);
                                    }
                                }
                                for p in [a, b] {
                                    let r = 4.0;
                                    let hb = Bounds::new(point(p.x - px(r), p.y - px(r)), size(px(2.0 * r), px(2.0 * r)));
                                    window.paint_quad(quad(hb, px(r), t::accent(), px(0.0), gpui::transparent_black(), BorderStyle::Solid));
                                }
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(empty, |d| {
                d.child(
                    div()
                        .absolute()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .child(
                            div()
                                .size(px(64.0))
                                .rounded(px(14.0))
                                .border_1()
                                .border_color(t::border())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(26.0))
                                .text_color(t::accent())
                                .child("+"),
                        )
                        .child(div().text_size(px(14.0)).text_color(t::text()).child("Drop film scans here"))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t::text_faint())
                                .child("JPEG · TIFF · Sony ARW  —  or click to browse"),
                        ),
                )
            })
            .when(self.loading > 0, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(14.0))
                        .left(px(14.0))
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(t::black_a(0.6))
                        .text_size(px(11.5))
                        .text_color(t::text_muted())
                        .child(format!("Loading {}…", self.loading)),
                )
            })
            .when(self.show_before && !empty, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(14.0))
                        .right(px(14.0))
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(t::black_a(0.6))
                        .text_size(px(11.5))
                        .text_color(t::accent())
                        .child("Negative"),
                )
            })
            .when(!empty, |d| d.child(self.toolbar(cx)))
            .when(!empty && tool == Tool::Crop, |d| d.child(self.straighten_bar(cx)))
            .when_some(self.status.clone().filter(|(_, at)| at.elapsed().as_secs() < 6), |d, (msg, _)| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(if tool == Tool::Crop { 118.0 } else { 64.0 }))
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(t::panel_raised())
                                .border_1()
                                .border_color(t::border())
                                .text_size(px(12.0))
                                .text_color(t::text())
                                .child(msg),
                        ),
                )
            })
    }

    /// Floating bar shown with the crop tool: fine angle, horizon tool, reset.
    fn straighten_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let angle = self.frame().map(|f| f.params.angle).unwrap_or(0.0);
        div()
            .absolute()
            .bottom(px(60.0))
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("straighten-bar")
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .pl(px(14.0))
                    .pr(px(6.0))
                    .py(px(6.0))
                    .rounded(px(10.0))
                    .bg(t::panel_raised())
                    .border_1()
                    .border_color(t::border())
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(div().w(px(240.0)).child(self.slider(SliderId::Angle, angle, cx)))
                    .child(div().w(px(1.0)).h(px(22.0)).bg(t::border()))
                    .child(
                        button("level", "Level horizon", self.leveling)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_leveling(cx))),
                    )
                    .child(button("straighten-reset", "0°", false).on_click(cx.listener(|this, _, _, cx| {
                        if this.frame().is_some_and(|f| f.params.angle != 0.0) {
                            this.snapshot();
                            this.angle_origin = None;
                            this.set_angle(0.0, true, cx);
                            this.commit_thumb();
                        }
                    }))),
            )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = self.tool;
        let tb = |id: &'static str, text: &'static str, active: bool| {
            div()
                .id(id)
                .h(px(28.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .text_size(px(12.0))
                .cursor_pointer()
                .when(active, |d| d.bg(t::accent_soft()).text_color(t::accent()))
                .when(!active, |d| d.text_color(t::text_muted()).hover(|s| s.bg(t::hover()).text_color(t::text())))
                .child(text)
        };
        let sep = || div().w(px(1.0)).h(px(16.0)).bg(t::border());
        div()
            .absolute()
            .bottom(px(16.0))
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("toolbar")
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .p(px(4.0))
                    .rounded(px(10.0))
                    .bg(t::panel())
                    .border_1()
                    .border_color(t::border())
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(tb("t-before", "Before", self.show_before).on_click(cx.listener(|this, _, _, cx| {
                        this.show_before = !this.show_before;
                        if this.show_before {
                            this.update_before();
                        }
                        cx.notify();
                    })))
                    .child(sep())
                    .child(tb("t-crop", "Crop", tool == Tool::Crop).on_click(cx.listener(|this, _, _, cx| this.set_tool(Tool::Crop, cx))))
                    .child(tb("t-autocrop", "Auto", false).on_click(cx.listener(|this, _, _, cx| {
                        let Some(fr) = this.frame() else { return };
                        let c = engine::fit_crop(pipeline::detect_frame(&fr.proxy, &fr.params.look), fr.params.angle, fr.proxy.width, fr.proxy.height);
                        this.edit(cx, |p| p.crop = c);
                    })))
                    .child(tb("t-rotl", "↺", false).on_click(cx.listener(|this, _, _, cx| this.rotate(-1, cx))))
                    .child(tb("t-rotr", "↻", false).on_click(cx.listener(|this, _, _, cx| this.rotate(1, cx))))
                    .child(tb("t-flip", "Flip", self.frame().is_some_and(|f| f.params.flip)).on_click(cx.listener(|this, _, _, cx| {
                        let ids = this.targets();
                        this.flip_frames(&ids, cx);
                    })))
                    .child(sep())
                    .child(tb("t-base", "Film base", tool == Tool::PickBase).on_click(cx.listener(|this, _, _, cx| this.set_tool(Tool::PickBase, cx))))
                    .child(tb("t-wb", "Neutral", tool == Tool::PickNeutral).on_click(cx.listener(|this, _, _, cx| this.set_tool(Tool::PickNeutral, cx))))
                    .child(sep())
                    .child(tb("t-fit", "Fit", false).on_click(cx.listener(|this, _, _, cx| {
                        this.zoom = 1.0;
                        this.pan = (0.0, 0.0);
                        cx.notify();
                    })))
                    .child(
                        div()
                            .px(px(8.0))
                            .text_size(px(11.0))
                            .text_color(t::text_faint())
                            .child(format!("{:.0}%", self.zoom * 100.0)),
                    ),
            )
    }

    fn rotate(&mut self, dir: i32, cx: &mut Context<Self>) {
        let ids = self.targets();
        self.rotate_frames(&ids, dir, cx);
    }

    fn sidebar_film(&self, look: &LookParams, params: &EditParams, cx: &mut Context<Self>) -> gpui::Div {
        section_body()
            .child(self.segmented(
                "film",
                &FilmType::ALL.map(|f| (f, f.label())),
                look.film,
                cx,
                |this, v, cx| this.edit(cx, |p| p.look.film = v),
            ))
            .child(label("Paper"))
            .child(self.segmented(
                "tone",
                &ToneProfile::ALL.map(|f| (f, f.label())),
                look.tone,
                cx,
                |this, v, cx| this.edit(cx, |p| p.look.tone = v),
            ))
            .when(look.film != FilmType::BwNegative, |d| {
                d.child(label("Color balance"))
                    .child(self.segmented(
                        "balance",
                        &Balance::ALL.map(|b| (b, b.label())),
                        look.balance,
                        cx,
                        |this, v, cx| this.edit(cx, |p| p.look.balance = v),
                    ))
                    .child(self.slider(SliderId::AutoColor, look.auto_color, cx))
            })
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(
                        button("lock", if params.locked_analysis.is_some() { "Roll locked" } else { "Lock roll" }, params.locked_analysis.is_some())
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let Some(fr) = this.frame() else { return };
                                let a = fr.analysis;
                                let locked = fr.params.locked_analysis.is_some();
                                this.edit(cx, |p| p.locked_analysis = if locked { None } else { Some(a) });
                                this.set_status(if locked { "Analysis unlocked — measured per frame" } else { "Analysis locked — use Sync to apply to the roll" });
                            })),
                    )
                    .child(
                        button("clearbase", if params.film_base.is_some() { "Base ✓" } else { "Base: auto" }, params.film_base.is_some())
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.frame().is_some_and(|f| f.params.film_base.is_some()) {
                                    this.edit(cx, |p| p.film_base = None);
                                } else {
                                    this.set_tool(Tool::PickBase, cx);
                                    this.set_status("Click an unexposed area of film (the rebate between frames)");
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.0))
                    .child(div().flex_1().child(self.slider(SliderId::ClipBlack, look.clip_black, cx)))
                    .child(div().flex_1().child(self.slider(SliderId::ClipWhite, look.clip_white, cx))),
            )
    }

    fn sidebar_light(&self, look: &LookParams, cx: &mut Context<Self>) -> gpui::Div {
        let mut light = section_body();
        for id in SliderId::LIGHT {
            light = light.child(self.slider(id, id.get(look), cx));
        }
        light
    }

    fn sidebar_color(&self, look: &LookParams, cx: &mut Context<Self>) -> gpui::Div {
        let mut color = section_body();
        for id in SliderId::COLOR {
            color = color.child(self.slider(id, id.get(look), cx));
        }
        color
    }

    fn sidebar_curve(&self, cx: &mut Context<Self>) -> gpui::Div {
        section_body()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().child(self.segmented(
                        "curvech",
                        &CurveChannel::ALL.map(|c| (c, c.label())),
                        self.curve_channel,
                        cx,
                        |this, v, cx| {
                            this.curve_channel = v;
                            cx.notify();
                        },
                    )))
                    .child(button("curvereset", "Reset", false).on_click(cx.listener(|this, _, _, cx| {
                        let ch = this.curve_channel;
                        this.edit(cx, |p| *p.look.curves.get_mut(ch) = Curve::default());
                    }))),
            )
            .child(self.curve_view(cx))
            .child(div().text_size(px(10.5)).text_color(t::text_faint()).child("Click to add · drag to move · double-click to remove"))
    }

    fn sidebar_profiles(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut profiles = section_body();
        let mut list = div().flex().flex_col().gap(px(1.0));
        for (i, p) in self.builtin.iter().enumerate() {
            let look = p.look.clone();
            list = list.child(
                div()
                    .id(("builtin", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .text_size(px(12.0))
                    .text_color(t::text_muted())
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()).text_color(t::text()))
                    .child(p.name.clone())
                    .child(div().text_size(px(10.0)).text_color(t::text_faint()).child("built-in"))
                    .on_click(cx.listener(move |this, _, _, cx| this.apply_look(look.clone(), cx))),
            );
        }
        for (i, p) in self.profiles.iter().enumerate() {
            let look = p.look.clone();
            let name = p.name.clone();
            list = list.child(
                div()
                    .id(("profile", i))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .text_size(px(12.0))
                    .text_color(t::text())
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    .child(p.name.clone())
                    .child(
                        div()
                            .id(("profile-del", i))
                            .px(px(6.0))
                            .text_color(t::text_faint())
                            .hover(|s| s.text_color(t::danger()))
                            .child("×")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                engine::delete_profile(&name);
                                this.profiles = engine::load_profiles();
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.apply_look(look.clone(), cx))),
            );
        }
        profiles = profiles.child(list);
        if self.editing.as_ref().is_some_and(|e| e.0 == Field::ProfileName) {
            profiles.child(self.text_field("profile-name", Field::ProfileName, "Profile name — Enter to save", cx))
        } else {
            profiles.child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(button("saveprofile", "Save current…", false).flex_1().on_click(cx.listener(|this, _, window, cx| {
                        if this.frames.is_empty() {
                            return;
                        }
                        this.start_field(Field::ProfileName);
                        window.focus(&this.focus);
                        cx.notify();
                    })))
                    .child(button("revealprofiles", "Folder", false).on_click(|_, _, cx| {
                        let dir = engine::profiles_dir();
                        std::fs::create_dir_all(&dir).ok();
                        cx.reveal_path(&dir);
                    })),
            )
        }
    }

    fn sidebar_export(&self, cx: &mut Context<Self>) -> gpui::Div {
        section_body()
            .child(self.segmented(
                "fmt",
                &[(ExportKind::Jpeg, "JPEG"), (ExportKind::Tiff8, "TIFF 8"), (ExportKind::Tiff16, "TIFF 16")],
                self.export_kind,
                cx,
                |this, v, cx| {
                    this.export_kind = v;
                    cx.notify();
                },
            ))
            .when(self.export_kind == ExportKind::Jpeg, |d| d.child(self.slider(SliderId::JpegQuality, self.jpeg_quality, cx)))
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(primary_button("export", "Export…").flex_1().on_click(cx.listener(|this, _, _, cx| this.export_current(cx))))
                    .child(
                        button("exportall", format!("All ({})", self.frames.len()), false)
                            .on_click(cx.listener(|this, _, _, cx| this.export_all(cx))),
                    ),
            )
            .when(self.exporting > 0, |d| {
                d.child(div().text_size(px(11.0)).text_color(t::accent()).child(format!("Exporting {}…", self.exporting)))
            })
            .when_some(self.frame(), |d, fr| {
                let (w, h) = fr.full_size;
                let c = fr.params.crop.normalized();
                let (w, h) = if fr.params.rotation % 2 == 1 { (h, w) } else { (w, h) };
                d.child(div().text_size(px(10.5)).text_color(t::text_faint()).child(format!(
                    "{} × {} px",
                    ((c.x1 - c.x0) * w as f32).round(),
                    ((c.y1 - c.y0) * h as f32).round()
                )))
            })
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.frame().map(|f| f.params.look.clone()).unwrap_or_default();
        let params = self.frame().map(|f| f.params.clone()).unwrap_or_default();
        let has = !self.frames.is_empty();
        let batch = self.targets().len();

        let scroll = div()
            .id("sidebar-scroll")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .when(!has, |d| d.opacity(0.45))
            .when(batch > 1, |d| {
                d.child(
                    div().px(px(16.0)).pt(px(10.0)).pb(px(4.0)).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .bg(t::accent_soft())
                            .child(div().size(px(7.0)).rounded(px(4.0)).bg(t::accent()))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(11.5))
                                    .text_color(t::accent())
                                    .child(format!("Editing {batch} photos together")),
                            )
                            .child(
                                div()
                                    .id("batch-single")
                                    .text_size(px(11.0))
                                    .text_color(t::text_muted())
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(t::text()))
                                    .child("Only this one")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(c) = this.current_id() {
                                            this.selected = vec![c];
                                        }
                                        this.roll_focus = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
                )
            })
            .when(self.active_roll().is_some(), |d| {
                d.child(self.section("Roll", |cx| self.roll_panel(cx).unwrap_or_else(section_body), cx))
            })
            .child(self.section("Film", |cx| self.sidebar_film(&look, &params, cx), cx))
            .child(self.section("Light", |cx| self.sidebar_light(&look, cx), cx))
            .child(self.section("Color", |cx| self.sidebar_color(&look, cx), cx))
            .child(self.section("Curve", |cx| self.sidebar_curve(cx), cx))
            .child(self.section("Profiles", |cx| self.sidebar_profiles(cx), cx))
            .child(self.section("Export", |cx| self.sidebar_export(cx), cx))
            .child(div().h(px(24.0)));

        // The histogram stays pinned above the scrolling adjustments, so it
        // is always in view while values change.
        div()
            .id("sidebar")
            .w(px(312.0))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(t::panel())
            .border_l_1()
            .border_color(t::border())
            .child(
                div()
                    .flex_none()
                    .px(px(16.0))
                    .pt(px(14.0))
                    .pb(px(12.0))
                    .border_b_1()
                    .border_color(t::border())
                    .when(!has, |d| d.opacity(0.45))
                    .child(self.histogram_view()),
            )
            .child(scroll)
    }

    fn topbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .frame()
            .map(|f| {
                if self.frames.len() > 1 {
                    let pos = self.order().iter().position(|id| *id == f.id).map(|p| p + 1).unwrap_or(0);
                    let roll = self.roll_of(f.id).and_then(|r| self.roll(r)).map(|r| format!("{}   ·   ", r.name)).unwrap_or_default();
                    format!("{roll}{}   ·   {} / {}", f.name, pos, self.frames.len())
                } else {
                    f.name.clone()
                }
            })
            .unwrap_or_default();
        // Leave a 4 px strip along the top edge on Windows (when unmaximized)
        // so GPUI's HTTOP resize hit-test isn't shadowed by WindowControlArea.
        let win_resize_inset = cfg!(target_os = "windows") && !window.is_maximized();
        div()
            .id("topbar")
            .h(px(42.0))
            .flex_none()
            .flex()
            .items_center()
            .pl(px(t::TOPBAR_INSET))
            .pr(px(10.0))
            .gap(px(8.0))
            .bg(t::panel())
            .border_b_1()
            .border_color(t::border())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(div().size(px(9.0)).rounded(px(5.0)).bg(t::accent()))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t::text())
                            .child("frontierscan"),
                    )
                    .when_some(self.catalogue_name(), |d, n| {
                        d.child(div().text_size(px(12.0)).text_color(t::text_muted()).child(format!("/  {n}")))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(win_resize_inset, |d| d.pt(px(4.0)))
                    .child(
                        div()
                            .id("titledrag")
                            .size_full()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(t::text_muted())
                            .child(title)
                            // Only the empty title area moves the window, so buttons
                            // keep receiving their clicks.
                            .map(drag_area),
                    ),
            )
            .child(button("open", "Open", false).flex_none().on_click(cx.listener(|this, _, _, cx| this.prompt_open(cx))))
            .when(!self.frames.is_empty(), |d| {
                d.child(button("save", "Save", false).flex_none().on_click(cx.listener(|this, _, _, cx| this.save_catalogue(false, cx))))
            })
            .when(self.frames.len() > 1, |d| {
                d.child(button("sync", "Sync all", false).flex_none().on_click(cx.listener(|this, _, _, cx| this.sync_all(cx))))
            })
            .child(button("undo", "Undo", false).flex_none().on_click(cx.listener(|this, _, _, cx| this.undo(cx))))
            .child(primary_button("export-top", "Export").flex_none().on_click(cx.listener(|this, _, _, cx| this.export_current(cx))))
            .when(cfg!(target_os = "windows"), |d| d.child(caption_buttons(window)))
    }
}

/// Make the title area move the window (and maximize on double-click).
#[cfg(target_os = "macos")]
fn drag_area(d: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    d.on_mouse_down(MouseButton::Left, |ev, window, _| {
        if ev.click_count >= 2 {
            window.titlebar_double_click();
        } else {
            window.start_window_move();
        }
    })
}

/// On Windows the OS handles the caption itself (dragging, double-click,
/// Aero Snap) once the area is marked as such.
#[cfg(not(target_os = "macos"))]
fn drag_area(d: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    d.window_control_area(gpui::WindowControlArea::Drag)
}

/// Minimize / maximize / close for the custom Windows title bar. The areas
/// are reported to Windows as caption buttons, so clicks, hover and the
/// Windows 11 snap-layout flyout behave natively.
fn caption_buttons(window: &Window) -> impl IntoElement {
    use gpui::WindowControlArea as A;
    // Segoe MDL2 Assets (Windows 10 and 11) glyphs.
    let maximized = window.is_maximized();
    let max_glyph = if maximized { "\u{E923}" } else { "\u{E922}" };
    let btn = |id: &'static str, glyph: &'static str, area: A, close: bool| {
        div()
            .id(id)
            .w(px(46.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .font_family("Segoe MDL2 Assets")
            .text_size(px(10.0))
            .text_color(t::text_muted())
            .hover(move |s| if close { s.bg(gpui::rgb(0xc42b1c)).text_color(gpui::white()) } else { s.bg(t::hover()) })
            .window_control_area(area)
            .child(glyph)
    };
    div()
        .flex_none()
        .flex()
        .h_full()
        .when(!maximized, |d| d.pt(px(4.0)))
        .ml(px(4.0))
        .mr(px(-10.0))
        .child(btn("win-min", "\u{E921}", A::Min, false))
        .child(btn("win-max", max_glyph, A::Max, false))
        .child(btn("win-close", "\u{E8BB}", A::Close, true))
}

impl Render for FrontierApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.pending_drop.drain(..) {
            window.drop_image(img).ok();
        }
        self.window = Some(window.window_handle());
        if !self.focused_once {
            window.focus(&self.focus);
            self.focused_once = true;
        }
        let entity: Entity<Self> = cx.entity();
        let weak = entity.downgrade();
        let weak2 = weak.clone();
        let weak3 = weak.clone();
        div()
            .id("root")
            .key_context("FrontierScan")
            .size_full()
            .flex()
            .flex_col()
            .bg(t::bg())
            .text_color(t::text())
            .font_family(t::FONT)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &Open, _, cx| {
                if this.editing.is_none() {
                    this.prompt_open(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Export, _, cx| {
                if this.editing.is_none() {
                    this.export_current(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SaveCatalogue, _, cx| this.save_catalogue(false, cx)))
            .on_action(cx.listener(|this, _: &SaveCatalogueAs, _, cx| this.save_catalogue(true, cx)))
            .on_action(cx.listener(|this, _: &CheckForUpdates, _, cx| this.check_for_updates(true, cx)))
            .on_action(cx.listener(|this, _: &ExportAll, _, cx| {
                if this.editing.is_none() {
                    this.export_all(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                if this.editing.is_none() {
                    this.undo(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                if this.editing.is_none() {
                    this.redo(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SyncAll, _, cx| {
                if this.editing.is_none() {
                    this.sync_all(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopySettings, _, cx| {
                if this.editing.is_some() {
                    return;
                }
                this.clipboard = this.frame().map(|f| f.params.look.clone());
                this.set_status("Settings copied");
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PasteSettings, _, cx| {
                if this.editing.is_some() {
                    return;
                }
                if let Some(l) = this.clipboard.clone() {
                    this.edit(cx, |p| p.look = l);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleBefore, _, cx| {
                if this.editing.is_some() {
                    return;
                }
                this.show_before = !this.show_before;
                if this.show_before {
                    this.update_before();
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                if this.editing.is_some() || this.frames.is_empty() {
                    return;
                }
                let l = this.layout.borrow();
                let c = l.fit.map(|(c, _)| c).or_else(|| l.viewer.map(|v| v.center())).unwrap_or_default();
                drop(l);
                this.zoom_at(this.zoom * 1.5, c);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                if this.editing.is_some() || this.frames.is_empty() {
                    return;
                }
                let l = this.layout.borrow();
                let c = l.fit.map(|(c, _)| c).or_else(|| l.viewer.map(|v| v.center())).unwrap_or_default();
                drop(l);
                this.zoom_at(this.zoom / 1.5, c);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomFit, _, cx| {
                if this.editing.is_some() || this.frames.is_empty() {
                    return;
                }
                this.zoom = 1.0;
                this.pan = (0.0, 0.0);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &RotateLeft, _, cx| {
                if this.editing.is_none() {
                    this.rotate(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RotateRight, _, cx| {
                if this.editing.is_none() {
                    this.rotate(1, cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.open_paths(paths.paths().to_vec(), cx)))
            // Keyboard focus lives on an invisible zero-size child: key events
            // and actions still bubble to this root (its ancestor), but GPUI's
            // click-to-focus handler never fires. On the root it would mark
            // every mouse-down as handled, and on Windows that swallows clicks
            // on the caption buttons, the drag area and the resize borders.
            .child(div().absolute().size_0().track_focus(&self.focus))
            // Window-level drag tracking & click-outside-to-commit for text fields.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let w3 = weak3.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                w3.update(cx, |this, cx| {
                                    if let Some((field, _)) = this.editing {
                                        let inside = this
                                            .layout
                                            .borrow()
                                            .fields
                                            .get(&field)
                                            .is_some_and(|g| g.bounds.contains(&ev.position));
                                        if !inside {
                                            this.commit_field();
                                            cx.notify();
                                        }
                                    }
                                })
                                .ok();
                            }
                        });
                        let w1 = weak.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                w1.update(cx, |this, cx| this.on_window_mouse_move(ev, cx)).ok();
                            }
                        });
                        let w2 = weak2.clone();
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                w2.update(cx, |this, cx| this.on_window_mouse_up(ev, cx)).ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(self.topbar(window, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h_0()
                    .child(div().flex_1().flex().flex_col().min_w_0().child(self.viewer(cx)).when(!self.frames.is_empty(), |d| d.child(self.filmstrip(cx))))
                    .child(self.sidebar(cx)),
            )
            .children(self.update_bar(cx))
    }
}

/// A dashed guide line (axis-aligned), with a soft shadow so it reads on
/// light and dark pictures alike.
fn dashed_line(window: &mut Window, (x0, y0): (f32, f32), (x1, y1): (f32, f32)) {
    const DASH: f32 = 6.0;
    const GAP: f32 = 4.0;
    let horizontal = (y1 - y0).abs() < (x1 - x0).abs();
    let len = if horizontal { x1 - x0 } else { y1 - y0 };
    let mut s = 0.0;
    while s < len {
        let l = DASH.min(len - s);
        let (shadow, line) = if horizontal {
            (
                Bounds::new(point(px(x0 + s), px(y0 + 1.0)), size(px(l), px(1.0))),
                Bounds::new(point(px(x0 + s), px(y0)), size(px(l), px(1.0))),
            )
        } else {
            (
                Bounds::new(point(px(x0 + 1.0), px(y0 + s)), size(px(1.0), px(l))),
                Bounds::new(point(px(x0), px(y0 + s)), size(px(1.0), px(l))),
            )
        };
        window.paint_quad(gpui::fill(shadow, t::black_a(0.45)));
        window.paint_quad(gpui::fill(line, t::white_a(0.85)));
        s += DASH + GAP;
    }
}

pub fn quit(_: &Quit, cx: &mut App) {
    cx.quit();
}
