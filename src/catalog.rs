//! Catalogues: a saved session (frames, rolls and their settings) that
//! *references* the scans instead of containing them.
//!
//! Every image is stored as a path relative to one root folder (the deepest
//! folder that contains all of them), so a catalogue keeps working when the
//! whole folder is moved, renamed or copied to another disk — the app then
//! asks for the new location and checks that the same files are there.

use crate::engine::params::EditParams;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub const EXTENSION: &str = "fscat";
const FORMAT: &str = "frontierscan-catalogue";
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalogue {
    pub format: String,
    pub version: u32,
    /// Absolute folder all `file` paths are relative to.
    pub root: PathBuf,
    /// Top-level strip order.
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Item {
    Frame(FrameEntry),
    Roll(RollEntry),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameEntry {
    /// Path relative to the catalogue root, always with `/` separators.
    pub file: String,
    #[serde(default)]
    pub params: EditParams,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RollEntry {
    pub name: String,
    pub film: String,
    pub iso: String,
    pub push: i32,
    pub notes: String,
    pub expanded: bool,
    pub frames: Vec<FrameEntry>,
}

/// Result of checking a catalogue against a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub total: usize,
    /// Referenced files that aren't in the folder (relative paths).
    pub missing: Vec<String>,
}

impl Check {
    pub fn complete(&self) -> bool {
        self.missing.is_empty()
    }
}

impl Catalogue {
    /// Build a catalogue from absolute paths. `items` uses absolute paths in
    /// `FrameEntry::file`; they are rewritten relative to the common root.
    pub fn from_absolute(items: Vec<Item>) -> Result<Self> {
        let paths: Vec<PathBuf> = frames_of(&items).map(|f| PathBuf::from(&f.file)).collect();
        if paths.is_empty() {
            bail!("nothing to save");
        }
        let root = common_root(&paths);
        let rel = |f: &mut FrameEntry| -> Result<()> {
            let p = PathBuf::from(&f.file);
            let r = p.strip_prefix(&root).with_context(|| {
                format!(
                    "{} is outside {} (all photos in a catalogue must be on the same drive)",
                    p.display(),
                    root.display()
                )
            })?;
            f.file = to_portable(r);
            Ok(())
        };
        let mut items = items;
        for it in &mut items {
            match it {
                Item::Frame(f) => rel(f)?,
                Item::Roll(r) => r.frames.iter_mut().try_for_each(rel)?,
            }
        }
        Ok(Self { format: FORMAT.into(), version: VERSION, root, items })
    }

    pub fn frames(&self) -> impl Iterator<Item = &FrameEntry> {
        frames_of(&self.items)
    }

    pub fn len(&self) -> usize {
        self.frames().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Absolute path of an entry under `root`.
    pub fn resolve(root: &Path, entry: &FrameEntry) -> PathBuf {
        let mut p = root.to_path_buf();
        p.extend(entry.file.split('/').filter(|s| !s.is_empty()));
        p
    }

    /// Does `root` hold every referenced file (same relative names)?
    pub fn check(&self, root: &Path) -> Check {
        let missing = self.frames().filter(|f| !Self::resolve(root, f).is_file()).map(|f| f.file.clone()).collect();
        Check { total: self.len(), missing }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        // Write next to the target, then rename: a crash never leaves a
        // half-written catalogue behind.
        let tmp = path.with_extension(format!("{EXTENSION}.tmp"));
        std::fs::write(&tmp, json).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let cat: Self = serde_json::from_str(&text).with_context(|| format!("{} is not a valid catalogue", path.display()))?;
        if cat.format != FORMAT {
            bail!("{} is not a frontierscan catalogue", path.display());
        }
        if cat.version > VERSION {
            bail!("{} was saved by a newer version of frontierscan", path.display());
        }
        for f in cat.frames() {
            let rel = Path::new(&f.file);
            if rel.is_absolute()
                || rel.has_root()
                || rel
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
            {
                bail!("{} contains an invalid image path: {}", path.display(), f.file);
            }
        }
        Ok(cat)
    }
}

pub fn is_catalogue(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

fn frames_of(items: &[Item]) -> impl Iterator<Item = &FrameEntry> {
    items.iter().flat_map(|it| match it {
        Item::Frame(f) => std::slice::from_ref(f).iter(),
        Item::Roll(r) => r.frames.iter(),
    })
}

/// Deepest folder containing every path.
fn common_root(paths: &[PathBuf]) -> PathBuf {
    let parent = |p: &PathBuf| p.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut root = parent(&paths[0]);
    for p in &paths[1..] {
        while !p.starts_with(&root) {
            match root.parent() {
                Some(up) => root = up.to_path_buf(),
                None => break,
            }
        }
    }
    root
}

fn to_portable(p: &Path) -> String {
    p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(p: &str) -> FrameEntry {
        FrameEntry { file: p.into(), params: EditParams::default() }
    }

    #[test]
    fn root_is_deepest_common_folder() {
        let items = vec![
            Item::Roll(RollEntry { name: "A".into(), frames: vec![entry("/scans/2024/a/1.jpg"), entry("/scans/2024/a/2.jpg")], ..Default::default() }),
            Item::Frame(entry("/scans/2024/b/x.tif")),
        ];
        let cat = Catalogue::from_absolute(items).unwrap();
        assert_eq!(cat.root, PathBuf::from("/scans/2024"));
        let files: Vec<_> = cat.frames().map(|f| f.file.as_str()).collect();
        assert_eq!(files, ["a/1.jpg", "a/2.jpg", "b/x.tif"]);

        let single = Catalogue::from_absolute(vec![Item::Frame(entry("/s/r/1.jpg"))]).unwrap();
        assert_eq!(single.root, PathBuf::from("/s/r"));
        assert_eq!(single.frames().next().unwrap().file, "1.jpg");
    }

    #[test]
    fn roundtrip_and_relocate() {
        let dir = std::env::temp_dir().join(format!("fscat-test-{}", std::process::id()));
        let (old, new) = (dir.join("old"), dir.join("new"));
        for d in [&old, &new] {
            std::fs::create_dir_all(d.join("roll")).unwrap();
        }
        for n in ["roll/1.jpg", "roll/2.jpg"] {
            std::fs::write(old.join(n), b"x").unwrap();
        }
        let mut params = EditParams::default();
        params.rotation = 3;
        params.look.exposure = 0.4;
        let items = vec![Item::Roll(RollEntry {
            name: "Portra".into(),
            iso: "400".into(),
            push: 1,
            expanded: true,
            frames: vec![
                FrameEntry { file: old.join("roll/1.jpg").to_string_lossy().into(), params: params.clone() },
                entry(&old.join("roll/2.jpg").to_string_lossy()),
            ],
            ..Default::default()
        })];
        let cat = Catalogue::from_absolute(items).unwrap();
        let file = dir.join("session.fscat");
        cat.save(&file).unwrap();
        let back = Catalogue::load(&file).unwrap();
        assert_eq!(back, cat);
        assert!(back.check(&back.root).complete());

        // the new folder is missing one file → rejected, then accepted
        // both scans live in old/roll, so that is the root
        assert_eq!(back.root, old.join("roll"));
        let moved = new.join("roll");
        std::fs::write(moved.join("1.jpg"), b"x").unwrap();
        let c = back.check(&moved);
        assert_eq!(c.missing, vec!["2.jpg".to_string()]);
        std::fs::write(moved.join("2.jpg"), b"x").unwrap();
        assert!(back.check(&moved).complete());
        assert_eq!(Catalogue::resolve(&moved, back.frames().next().unwrap()), moved.join("1.jpg"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_paths_escaping_the_root() {
        let dir = std::env::temp_dir().join(format!("fscat-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cat = Catalogue::from_absolute(vec![Item::Frame(entry("/a/b.jpg"))]).unwrap();
        cat.items = vec![Item::Frame(entry("../../etc/passwd"))];
        let file = dir.join("bad.fscat");
        cat.save(&file).unwrap();
        assert!(Catalogue::load(&file).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
