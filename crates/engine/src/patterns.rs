//! Keeping the list of patterns in order: moving one to another place, merging two and clearing
//! out the ones nothing uses. (Adding, cloning, deleting, splitting and the rest are in
//! `commands.rs`; deleting goes through [`relist`] here.)
//!
//! A playlist clip names its pattern by its place in the list, and so does the session's
//! selection: whatever moves or removes patterns goes through [`relist`], which renumbers both.
//! (The playlist's clipboard finds its patterns again by itself: see `arrange::relocate`.)

use std::sync::Arc;

use loopcraft_project::{ClipSource, MAX_PATTERN_BARS, Pattern};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, index, missing};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd("pattern.move", "Move pattern", "", "", "pattern?, to (its new place in the list; the last when past it)", move_to),
    cmd(
        "pattern.merge",
        "Merge with next",
        "Patterns/Merge with next",
        "",
        "pattern?, with? (the pattern whose notes it takes, and which is removed: the next one when omitted)",
        merge,
    ),
    cmd("pattern.removeUnused", "Delete unused", "Patterns/Delete unused", "", "", remove_unused),
];

/// A clipboard can outlive a project. The IDs and their origin travel together through
/// edits, failed commands, undo and redo, even when a script opens another project.
#[derive(Clone, Default)]
pub(super) struct PatternIds {
    origin: Arc<()>,
    order: Vec<u64>,
}

impl PatternIds {
    pub(super) fn same_project(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.origin, &other.origin)
    }
}

impl PartialEq for PatternIds {
    fn eq(&self, other: &Self) -> bool {
        self.same_project(other) && self.order == other.order
    }
}

impl std::ops::Deref for PatternIds {
    type Target = [u64];

    fn deref(&self) -> &[u64] {
        &self.order
    }
}

fn next_pattern_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Most commands that create patterns append them, leaving existing places intact.
pub(crate) fn identify_appended(s: &mut Session) {
    let count = s.project.patterns.len();
    if s.pattern_ids.len() != count {
        Arc::make_mut(&mut s.pattern_ids).order.resize_with(count, next_pattern_id);
    }
}

/// Apply the playlist's pattern index map to operations that will use those indexes later.
pub(crate) fn follow_patterns(s: &mut Session, now: impl Fn(usize) -> Option<usize>) {
    let mut ids = vec![0; s.project.patterns.len()];
    for (old, &id) in s.pattern_ids.iter().enumerate() {
        if let Some(slot) = now(old).and_then(|i| ids.get_mut(i)) {
            *slot = id;
        }
    }
    for slot in ids.iter_mut().filter(|id| **id == 0) {
        *slot = next_pattern_id();
    }
    s.pattern_ids = Arc::new(PatternIds { origin: s.pattern_ids.origin.clone(), order: ids });
    crate::midiio::follow_patterns(s, now);
}

/// Puts the patterns in `order`, each named by the place it has now. One that is left out is
/// deleted, and its playlist clips with it; the clips of the others and the selection follow
/// their patterns to where they land. A project always has a pattern: with none kept, an empty one.
pub(crate) fn relist(s: &mut Session, order: &[usize]) {
    let selected = s.pattern;
    let project = s.edit();
    let mut old: Vec<Option<Pattern>> = std::mem::take(&mut project.patterns).into_iter().map(Some).collect();
    // Where each pattern landed, by its old place.
    let mut landed = vec![None; old.len()];
    for &was in order {
        if let (Some(pattern), Some(place)) = (old.get_mut(was).and_then(Option::take), landed.get_mut(was)) {
            *place = Some(project.patterns.len());
            project.patterns.push(pattern);
        }
    }
    if project.patterns.is_empty() {
        project.patterns.push(Pattern::default());
    }
    let now = |was: usize| landed.get(was).copied().flatten();
    for clips in project.clip_lists() {
        clips.retain_mut(|clip| match &mut clip.source {
            ClipSource::Pattern { index } => now(*index).map(|to| *index = to).is_some(),
            _ => true,
        });
    }
    // The picker's picks are places, which now hold other patterns (even identical ones).
    s.view.arrange.pattern_picks = None;
    // A selected pattern that went leaves the one that took its place selected.
    s.pattern = now(selected).unwrap_or(selected).min(s.project.patterns.len().saturating_sub(1));
    follow_patterns(s, now);
}

