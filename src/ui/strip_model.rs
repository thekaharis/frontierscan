//! Filmstrip data model: ordering of frames and rolls, independent of the UI
//! so it can be unit-tested.

pub type FrameId = u64;
pub type RollId = u64;

/// A roll of film: a named group of frames plus what was shot on it.
#[derive(Clone, Debug)]
pub struct Roll {
    pub id: RollId,
    pub name: String,
    pub film: String,
    pub iso: String,
    /// Push (+) / pull (−) in stops.
    pub push: i32,
    pub notes: String,
    pub expanded: bool,
    pub frames: Vec<FrameId>,
}

impl Roll {
    pub fn push_label(&self) -> String {
        match self.push {
            0 => "Box".into(),
            p if p > 0 => format!("+{p}"),
            p => format!("\u{2212}{}", -p),
        }
    }
    /// "Portra 400 · +1" style summary for the folder card.
    pub fn film_line(&self) -> String {
        let film = self.film.trim();
        let iso = self.iso.trim();
        let mut s = match (film.is_empty(), iso.is_empty()) {
            (true, true) => String::new(),
            (false, true) => film.to_string(),
            (true, false) => format!("ISO {iso}"),
            (false, false) => {
                if film.contains(iso) {
                    film.to_string()
                } else {
                    format!("{film} {iso}")
                }
            }
        };
        if self.push != 0 {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(&format!("{} push", self.push_label()));
        }
        s
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StripItem {
    Frame(FrameId),
    Roll(RollId),
}

/// Where a drag would land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// Before/after a frame (inside whatever container holds it).
    Frame { id: FrameId, after: bool },
    /// Before/after a roll folder at the top level.
    RollEdge { id: RollId, after: bool },
    /// Into a roll (appended).
    IntoRoll(RollId),
    /// End of the top-level strip.
    End,
}

/// Top-level items plus the rolls they reference.
#[derive(Default, Clone, Debug)]
pub struct Strip {
    pub items: Vec<StripItem>,
    pub rolls: Vec<Roll>,
    next_id: u64,
}

impl Strip {
    pub fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn roll(&self, id: RollId) -> Option<&Roll> {
        self.rolls.iter().find(|r| r.id == id)
    }

    pub fn roll_mut(&mut self, id: RollId) -> Option<&mut Roll> {
        self.rolls.iter_mut().find(|r| r.id == id)
    }

    pub fn roll_of(&self, frame: FrameId) -> Option<RollId> {
        self.rolls.iter().find(|r| r.frames.contains(&frame)).map(|r| r.id)
    }

    /// Every frame in strip order (roll contents included).
    pub fn order(&self) -> Vec<FrameId> {
        let mut out = Vec::new();
        for it in &self.items {
            match *it {
                StripItem::Frame(id) => out.push(id),
                StripItem::Roll(r) => {
                    if let Some(r) = self.roll(r) {
                        out.extend(&r.frames)
                    }
                }
            }
        }
        out
    }

    /// Frames as shown on screen (collapsed rolls hide their frames).
    pub fn visible_order(&self) -> Vec<FrameId> {
        let mut out = Vec::new();
        for it in &self.items {
            match *it {
                StripItem::Frame(id) => out.push(id),
                StripItem::Roll(r) => {
                    if let Some(r) = self.roll(r).filter(|r| r.expanded) {
                        out.extend(&r.frames)
                    }
                }
            }
        }
        out
    }

    /// Top-level item that holds this frame.
    pub fn top_item_of(&self, frame: FrameId) -> StripItem {
        match self.roll_of(frame) {
            Some(r) => StripItem::Roll(r),
            None => StripItem::Frame(frame),
        }
    }

