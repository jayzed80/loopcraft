//! The piano roll's grid from the keyboard: the commands its cursor runs. Each acts on one point
//! of a channel's notes in a pattern, `start` (ticks) on `key`, as the cursor gives it: on the
//! notes in `indexes` (the selection) when it is given, else on the notes that sound there. They
//! are ordinary commands (an undo step each, callable from scripts, the CLI and MCP), but their
//! shortcuts are the grid's own: they run only while the grid has the keyboard, and a combination
//! bound to one of them is taken from no command elsewhere ([`on_grid`]).

use loopcraft_project::{MAX_TICK, NOTE_COLORS, Note, PPQ, STEP};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, need, note_indexes, notes_mut, num, tick};
use crate::{Result, Session};

/// What every one of them is addressed with.
macro_rules! at {
    ($rest:literal) => {
        concat!(
            "channel?, pattern?, start (ticks), key, indexes? (the selection: acted on instead of the note that sounds at start on key, the latest to start where several do)",
            $rest
        )
    };
}

pub const COMMANDS: &[Command] = &[
    cmd(
        "pianoRoll.addNote",
        "Add note at cursor",
        "",
        "Insert",
        "channel?, pattern?, start (ticks), key, len? (ticks), vel? (0–1), slide?, porta?, color? (0–15)",
        add,
    ),
    cmd(
        "pianoRoll.selectNote",
        "Select note at cursor",
        "",
        "Enter",
        "channel?, pattern?, start (ticks), key, len?, slide?, porta?, color? (of the note written where there is none: ticks, a slide or portamento note, its colour group)",
        select,
    ),
    cmd("pianoRoll.moveLeft", "Move notes left", "", "Alt+Left", at!(", grid? (ticks, default a step)"), |s, p| nudge(s, p, -1, 0)),
    cmd("pianoRoll.moveRight", "Move notes right", "", "Alt+Right", at!(", grid? (ticks, default a step)"), |s, p| nudge(s, p, 1, 0)),
    cmd("pianoRoll.moveUp", "Move notes up", "", "Alt+Up", at!(", semitones? (default 1)"), |s, p| nudge(s, p, 0, 1)),
    cmd("pianoRoll.moveDown", "Move notes down", "", "Alt+Down", at!(", semitones? (default 1)"), |s, p| nudge(s, p, 0, -1)),
    cmd("pianoRoll.lengthen", "Lengthen notes", "", "Equals", at!(", grid? (ticks, default a step)"), |s, p| stretch(s, p, 1)),
    cmd("pianoRoll.shorten", "Shorten notes", "", "Minus", at!(", grid? (ticks, default a step; never shorter than that)"), |s, p| stretch(s, p, -1)),
    cmd("pianoRoll.startEarlier", "Lengthen notes at the start", "", "Alt+Equals", at!(", grid? (ticks, default a step)"), |s, p| trim_start(s, p, -1)),
    cmd("pianoRoll.startLater", "Shorten notes at the start", "", "Alt+Minus", at!(", grid? (ticks, default a step; never shorter than that)"), |s, p| {
        trim_start(s, p, 1)
    }),
    cmd("pianoRoll.deleteNotes", "Delete notes at cursor", "", "Delete", at!(""), remove),
];

/// Whether the command `id` is one of the grid's: its shortcut runs it only on the grid, and
/// shares its combination with no command elsewhere.
pub fn on_grid(id: &str) -> bool {
    COMMANDS.iter().any(|c| c.id == id)
}

/// The combinations no grid command can have: Tab and Shift+Tab take the keyboard off the grid,
/// Escape lets go of it, and none of them can also edit notes on the way.
pub fn reserved(shortcut: &str) -> Option<&'static str> {
    // (Esc is the same key as Escape to the keyboard.)
    let (held, key) = shortcut.rsplit_once('+').unwrap_or(("", shortcut));
    match (held, if key == "Esc" { "Escape" } else { key }) {
        ("" | "Shift", "Tab") => Some("Tab and Shift+Tab move the keyboard off the grid"),
        ("", "Escape") => Some("Escape lets go of the grid"),
        _ => None,
    }
}

