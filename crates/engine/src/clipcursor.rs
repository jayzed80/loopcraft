//! The clips at the keyboard's cursor on the playlist grid. The cursor (a tick and a track) is the
//! grid's own, and each command is told where it stands: it places what the playlist is to place
//! there, or works on the clips it is given (the selection), else on the clips under the cursor
//! with the rest of their groups. A grid step is what the grid snaps to. Every command is one undo
//! step, however many clips it changes, and their shortcuts work on the grid only
//! ([`PLAYLIST_GRID`]): there the plain arrows move the cursor, so the bindings stay free for these.

use loopcraft_project::{MAX_TICK, Tick};
use serde_json::{Value, json};

use crate::arrange::{clip_list, in_sight};
use crate::bounce::sub;
use crate::commands::{Command, PLAYLIST_GRID, cmd, missing, scoped, tick, whole};
use crate::{Error, Result, Session};

const AT: &str = "tick, track (the cursor), clips? (indexes; the clips under the cursor when omitted), step? (ticks; a beat when omitted)";

pub const COMMANDS: &[Command] = &[
    scoped(
        PLAYLIST_GRID,
        cmd(
            "playlist.cursorPlace",
            "Place or select clip at cursor",
            "",
            "Enter",
            "tick, track (the cursor), pattern? (the selected one when omitted) | automation? (an automation clip): on a clip, selects it (and its group) instead",
            place,
        ),
    ),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorDelete", "Delete clips at cursor", "", "Delete", AT, delete)),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorEarlier", "Move clips a step earlier", "", "Alt+Left", AT, |s, p| nudge(s, p, -1, 0))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorLater", "Move clips a step later", "", "Alt+Right", AT, |s, p| nudge(s, p, 1, 0))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorUp", "Move clips a track up", "", "Alt+Up", AT, |s, p| nudge(s, p, 0, -1))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorDown", "Move clips a track down", "", "Alt+Down", AT, |s, p| nudge(s, p, 0, 1))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorEndLater", "Lengthen clips at the end", "", "Plus", AT, |s, p| trim(s, p, Edge::End, 1))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorEndEarlier", "Shorten clips at the end", "", "Minus", AT, |s, p| trim(s, p, Edge::End, -1))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorStartEarlier", "Lengthen clips at the start", "", "Alt+Plus", AT, |s, p| trim(s, p, Edge::Start, -1))),
    scoped(PLAYLIST_GRID, cmd("playlist.cursorStartLater", "Shorten clips at the start", "", "Alt+Minus", AT, |s, p| trim(s, p, Edge::Start, 1))),
];

/// Where the cursor stands: a tick and a track of the project.
fn cursor(s: &Session, p: &Value) -> Result<(Tick, usize)> {
    let at = tick(p, "tick").ok_or_else(|| Error::BadParam("'tick' (the cursor's place in ticks) is required".into()))?;
    let track = p.get("track").and_then(whole).ok_or_else(|| Error::BadParam("'track' must be a non-negative integer".into()))?;
    if track >= s.project.tracks.len() {
        return Err(missing("track", track));
    }
    Ok((at, track))
}

/// The clips under the cursor, with the rest of their groups. A track's frozen clips wait behind
/// the audio that plays for them and are not at the cursor.
fn under(s: &Session, (at, track): (Tick, usize), visible: bool) -> Vec<usize> {
    let here = s.project.clips.iter().enumerate().filter(|(_, c)| c.track == track && !c.frozen_original() && (c.start..c.end()).contains(&at));
    crate::workspace::grouped(&s.project, here.map(|(i, _)| i).collect(), visible)
}

/// Whether the command is given the clips to work on. Given, they must be clip indexes: only a
/// command that names none works on the clips under the cursor.
fn given(p: &Value) -> bool {
    p.get("clips").is_some()
}

/// The clips a command works on: those it is given, else those under the cursor (maybe none).
fn chosen(s: &Session, p: &Value, at: (Tick, usize)) -> Result<Vec<usize>> {
    if given(p) { clip_list(s, p) } else { Ok(under(s, at, in_sight(p)?)) }
}

/// A grid step in ticks: the one asked for, else a beat.
fn step(s: &Session, p: &Value, at: Tick) -> Tick {
    tick(p, "step").filter(|step| *step > 0).unwrap_or_else(|| s.project.bars().at(at).beat)
}