    pub fn unique_roll_name(&self, base: &str, except: Option<RollId>) -> String {
        let base = base.trim();
        let base = if base.is_empty() { "Roll" } else { base };
        let taken = |n: &str| self.rolls.iter().any(|r| Some(r.id) != except && r.name.eq_ignore_ascii_case(n));
        if !taken(base) {
            return base.to_string();
        }
        (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap()
    }

    /// New empty roll at top-level position `at` (or the end).
    pub fn create_roll(&mut self, name: &str, at: Option<usize>) -> RollId {
        let id = self.new_id();
        let name = self.unique_roll_name(name, None);
        self.rolls.push(Roll {
            id,
            name,
            film: String::new(),
            iso: String::new(),
            push: 0,
            notes: String::new(),
            expanded: true,
            frames: Vec::new(),
        });
        let at = at.unwrap_or(self.items.len()).min(self.items.len());
        self.items.insert(at, StripItem::Roll(id));
        id
    }

    pub fn push_frame(&mut self, id: FrameId, roll: Option<RollId>) {
        match roll.and_then(|r| self.roll_mut(r)) {
            Some(r) => r.frames.push(id),
            None => self.items.push(StripItem::Frame(id)),
        }
    }

    /// Remove frames from wherever they are (rolls stay, possibly empty).
    pub fn detach(&mut self, ids: &[FrameId]) {
        self.items.retain(|it| !matches!(it, StripItem::Frame(f) if ids.contains(f)));
        for r in &mut self.rolls {
            r.frames.retain(|f| !ids.contains(f));
        }
    }

    /// Move frames (keeping their relative strip order) to `target`.
    pub fn move_frames(&mut self, ids: &[FrameId], target: DropTarget) {
        if let DropTarget::Frame { id, .. } = target {
            if ids.contains(&id) {
                return; // dropped onto itself
            }
        }
        let order = self.order();
        let mut moving: Vec<FrameId> = order.iter().copied().filter(|f| ids.contains(f)).collect();
        moving.extend(ids.iter().copied().filter(|f| !order.contains(f)));
        self.detach(&moving);
        match target {
            DropTarget::Frame { id, after } => {
                if let Some(rid) = self.roll_of(id) {
                    let r = self.roll_mut(rid).unwrap();
                    let pos = r.frames.iter().position(|f| *f == id).unwrap() + after as usize;
                    r.frames.splice(pos..pos, moving);
                } else if let Some(pos) = self.items.iter().position(|it| *it == StripItem::Frame(id)) {
                    let pos = pos + after as usize;
                    self.items.splice(pos..pos, moving.into_iter().map(StripItem::Frame));
                } else {
                    self.items.extend(moving.into_iter().map(StripItem::Frame));
                }
            }
            DropTarget::RollEdge { id, after } => {
                let pos = self.items.iter().position(|it| *it == StripItem::Roll(id)).map(|p| p + after as usize);
                let pos = pos.unwrap_or(self.items.len());
                self.items.splice(pos..pos, moving.into_iter().map(StripItem::Frame));
            }
            DropTarget::IntoRoll(rid) => match self.roll_mut(rid) {
                Some(r) => r.frames.extend(moving),
                None => self.items.extend(moving.into_iter().map(StripItem::Frame)),
            },
            DropTarget::End => self.items.extend(moving.into_iter().map(StripItem::Frame)),
        }
    }

    /// Reorder a roll folder at the top level.
    pub fn move_roll(&mut self, rid: RollId, target: DropTarget) {
        let (anchor, after) = match target {
            DropTarget::Frame { id, after } => match self.roll_of(id) {
                Some(r) if r == rid => return,
                Some(r) => (StripItem::Roll(r), after),
                None => (StripItem::Frame(id), after),
            },
            DropTarget::RollEdge { id, after } if id != rid => (StripItem::Roll(id), after),
            DropTarget::IntoRoll(id) if id != rid => (StripItem::Roll(id), false),
            DropTarget::End => {
                self.items.retain(|it| *it != StripItem::Roll(rid));
                self.items.push(StripItem::Roll(rid));
                return;
            }
            _ => return,
        };
        self.items.retain(|it| *it != StripItem::Roll(rid));
        let pos = self.items.iter().position(|it| *it == anchor).map(|p| p + after as usize).unwrap_or(self.items.len());
        self.items.insert(pos, StripItem::Roll(rid));
    }

    /// Dissolve a roll, putting its frames where the folder was.
    pub fn ungroup(&mut self, rid: RollId) {
        let Some(pos) = self.items.iter().position(|it| *it == StripItem::Roll(rid)) else { return };
        let frames = self.roll(rid).map(|r| r.frames.clone()).unwrap_or_default();
        self.items.splice(pos..=pos, frames.into_iter().map(StripItem::Frame));
        self.rolls.retain(|r| r.id != rid);
    }

    /// Would dropping this drag at `target` leave everything where it was?
    /// (`frames`/`origin` for a frame drag, `roll` for a folder drag.) Such a
    /// drag is really a click that moved a pixel or two.
    pub fn drop_lands_on_itself(&self, frames: &[FrameId], origin: Option<FrameId>, roll: Option<RollId>, target: Option<DropTarget>) -> bool {
        match (target, roll) {
            (None, _) => true,
            (Some(DropTarget::Frame { id, .. }), None) => frames.contains(&id) || origin == Some(id),
            (Some(DropTarget::Frame { id, .. }), Some(r)) => self.roll_of(id) == Some(r),
            (Some(DropTarget::RollEdge { id, .. } | DropTarget::IntoRoll(id)), Some(r)) => id == r,
            _ => false,
        }
    }

    /// Group frames into a new roll placed where the first of them sits.
    pub fn group(&mut self, ids: &[FrameId], name: &str) -> RollId {
        let order = self.order();
        let first = order.iter().find(|f| ids.contains(f)).copied();
        let at = first.and_then(|f| {
            let top = self.top_item_of(f);
            self.items.iter().position(|it| *it == top)
        });
        let rid = self.create_roll(name, at);
        self.move_frames(ids, DropTarget::IntoRoll(rid));
        rid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip_with(n: u64) -> (Strip, Vec<FrameId>) {
        let mut s = Strip::default();
        let ids: Vec<_> = (0..n).map(|_| s.new_id()).collect();
        for &id in &ids {
            s.push_frame(id, None);
        }
        (s, ids)
    }

    #[test]
    fn reorder_single_and_multi() {
        let (mut s, f) = strip_with(5);
        s.move_frames(&[f[0]], DropTarget::Frame { id: f[3], after: true });
        assert_eq!(s.order(), vec![f[1], f[2], f[3], f[0], f[4]]);
        // multi-move keeps relative order regardless of selection order
        s.move_frames(&[f[4], f[1]], DropTarget::Frame { id: f[2], after: false });
        assert_eq!(s.order(), vec![f[1], f[4], f[2], f[3], f[0]]);
        // dropping onto a moved item is a no-op
        s.move_frames(&[f[2], f[3]], DropTarget::Frame { id: f[3], after: true });
        assert_eq!(s.order(), vec![f[1], f[4], f[2], f[3], f[0]]);
        s.move_frames(&[f[1]], DropTarget::End);
        assert_eq!(s.order(), vec![f[4], f[2], f[3], f[0], f[1]]);
    }

    #[test]
    fn group_into_roll_and_out_again() {
        let (mut s, f) = strip_with(5);
        let r = s.group(&[f[3], f[1]], "Portra");
        assert_eq!(s.items[1], StripItem::Roll(r), "folder sits where the first grouped frame was");
        assert_eq!(s.roll(r).unwrap().frames, vec![f[1], f[3]]);
        assert_eq!(s.order(), vec![f[0], f[1], f[3], f[2], f[4]]);
        // move one out of the roll next to a top-level frame
        s.move_frames(&[f[3]], DropTarget::Frame { id: f[4], after: true });
        assert_eq!(s.roll(r).unwrap().frames, vec![f[1]]);
        assert_eq!(*s.items.last().unwrap(), StripItem::Frame(f[3]));
        // move into the roll between members
        s.move_frames(&[f[0]], DropTarget::Frame { id: f[1], after: false });
        assert_eq!(s.roll(r).unwrap().frames, vec![f[0], f[1]]);
        s.ungroup(r);
        assert!(s.rolls.is_empty());
        assert_eq!(s.order(), vec![f[0], f[1], f[2], f[4], f[3]]);
    }

    #[test]
    fn roll_reorder_and_unique_names() {
        let (mut s, f) = strip_with(3);
        let a = s.group(&[f[0]], "Roll");
        let b = s.group(&[f[2]], "roll");
        assert_eq!(s.roll(b).unwrap().name, "roll 2");
        s.move_roll(b, DropTarget::RollEdge { id: a, after: false });
        assert_eq!(s.items, vec![StripItem::Roll(b), StripItem::Roll(a), StripItem::Frame(f[1])]);
        // dropping a roll onto a frame inside another roll places it next to that roll
        s.move_roll(b, DropTarget::Frame { id: f[0], after: true });
        assert_eq!(s.items, vec![StripItem::Roll(a), StripItem::Roll(b), StripItem::Frame(f[1])]);
        s.move_roll(a, DropTarget::End);
        assert_eq!(s.items.last(), Some(&StripItem::Roll(a)));
        assert_eq!(s.unique_roll_name("Roll", Some(a)), "Roll");
    }

    #[test]
    fn jittery_clicks_are_recognised() {
        let (mut s, f) = strip_with(4);
        let r = s.group(&[f[1], f[2]], "R");
        // whole roll selected, then a shaky click on one of its photos
        assert!(s.drop_lands_on_itself(&[f[1], f[2]], Some(f[2]), None, Some(DropTarget::Frame { id: f[2], after: true })));
        assert!(s.drop_lands_on_itself(&[f[0]], Some(f[0]), None, None));
        // a real move is not a click
        assert!(!s.drop_lands_on_itself(&[f[0]], Some(f[0]), None, Some(DropTarget::Frame { id: f[3], after: false })));
        assert!(!s.drop_lands_on_itself(&[f[0]], Some(f[0]), None, Some(DropTarget::IntoRoll(r))));
        // folder card: onto itself or one of its own photos
        assert!(s.drop_lands_on_itself(&[], None, Some(r), Some(DropTarget::RollEdge { id: r, after: false })));
        assert!(s.drop_lands_on_itself(&[], None, Some(r), Some(DropTarget::Frame { id: f[1], after: true })));
        assert!(!s.drop_lands_on_itself(&[], None, Some(r), Some(DropTarget::Frame { id: f[3], after: true })));
    }

    #[test]
    fn collapsed_rolls_hide_from_visible_order() {
        let (mut s, f) = strip_with(3);
        let r = s.group(&[f[1]], "R");
        s.roll_mut(r).unwrap().expanded = false;
        assert_eq!(s.visible_order(), vec![f[0], f[2]]);
        assert_eq!(s.order(), vec![f[0], f[1], f[2]]);
    }
}