/// Every combination that runs a grid command, as `shortcut_of` has them bound, in the order the
/// grid tries them (the first that matches a key runs): each command's shortcut; a move's with
/// Ctrl as well, which goes a bar or an octave (`true`); and while lengthening and deleting keep
/// their own shortcuts, + (the key = shares, with or without Shift, and the keypad's) and
/// Backspace (the delete key of a Mac) as well.
pub fn bindings(shortcut_of: impl Fn(&str) -> String) -> Vec<(String, &'static str, bool)> {
    let bound: Vec<(String, &'static str, bool)> = COMMANDS.iter().map(|c| (shortcut_of(c.id), c.id, false)).filter(|(keys, ..)| !keys.is_empty()).collect();
    let far: Vec<_> = bound
        .iter()
        .filter(|(keys, id, _)| id.starts_with("pianoRoll.move") && !keys.starts_with("Ctrl+"))
        .map(|(keys, id, _)| (format!("Ctrl+{keys}"), *id, true))
        .collect();
    let own = |id: &str| COMMANDS.iter().any(|c| c.id == id && shortcut_of(id) == c.shortcut);
    let also = [
        ("Plus", "pianoRoll.lengthen"),
        ("Shift+Plus", "pianoRoll.lengthen"),
        ("Alt+Plus", "pianoRoll.startEarlier"),
        ("Shift+Alt+Plus", "pianoRoll.startEarlier"),
        ("Backspace", "pianoRoll.deleteNotes"),
    ];
    let also = also.into_iter().filter(|(_, id)| own(id)).map(|(keys, id)| (keys.to_string(), id, false));
    bound.into_iter().chain(far).chain(also).collect()
}

/// The most a press moves or stretches by: the longest bar a time signature makes (32/1: 32 whole
/// notes), five octaves.
const MAX_GRID: f64 = (PPQ * 4 * 32) as f64;
const MAX_SEMITONES: f64 = 60.0;

/// The point the cursor stands on.
fn point(p: &Value) -> Result<(u32, u8)> {
    need(p, "start")?;
    Ok((tick(p, "start").unwrap_or(0), need(p, "key")?.clamp(0.0, 127.0) as u8))
}

/// The notes that sound at `start` on `key`, by index.
fn under(notes: &[Note], at: (u32, u8)) -> Vec<usize> {
    top(notes, at).into_iter().collect()
}

/// The note under the cursor at `start` on `key`: of those that sound there, the one that started
/// last (where two start together, the one drawn over the other). Where notes overlap, the keys
/// act on that one alone: the one just written, the one the cursor stands at the head of.
pub fn top(notes: &[Note], (start, key): (u32, u8)) -> Option<usize> {
    let sounds = |n: &Note| n.key == key && (n.start..n.start.saturating_add(n.len.max(1))).contains(&start);
    notes.iter().enumerate().filter(|(_, n)| sounds(n)).max_by_key(|(i, n)| (n.start, *i)).map(|(i, _)| i)
}

/// The notes a command acts on: the selection when given, else what sounds under the cursor.
fn group(notes: &[Note], p: &Value) -> Result<Vec<usize>> {
    let at = point(p)?;
    if p.get("indexes").is_some_and(|v| !v.is_null()) { note_indexes(p, notes.len()) } else { Ok(under(notes, at)) }
}

/// A grid in ticks, a step when omitted.
fn grid(p: &Value) -> u32 {
    num(p, "grid").map_or(STEP, |g| g.clamp(1.0, MAX_GRID) as u32)
}

/// A note at the cursor, a slide or portamento note as the draw mode says. One that already
/// starts there on that key is not written twice: it is answered with instead (`added` false).
fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let at = point(p)?;
    let len = tick(p, "len").unwrap_or(2 * STEP).max(1);
    let vel = num(p, "vel").map_or(Note::default().vel, |v| v.clamp(0.0, 1.0) as f32);
    let (slide, porta) = (flag(p, "slide")?.unwrap_or(false), flag(p, "porta")?.unwrap_or(false));
    let color = num(p, "color").map_or(0, |c| c.clamp(0.0, f64::from(NOTE_COLORS - 1)) as u8);
    let notes = notes_mut(s, p)?;
    // (Of several that start there, the one [`top`] gives: the last, drawn over the others.)
    if let Some(i) = notes.iter().rposition(|n| (n.start, n.key) == at) {
        return Ok(json!({"indexes": [i], "added": false}));
    }
    notes.push(Note { start: at.0, key: at.1, len, vel, slide, porta, color, ..Note::default() });
    Ok(json!({"indexes": [notes.len() - 1], "added": true}))
}

