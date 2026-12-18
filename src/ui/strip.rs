//! Filmstrip: ordering, multi-selection, drag & drop, and rolls (folders of
//! frames that carry film metadata and act as a unit for batch edits).
//!
//! This is a child module of `app`, so it can reach `FrontierApp`'s fields.

use super::*;
use gpui::DragMoveEvent;

pub use crate::ui::strip_model::*;

/// Payload while dragging in the strip.
#[derive(Clone, Debug)]
pub struct StripDrag {
    pub frames: Arc<Vec<FrameId>>,
    pub roll: Option<RollId>,
    /// The thumbnail the drag started on (for frame drags).
    pub origin: Option<FrameId>,
    pub label: String,
}

/// Sanitize a user-supplied name for use as a directory or file stem on both
/// macOS and Windows (strips invalid path chars, trailing dots/spaces, and
/// Windows reserved device names).
pub(super) fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = s.trim().trim_end_matches(|c| c == '.' || c == ' ');
    if trimmed.is_empty() {
        return "Roll".to_string();
    }
    let upper = trimmed.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub struct DragPreview {
    label: String,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .bg(t::accent())
            .text_color(gpui::rgb(0x1a1208))
            .text_size(px(11.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .shadow_lg()
            .child(self.label.clone())
    }
}

/// Editable single-line text fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    ProfileName,
    RollName(RollId),
    RollFilm(RollId),
    RollIso(RollId),
    RollNotes(RollId),
}

const THUMB_H: f32 = 64.0;
/// One spacing value for everything in the strip: between photos, between a
/// folder and its first photo, and between a roll group's edge and contents.
const GAP: f32 = 6.0;
/// Corner radius shared by folder cards and thumbnails.
const RADIUS: f32 = 6.0;

impl FrontierApp {
    // ───────────────────────────── queries ─────────────────────────────

    pub(super) fn idx_of(&self, id: FrameId) -> Option<usize> {
        self.frame_idx.get(&id).copied()
    }

    pub(super) fn rebuild_frame_idx(&mut self) {
        self.frame_idx.clear();
        self.frame_idx.reserve(self.frames.len());
        for (i, f) in self.frames.iter().enumerate() {
            self.frame_idx.insert(f.id, i);
        }
    }

    pub(super) fn current_id(&self) -> Option<FrameId> {
        self.frame().map(|f| f.id)
    }

    pub(super) fn roll(&self, id: RollId) -> Option<&Roll> {
        self.model.roll(id)
    }

    pub(super) fn roll_mut(&mut self, id: RollId) -> Option<&mut Roll> {
        self.model.roll_mut(id)
    }

    pub(super) fn roll_of(&self, frame: FrameId) -> Option<RollId> {
        self.model.roll_of(frame)
    }

    /// The roll shown in the sidebar: an explicitly focused folder, or the
    /// roll the current frame belongs to.
    pub(super) fn active_roll(&self) -> Option<RollId> {
        self.roll_focus.filter(|id| self.roll(*id).is_some()).or_else(|| self.current_id().and_then(|f| self.roll_of(f)))
    }

    pub(super) fn order(&self) -> Vec<FrameId> {
        self.model.order()
    }

    fn visible_order(&self) -> Vec<FrameId> {
        self.model.visible_order()
    }

    /// Frames an edit applies to: the selection when it holds the current
    /// frame, otherwise just the current frame.
    pub(super) fn targets(&self) -> Vec<FrameId> {
        let Some(cur) = self.current_id() else { return Vec::new() };
        if self.selected.len() > 1 && self.selected.contains(&cur) {
            self.order().into_iter().filter(|id| self.selected.contains(id)).collect()
        } else {
            vec![cur]
        }
    }


    // ───────────────────────────── structure ─────────────────────────────


    pub(super) fn create_roll(&mut self, name: &str, frames: Vec<FrameId>, at: Option<usize>) -> RollId {
        let id = self.model.create_roll(name, at);
        if !frames.is_empty() {
            self.model.move_frames(&frames, DropTarget::IntoRoll(id));
        }
        id
    }

    /// Append a loaded frame to the strip (or to `roll`).
    pub(super) fn add_frame(&mut self, mut frame: Frame, roll: Option<RollId>) -> FrameId {
        let id = self.model.new_id();
        frame.id = id;
        let idx = self.frames.len();
        self.frames.push(frame);
        self.frame_idx.insert(id, idx);
        self.model.push_frame(id, roll);
        id
    }

    pub(super) fn perform_drop(&mut self, drag: &StripDrag, mods: gpui::Modifiers, cx: &mut Context<Self>) {
        let target = self.drop_target.take();
        // GPUI starts a drag after only 2 px of movement, so a slightly shaky
        // click arrives here as a drag that ends where it began — and the
        // click itself never fires. Treat it as the click it was meant to be;
        // otherwise the previous selection (e.g. a whole roll) would stay
        // active and the next edit or rotation would hit every photo in it.
        if self.model.drop_lands_on_itself(&drag.frames, drag.origin, drag.roll, target) {
            match (drag.roll, drag.origin) {
                (Some(r), _) => self.click_roll(r, cx),
                (None, Some(id)) => self.click_thumb(id, mods, cx),
                _ => {}
            }
            return;
        }
        let Some(target) = target else { return };
        if let Some(rid) = drag.roll {
            self.model.move_roll(rid, target);
        } else {
            if let DropTarget::IntoRoll(r) = target {
                if !drag.frames.is_empty() && drag.frames.iter().all(|&f| self.roll_of(f) == Some(r)) {
                    cx.notify();
                    return;
                }
            }
            let into = match target {
                DropTarget::IntoRoll(r) => self.roll(r).map(|r| r.name.clone()),
                _ => None,
            };
            self.model.move_frames(&drag.frames, target);
            if let Some(name) = into {
                if let Some(r) = self.roll_mut(match target {
                    DropTarget::IntoRoll(r) => r,
                    _ => unreachable!(),
                }) {
                    r.expanded = true;
                }
                self.set_status(format!(
                    "Moved {} to \u{201c}{name}\u{201d}",
                    if drag.frames.len() == 1 { "1 photo".to_string() } else { format!("{} photos", drag.frames.len()) }
                ));
            }
        }
        cx.notify();
    }

