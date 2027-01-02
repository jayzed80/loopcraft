//! Step-sequencer commands: the per-step values the channel rack's graph editor paints, and tools
//! for a whole row (rotate, randomize, clear, copy and paste). A step is the note that starts
//! inside a sixteenth cell and is no longer than one; its key and how late it plays within the cell
//! are free, so these commands and the piano roll still edit the same notes.

//!
//! The rack's own commands live here too: its selection of several channels (which the channel
//! commands work on when they are given no channel), its groups and the filter that shows one, and
//! the length a pattern is set to.

use loopcraft_project::{MAX_PATTERN_BARS, Note, NoteInput, ROOT_KEY, STEP};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, index, missing, need, no_history, notes_mut, num, pattern_mut, set_f32, text};
use crate::{Error, Result, Session};

/// The channel rack's own state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Ids of the selected channels. The selection counts while the focused channel
    /// (`Session::channel`) is one of them: see [`selection`].
    pub selected: Vec<u32>,
    /// The group the rack shows: `None` is every channel, an empty name the unsorted ones.
    pub filter: Option<String>,
}

/// The parameters of a command that works on several channels.
pub(crate) const MANY: &str = "channel?, channels? (indexes; the rack's selection when neither is given)";

/// The channels the rack shows, by index: all of them, or the ones in the group its filter names
/// (a group that is gone shows them all).
pub fn shown(s: &Session) -> impl Iterator<Item = usize> + '_ {
    let channels = &s.project.channels;
    let filter = s.view.rack.filter.as_deref().filter(|group| group.is_empty() || channels.iter().any(|c| c.group == *group));
    channels.iter().enumerate().filter(move |(_, c)| filter.is_none_or(|group| c.group == group)).map(|(i, _)| i)
}

/// The selected channels by index, ascending: the rack's selection while the focused channel is
/// part of it, else the focused channel alone. A selected channel the group filter hides is left
/// out until it is shown again, so no command changes or deletes rows that are out of sight.
pub fn selection(s: &Session) -> Vec<usize> {
    let selected = |i: &usize| s.project.channels.get(*i).is_some_and(|c| s.view.rack.selected.contains(&c.id));
    let picked: Vec<usize> = shown(s).filter(selected).collect();
    if picked.contains(&s.channel) { picked } else { vec![s.channel] }
}

/// The group names in use, sorted.
pub fn groups(project: &loopcraft_project::Project) -> Vec<&str> {
    let mut groups: Vec<&str> = project.channels.iter().map(|c| c.group.as_str()).filter(|g| !g.is_empty()).collect();
    groups.sort_unstable();
    groups.dedup();
    groups
}

/// The channels a command works on, ascending and each once: `channels`, else `channel`, else the selection.
pub(crate) fn targets(s: &Session, p: &Value) -> Result<Vec<usize>> {
    let mut list = match p.get("channels") {
        None | Some(Value::Null) if p.get("channel").is_some_and(|c| !c.is_null()) => vec![index(p, "channel", s.channel)?],
        None | Some(Value::Null) => selection(s),
        Some(Value::Array(list)) => {
            list.iter().map(crate::commands::whole).collect::<Option<_>>().ok_or_else(|| Error::BadParam("'channels' must be channel indexes".into()))?
        }
        Some(_) => return Err(Error::BadParam("'channels' must be a list of channel indexes".into())),
    };
    list.sort_unstable();
    list.dedup();
    Ok(list)
}

/// Runs a one-channel command on every channel `p` addresses, as one undo step: the last first
/// when `descending`, for commands that renumber the channels after theirs. With several, the
/// focus stays on the channel it was on.
pub(crate) fn each(s: &mut Session, p: &Value, descending: bool, run: fn(&mut Session, &Value) -> Result<Value>) -> Result<Value> {
    let mut list = targets(s, p)?;
    let one = |i: usize| {
        let mut q = p.as_object().cloned().unwrap_or_default();
        q.remove("channels");
        q.insert("channel".into(), json!(i));
        Value::Object(q)
    };
    let focus = s.project.channels.get(s.channel).map(|c| c.id);
    if descending {
        list.reverse();
    }
    let mut last = Value::Null;
    // Each channel's warnings are the answer's too.
    let mut warnings = Vec::new();
    for &i in &list {
        last = run(s, &one(i))?;
        let said = last.get("warnings").and_then(Value::as_array).into_iter().flatten();
        warnings.extend(said.filter_map(Value::as_str).map(String::from));
    }
    if list.len() == 1 {
        return Ok(last);
    }
    if let Some(at) = s.project.channels.iter().position(|c| Some(c.id) == focus) {
        s.channel = at;
    }
    Ok(crate::with_warnings(json!({"channels": list.len()}), warnings))
}