/// The addressed pattern's place, which must exist.
fn place(s: &Session, p: &Value, key: &str, default: usize) -> Result<usize> {
    let i = index(p, key, default)?;
    if i < s.project.patterns.len() { Ok(i) } else { Err(missing("pattern", i)) }
}

fn move_to(s: &mut Session, p: &Value) -> Result<Value> {
    let from = place(s, p, "pattern", s.pattern)?;
    let last = s.project.patterns.len().saturating_sub(1);
    let to = p.get("to").map(|_| index(p, "to", 0)).transpose()?.ok_or_else(|| Error::BadParam("'to' (a place in the list) is required".into()))?.min(last);
    let mut order: Vec<usize> = (0..=last).filter(|i| *i != from).collect();
    order.insert(to, from);
    // The moved pattern is the one in hand afterwards, as with Move up and Move down.
    s.pattern = from;
    relist(s, &order);
    Ok(json!({"pattern": to}))
}

/// The notes of `with` join the pattern's own, channel by channel; where both have a note in the
/// same place, both stay. The clips that played `with` play the merged pattern, and `with` goes.
fn merge(s: &mut Session, p: &Value) -> Result<Value> {
    let into = place(s, p, "pattern", s.pattern)?;
    let with = index(p, "with", into.saturating_add(1))?;
    if with == into {
        return Err(Error::BadParam("a pattern is merged with another one".into()));
    }
    let (count, bar) = (s.project.patterns.len(), s.project.bar_ticks().max(1));
    let Some(taken) = s.project.patterns.get(with).cloned() else {
        return Err(if p.get("with").is_some() { missing("pattern", with) } else { Error::NotFound("no pattern after this one to merge with".into()) });
    };
    let longest = s.project.pattern_len(into).max(s.project.pattern_len(with));
    let project = s.edit();
    let pattern = project.patterns.get_mut(into).ok_or_else(|| missing("pattern", into))?;
    if pattern.bars > 0 || taken.bars > 0 {
        // Only an automatic length can play past the limit for a set length. It must still
        // loop where the longer pattern did, even if the shorter one holds notes past there.
        let bars = longest.div_ceil(bar);
        pattern.bars = if bars <= MAX_PATTERN_BARS {
            bars
        } else {
            let fixed_end = if pattern.bars > 0 { pattern.end() } else { taken.end() };
            if fixed_end > longest {
                return Err(Error::BadParam("notes in the fixed-length pattern would extend the loop past both patterns".into()));
            }
            0
        };
    }
    let mut notes = 0;
    for (channel, taken) in taken.notes {
        notes += taken.len();
        pattern.notes.entry(channel).or_default().extend(taken);
    }
    for clip in project.clip_lists().flatten() {
        if clip.source == (ClipSource::Pattern { index: with }) {
            clip.source = ClipSource::Pattern { index: into };
        }
    }
    s.pattern = into;
    relist(s, &(0..count).filter(|i| *i != with).collect::<Vec<_>>());
    Ok(json!({"pattern": s.pattern, "notes": notes}))
}