    /// Remove frames from the session.
    pub(super) fn remove_frames(&mut self, ids: &[FrameId], cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        let order = self.order();
        let cur = self.current_id();
        // pick a neighbour to show next
        let next = cur.and_then(|c| {
            let pos = order.iter().position(|f| *f == c)?;
            order[pos..].iter().chain(order[..pos].iter().rev()).find(|f| !ids.contains(f)).copied()
        });
        self.model.detach(ids);
        let mut removed = Vec::new();
        self.frames.retain_mut(|f| {
            if ids.contains(&f.id) {
                if let Some(t) = f.thumb.take() {
                    removed.push(t);
                }
                false
            } else {
                true
            }
        });
        self.rebuild_frame_idx();
        self.pending_drop.extend(removed);
        self.selected.retain(|f| !ids.contains(f));
        match next.and_then(|n| self.idx_of(n)) {
            Some(i) => {
                self.current = i;
                self.selected = vec![self.frames[i].id];
                self.leveling = false;
                self.horizon = None;
                self.angle_origin = None;
                self.refresh(true);
            }
            None => {
                self.current = 0;
                self.roll_focus = None;
                self.tool = Tool::None;
                self.leveling = false;
                self.horizon = None;
                self.angle_origin = None;
                self.last_angle_origin = None;
                self.before_key = None;
                self.histogram = [[0; 256]; 3];
                self.hist_cache = HistogramCache::default();
                if let Some(p) = self.preview.take() {
                    self.pending_drop.push(p);
                }
                if let Some(b) = self.before.take() {
                    self.pending_drop.push(b);
                }
            }
        }
        cx.notify();
    }

    // ───────────────────────────── selection ─────────────────────────────

    /// Show a frame (without touching the selection).
    pub(super) fn show_frame(&mut self, id: FrameId, cx: &mut Context<Self>) {
        if let Some(i) = self.idx_of(id) {
            if i != self.current || self.preview.is_none() {
                self.select(i, cx);
            }
        }
    }

    pub(super) fn click_thumb(&mut self, id: FrameId, mods: gpui::Modifiers, cx: &mut Context<Self>) {
        self.commit_field();
        self.roll_focus = None;
        if mods.shift {
            let vis = self.visible_order();
            let anchor = self.anchor.filter(|a| vis.contains(a)).unwrap_or(id);
            let (a, b) = (vis.iter().position(|f| *f == anchor), vis.iter().position(|f| *f == id));
            if let (Some(a), Some(b)) = (a, b) {
                let (lo, hi) = (a.min(b), a.max(b));
                let range: Vec<FrameId> = vis[lo..=hi].to_vec();
                if mods.secondary() {
                    for f in range {
                        if !self.selected.contains(&f) {
                            self.selected.push(f);
                        }
                    }
                } else {
                    self.selected = range;
                }
            }
            self.show_frame(id, cx);
        } else if mods.platform || mods.control {
            if let Some(p) = self.selected.iter().position(|f| *f == id) {
                if self.selected.len() > 1 {
                    self.selected.remove(p);
                    if self.current_id() == Some(id) {
                        let next = self.selected[0];
                        self.show_frame(next, cx);
                    }
                }
            } else {
                self.selected.push(id);
                self.show_frame(id, cx);
            }
            self.anchor = Some(id);
        } else {
            self.selected = vec![id];
            self.anchor = Some(id);
            self.show_frame(id, cx);
        }
        cx.notify();
    }