fn select_many(s: &mut Session, p: &Value) -> Result<Value> {
    let list =
        targets(s, &json!({"channels": p.get("channels").ok_or_else(|| Error::BadParam("'channels' (a list of channel indexes) is required".into()))?}))?;
    let channels = &s.project.channels;
    let ids = list.iter().map(|&i| channels.get(i).map(|c| c.id).ok_or_else(|| missing("channel", i))).collect::<Result<Vec<u32>>>()?;
    // The focus goes where it is asked to, else it stays if it is selected, else to the last one.
    let focus = index(p, "channel", if list.contains(&s.channel) { s.channel } else { list.last().copied().unwrap_or(s.channel) })?;
    if focus >= channels.len() {
        return Err(missing("channel", focus));
    }
    (s.view.rack.selected, s.channel) = (ids, focus);
    Ok(json!({"channels": selection(s), "channel": focus}))
}

fn group(s: &mut Session, p: &Value) -> Result<Value> {
    // `name` is what the menu's prompt hands over.
    let name = text(p, "group").or_else(|| text(p, "name")).ok_or_else(|| Error::BadParam("'group' (a name; empty is unsorted) is required".into()))?;
    // Cut to 32 characters, then trim again so a cut never leaves a trailing space.
    let name = name.trim().chars().take(32).collect::<String>().trim_end().to_string();
    let list = targets(s, p)?;
    for &i in &list {
        s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))?.group.clone_from(&name);
    }
    Ok(json!({"group": name, "channels": list}))
}

fn input(s: &mut Session, p: &Value) -> Result<Value> {
    let port: String =
        text(p, "port").ok_or_else(|| Error::BadParam("'port' (a MIDI input's name; empty is none) is required".into()))?.chars().take(256).collect();
    let midi = match &p["midiChannel"] {
        Value::Null => None,
        value => {
            let m = value
                .as_f64()
                .filter(|m| (1.0..=16.0).contains(m) && m.fract() == 0.0)
                .ok_or_else(|| Error::BadParam(format!("'midiChannel' must be a whole number from 1 to 16, not {value}")))?;
            Some(m as u8 - 1)
        }
    };
    let input = (!port.is_empty()).then_some(NoteInput { port, channel: midi });
    let list = targets(s, p)?;
    for &i in &list {
        s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))?.input.clone_from(&input);
    }
    Ok(json!({"input": input, "channels": list}))
}

fn filter(s: &mut Session, p: &Value) -> Result<Value> {
    let group = match p.get("group") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) if name.is_empty() || groups(&s.project).contains(&name.as_str()) => Some(name.clone()),
        Some(other) => return Err(Error::NotFound(format!("channel group {other}"))),
    };
    s.view.rack.filter = group;
    Ok(json!({"group": s.view.rack.filter}))
}

fn pattern_length(s: &mut Session, p: &Value) -> Result<Value> {
    let bars = need(p, "bars")?;
    if !(0.0..=f64::from(MAX_PATTERN_BARS)).contains(&bars) || bars.fract() != 0.0 {
        return Err(Error::BadParam(format!("'bars' must be a whole number from 0 (follow the notes) to {MAX_PATTERN_BARS}, not {bars}")));
    }
    let pattern = index(p, "pattern", s.pattern)?;
    pattern_mut(s, p)?.bars = bars as u32;
    Ok(json!({"bars": bars as u32, "ticks": s.project.pattern_len(pattern)}))
}

pub const COMMANDS: &[Command] = &[
    no_history(cmd(
        "channel.selectMany",
        "Select channels",
        "",
        "",
        "channels (indexes; [] leaves only the focused one), channel? (the one to focus)",
        select_many,
    )),
    cmd(
        "channel.group",
        "Move channels to group",
        "",
        "",
        "channel?, channels?, group (a name, cut to 32 characters; empty is unsorted; a new name makes the group)",
        group,
    ),
    cmd(
        "channel.input",
        "Receive notes from",
        "",
        "",
        "channel?, channels?, port (a MIDI input's name; empty follows the focused channel again), midiChannel? (1–16; every channel when omitted)",
        input,
    ),
    no_history(cmd(
        "channel.filter",
        "Show channel group",
        "",
        "",
        "group? (a group's name, or empty for the unsorted channels; every channel when omitted)",
        filter,
    )),
    cmd("pattern.length", "Set pattern length", "", "", "pattern?, bars (1–64; 0 follows the notes)", pattern_length),
    cmd(
        "step.set",
        "Set step values",
        "",
        "",
        "channel?, pattern?, step, velocity? (0–1), pan? (-1–1), pitch? (semitones from the root, ±24), shift? (0–1 of a step)",
        set,
    ),
    cmd("step.rotate", "Rotate steps", "", "", "channel?, pattern?, by (steps; negative is left; the first bar wraps)", rotate),
    cmd("step.randomize", "Randomize steps", "", "", "channel?, pattern?, density (0–1), seed? (the same seed gives the same steps)", randomize),
    cmd("step.clear", "Clear steps", "", "", "channel?, pattern? (longer notes are kept)", clear),
    cmd("step.copyRow", "Copy steps", "", "", "channel?, pattern?", copy_row),
    cmd("step.pasteRow", "Paste steps", "", "", "channel?, pattern? (replaces the row's steps)", paste_row),
];