/// The notes that sound at the cursor, to be selected; where there are none, a note is written there.
fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let at = point(p)?;
    let found = under(notes_mut(s, p)?, at);
    if found.is_empty() { add(s, p) } else { Ok(json!({"indexes": found, "added": false})) }
}

/// Moves the notes by `across` grids and `up` semitones, all of them or none: a note that would
/// leave the grid keeps them all where they are (`moved` false).
fn nudge(s: &mut Session, p: &Value, across: i64, up: i64) -> Result<Value> {
    let semitones = match num(p, "semitones") {
        None => 1,
        Some(n) if !n.is_finite() || n < 0.0 => return Err(crate::Error::BadParam(format!("'semitones' must be 0 or greater, not {n}"))),
        Some(0.0) => 0,
        Some(n) => n.clamp(1.0, MAX_SEMITONES) as i64,
    };
    let (dtick, dkey) = (across * i64::from(grid(p)), up * semitones);
    if dtick == 0 && dkey == 0 {
        let notes = notes_mut(s, p)?;
        let picked = group(notes, p)?;
        return Ok(json!({"indexes": picked, "moved": false, "dstart": 0, "dkey": 0}));
    }
    let notes = notes_mut(s, p)?;
    let picked = group(notes, p)?;
    let lands = |n: &Note| {
        let (start, key) = (i64::from(n.start) + dtick, i64::from(n.key) + dkey);
        (0..=i64::from(MAX_TICK)).contains(&start) && (0..=127).contains(&key)
    };
    let fits = picked.iter().filter_map(|i| notes.get(*i)).all(lands);
    if fits {
        // (The indexes are distinct: each note moves once.)
        for &i in &picked {
            if let Some(n) = notes.get_mut(i) {
                n.start = (i64::from(n.start) + dtick) as u32;
                n.key = (i64::from(n.key) + dkey) as u8;
            }
        }
    }
    Ok(json!({"indexes": picked, "moved": fits && !picked.is_empty(), "dstart": dtick, "dkey": dkey}))
}

/// Makes the notes a grid longer (`by` 1) or shorter (-1). Shortening stops at a grid's length,
/// and leaves a note that is shorter still as it is. Lengthening stops at the end of the grid, and
/// never shortens a note that already reaches past it.
fn stretch(s: &mut Session, p: &Value, by: i64) -> Result<Value> {
    let step = grid(p);
    let notes = notes_mut(s, p)?;
    let picked = group(notes, p)?;
    let mut changed = 0;
    for &i in &picked {
        let Some(n) = notes.get_mut(i) else { continue };
        let longest = MAX_TICK.saturating_sub(n.start).max(1);
        let len = if by > 0 { n.len.saturating_add(step).min(longest).max(n.len) } else { n.len.saturating_sub(step).max(n.len.min(step)) };
        changed += usize::from(len != n.len);
        n.len = len;
    }
    let lens: Vec<u32> = picked.iter().filter_map(|i| notes.get(*i)).map(|n| n.len).collect();
    // `changed`: how many of them are another length now (none, at the shortest or the end of the grid).
    Ok(json!({"indexes": picked, "lens": lens, "changed": changed}))
}

/// Moves each note's start a grid earlier (`way` < 0) or later (`way` > 0), keeping its end fixed.
/// Earlier stops at tick 0; later stops at a grid's length (leaving a note shorter than a grid as
/// it is). When acting on the note under the cursor (no `indexes`), the returned `cursor` follows
/// a trimmed start so the next press finds the same note.
fn trim_start(s: &mut Session, p: &Value, way: i64) -> Result<Value> {
    let at = point(p)?;
    let follow = p.get("indexes").is_none_or(Value::is_null);
    let step = grid(p);
    let notes = notes_mut(s, p)?;
    let picked = group(notes, p)?;
    let (mut changed, mut cursor) = (0usize, at.0);
    for &i in &picked {
        let Some(n) = notes.get_mut(i) else { continue };
        if way < 0 {
            let delta = n.start.min(step).min(MAX_TICK.saturating_sub(n.len));
            n.start -= delta;
            n.len += delta;
            changed += usize::from(delta > 0);
            if follow && delta > 0 {
                cursor = n.start;
            }
        } else {
            let min_len = n.len.min(step);
            let max_trim = n.len.saturating_sub(min_len);
            let delta = step.min(max_trim).min(MAX_TICK.saturating_sub(n.start));
            n.start += delta;
            n.len -= delta;
            changed += usize::from(delta > 0);
            if follow && cursor < n.start {
                cursor = n.start;
            }
        }
    }
    let starts: Vec<u32> = picked.iter().filter_map(|i| notes.get(*i)).map(|n| n.start).collect();
    let lens: Vec<u32> = picked.iter().filter_map(|i| notes.get(*i)).map(|n| n.len).collect();
    Ok(json!({"indexes": picked, "starts": starts, "lens": lens, "changed": changed, "cursor": cursor}))
}