    pub(super) fn click_roll(&mut self, rid: RollId, cx: &mut Context<Self>) {
        self.commit_field();
        let Some(r) = self.roll(rid).cloned() else { return };
        let all_selected = !r.frames.is_empty() && r.frames.iter().all(|f| self.selected.contains(f)) && self.selected.len() == r.frames.len();
        if r.expanded && all_selected && self.roll_focus == Some(rid) {
            // second click on an already-active open roll folds it away
            self.roll_mut(rid).unwrap().expanded = false;
        } else {
            self.roll_mut(rid).unwrap().expanded = true;
            if !r.frames.is_empty() {
                self.selected = r.frames.clone();
                self.anchor = r.frames.first().copied();
                let cur_in = self.current_id().is_some_and(|c| r.frames.contains(&c));
                if !cur_in {
                    self.show_frame(r.frames[0], cx);
                }
            }
        }
        self.roll_focus = Some(rid);
        cx.notify();
    }

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = match self.active_roll().and_then(|r| self.roll(r)) {
            Some(r) if self.roll_focus.is_some() => r.frames.clone(),
            _ => self.order(),
        };
        cx.notify();
    }

    /// Arrow-key navigation through the whole strip.
    pub(super) fn step(&mut self, delta: i32, cx: &mut Context<Self>) {
        let order = self.order();
        let Some(cur) = self.current_id() else { return };
        let Some(pos) = order.iter().position(|f| *f == cur) else { return };
        let np = pos as i32 + delta;
        if np < 0 || np as usize >= order.len() {
            return;
        }
        let id = order[np as usize];
        if let Some(rid) = self.roll_of(id) {
            if let Some(r) = self.roll_mut(rid) {
                r.expanded = true;
            }
        }
        self.roll_focus = None;
        self.selected = vec![id];
        self.anchor = Some(id);
        self.show_frame(id, cx);
    }

    // ───────────────────────────── batch edits ─────────────────────────────

    /// Copy what changed on the current frame (look, film base, roll lock)
    /// onto the other targets, field by field — so batch-editing Exposure
    /// doesn't overwrite each frame's individual Temperature (or other curve
    /// channels).
    pub(super) fn propagate(&mut self, before: &EditParams) {
        let targets = self.targets();
        if targets.len() < 2 {
            return;
        }
        let Some(cur) = self.frame() else { return };
        let after = cur.params.clone();
        let cur_id = cur.id;
        let look_changed = before.look != after.look;
        let base_changed = before.film_base != after.film_base;
        let lock_changed = before.locked_analysis != after.locked_analysis;
        if !look_changed && !base_changed && !lock_changed {
            return;
        }
        for id in targets {
            if id == cur_id {
                continue;
            }
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            if look_changed {
                LookParams::propagate_diff(&before.look, &after.look, &mut fr.params.look);
            }
            if base_changed {
                fr.params.film_base = after.film_base;
            }
            if lock_changed {
                fr.params.locked_analysis = after.locked_analysis;
            }
            self.thumbs_dirty.insert(id);
        }
    }

    /// Rotate every target frame by a quarter turn.
    pub(super) fn rotate_frames(&mut self, ids: &[FrameId], dir: i32, cx: &mut Context<Self>) {
        let cur = self.current_id();
        for &id in ids {
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            fr.undo.push(fr.params.clone());
            fr.redo.clear();
            let p = &mut fr.params;
            let c = p.crop;
            if dir > 0 {
                p.rotation = (p.rotation + 1) % 4;
                p.crop = CropRect { x0: 1.0 - c.y1, y0: c.x0, x1: 1.0 - c.y0, y1: c.x1 };
            } else {
                p.rotation = (p.rotation + 3) % 4;
                p.crop = CropRect { x0: c.y0, y0: 1.0 - c.x1, x1: c.y1, y1: 1.0 - c.x0 };
            }
            if Some(id) != cur {
                // Analysis is invariant under 90° turns; skip re-orienting the
                // full 2400 px proxy until the frame is actually selected.
                if let Some(old) = fr.render_thumb_cached_analysis() {
                    self.pending_drop.push(old);
                }
            }
        }
        if cur.is_some_and(|c| ids.contains(&c)) {
            self.refresh(true);
            self.commit_thumb();
        }
        if ids.len() > 1 {
            self.set_status(format!("Rotated {} photos", ids.len()));
        }
        cx.notify();
    }

    pub(super) fn flip_frames(&mut self, ids: &[FrameId], cx: &mut Context<Self>) {
        let cur = self.current_id();
        for &id in ids {
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            fr.undo.push(fr.params.clone());
            fr.redo.clear();
            let p = &mut fr.params;
            p.flip = !p.flip;
            // mirroring turns a clockwise straighten into a counter-clockwise one
            p.angle = -p.angle;
            let c = p.crop;
            p.crop = CropRect { x0: 1.0 - c.x1, x1: 1.0 - c.x0, ..c };
            if Some(id) != cur {
                if let Some(old) = fr.render_thumb_cached_analysis() {
                    self.pending_drop.push(old);
                }
            }
        }
        if cur.is_some_and(|c| ids.contains(&c)) {
            self.refresh(true);
            self.commit_thumb();
        }
        if ids.len() > 1 {
            self.set_status(format!("Flipped {} photos", ids.len()));
        }
        cx.notify();
    }

    /// Copy the current frame's look (and film base / lock) to a set of frames.
    pub(super) fn sync_to(&mut self, ids: &[FrameId], what: &str, cx: &mut Context<Self>) {
        let Some(cur) = self.frame() else { return };
        let (look, lock, base, cur_id) = (cur.params.look.clone(), cur.params.locked_analysis, cur.params.film_base, cur.id);
        let mut n = 0;
        for &id in ids {
            if id == cur_id {
                continue;
            }
            let Some(i) = self.idx_of(id) else { continue };
            let fr = &mut self.frames[i];
            fr.undo.push(fr.params.clone());
            fr.redo.clear();
            fr.params.look = look.clone();
            fr.params.locked_analysis = lock;
            fr.params.film_base = base;
            self.thumbs_dirty.insert(id);
            n += 1;
        }
        self.commit_thumb();
        self.set_status(format!("Synced settings to {n} photos in {what}"));
        cx.notify();
    }

    pub(super) fn export_roll(&mut self, rid: RollId, cx: &mut Context<Self>) {
        self.commit_field();
        let Some(r) = self.roll(rid).cloned() else { return };
        let fmt = self.export_format();
        let jobs: Vec<_> = r
            .frames
            .iter()
            .filter_map(|id| self.idx_of(*id))
            .map(|i| {
                let f = &self.frames[i];
                (f.path.clone(), f.params.clone(), f.analysis)
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        let folder = sanitize_filename(&r.name);
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(format!("Export \u{201c}{}\u{201d} here", r.name).into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dirs))) = rx.await else { return };
            let Some(dir) = dirs.into_iter().next() else { return };
            let dir = dir.join(folder);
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

    pub(super) fn ungroup_roll(&mut self, rid: RollId, cx: &mut Context<Self>) {
        self.commit_field();
        self.model.ungroup(rid);
        if self.roll_focus == Some(rid) {
            self.roll_focus = None;
        }
        let mut l = self.layout.borrow_mut();
        for f in [Field::RollName(rid), Field::RollFilm(rid), Field::RollIso(rid), Field::RollNotes(rid)] {
            l.fields.remove(&f);
        }
        cx.notify();
    }

    pub(super) fn new_roll_from_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_field();
        let sel = self.selected.clone();
        let rid = self.model.group(&sel, "Roll");
        self.roll_focus = Some(rid);
        if self.collapsed.remove("Roll") {
            save_collapsed(&self.collapsed);
        }
        self.start_field(Field::RollName(rid));
        if let Some((_, e)) = self.editing.as_mut() {
            e.select_all();
        }
        window.focus(&self.focus);
        cx.notify();
    }

    // ───────────────────────────── text fields ─────────────────────────────

    pub(super) fn field_value(&self, f: Field) -> String {
        match f {
            Field::ProfileName => String::new(),
            Field::RollName(r) => self.roll(r).map(|r| r.name.clone()).unwrap_or_default(),
            Field::RollFilm(r) => self.roll(r).map(|r| r.film.clone()).unwrap_or_default(),
            Field::RollIso(r) => self.roll(r).map(|r| r.iso.clone()).unwrap_or_default(),
            Field::RollNotes(r) => self.roll(r).map(|r| r.notes.clone()).unwrap_or_default(),
        }
    }

    pub(super) fn start_field(&mut self, f: Field) {
        self.commit_field();
        self.editing = Some((f, TextEdit::new(self.field_value(f))));
    }

    /// Write the field being edited back to its owner.
    pub(super) fn commit_field(&mut self) {
        let Some((f, edit)) = self.editing.take() else { return };
        let text = edit.text.trim().to_string();
        match f {
            // ProfileName is only saved explicitly on Enter (clicking away cancels).
            Field::ProfileName => {}
            Field::RollName(r) => {
                if !text.is_empty() {
                    let name = self.model.unique_roll_name(&text, Some(r));
                    if let Some(roll) = self.roll_mut(r) {
                        roll.name = name;
                    }
                }
            }
            Field::RollFilm(r) => {
                if let Some(roll) = self.roll_mut(r) {
                    roll.film = text;
                }
            }
            Field::RollIso(r) => {
                if let Some(roll) = self.roll_mut(r) {
                    roll.iso = text.chars().filter(|c| c.is_ascii_digit()).collect();
                }
            }
            Field::RollNotes(r) => {
                if let Some(roll) = self.roll_mut(r) {
                    roll.notes = text;
                }
            }
        }
    }

    pub(super) fn field_key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) {
        let Some((field, edit)) = self.editing.as_mut() else { return };
        let field = *field;
        let m = k.modifiers;
        // ⌥ jumps by word on macOS, Ctrl elsewhere; ⌘ (Home/End) by line.
        let word = if cfg!(target_os = "macos") { m.alt } else { m.control };
        let line = cfg!(target_os = "macos") && m.platform;
        let digits_only = matches!(field, Field::RollIso(_));
        let max_len = match field {
            Field::RollIso(_) => 8usize,
            Field::RollNotes(_) => 200usize,
            _ => 64usize,
        };
        let room = |e: &TextEdit| max_len.saturating_sub(e.text.chars().count() - e.selected_text().chars().count());
        match k.key.as_str() {
            "enter" => {
                if field == Field::ProfileName {
                    if let Some((_, edit)) = self.editing.take() {
                        let name = edit.text.trim().to_string();
                        if !name.is_empty() {
                            self.save_profile(name, cx);
                        }
                    }
                } else {
                    self.commit_field();
                }
            }
            "tab" => {
                self.commit_field();
                let order = |r| [Field::RollName(r), Field::RollFilm(r), Field::RollIso(r), Field::RollNotes(r)];
                let next = match field {
                    Field::RollName(r) | Field::RollFilm(r) | Field::RollIso(r) | Field::RollNotes(r) => {
                        let o = order(r);
                        let i = o.iter().position(|x| *x == field).unwrap_or(0);
                        let j = if m.shift { i.checked_sub(1) } else { (i + 1 < o.len()).then_some(i + 1) };
                        j.map(|j| o[j])
                    }
                    _ => None,
                };
                if let Some(n) = next {
                    self.start_field(n);
                    if let Some((_, e)) = self.editing.as_mut() {
                        e.select_all();
                    }
                }
            }
            "escape" => self.editing = None,
            "backspace" if line => {
                if !edit.has_selection() {
                    edit.anchor = 0;
                }
                edit.insert("");
            }
            "backspace" => edit.backspace(word),
            "delete" => edit.delete(word),
            "left" if line => edit.set_cursor(0, m.shift),
            "right" if line => edit.set_cursor(usize::MAX, m.shift),
            "left" => edit.left(m.shift, word),
            "right" => edit.right(m.shift, word),
            "home" | "up" => edit.set_cursor(0, m.shift),
            "end" | "down" => edit.set_cursor(usize::MAX, m.shift),
            "a" if m.secondary() => edit.select_all(),
            "c" | "x" if m.secondary() => {
                if edit.has_selection() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(edit.selected_text().to_string()));
                    if k.key == "x" {
                        edit.insert("");
                    }
                }
            }
            "v" if m.secondary() => {
                if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    let t: String = t.chars().map(|c| if c.is_control() { ' ' } else { c }).filter(|c| !digits_only || c.is_ascii_digit()).collect();
                    let t: String = t.chars().take(room(edit)).collect();
                    edit.insert(&t);
                }
            }
            _ => {
                // On Windows, AltGr arrives as Ctrl+Alt; allow printable chars
                // when both control and alt are set.
                let altgr = cfg!(target_os = "windows") && m.control && m.alt;
                if !m.platform && (!m.control || altgr) {
                    if let Some(c) = &k.key_char {
                        let ok = !c.chars().any(char::is_control) && (!digits_only || c.chars().all(|c| c.is_ascii_digit()));
                        if ok && room(edit) >= c.chars().count() {
                            edit.insert(c);
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    /// Caret position for a window x coordinate over a field.
    fn field_index_at(&self, f: Field, x: Pixels) -> usize {
        let l = self.layout.borrow();
        match l.fields.get(&f) {
            Some(g) if g.is_text => g.line.closest_index_for_x(x - px(g.text_x)),
            _ => 0,
        }
    }

    fn field_mouse_down(&mut self, f: Field, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.as_ref().map(|e| e.0) != Some(f) {
            self.start_field(f);
        }
        let at = self.field_index_at(f, ev.position.x);
        if let Some((_, e)) = self.editing.as_mut() {
            match ev.click_count {
                2 => e.select_word(at),
                n if n >= 3 => e.select_all(),
                _ => e.set_cursor(at, ev.modifiers.shift),
            }
        }
        if ev.click_count < 2 {
            self.drag = Some(Drag::TextSelect(f));
        }
        window.focus(&self.focus);
        cx.stop_propagation();
        cx.notify();
    }

    /// Extend the selection while the mouse is held down in a field.
    pub(super) fn field_drag(&mut self, f: Field, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.field_index_at(f, pos.x);
        if let Some((ef, e)) = self.editing.as_mut() {
            if *ef == f && e.cursor != at {
                e.set_cursor(at, true);
                cx.notify();
            }
        }
    }

    /// A single-line text box: click to place the caret, drag or
    /// double-click to select. The placeholder only shows while the field
    /// is empty and not being edited.
    pub(super) fn text_field(&self, id: &'static str, field: Field, placeholder: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let edit = self.editing.as_ref().filter(|(ef, _)| *ef == field).map(|(_, e)| e.clone());
        let editing = edit.is_some();
        let value = edit.as_ref().map(|e| e.text.clone()).unwrap_or_else(|| self.field_value(field));
        let is_text = !value.is_empty();
        // ProfileName only exists while editing, so keep its hint visible while
        // empty; other fields hide their placeholder once focused.
        let (shown, color) = match (is_text, editing) {
            (true, _) => (value, t::text()),
            (false, false) => (placeholder.to_string(), t::text_faint()),
            (false, true) if field == Field::ProfileName => (placeholder.to_string(), t::text_faint()),
            (false, true) => (String::new(), t::text()),
        };
        let sel = edit.as_ref().map(|e| (e.selection(), e.cursor));
        let layout = self.layout.clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .border_1()
            .bg(t::bg())
            .text_size(px(12.0))
            .cursor(CursorStyle::IBeam)
            .when(editing, |d| d.border_color(t::accent()))
            .when(!editing, |d| d.border_color(t::border()).hover(|s| s.border_color(t::track())))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, window, cx| this.field_mouse_down(field, ev, window, cx)))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let style = window.text_style();
                        let font_size = style.font_size.to_pixels(window.rem_size());
                        let run = gpui::TextRun { len: shown.len(), font: style.font(), color: color.into(), background_color: None, underline: None, strikethrough: None };
                        let runs = if shown.is_empty() { vec![] } else { vec![run] };
                        let line = window.text_system().shape_line(shown.into(), font_size, &runs, None);
                        let (bx, bw) = (f(bounds.origin.x), f(bounds.size.width));
                        // Scroll just enough to keep the caret in view.
                        let prev = layout.borrow().fields.get(&field).map_or(0.0, |g| g.scroll);
                        let caret_x = sel.as_ref().map(|(_, c)| if is_text { f(line.x_for_index(*c)) } else { 0.0 });
                        let max_scroll = (f(line.width) - bw + 2.0).max(0.0);
                        let scroll = match caret_x {
                            Some(cx_) => prev.min(cx_).max(cx_ - bw + 2.0).clamp(0.0, max_scroll),
                            None => 0.0,
                        };
                        let text_x = bx - scroll;
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if let Some((r, c)) = &sel {
                                if r.is_empty() || !is_text {
                                    let x = text_x + if is_text { f(line.x_for_index(*c)) } else { 0.0 };
                                    let h = (f(font_size) * 1.25).min(f(bounds.size.height));
                                    let y = f(bounds.origin.y) + (f(bounds.size.height) - h) / 2.0;
                                    window.paint_quad(gpui::fill(Bounds::new(point(px(x), px(y)), size(px(1.0), px(h))), t::accent()));
                                } else {
                                    let (x0, x1) = (f(line.x_for_index(r.start)), f(line.x_for_index(r.end)));
                                    let h = (f(font_size) * 1.4).min(f(bounds.size.height));
                                    let y = f(bounds.origin.y) + (f(bounds.size.height) - h) / 2.0;
                                    window.paint_quad(gpui::fill(Bounds::new(point(px(text_x + x0), px(y)), size(px(x1 - x0), px(h))), t::selection()));
                                }
                            }
                            line.paint(point(px(text_x), bounds.origin.y), bounds.size.height, window, cx).ok();
                        });
                        // Pad hit box to include the outer 8 px horizontal padding + 1 px border.
                        let hit_bounds = Bounds::new(
                            point(bounds.origin.x - px(9.0), bounds.origin.y - px(2.0)),
                            size(bounds.size.width + px(18.0), bounds.size.height + px(4.0)),
                        );
                        layout.borrow_mut().fields.insert(field, FieldGeom { line, bounds: hit_bounds, text_x, scroll, is_text });
                    },
                )
                .flex_1()
                .h_full(),
            )
    }

    // ───────────────────────────── rendering ─────────────────────────────

    fn drag_payload(&self, id: FrameId, selected_set: &HashSet<FrameId>, selected_ordered: &Arc<Vec<FrameId>>) -> StripDrag {
        let frames: Arc<Vec<FrameId>> = if selected_set.contains(&id) && selected_ordered.len() > 1 {
            selected_ordered.clone()
        } else {
            Arc::new(vec![id])
        };
        let label = if frames.len() == 1 {
            self.idx_of(id).map(|i| self.frames[i].name.clone()).unwrap_or_default()
        } else {
            format!("{} photos", frames.len())
        };
        StripDrag { frames, roll: None, origin: Some(id), label }
    }

    fn drag_preview_ctor(&self, cx: &mut Context<Self>) -> impl Fn(&StripDrag, Point<Pixels>, &mut Window, &mut App) -> Entity<DragPreview> + 'static {
        let weak = cx.entity().downgrade();
        move |d: &StripDrag, _, _, cx: &mut App| {
            weak.update(cx, |this, _| this.drop_target = None).ok();
            let label = d.label.clone();
            cx.new(|_| DragPreview { label })
        }
    }

    /// Drop-position marker drawn in the gap beside an item. It is absolutely
    /// positioned, so it never affects spacing.
    fn indicator(&self, active: bool, after: bool) -> impl IntoElement {
        let off = px(-(GAP / 2.0) - 1.5);
        div()
            .absolute()
            .top(px(-2.0))
            .w(px(3.0))
            .h(px(THUMB_H + 4.0))
            .rounded(px(2.0))
            .when(after, |d| d.right(off))
            .when(!after, |d| d.left(off))
            .when(active, |d| d.bg(t::accent()))
    }

    fn thumb_el(
        &self,
        id: FrameId,
        in_roll: bool,
        selected_set: &HashSet<FrameId>,
        selected_ordered: &Arc<Vec<FrameId>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(i) = self.idx_of(id) else { return div().into_any_element() };
        let fr = &self.frames[i];
        let is_cur = i == self.current;
        let sel = selected_set.contains(&id);
        let thumb = fr.thumb.clone();
        let (tw, th) = thumb
            .as_ref()
            .map(|t| {
                let s = t.size(0);
                (s.width.0 as f32, s.height.0 as f32)
            })
            .unwrap_or((3.0, 2.0));
        let w = (THUMB_H * tw / th).clamp(30.0, 120.0);
        let dragging = cx.has_active_drag();
        let hint = if dragging { self.drop_target } else { None };
        let before = hint == Some(DropTarget::Frame { id, after: false });
        let after = hint == Some(DropTarget::Frame { id, after: true });
        let payload = self.drag_payload(id, selected_set, selected_ordered);
        let ctor = self.drag_preview_ctor(cx);
        let ring: Option<Hsla> = if is_cur {
            Some(t::accent().into())
        } else if sel {
            Some(t::white_a(0.55))
        } else {
            None
        };
        div()
            .relative()
            .flex_none()
            .child(self.indicator(before, false))
            .child(
                div()
                    .id(("thumb", id as usize))
                    .relative()
                    .flex_none()
                    .w(px(w))
                    .h(px(THUMB_H))
                    .rounded(px(RADIUS))
                    .overflow_hidden()
                    .bg(t::bg())
                    .cursor_pointer()
                    .when(!sel && !is_cur, |d| d.opacity(if in_roll { 0.75 } else { 0.7 }).hover(|s| s.opacity(1.0)))
                    .when_some(thumb, |d, img| {
                        d.child(gpui::img(img).size_full().rounded(px(RADIUS)).object_fit(gpui::ObjectFit::Cover))
                    })
                    // selection ring as an overlay so it follows the rounded
                    // corners and doesn't shrink the image
                    .when_some(ring, |d, c| {
                        d.child(div().absolute().inset_0().rounded(px(RADIUS)).border_2().border_color(c))
                    })
                    .when(sel && self.selected.len() > 1, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.0))
                                .right(px(3.0))
                                .size(px(8.0))
                                .rounded(px(4.0))
                                .bg(if is_cur { t::accent() } else { t::text() }),
                        )
                    })
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| this.click_thumb(id, ev.modifiers(), cx)))
                    .on_drag(payload, ctor)
                    .on_drag_move::<StripDrag>(cx.listener(move |this, ev: &DragMoveEvent<StripDrag>, _, cx| {
                        let b = ev.bounds;
                        if b.contains(&ev.event.position) {
                            let after = f(ev.event.position.x) > f(b.origin.x) + f(b.size.width) / 2.0;
                            let t = Some(DropTarget::Frame { id, after });
                            if this.drop_target != t {
                                this.drop_target = t;
                                cx.notify();
                            }
                        }
                    })),
            )
            .child(self.indicator(after, true))
            .into_any_element()
    }

    fn roll_card(&self, r: &Roll, cx: &mut Context<Self>) -> gpui::AnyElement {
        let rid = r.id;
        let focused = self.active_roll() == Some(rid);
        let hint = if cx.has_active_drag() { self.drop_target } else { None };
        let into = hint == Some(DropTarget::IntoRoll(rid));
        let before = hint == Some(DropTarget::RollEdge { id: rid, after: false });
        let after_edge = hint == Some(DropTarget::RollEdge { id: rid, after: true });
        let ctor = self.drag_preview_ctor(cx);
        let payload = StripDrag { frames: Arc::new(Vec::new()), roll: Some(rid), origin: None, label: r.name.clone() };
        let count = r.frames.len();
        let iso = r.iso.trim().to_string();
        let push = r.push;
        let push_label = r.push_label();
        div()
            .relative()
            .flex_none()
            .child(self.indicator(before, false))
            .child(
                div()
                    .id(("roll", rid as usize))
                    .relative()
                    .flex_none()
                    .w(px(136.0))
                    .h(px(THUMB_H))
                    .flex()
                    .rounded(px(RADIUS))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if into {
                        t::accent()
                    } else if focused {
                        gpui::rgba(0xf0a35e99)
                    } else {
                        t::border()
                    })
                    .bg(if into { t::accent_soft() } else { t::panel_raised() })
                    .cursor_pointer()
                    .hover(|s| s.bg(t::hover()))
                    // film-canister stripe
                    .child(div().w(px(5.0)).h_full().flex_none().bg(if focused { t::accent() } else { t::track() }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .px(px(8.0))
                            .py(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(11.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(t::text())
                                            .child(r.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(if r.film.trim().is_empty() { t::text_faint() } else { t::text_muted() })
                                    .child(if r.film.trim().is_empty() { "No film set".to_string() } else { r.film.trim().to_string() }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .when(!iso.is_empty(), |d| d.child(chip(format!("ISO {iso}"), false)))
                                    .when(push != 0, |d| d.child(chip(push_label.clone(), true)))
                                    .child(div().flex_1())
                                    .child(div().text_size(px(10.0)).text_color(t::text_faint()).child(format!("{count}"))),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.click_roll(rid, cx)))
                    .on_drag(payload, ctor)
                    .on_drag_move::<StripDrag>(cx.listener(move |this, ev: &DragMoveEvent<StripDrag>, _, cx| {
                        let b = ev.bounds;
                        if !b.contains(&ev.event.position) {
                            return;
                        }
                        let rel = (f(ev.event.position.x) - f(b.origin.x)) / f(b.size.width);
                        let moving_roll = ev.drag(cx).roll.is_some();
                        let t = if !moving_roll && (0.2..0.8).contains(&rel) {
                            DropTarget::IntoRoll(rid)
                        } else {
                            DropTarget::RollEdge { id: rid, after: rel >= 0.5 }
                        };
                        if this.drop_target != Some(t) {
                            this.drop_target = Some(t);
                            cx.notify();
                        }
                    })),
            )
            .when(!r.expanded, |d| d.child(self.indicator(after_edge, true)))
            .into_any_element()
    }

    pub(super) fn filmstrip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_set: HashSet<FrameId> = self.selected.iter().copied().collect();
        let selected_ordered: Arc<Vec<FrameId>> = if selected_set.len() > 1 {
            Arc::new(self.order().into_iter().filter(|id| selected_set.contains(id)).collect())
        } else {
            Arc::new(Vec::new())
        };
        let mut row = div().flex().items_center().gap(px(GAP)).h_full();
        for it in &self.model.items {
            match *it {
                StripItem::Frame(id) => row = row.child(self.thumb_el(id, false, &selected_set, &selected_ordered, cx)),
                StripItem::Roll(rid) => {
                    let Some(r) = self.roll(rid) else { continue };
                    let focused = self.active_roll() == Some(rid);
                    if r.expanded {
                        let mut group = div()
                            .flex()
                            .items_center()
                            .gap(px(GAP))
                            .p(px(GAP))
                            // concentric with the cards inside
                            .rounded(px(RADIUS + GAP))
                            .bg(if focused { gpui::rgba(0xf0a35e14) } else { gpui::rgba(0xffffff08) })
                            .border_1()
                            .border_color(if focused { gpui::rgba(0xf0a35e40) } else { t::border() })
                            .child(self.roll_card(r, cx));
                        if r.frames.is_empty() {
                            group = group.child(
                                div().px(px(10.0)).text_size(px(10.5)).text_color(t::text_faint()).child("Drop photos here"),
                            );
                        }
                        for &fid in &r.frames {
                            group = group.child(self.thumb_el(fid, true, &selected_set, &selected_ordered, cx));
                        }
                        let after_edge =
                            cx.has_active_drag() && self.drop_target == Some(DropTarget::RollEdge { id: rid, after: true });
                        row = row.child(div().relative().flex_none().child(group).child(self.indicator(after_edge, true)));
                    } else {
                        row = row.child(self.roll_card(r, cx));
                    }
                }
            }
        }
        let end_active = cx.has_active_drag() && self.drop_target == Some(DropTarget::End);
        let multi = self.selected.len() > 1;
        div()
            .id("filmstrip")
            .h(px(96.0))
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .bg(t::panel())
            .border_t_1()
            .border_color(t::border())
            .on_drop(cx.listener(|this, d: &StripDrag, window, cx| this.perform_drop(d, window.modifiers(), cx)))
            .child(
                // strip actions
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .border_r_1()
                    .border_color(t::border())
                    .child(
                        button("newroll", if multi { "Group into roll" } else { "New roll" }, false)
                            .on_click(cx.listener(|this, _, window, cx| this.new_roll_from_selection(window, cx))),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(t::text_faint())
                            .text_center()
                            .child(if multi { format!("{} selected", self.selected.len()) } else { format!("{} photos", self.frames.len()) }),
                    ),
            )
            .child(
                div()
                    .id("strip-scroll")
                    .flex_1()
                    .h_full()
                    .overflow_x_scroll()
                    .flex()
                    .items_center()
                    .px(px(10.0))
                    .child(row)
                    .child(
                        // trailing drop zone
                        div()
                            .id("strip-end")
                            .flex_1()
                            .min_w(px(60.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .relative()
                            .child(div().relative().ml(px(GAP)).h(px(THUMB_H)).child(self.indicator(end_active, false)))
                            .on_drag_move::<StripDrag>(cx.listener(|this, ev: &DragMoveEvent<StripDrag>, _, cx| {
                                if ev.bounds.contains(&ev.event.position) && this.drop_target != Some(DropTarget::End) {
                                    this.drop_target = Some(DropTarget::End);
                                    cx.notify();
                                }
                            })),
                    ),
            )
    }

    /// Sidebar section describing the active roll, with batch actions.
    pub(super) fn roll_panel(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let rid = self.active_roll()?;
        let r = self.roll(rid)?.clone();
        let n = r.frames.len();
        let field_row = |lbl: &'static str, el: gpui::AnyElement| {
            div().flex().items_center().gap(px(10.0)).child(div().w(px(44.0)).flex_none().child(label(lbl))).child(div().flex_1().child(el))
        };
        let push = r.push;
        let push_el = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(button("push-dn", "\u{2212}", false).w(px(28.0)).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(r) = this.roll_mut(rid) {
                    r.push = (r.push - 1).max(-3);
                }
                cx.notify();
            })))
            .child(
                div()
                    .flex_1()
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .bg(t::bg())
                    .text_size(px(12.0))
                    .text_color(if push == 0 { t::text_muted() } else { t::accent() })
                    .child(match push {
                        0 => "Box speed".to_string(),
                        p if p > 0 => format!("Push +{p}"),
                        p => format!("Pull \u{2212}{}", -p),
                    }),
            )
            .child(button("push-up", "+", false).w(px(28.0)).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(r) = this.roll_mut(rid) {
                    r.push = (r.push + 1).min(4);
                }
                cx.notify();
            })));
        let roll_frames = Arc::new(r.frames.clone());
        let rf2 = roll_frames.clone();
        let rf3 = roll_frames.clone();
        let rf4 = roll_frames.clone();
        let rf5 = roll_frames.clone();
        let rname = r.name.clone();
        let whole_roll_selected = !r.frames.is_empty() && self.selected.len() >= r.frames.len() && {
            let sel: HashSet<FrameId> = self.selected.iter().copied().collect();
            r.frames.iter().all(|f| sel.contains(f))
        };
        let whole_roll_flipped = whole_roll_selected
            && r.frames.iter().all(|id| self.idx_of(*id).is_some_and(|i| self.frames[i].params.flip));
        Some(
            section_body()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(r.name.clone()),
                        )
                        .child(div().flex_none().text_size(px(11.0)).text_color(t::text_faint()).child(format!("{n} photo{}", if n == 1 { "" } else { "s" }))),
                )
                .child(field_row("Name", self.text_field("f-name", Field::RollName(rid), "Unique roll name", cx).into_any_element()))
                .child(field_row("Film", self.text_field("f-film", Field::RollFilm(rid), "e.g. Kodak Portra", cx).into_any_element()))
                .child(field_row("ISO", self.text_field("f-iso", Field::RollIso(rid), "400", cx).into_any_element()))
                .child(field_row("Push", push_el.into_any_element()))
                .child(field_row("Notes", self.text_field("f-notes", Field::RollNotes(rid), "Camera, lens, dev…", cx).into_any_element()))
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(button("roll-select", "Select all", false).flex_1().on_click(cx.listener(move |this, _, _, cx| {
                            this.selected = (*roll_frames).clone();
                            this.anchor = roll_frames.first().copied();
                            this.roll_focus = Some(rid);
                            if let Some(&first) = roll_frames.first() {
                                if !this.current_id().is_some_and(|c| roll_frames.contains(&c)) {
                                    this.show_frame(first, cx);
                                }
                            }
                            cx.notify();
                        })))
                        .child(button("roll-sync", "Sync to roll", false).flex_1().on_click(cx.listener(move |this, _, _, cx| {
                            let name = rname.clone();
                            this.sync_to(&rf2, &format!("\u{201c}{name}\u{201d}"), cx)
                        }))),
                )
                // Roll-wide rotate & flip only while the whole roll is the
                // selection; with single photos selected, the toolbar acts on
                // just those.
                .when(whole_roll_selected, |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(button("roll-rotl", "\u{21BA} Roll", false).flex_1().on_click(cx.listener(move |this, _, _, cx| this.rotate_frames(&rf3, -1, cx))))
                            .child(button("roll-rotr", "\u{21BB} Roll", false).flex_1().on_click(cx.listener(move |this, _, _, cx| this.rotate_frames(&rf4, 1, cx))))
                            .child(button("roll-flip", "Flip Roll", whole_roll_flipped).flex_1().on_click(cx.listener(move |this, _, _, cx| this.flip_frames(&rf5, cx)))),
                    )
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(button("roll-export", "Export…", false).flex_1().on_click(cx.listener(move |this, _, _, cx| this.export_roll(rid, cx)))),
                )
                .child(
                    div()
                        .id("roll-ungroup")
                        .text_size(px(11.0))
                        .text_color(t::text_faint())
                        .cursor_pointer()
                        .hover(|s| s.text_color(t::danger()))
                        .child("Ungroup roll (keeps photos)")
                        .on_click(cx.listener(move |this, _, _, cx| this.ungroup_roll(rid, cx))),
                ),
        )
    }
}

fn chip(text: String, accent: bool) -> impl IntoElement {
    div()
        .px(px(5.0))
        .rounded(px(3.0))
        .text_size(px(9.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(accent, |d| d.bg(t::accent_soft()).text_color(t::accent()))
        .when(!accent, |d| d.bg(t::bg()).text_color(t::text_muted()))
        .child(text)
}