pub(crate) fn is_step(n: &Note) -> bool {
    n.len <= STEP
}

/// Where the note the rack edits as step `step` is in `notes`: the step in that cell, else the
/// first note that starts in it.
pub fn in_cell(notes: &[Note], step: u32) -> Option<usize> {
    let cell = |n: &Note| n.start / STEP == step;
    notes.iter().position(|n| cell(n) && is_step(n)).or_else(|| notes.iter().position(cell))
}

fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let step = need(p, "step")?;
    if !(0.0..=4096.0).contains(&step) || step.fract() != 0.0 {
        return Err(Error::BadParam(format!("'step' must be a whole number from 0 to 4096, not {step}")));
    }
    let step = step as u32;
    let notes = notes_mut(s, p)?;
    let note = in_cell(notes, step).and_then(|at| notes.get_mut(at)).ok_or_else(|| Error::NotFound(format!("step {step} has no note")))?;
    set_f32(p, "velocity", &mut note.vel, 0.0, 1.0);
    set_f32(p, "pan", &mut note.pan, -1.0, 1.0);
    if let Some(pitch) = num(p, "pitch") {
        note.key = (f64::from(ROOT_KEY) + pitch.clamp(-24.0, 24.0).round()).clamp(0.0, 127.0) as u8;
    }
    if let Some(shift) = num(p, "shift") {
        // Never a whole step late: that would be the next step.
        note.start = step * STEP + ((shift.clamp(0.0, 1.0) * f64::from(STEP)).round() as u32).min(STEP - 1);
    }
    Ok(json!({
        "velocity": note.vel,
        "pan": note.pan,
        "pitch": i32::from(note.key) - i32::from(ROOT_KEY),
        "shift": f64::from(note.start % STEP) / f64::from(STEP),
    }))
}

fn rotate(s: &mut Session, p: &Value) -> Result<Value> {
    let bar = s.project.bar_ticks();
    // Float-to-integer casts saturate, and the remainder is taken before anything is multiplied.
    let by = (need(p, "by")? as i64).rem_euclid(i64::from((bar / STEP).max(1))) as u32;
    for note in notes_mut(s, p)?.iter_mut().filter(|n| n.start < bar) {
        note.start = (note.start + by * STEP) % bar;
    }
    Ok(json!({"by": by}))
}

/// SplitMix64 (Steele, Lea and Flood, "Fast splittable pseudorandom number generators", 2014):
/// the next number in 0..1.
fn unit(state: &mut u64) -> f64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// Replaces the steps of the first bar with steps switched on at random; `density` is the chance
/// of each. Longer notes stay, as Clear and Paste steps keep them.
fn randomize(s: &mut Session, p: &Value) -> Result<Value> {
    let density = need(p, "density")?.clamp(0.0, 1.0);
    // Without a seed, the revision: a different roll every time, yet repeatable from the same state.
    let seed = index(p, "seed", s.revision as usize)? as u64;
    let steps = s.project.bar_ticks() / STEP;
    let notes = notes_mut(s, p)?;
    notes.retain(|n| n.start >= steps * STEP || !is_step(n));
    let (kept, mut state) = (notes.len(), seed);
    for step in 0..steps {
        if unit(&mut state) < density {
            notes.push(Note { start: step * STEP, ..Note::default() });
        }
    }
    Ok(json!({"steps": notes.len() - kept, "seed": seed}))
}

fn clear(s: &mut Session, p: &Value) -> Result<Value> {
    let notes = notes_mut(s, p)?;
    let before = notes.len();
    notes.retain(|n| !is_step(n));
    Ok(json!({"steps": before - notes.len()}))
}

fn copy_row(s: &mut Session, p: &Value) -> Result<Value> {
    let (ch, pat) = (index(p, "channel", s.channel)?, index(p, "pattern", s.pattern)?);
    let id = s.project.channels.get(ch).ok_or_else(|| missing("channel", ch))?.id;
    let pattern = s.project.patterns.get(pat).ok_or_else(|| missing("pattern", pat))?;
    let steps: Vec<Note> = pattern.notes.get(&id).into_iter().flatten().filter(|n| is_step(n)).cloned().collect();
    let count = steps.len();
    s.steps = Some(steps);
    Ok(json!({"steps": count}))
}