fn place(s: &mut Session, p: &Value) -> Result<Value> {
    let at = cursor(s, p)?;
    let here = under(s, at, in_sight(p)?);
    if !here.is_empty() {
        return Ok(json!({"clips": here}));
    }
    let mut add = json!({"track": at.1, "start": at.0});
    for key in ["pattern", "automation"] {
        if let Some(v) = p.get(key) {
            add[key] = v.clone();
        }
    }
    sub(s, "playlist.addClip", &add)
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let at = cursor(s, p)?;
    let clips = chosen(s, p, at)?;
    if clips.is_empty() {
        return Ok(json!({"removed": 0}));
    }
    sub(s, "playlist.removeClips", &json!({"clips": clips, "inSight": in_sight(p)?}))
}

/// Moves the clips `steps` grid steps along and `tracks` tracks over, and the cursor with them.
/// With no clips there, the cursor goes alone; clips that cannot go (the song's start, the last
/// track, a track locked to other content) stop or stay, and the cursor goes as far as they did.
fn nudge(s: &mut Session, p: &Value, steps: i64, tracks: i64) -> Result<Value> {
    let (at, track) = cursor(s, p)?;
    let clips = chosen(s, p, (at, track))?;
    let tracks = if tracks != 0 && in_sight(p)? {
        let mut next = track as i64 + tracks;
        while (0..s.project.tracks.len() as i64).contains(&next) && s.project.group_of(next as usize).is_some_and(|g| g.folded) {
            next += tracks;
        }
        if (0..s.project.tracks.len() as i64).contains(&next) { next - track as i64 } else { 0 }
    } else {
        tracks
    };
    let by = steps * i64::from(step(s, p, at));
    let (dstart, dtrack) = if clips.is_empty() {
        (by, tracks)
    } else {
        let moved = sub(s, "playlist.moveClips", &json!({"clips": clips, "dstart": by, "dtrack": tracks, "inSight": in_sight(p)?}))?;
        (moved["dstart"].as_i64().unwrap_or(0), moved["dtrack"].as_i64().unwrap_or(0))
    };
    let last = s.project.tracks.len().saturating_sub(1) as i64;
    let to = ((i64::from(at) + dstart).clamp(0, i64::from(MAX_TICK)), (track as i64 + dtrack).clamp(0, last));
    Ok(json!({"clips": clips, "cursor": [to.0, to.1]}))
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Start,
    End,
}

