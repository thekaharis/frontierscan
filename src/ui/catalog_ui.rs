//! Saving and opening catalogues (see `crate::catalog`), including the
//! "locate the images" flow when the referenced folder has moved.
//!
//! This is a child module of `app`, so it can reach `FrontierApp`'s fields.

use super::*;
use crate::catalog::{self, Catalogue, Check, FrameEntry, Item, RollEntry};
use gpui::{AnyWindowHandle, AsyncApp, PromptLevel};
use std::path::Path;

/// How many missing names a dialog lists before saying "and N more".
const LIST_MAX: usize = 6;

impl FrontierApp {
    /// Snapshot of the session with absolute image paths.
    fn to_catalogue(&self) -> anyhow::Result<Catalogue> {
        let entry = |id: FrameId| {
            self.idx_of(id).map(|i| {
                let f = &self.frames[i];
                let abs = std::path::absolute(&f.path).unwrap_or_else(|_| f.path.clone());
                FrameEntry { file: abs.to_string_lossy().into(), params: f.params.clone() }
            })
        };
        let items = self
            .model
            .items
            .iter()
            .filter_map(|it| match *it {
                StripItem::Frame(id) => entry(id).map(Item::Frame),
                StripItem::Roll(rid) => self.roll(rid).map(|r| {
                    Item::Roll(RollEntry {
                        name: r.name.clone(),
                        film: r.film.clone(),
                        iso: r.iso.clone(),
                        push: r.push,
                        notes: r.notes.clone(),
                        expanded: r.expanded,
                        frames: r.frames.iter().filter_map(|id| entry(*id)).collect(),
                    })
                }),
            })
            .collect();
        Catalogue::from_absolute(items)
    }