fn paste_row(s: &mut Session, p: &Value) -> Result<Value> {
    let Some(steps) = s.steps.clone() else {
        return Err(Error::BadParam("no steps have been copied (step.copyRow)".into()));
    };
    let count = steps.len();
    let notes = notes_mut(s, p)?;
    notes.retain(|n| !is_step(n));
    notes.extend(steps);
    Ok(json!({"steps": count}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    /// The (start, key) of every note of channel `ch` in the first pattern, in time order.
    fn row(s: &Session, ch: usize) -> Vec<(u32, u8)> {
        let id = s.project.channels[ch].id;
        let mut notes: Vec<_> = s.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.key)).collect();
        notes.sort_unstable();
        notes
    }

    #[test]
    fn set_edits_the_note_in_the_step_cell() {
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"channel": 0, "step": 4}));
        let out = run(&mut s, "step.set", json!({"channel": 0, "step": 4, "velocity": 0.25, "pan": -3, "pitch": 7, "shift": 0.5}));
        assert_eq!(out, json!({"velocity": 0.25, "pan": -1.0, "pitch": 7, "shift": 0.5}));
        let note = s.project.patterns[0].notes[&1][0].clone();
        assert_eq!((note.start, note.key, note.vel, note.pan), (4 * STEP + 12, ROOT_KEY + 7, 0.25, -1.0));
        // The shifted step is still step 4: values address it by cell, and are clamped.
        let out = run(&mut s, "step.set", json!({"channel": 0, "step": 4, "pitch": -99, "shift": 1}));
        assert_eq!((out["pitch"].as_i64(), s.project.patterns[0].notes[&1][0].start), (Some(-24), 4 * STEP + STEP - 1));
        assert_eq!(run(&mut s, "step.set", json!({"channel": 0, "step": 4, "shift": 0}))["shift"], 0.0);
        let before = s.project.clone();
        for bad in [
            json!({"channel": 0, "step": 5, "velocity": 1}),
            json!({"channel": 0, "step": -1}),
            json!({"channel": 0, "step": 1e9}),
            json!({"channel": 0, "step": 4.5}),
        ] {
            assert!(s.execute("step.set", &bad).is_err(), "{bad}");
        }
        assert!(s.execute("step.set", &json!({"channel": 0})).is_err() && s.execute("step.set", &json!({"channel": 99, "step": 4})).is_err());
        assert_eq!(*before, *s.project, "a failed command changes nothing");
    }

    #[test]
    fn channel_step_toggles_a_shifted_pitched_step_off() {
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"channel": 0, "step": 2}));
        run(&mut s, "step.set", json!({"channel": 0, "step": 2, "pitch": 5, "shift": 0.9}));
        assert_eq!(row(&s, 0), [(2 * STEP + 22, ROOT_KEY + 5)]);
        assert_eq!(run(&mut s, "channel.step", json!({"channel": 0, "step": 2, "on": true}))["on"], true);
        assert_eq!(row(&s, 0).len(), 1, "switching a lit step on adds nothing");
        assert_eq!(run(&mut s, "channel.step", json!({"channel": 0, "step": 2}))["on"], false);
        assert!(row(&s, 0).is_empty());
    }

    #[test]
    fn channel_step_keeps_longer_notes_in_its_cell() {
        let mut s = Session::default();
        for key in [ROOT_KEY + 4, ROOT_KEY + 7, ROOT_KEY + 12] {
            run(&mut s, "note.add", json!({"channel": 0, "start": 4 * STEP, "key": key, "len": 384}));
        }
        let chord = row(&s, 0);
        assert_eq!(run(&mut s, "channel.step", json!({"channel": 0, "step": 4}))["on"], true, "a chord is not a step");
        assert_eq!(row(&s, 0), [vec![(4 * STEP, ROOT_KEY)], chord.clone()].concat());
        assert_eq!(run(&mut s, "channel.step", json!({"channel": 0, "step": 4}))["on"], false);
        assert_eq!(row(&s, 0), chord, "toggling the step off keeps the chord");
        assert_eq!(run(&mut s, "channel.step", json!({"channel": 0, "step": 4, "on": false}))["on"], false);
        assert_eq!(row(&s, 0), chord);
    }

    #[test]
    fn rotate_wraps_the_first_bar() {
        let mut s = Session::default();
        for step in [0, 15] {
            run(&mut s, "channel.step", json!({"channel": 0, "step": step}));
        }
        run(&mut s, "step.set", json!({"channel": 0, "step": 0, "shift": 0.25}));
        run(&mut s, "note.add", json!({"channel": 0, "start": 400, "key": 64}));
        run(&mut s, "step.rotate", json!({"channel": 0, "by": 1}));
        assert_eq!(row(&s, 0), [(0, ROOT_KEY), (STEP + 6, ROOT_KEY), (400, 64)], "the shift travels with the step; later bars stay");
        // 16 steps to the bar: 35 right is 3 right, 17 left is 1 left.
        assert_eq!(run(&mut s, "step.rotate", json!({"channel": 0, "by": 35}))["by"], 3);
        assert_eq!(row(&s, 0), [(3 * STEP, ROOT_KEY), (4 * STEP + 6, ROOT_KEY), (400, 64)]);
        run(&mut s, "step.rotate", json!({"channel": 0, "by": -17}));
        assert_eq!(row(&s, 0), [(2 * STEP, ROOT_KEY), (3 * STEP + 6, ROOT_KEY), (400, 64)]);
        run(&mut s, "step.rotate", json!({"channel": 0, "by": -1e300}));
        assert!(s.execute("step.rotate", &json!({"channel": 0})).is_err() && s.execute("step.rotate", &json!({"channel": 9, "by": 1})).is_err());
    }

    #[test]
    fn row_tools_work_on_a_bar_of_the_time_signature() {
        let mut s = Session::default();
        run(&mut s, "pattern.timeSignature", json!({"numerator": 3, "denominator": 4}));
        // A note in the second bar of 3/4, which would be inside the first bar of 4/4.
        run(&mut s, "note.add", json!({"channel": 0, "start": 13 * STEP, "key": 64}));
        run(&mut s, "channel.step", json!({"channel": 0, "step": 11}));
        run(&mut s, "step.rotate", json!({"channel": 0, "by": 1}));
        assert_eq!(row(&s, 0), [(0, ROOT_KEY), (13 * STEP, 64)], "twelve steps wrap; the next bar stays");
        assert_eq!(run(&mut s, "step.rotate", json!({"channel": 0, "by": -13}))["by"], 11);
        assert_eq!(row(&s, 0), [(11 * STEP, ROOT_KEY), (13 * STEP, 64)]);
        assert_eq!(run(&mut s, "step.randomize", json!({"channel": 0, "density": 1}))["steps"], 12);
        assert_eq!(row(&s, 0).len(), 13);
        assert_eq!(run(&mut s, "channel.fillSteps", json!({"channel": 0, "every": 4}))["steps"], 3);
        assert_eq!(row(&s, 0), [(0, ROOT_KEY), (4 * STEP, ROOT_KEY), (8 * STEP, ROOT_KEY), (13 * STEP, 64)]);
        // 6/8 is twelve steps too; 7/8 is fourteen.
        run(&mut s, "pattern.timeSignature", json!({"numerator": 7, "denominator": 8}));
        assert_eq!(run(&mut s, "channel.fillSteps", json!({"channel": 0, "every": 2}))["steps"], 7);
        assert_eq!(run(&mut s, "step.randomize", json!({"channel": 0, "density": 1}))["steps"], 14);
    }

    #[test]
    fn randomize_is_deterministic_for_a_seed() {
        let mut s = Session::default();
        run(&mut s, "note.add", json!({"channel": 0, "start": 400, "key": 64}));
        let count = run(&mut s, "step.randomize", json!({"channel": 0, "density": 0.5, "seed": 7}))["steps"].as_u64().unwrap();
        let first = row(&s, 0);
        assert!((1..16).contains(&count) && first.len() as u64 == count + 1 && first.contains(&(400, 64)), "{first:?}");
        run(&mut s, "step.randomize", json!({"channel": 0, "density": 0.5, "seed": 8}));
        assert_ne!(row(&s, 0), first);
        run(&mut s, "step.randomize", json!({"channel": 0, "density": 0.5, "seed": 7}));
        assert_eq!(row(&s, 0), first);
        assert_eq!(run(&mut s, "step.randomize", json!({"channel": 0, "density": 9}))["steps"], 16);
        assert_eq!(run(&mut s, "step.randomize", json!({"channel": 0, "density": -1}))["steps"], 0);
        for bad in [json!({"channel": 0}), json!({"channel": 0, "density": 0.5, "seed": -1}), json!({"pattern": 9, "density": 0.5})] {
            assert!(s.execute("step.randomize", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fill_and_randomize_keep_longer_notes() {
        for (id, p) in [("channel.fillSteps", json!({"channel": 0, "every": 4})), ("step.randomize", json!({"channel": 0, "density": 0.5, "seed": 3}))] {
            let mut s = Session::default();
            // A line of half-bar notes over two bars: only steps are replaced, as by Clear and Paste steps.
            for (start, key) in [(0, 48), (8 * STEP, 50), (16 * STEP, 52)] {
                run(&mut s, "note.add", json!({"channel": 0, "start": start, "key": key, "len": 8 * STEP}));
            }
            run(&mut s, id, p);
            let kept: Vec<_> = row(&s, 0).into_iter().filter(|&(_, key)| key != ROOT_KEY).collect();
            assert_eq!(kept, [(0, 48), (8 * STEP, 50), (16 * STEP, 52)], "{id}");
        }
    }

    fn names(s: &Session) -> Vec<&str> {
        s.project.channels.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn channel_commands_take_the_selected_set() {
        let mut s = Session::default();
        assert_eq!(selection(&s), [0], "nothing selected is the focused channel");
        assert_eq!(run(&mut s, "channel.selectMany", json!({"channels": [3, 1, 1]})), json!({"channels": [1, 3], "channel": 3}));
        let before = s.revision;
        run(&mut s, "channel.set", json!({"muted": true, "color": "#102030"}));
        let muted = |s: &Session| s.project.channels.iter().map(|c| c.muted).collect::<Vec<_>>();
        assert_eq!((muted(&s), s.project.channels[3].color, s.revision), (vec![false, true, false, true], [16, 32, 48], before + 1), "one undo step");
        // A channel named outright wins over the selection, and so does a list.
        run(&mut s, "channel.set", json!({"channel": 0, "solo": true}));
        run(&mut s, "channel.set", json!({"channels": [2], "solo": true}));
        assert_eq!(s.project.channels.iter().map(|c| c.solo).collect::<Vec<_>>(), [true, false, true, false]);
        // The block moves as one and stays selected; at the top it cannot move, and nothing does.
        run(&mut s, "channel.moveUp", json!({}));
        assert_eq!((names(&s), selection(&s), s.channel), (vec!["Clap", "Kick", "Snare", "Hat"], vec![0, 2], 2));
        assert!(s.execute("channel.moveUp", &json!({})).is_err());
        assert_eq!(names(&s), ["Clap", "Kick", "Snare", "Hat"]);
        run(&mut s, "channel.moveDown", json!({}));
        assert_eq!((names(&s), selection(&s)), (vec!["Kick", "Clap", "Hat", "Snare"], vec![1, 3]));
        // Each takes the next free mixer track; clones sit under their sources.
        run(&mut s, "channel.set", json!({"insert": 0}));
        run(&mut s, "channel.routeToFree", json!({}));
        assert_eq!(s.project.channels.iter().map(|c| c.insert).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(run(&mut s, "channel.clone", json!({}))["channels"], 2);
        assert_eq!(names(&s), ["Kick", "Clap", "Clap", "Hat", "Snare", "Snare"]);
        run(&mut s, "edit.undo", json!({}));
        // Focusing a channel outside the selection lets it go; inside keeps it.
        run(&mut s, "channel.select", json!({"channel": 1}));
        assert_eq!(selection(&s), [1, 3]);
        run(&mut s, "channel.select", json!({"channel": 0}));
        assert_eq!((selection(&s), s.view.rack.selected.len()), (vec![0], 0));
        run(&mut s, "channel.selectMany", json!({"channels": [0, 1, 2], "channel": 1}));
        run(&mut s, "channel.remove", json!({}));
        assert_eq!((names(&s), s.view.rack.selected.len()), (vec!["Snare"], 0));
        for bad in [json!({}), json!({"channels": [9]}), json!({"channels": 1}), json!({"channels": [-1]}), json!({"channels": [0], "channel": 9})] {
            assert!(s.execute("channel.selectMany", &bad).is_err(), "{bad}");
        }
        assert!(s.execute("channel.set", &json!({"channels": [0, 9], "solo": true})).is_err() && !s.project.channels[0].solo);
        // Arguments that are no object at all are an error or the selection, never a panic.
        assert!(s.execute("channel.set", &json!([1])).is_ok());
    }

    #[test]
    fn a_new_channel_takes_the_row_it_is_given() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "channel.add", json!({"kind": "pluck", "name": "Harp", "at": 1}))["channel"], 1);
        assert_eq!((names(&s), s.channel), (vec!["Kick", "Harp", "Clap", "Hat", "Snare"], 1));
        assert_eq!(run(&mut s, "channel.add", json!({"name": "End", "at": 99}))["channel"], 5);
        assert!(s.execute("channel.add", &json!({"at": -1})).is_err());
    }

    #[test]
    fn a_long_group_name_is_cut_without_a_trailing_space() {
        let mut s = Session::default();
        // 32 characters end on the space after "never": the cut must not keep it.
        let got = run(&mut s, "channel.group", json!({"channel": 0, "group": "warm pads and plucks that never quite sit"}));
        assert_eq!(got["group"], "warm pads and plucks that never");
        assert_eq!(s.project.channels[0].group, "warm pads and plucks that never");
    }

    #[test]
    fn groups_file_channels_and_the_filter_shows_one() {
        let mut s = Session::default();
        run(&mut s, "channel.selectMany", json!({"channels": [0, 3]}));
        assert_eq!(run(&mut s, "channel.group", json!({"group": "  Drums "})), json!({"group": "Drums", "channels": [0, 3]}));
        // The prompt's `name` works too, on a channel named outright.
        run(&mut s, "channel.group", json!({"channel": 1, "name": "Claps"}));
        assert_eq!(groups(&s.project), ["Claps", "Drums"]);
        assert_eq!(run(&mut s, "channel.filter", json!({"group": "Drums"}))["group"], "Drums");
        // A channel made while a group is on show joins it.
        let made = run(&mut s, "channel.add", json!({"name": "Tom"}))["channel"].as_u64().unwrap() as usize;
        assert_eq!(s.project.channels[made].group, "Drums");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "channel.filter", json!({"group": ""}))["group"], "");
        assert!(s.execute("channel.filter", &json!({"group": "Nope"})).is_err() && s.execute("channel.filter", &json!({"group": 3})).is_err());
        assert_eq!(s.view.rack.filter.as_deref(), Some(""));
        assert_eq!(run(&mut s, "channel.filter", json!({}))["group"], Value::Null);
        // Back to unsorted empties the group, and it is gone.
        run(&mut s, "channel.group", json!({"channel": 1, "group": ""}));
        assert_eq!(groups(&s.project), ["Drums"]);
        assert!(s.execute("channel.group", &json!({})).is_err() && s.execute("channel.group", &json!({"channel": 9, "group": "X"})).is_err());
        // Groups are project data: they come back from the file.
        let json = serde_json::to_string(&*s.project).unwrap();
        assert_eq!(serde_json::from_str::<loopcraft_project::Project>(&json).unwrap().channels[3].group, "Drums");
    }

    #[test]
    fn channels_the_filter_hides_are_left_alone_until_they_show_again() {
        let mut s = Session::default();
        run(&mut s, "channel.group", json!({"channels": [0, 1], "group": "Drums"}));
        run(&mut s, "channel.selectMany", json!({"channels": [0, 1, 3], "channel": 0}));
        run(&mut s, "channel.filter", json!({"group": "Drums"}));
        assert_eq!(selection(&s), [0, 1]);
        run(&mut s, "channel.remove", json!({}));
        assert_eq!(names(&s), ["Hat", "Snare"], "the hidden Snare stays");
        run(&mut s, "edit.undo", json!({}));
        // A channel that leaves the group on show leaves what the commands work on, by undo too.
        run(&mut s, "channel.group", json!({"channel": 3, "group": "Drums"}));
        run(&mut s, "channel.selectMany", json!({"channels": [0, 3], "channel": 0}));
        assert_eq!(selection(&s), [0, 3]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(selection(&s), [0]);
        // Every channel on show again: so is the whole selection.
        run(&mut s, "channel.filter", json!({}));
        assert_eq!(selection(&s), [0, 3]);
    }

    #[test]
    fn deleting_the_focused_channel_hands_the_focus_to_the_selected_ones_left_and_no_other() {
        // Kick and Snare selected, Kick focused; the filter hides Snare but shows unselected Clap.
        let mut s = Session::default();
        run(&mut s, "channel.group", json!({"channels": [0, 1], "group": "Drums"}));
        run(&mut s, "channel.selectMany", json!({"channels": [0, 3], "channel": 0}));
        run(&mut s, "channel.filter", json!({"group": "Drums"}));
        run(&mut s, "channel.remove", json!({}));
        assert_eq!(names(&s), ["Clap", "Hat", "Snare"]);
        assert_eq!((s.view.rack.filter.as_deref(), selection(&s)), (None, vec![2]), "the rack shows Snare, selected alone");
        // Deleting the last Unsorted row leaves no row on show: the rack shows all, Snare selected.
        let mut s = Session::default();
        run(&mut s, "channel.group", json!({"channels": [1, 2, 3], "group": "Drums"}));
        run(&mut s, "channel.selectMany", json!({"channels": [0, 3], "channel": 0}));
        run(&mut s, "channel.filter", json!({"group": ""}));
        run(&mut s, "channel.remove", json!({}));
        assert_eq!((s.view.rack.filter.as_deref(), selection(&s)), (None, vec![2]));
    }

    #[test]
    fn a_channel_receives_notes_from_its_own_keyboard_and_keeps_it_in_the_file() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "channel.input", json!({"channel": 2, "port": "Keys", "midiChannel": 3}))["input"], json!({"port": "Keys", "channel": 2}));
        run(&mut s, "channel.input", json!({"channel": 1, "port": "Keys"}));
        assert_eq!(s.project.input_channels("Keys", 2), [1, 2]);
        assert_eq!(s.project.input_channels("Keys", 0), [1]);
        assert!(s.project.input_channels("Pads", 0).is_empty());
        run(&mut s, "channel.input", json!({"channel": 1, "port": ""}));
        assert_eq!(s.project.input_channels("Keys", 2), [2]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.input_channels("Keys", 0), [1]);
        for invalid in [json!("2"), json!(true), json!([]), json!(17)] {
            assert!(matches!(s.execute("channel.input", &json!({"channel": 2, "port": "Pads", "midiChannel": invalid})), Err(Error::BadParam(_))));
            assert_eq!(s.project.channels[2].input, Some(NoteInput { port: "Keys".into(), channel: Some(2) }));
        }
        run(&mut s, "channel.input", json!({"channel": 2, "port": "Keys", "midiChannel": null}));
        assert_eq!(s.project.input_channels("Keys", 0), [1, 2]);
        for bad in [json!({}), json!({"port": "Keys", "midiChannel": 0}), json!({"port": "Keys", "midiChannel": 1.5}), json!({"channel": 9, "port": "Keys"})] {
            assert!(s.execute("channel.input", &bad).is_err(), "{bad}");
        }
        // The assignment is project data: it comes back from the file, and a channel without one writes none.
        let json = serde_json::to_string(&*s.project).unwrap();
        let back = serde_json::from_str::<loopcraft_project::Project>(&json).unwrap();
        assert_eq!((back.input_channels("Keys", 2), back.channels[0].input.clone()), (vec![1, 2], None));
        assert_eq!(json.matches("\"input\"").count(), 2);
    }

    #[test]
    fn a_set_pattern_length_wins_over_the_notes() {
        let mut s = Session::default();
        run(&mut s, "note.add", json!({"channel": 0, "start": 500, "key": 64}));
        assert_eq!(s.project.pattern_len(0), 768);
        assert_eq!(run(&mut s, "pattern.length", json!({"bars": 1})), json!({"bars": 1, "ticks": 384}));
        // The note past the end is kept, and a new playlist clip is as long as the pattern is set to.
        assert_eq!(row(&s, 0), [(500, 64)]);
        let clip = run(&mut s, "playlist.addClip", json!({"start": 0}))["clip"].as_u64().unwrap() as usize;
        assert_eq!((s.project.clips[clip].len, s.inspect()["transport"]["pattern_ticks"].as_u64()), (384, Some(384)));
        assert_eq!(run(&mut s, "pattern.length", json!({"bars": 8}))["ticks"], 8 * 384);
        assert_eq!(run(&mut s, "pattern.length", json!({"bars": 0}))["ticks"], 768, "0 follows the notes again");
        for bad in [json!({}), json!({"bars": -1}), json!({"bars": 1.5}), json!({"bars": 65}), json!({"bars": 1, "pattern": 9})] {
            assert!(s.execute("pattern.length", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rows_copy_paste_and_clear() {
        let mut s = Session::default();
        assert!(s.execute("step.pasteRow", &json!({"channel": 1})).is_err(), "nothing copied yet");
        for step in [0, 6] {
            run(&mut s, "channel.step", json!({"channel": 0, "step": step}));
        }
        run(&mut s, "step.set", json!({"channel": 0, "step": 6, "pitch": 3, "shift": 0.5}));
        run(&mut s, "note.add", json!({"channel": 0, "start": 96, "len": 96, "key": 62}));
        let revision = s.revision;
        assert_eq!(run(&mut s, "step.copyRow", json!({"channel": 0}))["steps"], 2);
        assert_eq!(s.revision, revision, "copying edits nothing");
        run(&mut s, "channel.step", json!({"channel": 1, "step": 9}));
        run(&mut s, "note.add", json!({"channel": 1, "start": 192, "len": 48, "key": 70}));
        assert_eq!(run(&mut s, "step.pasteRow", json!({"channel": 1}))["steps"], 2);
        assert_eq!(row(&s, 1), [(0, ROOT_KEY), (6 * STEP + 12, ROOT_KEY + 3), (192, 70)], "steps are replaced, longer notes kept");
        assert_eq!(run(&mut s, "step.clear", json!({"channel": 0}))["steps"], 2);
        assert_eq!(row(&s, 0), [(96, 62)]);
        assert!(s.execute("step.clear", &json!({"channel": 9})).is_err() && s.execute("step.copyRow", &json!({"pattern": 9})).is_err());
        // An empty copy replaces the previous copy and clears only the target's steps.
        assert_eq!(run(&mut s, "step.copyRow", json!({"channel": 0}))["steps"], 0);
        assert_eq!(run(&mut s, "step.pasteRow", json!({"channel": 1}))["steps"], 0);
        assert_eq!(row(&s, 1), [(192, 70)]);
    }
}