/// Deletes the selection, or what sounds at the cursor.
fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    let notes = notes_mut(s, p)?;
    let doomed = group(notes, p)?;
    let mut i = 0;
    notes.retain(|_| {
        i += 1;
        doomed.binary_search(&(i - 1)).is_err()
    });
    Ok(json!({"removed": doomed.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn notes(s: &Session) -> Vec<(u32, u8, u32)> {
        let id = s.project.channels[s.channel].id;
        s.project.patterns[s.pattern].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.key, n.len)).collect()
    }

    #[test]
    fn the_grid_commands_write_select_move_stretch_and_delete_at_a_point_one_undo_step_each() {
        let mut s = Session::default();
        let at = |start: u32, key: u8| json!({"start": start, "key": key});
        // Written once: a second press on the same start and key answers with the note.
        assert_eq!(run(&mut s, "pianoRoll.addNote", at(0, 60)), json!({"indexes": [0], "added": true}));
        assert_eq!(run(&mut s, "pianoRoll.addNote", at(0, 60)), json!({"indexes": [0], "added": false}));
        assert_eq!(notes(&s), [(0, 60, 48)]);
        // Selecting finds what sounds there (inside the note too), and writes where nothing does.
        assert_eq!(run(&mut s, "pianoRoll.selectNote", at(24, 60))["indexes"], json!([0]));
        assert_eq!(run(&mut s, "pianoRoll.selectNote", json!({"start": 96, "key": 62, "len": 24}))["added"], true);
        assert_eq!(notes(&s), [(0, 60, 48), (96, 62, 24)]);
        // A move takes what is under the cursor, or the selection; Ctrl's bar or octave is a bigger grid.
        run(&mut s, "pianoRoll.moveRight", at(0, 60));
        run(&mut s, "pianoRoll.moveUp", json!({"start": 0, "key": 0, "indexes": [0, 1], "semitones": 12}));
        assert_eq!(notes(&s), [(24, 72, 48), (96, 74, 24)]);
        // All or nothing at the edge of the grid.
        let out = run(&mut s, "pianoRoll.moveLeft", json!({"start": 0, "key": 0, "indexes": [0, 1], "grid": 48}));
        assert_eq!((out["moved"].clone(), notes(&s)), (json!(false), vec![(24, 72, 48), (96, 74, 24)]));
        // Longer and shorter by the grid; shortening stops at one grid.
        run(&mut s, "pianoRoll.lengthen", at(24, 72));
        assert_eq!(run(&mut s, "pianoRoll.shorten", json!({"start": 0, "key": 0, "indexes": [0, 1]}))["lens"], json!([48, 24]));
        assert_eq!(notes(&s), [(24, 72, 48), (96, 74, 24)]);
        // Nothing under the cursor: nothing changes, and no undo step is made.
        let undo = s.undo.len();
        assert_eq!(run(&mut s, "pianoRoll.deleteNotes", at(0, 30))["removed"], 0);
        assert_eq!(s.undo.len(), undo);
        assert_eq!(run(&mut s, "pianoRoll.deleteNotes", at(100, 74))["removed"], 1);
        assert_eq!(notes(&s), [(24, 72, 48)]);
        // Each change was a step of its own.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(24, 72, 48), (96, 74, 24)]);
        // Without the point, or with a selection that is not there, nothing is done.
        let kept = s.project.clone();
        for (id, p) in [
            ("pianoRoll.addNote", json!({"key": 60})),
            ("pianoRoll.moveUp", json!({"start": 0})),
            ("pianoRoll.deleteNotes", json!({"start": 0, "key": 1, "indexes": [9]})),
        ] {
            assert!(s.execute(id, &p).is_err(), "{id} {p}");
        }
        assert_eq!(s.project, kept);
    }

    #[test]
    fn where_notes_overlap_the_cursor_acts_on_the_latest_to_start_and_a_resize_counts_what_changed() {
        let mut s = Session::default();
        run(&mut s, "pianoRoll.addNote", json!({"start": 0, "key": 60, "len": 48}));
        run(&mut s, "pianoRoll.addNote", json!({"start": 24, "key": 60, "len": 48}));
        assert_eq!(run(&mut s, "pianoRoll.selectNote", json!({"start": 30, "key": 60}))["indexes"], json!([1]));
        assert_eq!(run(&mut s, "pianoRoll.selectNote", json!({"start": 10, "key": 60}))["indexes"], json!([0]));
        // At the shortest, a resize changes nothing and says so; of two, only the one that changed counts.
        assert_eq!(run(&mut s, "pianoRoll.shorten", json!({"start": 30, "key": 60}))["changed"], 1);
        assert_eq!(run(&mut s, "pianoRoll.shorten", json!({"start": 30, "key": 60}))["changed"], 0);
        assert_eq!(run(&mut s, "pianoRoll.shorten", json!({"start": 0, "key": 0, "indexes": [0, 1]}))["changed"], 1);
        assert_eq!(run(&mut s, "pianoRoll.deleteNotes", json!({"start": 24, "key": 60}))["removed"], 1);
        assert_eq!(notes(&s), [(0, 60, 24)]);
        assert_eq!((reserved("Esc").is_some(), reserved("Shift+Esc")), (true, None));
    }

    #[test]
    fn of_two_notes_that_start_together_insert_and_enter_answer_with_the_same_one() {
        let mut s = Session::default();
        run(&mut s, "note.add", json!({"start": 0, "key": 60, "len": 96}));
        run(&mut s, "note.add", json!({"start": 0, "key": 60, "len": 24}));
        let at = json!({"start": 0, "key": 60});
        assert_eq!(run(&mut s, "pianoRoll.addNote", at.clone()), json!({"indexes": [1], "added": false}));
        assert_eq!(run(&mut s, "pianoRoll.selectNote", at.clone())["indexes"], json!([1]));
        // What the grid tells of the cursor's note is that one too, and Delete takes that one.
        let id = s.project.channels[s.channel].id;
        assert_eq!(top(&s.project.patterns[0].notes[&id], (0, 60)), Some(1));
        run(&mut s, "pianoRoll.deleteNotes", at);
        assert_eq!(notes(&s), [(0, 60, 96)]);
    }

    #[test]
    fn lengthening_never_shortens_a_note_that_reaches_past_the_end_of_the_grid() {
        let mut s = Session::default();
        let start = MAX_TICK - 12;
        run(&mut s, "pianoRoll.addNote", json!({"start": start, "key": 60, "len": 48}));
        run(&mut s, "pianoRoll.lengthen", json!({"start": start, "key": 60}));
        assert_eq!(notes(&s), [(start, 60, 48)]);
        // Short of the end, it grows up to it.
        run(&mut s, "note.set", json!({"index": 0, "len": 4}));
        run(&mut s, "pianoRoll.lengthen", json!({"start": start, "key": 60}));
        assert_eq!(notes(&s), [(start, 60, 12)]);
    }

    #[test]
    fn a_bar_of_the_longest_time_signature_is_moved_and_stretched_whole() {
        let mut s = Session::default();
        run(&mut s, "pattern.timeSignature", json!({"name": "32/1"}));
        let bar = s.project.bar_ticks();
        assert_eq!(bar, 12_288);
        run(&mut s, "pianoRoll.addNote", json!({"start": 0, "key": 60, "len": 48}));
        run(&mut s, "pianoRoll.moveRight", json!({"start": 0, "key": 60, "grid": bar}));
        run(&mut s, "pianoRoll.lengthen", json!({"start": bar, "key": 60, "grid": bar}));
        assert_eq!(notes(&s), [(bar, 60, 48 + bar)]);
    }

    #[test]
    fn the_grid_bindings_are_the_shortcuts_then_ctrl_moves_then_the_second_keys() {
        let own = |id: &str| COMMANDS.iter().find(|c| c.id == id).map_or(String::new(), |c| c.shortcut.to_string());
        let all = bindings(own);
        assert_eq!(all.len(), COMMANDS.len() + 4 + 5);
        assert!(all.contains(&("Ctrl+Alt+Right".into(), "pianoRoll.moveRight", true)) && all.contains(&("Backspace".into(), "pianoRoll.deleteNotes", false)));
        assert!(
            all.contains(&("Alt+Plus".into(), "pianoRoll.startEarlier", false)) && all.contains(&("Shift+Alt+Plus".into(), "pianoRoll.startEarlier", false))
        );
        // Rebound, deleting and start-earlier lose their second keys; a move already with Ctrl has no Ctrl variant.
        let rebound = bindings(|id| {
            if id == "pianoRoll.deleteNotes" {
                "D".into()
            } else if id == "pianoRoll.startEarlier" {
                "Alt+B".into()
            } else if id == "pianoRoll.moveLeft" {
                "Ctrl+J".into()
            } else {
                own(id)
            }
        });
        assert!(!rebound.iter().any(|(keys, ..)| matches!(keys.as_str(), "Backspace" | "Alt+Plus" | "Shift+Alt+Plus" | "Ctrl+Ctrl+J")));
        assert_eq!((reserved("Tab").is_some(), reserved("Shift+Tab").is_some(), reserved("Ctrl+Tab")), (true, true, None));
    }

    #[test]
    fn insert_and_enter_write_the_kind_of_note_the_draw_mode_says_and_enter_still_selects() {
        let mut s = Session::default();
        let flags = |s: &Session| {
            let id = s.project.channels[s.channel].id;
            s.project.patterns[s.pattern].notes.get(&id).into_iter().flatten().map(|n| (n.slide, n.porta)).collect::<Vec<_>>()
        };
        run(&mut s, "pianoRoll.addNote", json!({"start": 0, "key": 60, "porta": true}));
        run(&mut s, "pianoRoll.selectNote", json!({"start": 96, "key": 60, "slide": true}));
        run(&mut s, "pianoRoll.addNote", json!({"start": 192, "key": 60}));
        assert_eq!(flags(&s), [(false, true), (true, false), (false, false)]);
        // On a note, Enter selects it and changes nothing; Insert answers with it.
        let out = run(&mut s, "pianoRoll.selectNote", json!({"start": 100, "key": 60, "porta": true}));
        assert_eq!((out["indexes"].clone(), out["added"].clone()), (json!([1]), json!(false)));
        run(&mut s, "pianoRoll.addNote", json!({"start": 0, "key": 60, "slide": true}));
        assert_eq!(flags(&s), [(false, true), (true, false), (false, false)]);
    }

    #[test]
    fn only_grid_commands_are_on_the_grid() {
        assert!(on_grid("pianoRoll.moveLeft") && !on_grid("marker.prev") && !on_grid("note.edit"));
    }

    #[test]
    fn nudge_with_zero_moves_nothing_and_negative_is_refused() {
        let mut s = Session::default();
        run(&mut s, "pianoRoll.addNote", json!({"start": 192, "key": 60, "len": 48}));
        let down = run(&mut s, "pianoRoll.moveDown", json!({"start": 192, "key": 60, "semitones": 0}));
        assert_eq!((down["moved"].clone(), down["dkey"].clone()), (json!(false), json!(0)));
        let up = run(&mut s, "pianoRoll.moveUp", json!({"start": 192, "key": 60, "semitones": 0}));
        assert_eq!((up["moved"].clone(), up["dkey"].clone()), (json!(false), json!(0)));
        assert!(s.execute("pianoRoll.moveDown", &json!({"start": 192, "key": 60, "semitones": -3})).is_err());
        let id = s.project.channels[s.channel].id;
        assert_eq!(s.project.patterns[s.pattern].notes[&id][0].key, 60);
        let frac_up = run(&mut s, "pianoRoll.moveUp", json!({"start": 192, "key": 60, "semitones": 0.5}));
        assert_eq!((frac_up["moved"].clone(), frac_up["dkey"].clone()), (json!(true), json!(1)));
        assert_eq!(s.project.patterns[s.pattern].notes[&id][0].key, 61);
        let frac_down = run(&mut s, "pianoRoll.moveDown", json!({"start": 192, "key": 61, "semitones": 0.5}));
        assert_eq!((frac_down["moved"].clone(), frac_down["dkey"].clone()), (json!(true), json!(-1)));
        assert_eq!(s.project.patterns[s.pattern].notes[&id][0].key, 60);
    }

    #[test]
    fn trim_start_keeps_the_note_end_follows_the_cursor_and_stops_at_boundaries() {
        let mut s = Session::default();
        // A 3-step note starting at step 1 (tick 24), ending at tick 96.
        run(&mut s, "pianoRoll.addNote", json!({"start": 24, "key": 60, "len": 72}));
        // Trim start later twice from cursor at tick 24: end stays 96, cursor advances with start.
        let out = run(&mut s, "pianoRoll.startLater", json!({"start": 24, "key": 60}));
        assert_eq!((out["changed"].clone(), out["lens"].clone(), out["cursor"].clone()), (json!(1), json!([48]), json!(48)));
        assert_eq!(notes(&s), [(48, 60, 48)]);
        let out = run(&mut s, "pianoRoll.startLater", json!({"start": 48, "key": 60}));
        assert_eq!((out["changed"].clone(), out["lens"].clone(), out["cursor"].clone()), (json!(1), json!([24]), json!(72)));
        assert_eq!(notes(&s), [(72, 60, 24)]);
        // Stops at one step.
        let undo = s.undo.len();
        let out = run(&mut s, "pianoRoll.startLater", json!({"start": 72, "key": 60}));
        assert_eq!((out["changed"].clone(), out["lens"].clone(), out["cursor"].clone()), (json!(0), json!([24]), json!(72)));
        assert_eq!(notes(&s), [(72, 60, 24)]);
        assert_eq!(s.undo.len(), undo);
        // Extend start earlier back to tick 0, cursor follows, then stop at tick 0.
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 72, "key": 60}));
        assert_eq!((out["changed"].clone(), out["starts"].clone(), out["cursor"].clone()), (json!(1), json!([48]), json!(48)));
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 48, "key": 60}));
        assert_eq!((out["changed"].clone(), out["starts"].clone(), out["cursor"].clone()), (json!(1), json!([24]), json!(24)));
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 24, "key": 60}));
        assert_eq!((out["changed"].clone(), out["starts"].clone(), out["cursor"].clone()), (json!(1), json!([0]), json!(0)));
        assert_eq!(notes(&s), [(0, 60, 96)]);
        let undo = s.undo.len();
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 0, "key": 60}));
        assert_eq!((out["changed"].clone(), out["lens"].clone(), out["cursor"].clone()), (json!(0), json!([96]), json!(0)));
        assert_eq!(s.undo.len(), undo);
        // Selection mode trims longer notes while leaving shorter notes alone and keeping cursor fixed.
        run(&mut s, "pianoRoll.addNote", json!({"start": 120, "key": 64, "len": 12}));
        let out = run(&mut s, "pianoRoll.startLater", json!({"start": 0, "key": 60, "indexes": [0, 1]}));
        assert_eq!((out["changed"].clone(), out["lens"].clone(), out["cursor"].clone()), (json!(1), json!([72, 12]), json!(0)));
        assert_eq!(notes(&s), [(24, 60, 72), (120, 64, 12)]);
        // Selection mode startEarlier also keeps cursor fixed.
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 96, "key": 60, "indexes": [0]}));
        assert_eq!((out["changed"].clone(), out["starts"].clone(), out["cursor"].clone()), (json!(1), json!([0]), json!(96)));
        assert_eq!(notes(&s), [(0, 60, 96), (120, 64, 12)]);
    }

    #[test]
    fn start_earlier_clamps_note_length_to_max_tick() {
        let mut s = Session::default();
        run(&mut s, "pianoRoll.addNote", json!({"start": 24, "key": 60, "len": MAX_TICK}));
        let undo = s.undo.len();
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 24, "key": 60}));
        assert_eq!((out["changed"].clone(), out["lens"].clone()), (json!(0), json!([MAX_TICK])));
        assert_eq!(notes(&s), [(24, 60, MAX_TICK)]);
        assert_eq!(s.undo.len(), undo);
        run(&mut s, "pianoRoll.addNote", json!({"start": 24, "key": 62, "len": MAX_TICK - 10}));
        let out = run(&mut s, "pianoRoll.startEarlier", json!({"start": 24, "key": 62}));
        assert_eq!(
            (out["changed"].clone(), out["starts"].clone(), out["lens"].clone(), out["cursor"].clone()),
            (json!(1), json!([14]), json!([MAX_TICK]), json!(14))
        );
        assert_eq!(notes(&s), [(24, 60, MAX_TICK), (14, 62, MAX_TICK)]);
    }
}