    pub(super) fn catalogue_name(&self) -> Option<String> {
        self.catalog_path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().to_string())
    }

    /// ⌘S / Ctrl+S: write to the current catalogue file, or ask where on first save.
    pub(super) fn save_catalogue(&mut self, save_as: bool, cx: &mut Context<Self>) {
        self.commit_field();
        let cat = match self.to_catalogue() {
            Ok(c) => c,
            Err(e) => {
                self.set_status(format!("Nothing to save: {e}"));
                cx.notify();
                return;
            }
        };
        if let (false, Some(path)) = (save_as, self.catalog_path.clone()) {
            self.write_catalogue(&cat, path);
            cx.notify();
            return;
        }
        let dir = self.catalog_path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| cat.root.clone());
        let stem = self
            .catalogue_name()
            .or_else(|| (self.model.rolls.len() == 1).then(|| sanitize_filename(&self.model.rolls[0].name)))
            .or_else(|| cat.root.file_name().map(|n| sanitize_filename(&n.to_string_lossy())))
            .unwrap_or_else(|| "Catalogue".into());
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{stem}.{}", catalog::EXTENSION)));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut path))) = rx.await {
                if !catalog::is_catalogue(&path) {
                    path.set_extension(catalog::EXTENSION);
                }
                this.update(cx, |this, cx| {
                    this.write_catalogue(&cat, path);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn write_catalogue(&mut self, cat: &Catalogue, path: PathBuf) {
        match cat.save(&path) {
            Ok(()) => {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.set_status(format!("Saved {name} · {} photos in {}", cat.len(), cat.root.display()));
                self.catalog_path = Some(path);
            }
            Err(e) => self.set_status(format!("Could not save catalogue: {e:#}")),
        }
    }

    /// Open a `.fscat` file: confirm replacing the session, find the images
    /// (asking for their new folder if they moved), then load them.
    pub(super) fn open_catalogue(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let cat = match Catalogue::load(&path) {
            Ok(c) => c,
            Err(e) => {
                self.set_status(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        let Some(win) = self.window else { return };
        let replace = !self.frames.is_empty() || self.loading > 0;
        let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            if replace {
                let msg = format!("Open the catalogue \u{201c}{name}\u{201d}?");
                let detail = "The photos that are open now will be closed. Save them as a catalogue first if you want to keep their settings.";
                if ask(cx, win, PromptLevel::Info, &msg, detail, &["Open Catalogue", "Cancel"]).await != Some(0) {
                    return;
                }
            }
            let Some((root, relocated)) = locate(cx, win, &cat, &name).await else { return };
            this.update(cx, |this, cx| this.load_catalogue(cat, root, path, relocated, cx)).ok();
        })
        .detach();
    }

    /// Replace the session with the catalogue's frames found under `root`.
    fn load_catalogue(&mut self, cat: Catalogue, root: PathBuf, path: PathBuf, relocated: bool, cx: &mut Context<Self>) {
        self.clear_session();
        self.catalog_path = Some(path);
        let gen = self.session_gen;

        // Rolls are created up front, in order; loose frames are slotted in
        // between them as they load, using their position in the catalogue.
        let mut jobs: Vec<(PathBuf, EditParams, Option<RollId>, Option<usize>)> = Vec::new();
        let mut slot: HashMap<StripItem, usize> = HashMap::new();
        let mut skipped = 0;
        for (i, it) in cat.items.iter().enumerate() {
            match it {
                Item::Roll(r) => {
                    let rid = self.create_roll(&r.name, Vec::new(), None);
                    if let Some(m) = self.roll_mut(rid) {
                        m.film = r.film.clone();
                        m.iso = r.iso.clone();
                        m.push = r.push;
                        m.notes = r.notes.clone();
                        m.expanded = r.expanded;
                    }
                    slot.insert(StripItem::Roll(rid), i);
                    for f in &r.frames {
                        let p = Catalogue::resolve(&root, f);
                        if p.is_file() {
                            jobs.push((p, f.params.clone(), Some(rid), None));
                        } else {
                            skipped += 1;
                        }
                    }
                }
                Item::Frame(f) => {
                    let p = Catalogue::resolve(&root, f);
                    if p.is_file() {
                        jobs.push((p, f.params.clone(), None, Some(i)));
                    } else {
                        skipped += 1;
                    }
                }
            }
        }
        let name = self.catalogue_name().unwrap_or_default();
        self.set_status(match (relocated, skipped) {
            (true, _) => format!("{name}: images found in {} — press {}S to remember the new folder", root.display(), t::MOD),
            (false, 0) => format!("Opened {name}"),
            (false, n) => format!("Opened {name} · {n} missing photos skipped"),
        });
        self.loading = jobs.len();
        cx.notify();

        cx.spawn(async move |this, cx| {
            for (p, params, roll, top) in jobs {
                let p2 = p.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        state::load_data(&p2).map(|d| {
                            let mut frame = Frame::restore(p2.clone(), d, params);
                            let _ = frame.render_thumb();
                            frame
                        })
                    })
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        if this.session_gen != gen {
                            return false;
                        }
                        this.loading = this.loading.saturating_sub(1);
                        match res {
                            Ok(frame) => {
                                let first = this.frames.is_empty();
                                let id = this.add_frame(frame, roll);
                                if let Some(i) = top {
                                    // add_frame appended it; move it to its slot
                                    this.model.items.retain(|it| *it != StripItem::Frame(id));
                                    let pos = this.model.items.iter().filter(|it| slot.get(it).is_some_and(|&j| j < i)).count();
                                    this.model.items.insert(pos.min(this.model.items.len()), StripItem::Frame(id));
                                    slot.insert(StripItem::Frame(id), i);
                                }
                                if first {
                                    this.selected = vec![id];
                                    this.anchor = Some(id);
                                    this.select(0, cx);
                                }
                            }
                            Err(e) => this.set_status(format!("Could not open {}: {e}", p.display())),
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Close every photo and roll (start a fresh session).
    pub(super) fn clear_session(&mut self) {
        for f in &mut self.frames {
            if let Some(t) = f.thumb.take() {
                self.pending_drop.push(t);
            }
        }
        self.pending_drop.extend(self.preview.take());
        self.pending_drop.extend(self.before.take());
        self.frames.clear();
        self.frame_idx.clear();
        self.model = Strip::default();
        self.selected.clear();
        self.anchor = None;
        self.roll_focus = None;
        self.drop_target = None;
        self.thumbs_dirty.clear();
        self.editing = None;
        self.layout.borrow_mut().fields.clear();
        self.current = 0;
        self.before_key = None;
        self.show_before = false;
        self.histogram = [[0; 256]; 3];
        self.hist_cache = HistogramCache::default();
        self.tool = Tool::None;
        self.leveling = false;
        self.horizon = None;
        self.angle_origin = None;
        self.last_angle_origin = None;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.loading = 0;
        self.catalog_path = None;
        // in-flight loads from the previous session see this and stop
        self.session_gen += 1;
    }
}

pub(super) async fn ask(cx: &mut AsyncApp, win: AnyWindowHandle, level: PromptLevel, msg: &str, detail: &str, answers: &[&str]) -> Option<usize> {
    let rx = win.update(cx, |_, window, cx| window.prompt(level, msg, Some(detail), answers, cx)).ok()?;
    rx.await.ok()
}

fn missing_list(c: &Check) -> String {
    let mut s = c.missing.iter().take(LIST_MAX).cloned().collect::<Vec<_>>().join(", ");
    if c.missing.len() > LIST_MAX {
        s.push_str(&format!(" and {} more", c.missing.len() - LIST_MAX));
    }
    s
}

/// Find the folder holding the catalogue's images. Returns the root to load
/// from and whether it differs from the saved one; `None` if cancelled.
async fn locate(cx: &mut AsyncApp, win: AnyWindowHandle, cat: &Catalogue, name: &str) -> Option<(PathBuf, bool)> {
    let check = cat.check(&cat.root);
    if check.complete() {
        return Some((cat.root.clone(), false));
    }
    let n = check.total;
    let found = n - check.missing.len();
    let folder = cat.root.display().to_string();
    let rule = format!(
        "Choose the folder that now holds these photos. It must contain the same {n} file{} with the same names{}.",
        if n == 1 { "" } else { "s" },
        if cat.frames().any(|f| f.file.contains('/')) { " and subfolders" } else { "" }
    );
    let (mut msg, mut detail, mut answers): (String, String, Vec<&str>) = if found == 0 {
        (
            format!("The photos of \u{201c}{name}\u{201d} can\u{2019}t be found"),
            format!("The catalogue points at {folder}, which {}.\n\n{rule}", if cat.root.is_dir() { "no longer contains them" } else { "doesn\u{2019}t exist anymore" }),
            vec!["Locate Folder\u{2026}", "Cancel"],
        )
    } else {
        (
            format!("{} of {n} photos of \u{201c}{name}\u{201d} are missing", check.missing.len()),
            format!("Missing from {folder}: {}.\n\n{rule}", missing_list(&check)),
            vec!["Locate Folder\u{2026}", "Cancel", "Open Without Them"],
        )
    };
    loop {
        match ask(cx, win, PromptLevel::Warning, &msg, &detail, &answers).await? {
            0 => {}
            2 => return Some((cat.root.clone(), false)),
            _ => return None,
        }
        let rx = cx
            .update(|cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Use This Folder".into()),
                })
            })
            .ok()?;
        let picked = match rx.await {
            Ok(Ok(Some(mut v))) if !v.is_empty() => v.remove(0),
            _ => continue, // closed the picker: back to the question
        };
        // Accept the folder itself, or the moved folder inside it (picking
        // the drive / parent the folder was copied to).
        let mut candidates = vec![picked.clone()];
        if let Some(base) = cat.root.file_name() {
            candidates.push(picked.join(base));
        }
        let mut best: Option<Check> = None;
        for c in &candidates {
            let chk = cat.check(c);
            if chk.complete() {
                return Some((c.clone(), *c != cat.root));
            }
            if best.as_ref().is_none_or(|b| chk.missing.len() < b.missing.len()) {
                best = Some(chk);
            }
        }
        let best = best.unwrap();
        msg = format!("\u{201c}{}\u{201d} doesn\u{2019}t match the catalogue", picked.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| picked.display().to_string()));
        detail = format!(
            "{} of {n} photos aren\u{2019}t in this folder: {}.\n\n{rule}",
            best.missing.len(),
            missing_list(&best)
        );
        answers = vec!["Choose Another Folder\u{2026}", "Cancel"];
    }
}