/// Moves an edge of each clip a grid step later (`way` 1) or earlier (-1). From the start, what a
/// clip plays stays where it is: the clip gives some of it up or takes some back, no further back
/// than the start of its source. A clip is never made shorter than a step (or than it is, when it
/// is shorter already), nor started before the song. Working on the clip under the cursor, the
/// cursor stays on it: where the trim left the cursor outside, it goes to the clip's new start (or
/// to its last step), so the next key finds the same clip.
fn trim(s: &mut Session, p: &Value, edge: Edge, way: i64) -> Result<Value> {
    let (at, track) = cursor(s, p)?;
    let clips = chosen(s, p, (at, track))?;
    let (step, follow) = (i64::from(step(s, p, at)), !given(p));
    let by = way * step;
    let (mut trimmed, mut to) = (Vec::new(), i64::from(at));
    for i in clips {
        let Some(c) = s.project.clips.get(i) else { continue };
        let (start, end, least) = (i64::from(c.start), i64::from(c.end()), i64::from(c.len).min(step));
        let (to_start, to_end) = match edge {
            Edge::End => (start, (end + by).clamp(start + least, i64::from(MAX_TICK).max(start + least))),
            // (No earlier than the start of its source, nor than the start of the song.)
            Edge::Start => ((start + by).clamp((start - i64::from(c.offset)).max(0), end - least), end),
        };
        if (to_start, to_end) == (start, end) {
            continue;
        }
        if follow && c.track == track && (start..end).contains(&i64::from(at)) {
            to = if to < to_start {
                to_start
            } else if to >= to_end {
                (to_end - step).max(to_start)
            } else {
                to
            };
        }
        let offset = i64::from(c.offset) + to_start - start;
        sub(s, "playlist.setClip", &json!({"clip": i, "start": to_start, "len": to_end - to_start, "offset": offset}))?;
        trimmed.push(i);
    }
    Ok(json!({"trimmed": trimmed, "cursor": [to, track]}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn spans(s: &Session) -> Vec<(usize, Tick, Tick, Tick)> {
        s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect()
    }

    #[test]
    fn omitted_step_uses_the_beat_at_the_cursor() {
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"bar": 2, "name": "7/8"}));
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 384, "len": 96}));
        run(&mut s, "playlist.cursorLater", json!({"tick": 384, "track": 0}));
        assert_eq!(spans(&s), [(0, 432, 96, 0)]);
        run(&mut s, "playlist.cursorEndEarlier", json!({"tick": 432, "track": 0}));
        assert_eq!(spans(&s), [(0, 432, 48, 0)]);
    }

    #[test]
    fn a_clip_is_placed_moved_trimmed_and_deleted_at_the_cursor_each_an_undo_step() {
        let mut s = Session::default();
        let bar = s.project.pattern_len(0);
        // Placed where the cursor stands; there again, it is selected instead of placed twice.
        assert_eq!(run(&mut s, "playlist.cursorPlace", json!({"tick": 96, "track": 1}))["clip"], 0);
        assert_eq!(spans(&s), [(1, 96, bar, 0)]);
        assert_eq!(run(&mut s, "playlist.cursorPlace", json!({"tick": 200, "track": 1}))["clips"], json!([0]));
        assert_eq!(s.project.clips.len(), 1);

        // Moved a step (a beat when none is given) and a track, and the cursor goes along.
        assert_eq!(run(&mut s, "playlist.cursorLater", json!({"tick": 96, "track": 1, "step": 24})), json!({"clips": [0], "cursor": [120, 1]}));
        assert_eq!(run(&mut s, "playlist.cursorDown", json!({"tick": 120, "track": 1}))["cursor"], json!([120, 2]));
        assert_eq!(run(&mut s, "playlist.cursorEarlier", json!({"tick": 120, "track": 2}))["cursor"], json!([24, 2]));
        assert_eq!(spans(&s), [(2, 24, bar, 0)]);
        // At the start of the song it stops, and the cursor with it.
        assert_eq!(run(&mut s, "playlist.cursorEarlier", json!({"tick": 24, "track": 2}))["cursor"], json!([0, 2]));
        assert_eq!(spans(&s), [(2, 0, bar, 0)]);

        // The end moves; the start moves and what the clip plays stays where it was.
        run(&mut s, "playlist.cursorEndLater", json!({"tick": 0, "track": 2}));
        run(&mut s, "playlist.cursorStartLater", json!({"tick": 0, "track": 2}));
        assert_eq!(spans(&s), [(2, 96, bar, 96)]);
        run(&mut s, "playlist.cursorEndEarlier", json!({"tick": 96, "track": 2, "step": 48}));
        assert_eq!(spans(&s), [(2, 96, bar - 48, 96)]);
        // No further back than the start of what it plays.
        run(&mut s, "playlist.cursorStartEarlier", json!({"tick": 96, "track": 2, "step": 384}));
        assert_eq!(spans(&s), [(2, 0, bar + 48, 0)]);

        assert_eq!(run(&mut s, "playlist.cursorDelete", json!({"tick": 10, "track": 2}))["removed"], 1);
        assert!(s.project.clips.is_empty());
        // Ten commands that changed the clips, ten undo steps back to an empty playlist.
        assert_eq!(run(&mut s, "edit.step", json!({"steps": -10}))["moved"], 10);
        assert!(s.project.clips.is_empty() && s.history().0.is_empty(), "{:?}", s.history());
    }

    #[test]
    fn the_selection_goes_before_what_is_under_the_cursor_and_bad_cursors_are_refused() {
        let mut s = Session::default();
        for (track, start) in [(0, 0), (1, 0), (0, 768)] {
            run(&mut s, "playlist.addClip", json!({"track": track, "start": start, "len": 384}));
        }
        let undo = s.history().0.len();
        // Several clips are one step to undo, and they keep their shape.
        run(&mut s, "playlist.cursorEndEarlier", json!({"tick": 5000, "track": 3, "clips": [0, 1], "step": 96}));
        run(&mut s, "playlist.cursorDown", json!({"tick": 0, "track": 0, "clips": [0, 1]}));
        assert_eq!(spans(&s), [(1, 0, 288, 0), (2, 0, 288, 0), (0, 768, 384, 0)]);
        assert_eq!(s.history().0.len(), undo + 2);
        // Nothing under the cursor and nothing given: the cursor moves alone, nothing else changes.
        assert_eq!(run(&mut s, "playlist.cursorUp", json!({"tick": 400, "track": 0}))["cursor"], json!([400, 0]));
        assert_eq!(run(&mut s, "playlist.cursorDelete", json!({"tick": 400, "track": 0}))["removed"], 0);
        assert_eq!(run(&mut s, "playlist.cursorStartLater", json!({"tick": 400, "track": 0}))["trimmed"], json!([]));
        assert_eq!(s.history().0.len(), undo + 2);
        // A shortened clip is never shorter than a step.
        run(&mut s, "playlist.cursorStartLater", json!({"tick": 800, "track": 0, "step": 1000}));
        assert_eq!(spans(&s)[2], (0, 768, 384, 0));

        for bad in [
            json!({"track": 0}),
            json!({"tick": 0}),
            json!({"tick": 0, "track": 999}),
            json!({"tick": 0, "track": -1}),
            json!({"tick": 0, "track": 0, "clips": [9]}),
        ] {
            assert!(s.execute("playlist.cursorDelete", &bad).is_err(), "{bad}");
        }
        assert_eq!(spans(&s).len(), 3);
    }

    #[test]
    fn a_trim_keeps_the_cursor_on_its_clip_and_never_reaches_before_the_song() {
        let mut s = Session::default();
        let bar = s.project.pattern_len(0);
        run(&mut s, "playlist.cursorPlace", json!({"tick": 0, "track": 0}));
        // Shortened at the start with nothing selected, again and again: the cursor follows the start.
        assert_eq!(run(&mut s, "playlist.cursorStartLater", json!({"tick": 0, "track": 0}))["cursor"], json!([96, 0]));
        assert_eq!(run(&mut s, "playlist.cursorStartLater", json!({"tick": 96, "track": 0}))["cursor"], json!([192, 0]));
        assert_eq!(spans(&s), [(0, 192, bar - 192, 192)]);
        // Shortened at the end past the cursor, it goes to the clip's last step.
        assert_eq!(run(&mut s, "playlist.cursorEndEarlier", json!({"tick": 288, "track": 0}))["cursor"], json!([192, 0]));
        assert_eq!(spans(&s), [(0, 192, bar - 288, 192)]);

        // Moved to the song's start with part of its source cut off, it cannot be lengthened
        // before the song: nothing changes, not its end, not what it plays.
        run(&mut s, "playlist.moveClips", json!({"clips": [0], "dstart": -192}));
        let before = spans(&s);
        assert_eq!(before, [(0, 0, bar - 288, 192)]);
        assert_eq!(run(&mut s, "playlist.cursorStartEarlier", json!({"tick": 0, "track": 0}))["trimmed"], json!([]));
        assert_eq!(spans(&s), before);

        // Clips that are named must be clips: a bad list is refused, not taken for the clip under the cursor.
        let history = s.history();
        let project = s.project.clone();
        assert!(s.execute("playlist.cursorDelete", &json!({"track": 0.9, "tick": 0})).is_err());
        for bad in [Value::Null, json!("0"), json!([]), json!({"clip": 0}), json!(0), json!(["0"])] {
            for id in ["playlist.cursorDelete", "playlist.cursorLater", "playlist.cursorEndLater", "playlist.cursorStartLater"] {
                assert!(s.execute(id, &json!({"tick": 0, "track": 0, "clips": bad})).is_err(), "{id} {bad}");
            }
        }
        assert_eq!(s.project, project);
        assert_eq!(s.history(), history);
    }

    #[test]
    fn the_cursor_commands_are_the_grids_and_clash_only_with_each_other() {
        let grid: Vec<&Command> = crate::COMMANDS.iter().filter(|c| c.scope == PLAYLIST_GRID).collect();
        assert_eq!(grid.len(), COMMANDS.len());
        // Their keys are free on the grid, whatever the same keys do elsewhere.
        assert!(crate::COMMANDS.iter().any(|c| c.scope.is_empty() && c.shortcut == "Alt+Left"));
        let mut keys: Vec<&str> = grid.iter().map(|c| c.shortcut).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), grid.len());
    }
}