/// Deletes every pattern that holds no notes and that no playlist clip plays.
fn remove_unused(s: &mut Session, _: &Value) -> Result<Value> {
    let project = &s.project;
    let played = |i: usize| project.all_clips().any(|clip| clip.source == ClipSource::Pattern { index: i });
    let kept: Vec<usize> =
        (0..project.patterns.len()).filter(|i| played(*i) || project.patterns.get(*i).is_some_and(|p| p.notes.values().any(|n| !n.is_empty()))).collect();
    // The one pattern a project always has is not an unused one.
    let removed = (project.patterns.len() - kept.len()).min(project.patterns.len().saturating_sub(1));
    if removed > 0 {
        relist(s, &if kept.is_empty() { vec![s.pattern] } else { kept });
    }
    Ok(json!({"removed": removed, "patterns": s.project.patterns.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    /// Patterns A, B, C, D (A and C with a note), a clip of each of A, B and C, and B selected.
    fn session() -> Session {
        let mut s = Session::default();
        run(&mut s, "pattern.set", json!({"name": "A"}));
        for name in ["B", "C", "D"] {
            run(&mut s, "pattern.add", json!({"name": name}));
        }
        run(&mut s, "note.add", json!({"pattern": 0, "channel": 0, "start": 0, "key": 60}));
        run(&mut s, "note.add", json!({"pattern": 2, "channel": 0, "start": 0, "key": 60}));
        run(&mut s, "note.add", json!({"pattern": 2, "channel": 1, "start": 96, "key": 64}));
        for (pattern, start) in [(0, 0), (1, 384), (2, 768)] {
            run(&mut s, "playlist.addClip", json!({"pattern": pattern, "track": pattern, "start": start}));
        }
        run(&mut s, "pattern.select", json!({"pattern": 1}));
        s
    }

    fn names(s: &Session) -> String {
        s.project.patterns.iter().map(|p| p.name.as_str()).collect()
    }

    /// The pattern each clip plays, by name, in the order the clips were placed.
    fn clips(s: &Session) -> String {
        let name = |clip: &loopcraft_project::Clip| match clip.source {
            ClipSource::Pattern { index } => s.project.patterns[index].name.clone(),
            _ => "?".into(),
        };
        s.project.clips.iter().map(name).collect()
    }

    fn selected(s: &Session) -> &str {
        &s.project.patterns[s.pattern].name
    }

    #[test]
    fn moving_a_pattern_takes_its_clips_and_the_selection_along() {
        let mut s = session();
        assert_eq!(run(&mut s, "pattern.move", json!({"pattern": 0, "to": 2}))["pattern"], 2);
        assert_eq!((names(&s).as_str(), clips(&s).as_str(), selected(&s)), ("BCAD", "ABC", "A"));
        // Past the end is the end; to where it is changes nothing and makes no undo step.
        run(&mut s, "pattern.move", json!({"to": 99}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str(), selected(&s)), ("BCDA", "ABC", "A"));
        let kept = s.project.clone();
        run(&mut s, "pattern.move", json!({"pattern": 3, "to": 3}));
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str()), ("ABCD", "ABC"));
        run(&mut s, "edit.redo", json!({}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str()), ("BCAD", "ABC"));
        for bad in [json!({}), json!({"to": -1}), json!({"pattern": 9, "to": 0})] {
            assert!(s.execute("pattern.move", &bad).is_err(), "{bad}");
        }
        assert_eq!(loopcraft_project::Project::clone(&s.project).sanitise(), Vec::<String>::new());
    }

    #[test]
    fn deleting_a_pattern_renumbers_clips_and_keeps_the_selection_on_its_pattern() {
        let mut s = session();
        run(&mut s, "pattern.select", json!({"pattern": 2}));
        run(&mut s, "pattern.remove", json!({"pattern": 0}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str(), selected(&s)), ("BCD", "BC", "C"), "the clip of A went with it");
        run(&mut s, "pattern.remove", json!({}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str(), selected(&s)), ("BD", "B", "D"), "the one that took its place is selected");
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str()), ("ABCD", "ABC"));
        assert!(s.execute("pattern.remove", &json!({"pattern": 4})).is_err());
    }

    #[test]
    fn merging_keeps_both_patterns_notes_and_points_the_clips_at_the_merged_one() {
        let mut s = session();
        // C has a note where A has one: both stay.
        let out = run(&mut s, "pattern.merge", json!({"pattern": 0, "with": 2}));
        assert_eq!(out, json!({"pattern": 0, "notes": 2}));
        let channel = |s: &Session, i: usize| s.project.channels[i].id;
        let merged = &s.project.patterns[0];
        assert_eq!((merged.notes[&channel(&s, 0)].len(), merged.notes[&channel(&s, 1)].len()), (2, 1));
        assert_eq!((names(&s).as_str(), clips(&s).as_str(), selected(&s)), ("ABD", "ABA", "A"));
        // Without `with` it is the next one; a set length grows to hold the longer of the two.
        run(&mut s, "note.add", json!({"pattern": 2, "channel": 0, "start": 1000, "key": 60}));
        run(&mut s, "pattern.length", json!({"pattern": 1, "bars": 1}));
        assert_eq!(run(&mut s, "pattern.merge", json!({"pattern": 1}))["pattern"], 1);
        assert_eq!((names(&s).as_str(), s.project.patterns[1].bars, s.project.pattern_len(1)), ("AB", 3, 1152));
        for _ in 0..4 {
            run(&mut s, "edit.undo", json!({}));
        }
        assert_eq!((names(&s).as_str(), clips(&s).as_str()), ("ABCD", "ABC"), "one undo step each");

        let kept = s.project.clone();
        for bad in [json!({"pattern": 3}), json!({"pattern": 1, "with": 1}), json!({"pattern": 0, "with": 9}), json!({"pattern": 9})] {
            assert!(s.execute("pattern.merge", &bad).is_err(), "{bad}");
        }
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
    }

    #[test]
    fn merging_with_a_fixed_length_keeps_the_longer_loop_in_either_order() {
        let mut s = Session::default();
        run(&mut s, "pattern.add", json!({}));
        run(&mut s, "pattern.length", json!({"pattern": 0, "bars": 1}));
        let start = MAX_PATTERN_BARS * s.project.bar_ticks();
        run(&mut s, "note.add", json!({"pattern": 1, "channel": 0, "start": start, "len": 1, "key": 60}));
        let end = s.project.pattern_len(1);
        assert!(end > start);
        for (into, with) in [(0, 1), (1, 0)] {
            run(&mut s, "pattern.merge", json!({"pattern": into, "with": with}));
            assert_eq!(s.project.pattern_len(0), end);
            assert_eq!(s.project.patterns[0].bars, 0);
            run(&mut s, "edit.undo", json!({}));
        }

        // Following the notes would now play an extra bar that neither pattern played.
        run(&mut s, "note.add", json!({"pattern": 0, "channel": 0, "start": end, "len": 1, "key": 62}));
        let kept = s.project.clone();
        for (into, with) in [(0, 1), (1, 0)] {
            assert!(s.execute("pattern.merge", &json!({"pattern": into, "with": with})).is_err());
            assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
        }
    }

    #[test]
    fn unused_patterns_are_the_empty_ones_no_clip_plays() {
        let mut s = session();
        run(&mut s, "pattern.select", json!({"pattern": 2}));
        // B is empty but placed, D is empty and nowhere.
        assert_eq!(run(&mut s, "pattern.removeUnused", json!({})), json!({"removed": 1, "patterns": 3}));
        assert_eq!((names(&s).as_str(), clips(&s).as_str(), selected(&s)), ("ABC", "ABC", "C"));
        assert_eq!(run(&mut s, "pattern.removeUnused", json!({}))["removed"], 0);
        assert!(s.history().0.last() == Some(&"Delete unused"));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(names(&s), "ABCD");
        // Find first empty picks the first without notes, used or not.
        assert_eq!(run(&mut s, "pattern.firstEmpty", json!({}))["pattern"], 1);
        // Find next empty looks after the selected pattern only, and makes one past the end.
        for id in ["pattern.nextEmpty", "pattern.nextEmptyNoName"] {
            let mut s = session();
            run(&mut s, "pattern.select", json!({"pattern": 2}));
            assert_eq!((run(&mut s, id, json!({}))["pattern"].clone(), s.pattern, names(&s).as_str()), (json!(3), 3, "ABCD"), "{id}");
            assert_eq!((run(&mut s, id, json!({}))["pattern"].clone(), s.pattern, s.project.patterns.len()), (json!(4), 4, 5), "{id}");
        }
        // Nothing but empty patterns: one stays, the selected one.
        let mut empty = Session::default();
        run(&mut empty, "pattern.add", json!({"name": "Two"}));
        assert_eq!(run(&mut empty, "pattern.removeUnused", json!({})), json!({"removed": 1, "patterns": 1}));
        assert_eq!(names(&empty), "Two");
        assert_eq!(run(&mut empty, "pattern.removeUnused", json!({}))["removed"], 0);
    }

    /// Split by channel makes the patterns and leaves the playlist as it is.
    #[test]
    fn splitting_by_channel_leaves_the_playlist_alone() {
        let mut s = session();
        let before = s.project.clips.clone();
        assert_eq!(run(&mut s, "pattern.splitByChannel", json!({"pattern": 2}))["patterns"], json!([4, 5]));
        assert_eq!((s.project.clips == before, s.project.patterns[4].notes.len(), s.project.patterns[5].notes.len()), (true, 1, 1));
    }
}
