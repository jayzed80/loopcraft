//! Piano-roll tools: quantize, legato, chords, arpeggios, strumming, humanising, flipping, scale
//! snapping, slicing, chopping, thinning and gluing, inserting and deleting space in a channel's score, the claw machine and
//! flams, the level tools (scale levels, an LFO over
//! velocity, pan, fine pitch, filter cutoff or resonance) and the per-note switches and amounts (mute, slide, portamento, fine pitch,
//! transpose, length, and all of them at once in `note.props`). Each addresses `channel?`,
//! `pattern?` and `indexes?` (every note when omitted) like `note.edit`; `note.stamp` lays down a
//! chord or a scale run from one root. Chord and scale spellings are the textbook interval tables;
//! the random source is SplitMix64 (Steele, Lea & Flood, "Fast Splittable Pseudorandom Number
//! Generators", 2014), so a given `seed` always gives the same result. [`State`] is what the piano
//! roll's own switches are set to.

use std::collections::{BTreeMap, BTreeSet};

use loopcraft_project::{NOTE_COLORS, Note, PPQ, STEP, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, apply_note, cmd, flag, index, missing, need, notes_mut, scoped, text, whole};
use crate::{Error, Result, Session};

macro_rules! addressed {
    ($rest:literal) => {
        concat!("channel?, pattern?, indexes? (all when omitted)", $rest)
    };
}

/// The scope of the commands whose shortcuts work over the piano roll, which runs them on its
/// selection and its current colour (see [`Command::scope`]).
pub const PIANO_ROLL: &str = "pianoRoll";

pub const COMMANDS: &[Command] = &[
    cmd("piano.scale", "Piano roll scale", "", "", "scale? (scale name or off), root? (0–11), draw?, midi?, typing? (snap to scale)", set_scale),
    cmd("piano.snap", "Piano roll snap", "", "", crate::arrange::SNAP_PARAMS, |s, p| crate::arrange::set_snap(&mut s.view.piano.snap, p)),
    cmd(
        "note.quantize",
        "Quantize notes",
        "",
        "",
        addressed!(
            ", grid? (ticks, default 24), strength? (0–1, default 1), tolerance? (ticks: only starts this close to their grid line move; default any), lengths? (keep-length|keep-end|snap-length|snap-end: what a note's length does as its start moves; default keep-length)"
        ),
        quantize,
    ),
    cmd("note.legato", "Legato", "", "", addressed!(""), legato),
    cmd("note.staccato", "Staccato", "", "", addressed!(", factor? (0–1, default 0.5)"), staccato),
    cmd("note.chord", "Build chords", "", "", addressed!(", kind (major|minor|dim|aug|sus2|sus4|maj7|min7|dom7|power)"), chord),
    cmd(
        "note.arpeggiate",
        "Arpeggiate",
        "",
        "",
        addressed!(", grid? (ticks, default 24), direction? (up|down|updown), range? (octaves the run climbs through, 1–4)"),
        arpeggiate,
    ),
    cmd(
        "note.strum",
        "Strum",
        "",
        "",
        addressed!(", amount (ticks between chord tones; negative strums downwards), alternate? (every other chord the other way)"),
        strum,
    ),
    cmd(
        "note.randomize",
        "Randomize notes",
        "",
        "",
        addressed!(", velocity? (0–1 amount), timing? (ticks), seed? (integer, for reproducibility)"),
        |s, p| scatter(s, p, 0.0, 0.0),
    ),
    cmd(
        "note.humanize",
        "Humanize notes",
        "",
        "",
        addressed!(", velocity? (0–1 amount, default 0.08), timing? (ticks, default 4), seed? (integer, for reproducibility)"),
        |s, p| scatter(s, p, 0.08, 4.0),
    ),
    cmd(
        "note.scaleLevels",
        "Scale levels",
        "",
        "",
        addressed!(
            ", field? (velocity|pan|fine|cutoff|resonance|release, default velocity), multiply? (0–4, default 1), offset? (-1–1 of the field's range, default 0), tension? (-1–1: bends the levels up or down before they are scaled)"
        ),
        scale_levels,
    ),
    cmd(
        "note.lfo",
        "Level LFO",
        "",
        "",
        addressed!(
            ", field? (velocity|pan|fine|cutoff|resonance|release, default velocity), shape? (sine|triangle|saw|random), rate (beats a cycle, 0.0625–64), depth (0–1 of the field's range), phase? (0–1 of a cycle), center? (the level it swings around, in the field's units; each note's own when omitted), seed? (integer, for the random shape)"
        ),
        lfo,
    ),
    cmd(
        "note.thin",
        "Thin out notes",
        "",
        "",
        addressed!(", every (2–64: one note in this many goes, in time order), offset? (which one of them, default 0)"),
        thin,
    ),
    cmd(
        "note.chop",
        "Chop notes",
        "",
        "",
        addressed!(
            ", grid? (ticks, default 24: how far apart the cuts are; a note the cuts cross becomes repeated notes), gate? (0–1 of each piece that sounds, default 1), align? (note: cuts a grid step apart from each note's start, the default; score: cuts on the score's grid lines)"
        ),
        chop,
    ),
    cmd("note.flip", "Flip notes", "", "", addressed!(", axis (time|pitch)"), flip),
    cmd(
        "note.rotate",
        "Rotate notes",
        "",
        "",
        addressed!(
            ", by (ticks; negative is left), span? (ticks they go round; default the pattern's length, answered as span): a note pushed past the end comes in at the start keeping its key and length, and one starting past the span stays"
        ),
        rotate,
    ),
    cmd(
        "note.claw",
        "Claw machine",
        "",
        "",
        addressed!(
            ", period? (beats: 1, 2, 4, 8 or 16; default 1), parts? (2, 3 or 4 parts of a period, or 0 or none to cut nothing; default 4), cut? (which part goes, from 1; default the last), spread? (-1–1: time runs fast at a period's start and slow at its end, or the other way; default 0), close_up? (the gap is closed and the notes keep their lengths, instead of what is left filling the period again), keep_short? (notes squeezed under a 64th stay, a 64th long)"
        ),
        claw,
    ),
    cmd(
        "note.flam",
        "Flam",
        "",
        "",
        addressed!(
            ", ms? (-100–100) or ticks? (-96–96): how far apart the two strokes are (negative: a grace note leads the stroke, positive: a second stroke follows it; default -33 ms), early? (the strokes end where the note was instead of starting there), velocity? (0–1 of the note's, for the added stroke; default 0.66)"
        ),
        flam,
    ),
    cmd(
        "note.scale",
        "Snap to scale",
        "",
        "",
        addressed!(", root (0–11), kind (major|minor|dorian|phrygian|lydian|mixolydian|harmonic-minor|pentatonic-major|pentatonic-minor|blues)"),
        |s, p| snap_to(s, p, "root", "kind"),
    ),
    cmd(
        "note.limit",
        "Limit to scale",
        "",
        "",
        addressed!(", key (0–11), scale (as note.scale's kind): note.scale under the names the generators use"),
        |s, p| snap_to(s, p, "key", "scale"),
    ),
    cmd("note.slice", "Slice notes", "", "", addressed!(", tick"), slice),
    cmd("note.glue", "Glue notes", "", "", addressed!(""), glue),
    cmd(
        "note.stretch",
        "Stretch notes",
        "",
        "",
        addressed!(
            ", end (ticks: where the notes' phrase is to end; its gaps and lengths scale alike from its earliest start), shortest? (ticks: the least the phrase lasts, default 1)"
        ),
        stretch_phrase,
    ),
    cmd(
        "pianoRoll.insertSpace",
        "Insert space in the score",
        "",
        "",
        "channel?, pattern?, start?, end? (ticks; the piano roll's time selection when omitted), slice? (a note across start is cut there and its second part moves too; else it stays as it is): the channel's notes from start on move later by the range's length",
        insert_space,
    ),
    cmd(
        "pianoRoll.deleteSpace",
        "Delete space in the score",
        "",
        "",
        "channel?, pattern?, start?, end? (ticks; the piano roll's time selection when omitted): the channel's notes in the range go, a note across an edge loses what lies inside, and later notes move earlier to close the gap",
        delete_space,
    ),
    scoped(
        PIANO_ROLL,
        cmd(
            "pianoRoll.timeOfNotes",
            "Time selection from notes",
            "",
            "Ctrl+Enter",
            "channel?, pattern?, indexes (a list of note indexes): the piano roll's time selection runs from the earliest of their starts to the latest of their ends; an empty list leaves it as it is",
            time_of_notes,
        ),
    ),
    cmd("note.mute", "Mute notes", "", "", addressed!(", muted? (each note toggles when omitted)"), |s, p| switch(s, p, "muted", |n| &mut n.muted)),
    cmd("note.slide", "Slide notes", "", "", addressed!(", on? (each note toggles when omitted)"), |s, p| switch(s, p, "on", |n| &mut n.slide)),
    cmd("note.porta", "Portamento notes", "", "", addressed!(", on? (each note toggles when omitted)"), |s, p| switch(s, p, "on", |n| &mut n.porta)),
    scoped(PIANO_ROLL, cmd("note.color", "Change color", "", "Alt+C", addressed!(", color (0–15: the colour group the notes join)"), recolor)),
    scoped(
        PIANO_ROLL,
        cmd(
            "note.selectColor",
            "Select by color",
            "",
            "Shift+C",
            "channel?, pattern?, color (0–15): the indexes of the notes in that colour group",
            select_color,
        ),
    ),
    cmd("note.transpose", "Transpose notes", "", "", addressed!(", semitones (shortened where the notes would leave the keyboard)"), transpose),
    cmd("note.setLength", "Set note length", "", "", addressed!(", len (ticks)"), set_length),
    cmd("note.fine", "Fine-tune notes", "", "", addressed!(", cents (-100–100)"), fine),
    cmd(
        "note.props",
        "Note properties",
        "",
        "",
        addressed!(
            ", velocity? (0–1), pan? (-1–1), fine? (cents), cutoff? and resonance? (-1–1, added to the instrument's filter knobs), release? (-1–1: the instrument's release times 2^(2×release)), start?, len? (ticks), muted?, slide?, porta?, relative? (the numbers are added to each note's own)"
        ),
        props,
    ),
    cmd(
        "note.stamp",
        "Stamp notes",
        "",
        "",
        "channel?, pattern?, start (ticks), key, len?, vel?, pan?, color? (as note.add), kind (a chord of note.chord, or \"scale\": a run up the scale from the key), scale? (the run's, as note.scale's kind; default major)",
        stamp,
    ),
];

/// Chord kinds and the semitones their other tones sit above the root.
pub const CHORDS: &[(&str, &[u8])] = &[
    ("major", &[4, 7]),
    ("minor", &[3, 7]),
    ("dim", &[3, 6]),
    ("aug", &[4, 8]),
    ("sus2", &[2, 7]),
    ("sus4", &[5, 7]),
    ("maj7", &[4, 7, 11]),
    ("min7", &[3, 7, 10]),
    ("dom7", &[4, 7, 10]),
    ("power", &[7]),
    ("octave", &[12]),
];

/// Scale kinds and their tones as semitones above the root.
pub const SCALES: &[(&str, &[u8])] = &[
    ("major", &[0, 2, 4, 5, 7, 9, 11]),
    ("minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("lydian", &[0, 2, 4, 6, 7, 9, 11]),
    ("mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("harmonic-minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("pentatonic-major", &[0, 2, 4, 7, 9]),
    ("pentatonic-minor", &[0, 3, 5, 7, 10]),
    ("blues", &[0, 3, 5, 6, 7, 10]),
];

/// Whether `key` is one of `tones` (semitones above `root`, as in [`SCALES`]).
pub fn in_scale(key: u8, root: u8, tones: &[u8]) -> bool {
    tones.contains(&((key % 12 + 12 - root % 12) % 12))
}

const MAX_TICK: i64 = loopcraft_project::MAX_TICK as i64;
/// The coarsest grid or offset a tool takes: the longest bar a time signature makes (32/1: 32
/// whole notes), so a bar snap is a grid in every signature.
pub const MAX_GRID: f64 = (loopcraft_project::PPQ * 4 * 32) as f64;
/// The most notes one command may create.
pub(crate) const MAX_NEW: usize = 16_384;

#[derive(Clone, Copy)]
pub(crate) enum Direction {
    Up,
    Down,
    UpDown,
}

/// The ways an arpeggio runs, by name.
pub(crate) const DIRECTIONS: &[(&str, Direction)] = &[("up", Direction::Up), ("down", Direction::Down), ("updown", Direction::UpDown)];

/// `tones` (lowest first) in the order an arpeggio plays them, once through.
pub(crate) fn run_of<T: Clone>(mut tones: Vec<T>, direction: Direction) -> Vec<T> {
    match direction {
        Direction::Up => {}
        Direction::Down => tones.reverse(),
        // Up, then back down without repeating the top or bottom tone.
        Direction::UpDown => {
            let back: Vec<T> = tones.iter().rev().skip(1).take(tones.len().saturating_sub(2)).cloned().collect();
            tones.extend(back);
        }
    }
    tones
}

/// SplitMix64 (see the module notes): the same seed always gives the same numbers.
pub(crate) struct Rng(pub u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The next number, mapped to -1..1.
    pub(crate) fn signed(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
}

pub(crate) fn bad(message: String) -> Error {
    Error::BadParam(message)
}

/// A number in `min..=max`; `default` when left out.
fn ranged(p: &Value, key: &str, min: f64, max: f64, default: Option<f64>) -> Result<f64> {
    let value = match p.get(key).filter(|v| !v.is_null()) {
        None => default,
        Some(v) => v.as_f64(),
    };
    value.filter(|v| (min..=max).contains(v)).ok_or_else(|| bad(format!("'{key}' must be a number from {min} to {max}")))
}

/// A named option out of `table`; `default` when left out.
fn choice<T: Copy>(p: &Value, key: &str, table: &[(&str, T)], default: Option<T>) -> Result<T> {
    let found = match p.get(key).filter(|v| !v.is_null()) {
        None => default,
        Some(_) => text(p, key).and_then(|name| table.iter().find(|(n, _)| *n == name)).map(|(_, v)| *v),
    };
    found.ok_or_else(|| bad(format!("'{key}' must be one of: {}", table.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))))
}

/// The addressed notes and `indexes` as sorted, distinct positions in them (every note when omitted).
fn picked<'a>(s: &'a mut Session, p: &Value) -> Result<(&'a mut Vec<Note>, Vec<usize>)> {
    let notes = notes_mut(s, p)?;
    let len = notes.len();
    let Some(list) = p.get("indexes").filter(|v| !v.is_null()) else { return Ok((notes, (0..len).collect())) };
    let mut out = list
        .as_array()
        .ok_or_else(|| bad("'indexes' must be a list of note indexes".into()))?
        .iter()
        .map(|v| whole(v).filter(|i| *i < len).ok_or_else(|| Error::NotFound(format!("note {v}"))))
        .collect::<Result<Vec<_>>>()?;
    out.sort_unstable();
    out.dedup();
    Ok((notes, out))
}

/// Applies `f` to each picked note and reports how many it changed.
fn change(notes: &mut [Note], indexes: &[usize], mut f: impl FnMut(&mut Note)) -> Value {
    let mut changed = 0;
    for i in indexes {
        let Some(n) = notes.get_mut(*i) else { continue };
        let before = n.clone();
        f(n);
        changed += usize::from(*n != before);
    }
    json!({"changed": changed})
}

/// Drops the notes at `gone` (sorted).
fn remove(notes: &mut Vec<Note>, gone: &[usize]) {
    let mut i = 0;
    notes.retain(|_| {
        i += 1;
        gone.binary_search(&(i - 1)).is_err()
    });
}

/// The picked notes that start together, by start tick.
fn chords(notes: &[Note], indexes: &[usize]) -> BTreeMap<u32, Vec<usize>> {
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, n) in indexes.iter().filter_map(|i| Some((*i, notes.get(*i)?))) {
        groups.entry(n.start).or_default().push(i);
    }
    groups
}

fn end(n: &Note) -> i64 {
    i64::from(n.start) + i64::from(n.len)
}

fn to_tick(v: i64) -> u32 {
    v.clamp(0, MAX_TICK) as u32
}

fn to_len(v: i64) -> u32 {
    v.clamp(1, MAX_TICK) as u32
}

fn new_indexes(from: usize, notes: &[Note]) -> Vec<usize> {
    (from..notes.len()).collect()
}

fn quantize(s: &mut Session, p: &Value) -> Result<Value> {
    let grid = ranged(p, "grid", 1.0, MAX_GRID, Some(f64::from(STEP)))? as i64;
    let strength = ranged(p, "strength", 0.0, 1.0, Some(1.0))?;
    // A start further than this from its grid line stays where it is, and so does its note.
    let tolerance = ranged(p, "tolerance", 0.0, MAX_GRID, Some(MAX_GRID))? as i64;
    // `ends: true` is the older spelling of snap-end, still sent by recorded macros and scripts.
    let old = if flag(p, "ends")?.unwrap_or(false) { Lengths::SnapEnd } else { Lengths::KeepLength };
    let lengths = choice(p, "lengths", LENGTHS, Some(old))?;
    let snap = |v: i64| (v + grid / 2) / grid * grid;
    let pull = |v: i64, to: i64| v + ((to - v) as f64 * strength).round() as i64;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| {
        let (start, stop, len) = (i64::from(n.start), end(n), i64::from(n.len));
        // Closeness is to the nearest grid line, whatever line the start then goes to.
        if (snap(start) - start).abs() > tolerance {
            return;
        }
        let to = match lengths {
            // A kept end needs a start before it: the last grid line before the end, when the
            // nearest one is not.
            Lengths::KeepEnd if snap(start) >= stop => (stop - 1) / grid * grid,
            _ => snap(start),
        };
        n.start = to_tick(pull(start, to));
        // A snapped length or end aims at least one grid step past the snapped start.
        n.len = to_len(match lengths {
            Lengths::KeepLength => len,
            Lengths::KeepEnd => stop - i64::from(n.start),
            Lengths::SnapLength => pull(len, snap(len).max(grid)),
            Lengths::SnapEnd => pull(stop, snap(stop).max(to + grid)) - i64::from(n.start),
        });
    }))
}

/// What quantizing does to a note's length besides moving its start.
#[derive(Clone, Copy)]
enum Lengths {
    KeepLength,
    KeepEnd,
    SnapLength,
    SnapEnd,
}

const LENGTHS: &[(&str, Lengths)] =
    &[("keep-length", Lengths::KeepLength), ("keep-end", Lengths::KeepEnd), ("snap-length", Lengths::SnapLength), ("snap-end", Lengths::SnapEnd)];

fn legato(s: &mut Session, p: &Value) -> Result<Value> {
    let (notes, indexes) = picked(s, p)?;
    let starts: BTreeSet<u32> = indexes.iter().filter_map(|i| notes.get(*i)).map(|n| n.start).collect();
    Ok(change(notes, &indexes, |n| {
        if let Some(next) = starts.range(n.start.saturating_add(1)..).next() {
            n.len = next.saturating_sub(n.start).max(1);
        }
    }))
}

/// The `notes` (a phrase, from its earliest start to its last end) stretched to end at the tick
/// `end`: every note's start and end are scaled alike from the earliest start, so notes that met
/// still meet and the last end lands on `end`. The phrase is never shorter than `shortest`, no
/// note shorter than a tick, and nothing ends past [`loopcraft_project::MAX_TICK`].
pub fn stretched(notes: &[Note], end: Tick, shortest: Tick) -> Vec<Note> {
    let last_end = notes.iter().map(|n| n.start.saturating_add(n.len)).max();
    let (Some(anchor), Some(last)) = (notes.iter().map(|n| n.start).min(), last_end) else { return Vec::new() };
    let max = loopcraft_project::MAX_TICK;
    let room = i64::from(max.saturating_sub(anchor)).max(1);
    let span = (i64::from(end) - i64::from(anchor)).max(i64::from(shortest.max(1))).min(room);
    let ratio = span as f64 / f64::from(last.saturating_sub(anchor).max(1));
    let at = |tick: Tick| anchor.saturating_add((f64::from(tick.saturating_sub(anchor)) * ratio).round() as Tick).min(max);
    // Every start and end the notes have, in order, each placed once (so notes that met still meet)
    // where rounding puts it, but squeezed no closer than keeps each note a tick long: no later than
    // leaves every note from it room before the target, no earlier than a tick past every note to
    // it. Only a phrase with fewer ticks than notes end to end runs past the target.
    let mut ticks: Vec<Tick> = notes.iter().flat_map(|n| [n.start, n.start.saturating_add(n.len)]).collect();
    ticks.sort_unstable();
    ticks.dedup();
    let index = |tick: Tick| ticks.binary_search(&tick).unwrap_or(0);
    let (mut ends_of, mut starts_of) = (vec![Vec::new(); ticks.len()], vec![Vec::new(); ticks.len()]);
    for n in notes {
        let (from, to) = (index(n.start), index(n.start.saturating_add(n.len)));
        if from < to {
            ends_of[from].push(to);
            starts_of[to].push(from);
        }
    }
    let top = ticks.len().saturating_sub(1);
    let mut latest = vec![ticks.last().map_or(anchor, |t| at(*t)); ticks.len()];
    for i in (0..top).rev() {
        latest[i] = ends_of[i].iter().fold(latest[i + 1], |most, &to| most.min(latest[to].saturating_sub(1)));
    }
    let mut placed: Vec<Tick> = Vec::with_capacity(ticks.len());
    for (i, tick) in ticks.iter().enumerate() {
        let earliest = starts_of[i].iter().fold(placed.last().copied().unwrap_or(anchor), |least, &from| least.max(placed[from].saturating_add(1)));
        placed.push(at(*tick).min(latest[i]).max(earliest));
    }
    let place = |tick: Tick| placed.get(index(tick)).copied().unwrap_or(anchor);
    notes
        .iter()
        .map(|n| {
            let start = place(n.start);
            let len = place(n.start.saturating_add(n.len)).saturating_sub(start).clamp(1, max.saturating_sub(start).max(1));
            Note { start, len, ..n.clone() }
        })
        .collect()
}

/// The longest `shortest` a stretch takes: the longest bar a time signature makes (32/1), so the
/// bar snap of every time signature is a floor it accepts.
const MAX_SHORTEST: f64 = (PPQ * 4 * 32) as f64;

fn stretch_phrase(s: &mut Session, p: &Value) -> Result<Value> {
    let end = ranged(p, "end", 0.0, MAX_TICK as f64, None)? as Tick;
    let shortest = ranged(p, "shortest", 1.0, MAX_SHORTEST, Some(1.0))? as Tick;
    let (notes, indexes) = picked(s, p)?;
    let held: Vec<Note> = indexes.iter().filter_map(|i| notes.get(*i).cloned()).collect();
    let mut now = stretched(&held, end, shortest).into_iter();
    Ok(change(notes, &indexes, |n| {
        if let Some(to) = now.next() {
            (n.start, n.len) = (to.start, to.len);
        }
    }))
}

fn staccato(s: &mut Session, p: &Value) -> Result<Value> {
    let factor = ranged(p, "factor", 0.0, 1.0, Some(0.5))?;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| n.len = to_len((f64::from(n.len) * factor).round() as i64)))
}

/// The stamp that is not a chord: the tones of a scale one after the other.
pub const STAMP_RUN: &str = "scale";

/// What the stamp `kind` lays down from `root`: the root with the other tones of a chord of
/// [`CHORDS`] on top, or ([`STAMP_RUN`]) the tones of `scale` one after the other, each as long as
/// the root, up to the octave. `None` when the chord or the scale is not one we know.
pub fn stamped(kind: &str, scale: &str, root: &Note) -> Option<Vec<Note>> {
    let tone = |above: u8, nth: u32| Note {
        key: root.key.saturating_add(above).min(127),
        start: root.start.saturating_add(nth.saturating_mul(root.len)).min(loopcraft_project::MAX_TICK),
        ..root.clone()
    };
    let mut made: Vec<Note> = if kind == STAMP_RUN {
        let tones = SCALES.iter().find(|s| s.0 == scale)?.1;
        (0..).zip(tones.iter().copied().chain([12])).map(|(nth, above)| tone(above, nth)).collect()
    } else {
        let tones = CHORDS.iter().find(|c| c.0 == kind)?.1;
        [0].iter().chain(tones).map(|above| tone(*above, 0)).collect()
    };
    // At the top of the keyboard tones meet on the last key.
    made.dedup_by_key(|n| (n.key, n.start));
    Some(made)
}

fn stamp(s: &mut Session, p: &Value) -> Result<Value> {
    need(p, "start")?;
    need(p, "key")?;
    let mut root = Note::default();
    apply_note(p, &mut root)?;
    let chords = || CHORDS.iter().map(|c| c.0).collect::<Vec<_>>().join(", ");
    let made = stamped(text(p, "kind").unwrap_or_default(), text(p, "scale").unwrap_or("major"), &root)
        .ok_or_else(|| bad(format!("'kind' must be \"{STAMP_RUN}\" (with 'scale' as note.scale's kind) or one of: {}", chords())))?;
    let notes = notes_mut(s, p)?;
    let from = notes.len();
    notes.extend(made);
    Ok(json!({"indexes": new_indexes(from, notes)}))
}

fn chord(s: &mut Session, p: &Value) -> Result<Value> {
    let tones = choice(p, "kind", CHORDS, None)?;
    let (notes, indexes) = picked(s, p)?;
    let from = notes.len();
    for root in indexes.iter().filter_map(|i| notes.get(*i).cloned()).collect::<Vec<_>>() {
        for tone in tones {
            let key = root.key.saturating_add(*tone).min(127);
            if !notes.iter().any(|n| n.key == key && n.start == root.start) {
                notes.push(Note { key, ..root.clone() });
            }
        }
    }
    Ok(json!({"indexes": new_indexes(from, notes)}))
}

fn arpeggiate(s: &mut Session, p: &Value) -> Result<Value> {
    let grid = ranged(p, "grid", 1.0, MAX_GRID, Some(f64::from(STEP)))? as u32;
    let direction = choice(p, "direction", DIRECTIONS, Some(Direction::Up))?;
    let range = ranged(p, "range", 1.0, 4.0, Some(1.0))? as u8;
    let (notes, indexes) = picked(s, p)?;
    let (mut run, mut gone) = (Vec::new(), Vec::new());
    for (start, group) in chords(notes, &indexes) {
        // The chord, and again an octave up for each further octave of the range that fits the keyboard.
        let octaves =
            |n: &Note| (0..range).filter_map(|up| Some(Note { key: n.key.checked_add(12 * up).filter(|key| *key <= 127)?, ..n.clone() })).collect::<Vec<_>>();
        let mut tones: Vec<Note> = group.iter().filter_map(|i| notes.get(*i)).flat_map(octaves).collect();
        tones.sort_by_key(|n| n.key);
        tones.dedup_by_key(|n| n.key);
        if tones.len() < 2 {
            continue;
        }
        let tones = run_of(tones, direction);
        let span = group.iter().filter_map(|i| notes.get(*i)).map(|n| n.len).max().unwrap_or(grid).max(1);
        let steps = span.div_ceil(grid);
        if run.len().saturating_add(steps as usize) > MAX_NEW {
            return Err(bad(format!("'grid' {grid} would make more than {MAX_NEW} notes; use a coarser grid")));
        }
        for (step, tone) in (0..steps).zip(tones.iter().cycle()) {
            let at = step * grid;
            run.push(Note { start: start.saturating_add(at).min(loopcraft_project::MAX_TICK), len: grid.min(span.saturating_sub(at)).max(1), ..tone.clone() });
        }
        gone.extend(group);
    }
    gone.sort_unstable();
    remove(notes, &gone);
    let from = notes.len();
    notes.extend(run);
    Ok(json!({"indexes": new_indexes(from, notes), "removed": gone.len()}))
}

fn strum(s: &mut Session, p: &Value) -> Result<Value> {
    let amount = ranged(p, "amount", -MAX_GRID, MAX_GRID, None)? as i64;
    let alternate = on_or_off(p, "alternate")?.unwrap_or(false);
    let (notes, indexes) = picked(s, p)?;
    let mut changed = 0;
    // Lone notes are no chords: they neither move nor count towards the alternation.
    for (nth, mut group) in chords(notes, &indexes).into_values().filter(|g| g.len() > 1).enumerate() {
        group.sort_by_key(|i| notes.get(*i).map(|n| n.key));
        if (amount < 0) != (alternate && !nth.is_multiple_of(2)) {
            group.reverse();
        }
        for (step, i) in (0i64..).zip(group) {
            let Some(n) = notes.get_mut(i) else { continue };
            // Later tones start later but end where they did, so none can pass its own end.
            let shift = (step * amount.abs()).clamp(0, (i64::from(n.len) - 1).max(0)) as u32;
            n.start = n.start.saturating_add(shift).min(loopcraft_project::MAX_TICK);
            n.len = n.len.saturating_sub(shift).max(1);
            changed += usize::from(shift > 0);
        }
    }
    Ok(json!({"changed": changed}))
}

/// The random source a command asked for by `seed`. Without one each call differs, yet a replayed
/// session still gives the same notes.
fn seeded(s: &Session, p: &Value) -> Result<Rng> {
    Ok(Rng(match p.get("seed").filter(|v| !v.is_null()) {
        None => s.revision,
        Some(v) => v.as_u64().or_else(|| v.as_i64().map(|v| v as u64)).ok_or_else(|| bad("'seed' must be an integer".into()))?,
    }))
}

/// Randomize and humanize: velocities and starts stray by up to `velocity` and `timing`, which
/// default to what the command is for.
fn scatter(s: &mut Session, p: &Value, velocity: f64, timing: f64) -> Result<Value> {
    let velocity = ranged(p, "velocity", 0.0, 1.0, Some(velocity))? as f32;
    let timing = ranged(p, "timing", 0.0, MAX_GRID, Some(timing))?;
    let mut random = seeded(s, p)?;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| {
        n.vel = (n.vel + random.signed() as f32 * velocity).clamp(0.0, 1.0);
        n.start = to_tick(i64::from(n.start) + (random.signed() * timing).round() as i64);
    }))
}

fn flip(s: &mut Session, p: &Value) -> Result<Value> {
    let in_time = choice(p, "axis", &[("time", true), ("pitch", false)], None)?;
    let (notes, indexes) = picked(s, p)?;
    let of = |f: fn(&Note) -> i64, max: bool| {
        let values = indexes.iter().filter_map(|i| notes.get(*i)).map(f);
        if max { values.max() } else { values.min() }.unwrap_or(0)
    };
    let sum = if in_time { of(|n| i64::from(n.start), false) + of(end, true) } else { of(|n| i64::from(n.key), false) + of(|n| i64::from(n.key), true) };
    Ok(change(notes, &indexes, |n| {
        if in_time {
            n.start = to_tick(sum - end(n));
        } else {
            n.key = (sum - i64::from(n.key)).clamp(0, 127) as u8;
        }
    }))
}

/// Moves the picked notes `by` ticks round the first `span` ticks of the pattern, by default its
/// length as it plays. A note that starts past the span is not in the loop and stays where it is.
/// The span is answered: a rotation may change an automatic length (a note brought round from the
/// last bar), so a run of rotations passes the first one's span on to stay reversible.
fn rotate(s: &mut Session, p: &Value) -> Result<Value> {
    let by = ranged(p, "by", -(MAX_TICK as f64), MAX_TICK as f64, None)? as i64;
    let length = f64::from(s.project.pattern_len(index(p, "pattern", s.pattern)?));
    let span = ranged(p, "span", 1.0, MAX_TICK as f64, Some(length))? as i64;
    let (notes, indexes) = picked(s, p)?;
    let mut out = change(notes, &indexes, |n| {
        if i64::from(n.start) < span {
            n.start = to_tick((i64::from(n.start) + by).rem_euclid(span));
        }
    });
    out["span"] = json!(span);
    Ok(out)
}

/// The key of the scale nearest to `key`; the lower one when two are equally near.
pub fn nearest_in_scale(key: u8, root: u8, tones: &[u8]) -> u8 {
    let at = i16::from(key);
    let fits = |k: &i16| u8::try_from(*k).is_ok_and(|k| k <= 127 && in_scale(k, root, tones));
    (0..=6).flat_map(|d| [at - d, at + d]).find(fits).map_or(key, |k| k as u8)
}

/// Moves the picked notes onto the scale that the parameters `root` and `kind` name.
fn snap_to(s: &mut Session, p: &Value, root: &str, kind: &str) -> Result<Value> {
    let root = ranged(p, root, 0.0, 11.0, None)? as u8;
    let tones = choice(p, kind, SCALES, None)?;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| n.key = nearest_in_scale(n.key, root, tones)))
}

/// A level every note has: the least and the most it takes, and where the note keeps it.
type Level = (f32, f32, fn(&mut Note) -> &mut f32);

/// The levels by the names the lane and its tools know them by; the first is the default.
const LEVELS: &[(&str, Level)] = &[
    ("velocity", (0.0, 1.0, |n| &mut n.vel)),
    ("pan", (-1.0, 1.0, |n| &mut n.pan)),
    ("fine", (-100.0, 100.0, |n| &mut n.fine)),
    ("cutoff", (-1.0, 1.0, |n| &mut n.cutoff)),
    ("resonance", (-1.0, 1.0, |n| &mut n.resonance)),
    ("release", (-1.0, 1.0, |n| &mut n.release)),
];

fn level(p: &Value) -> Result<Level> {
    choice(p, "field", LEVELS, LEVELS.first().map(|named| named.1))
}

fn scale_levels(s: &mut Session, p: &Value) -> Result<Value> {
    let (min, max, of) = level(p)?;
    let multiply = ranged(p, "multiply", 0.0, 4.0, Some(1.0))? as f32;
    let offset = ranged(p, "offset", -1.0, 1.0, Some(0.0))? as f32;
    // Levels are bent as fractions of the range: tension above 0 lifts the quiet ones, below 0 holds them down.
    let bend = 4f32.powf(-ranged(p, "tension", -1.0, 1.0, Some(0.0))? as f32);
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| {
        let level = of(n);
        let part = (*level / max).clamp(-1.0, 1.0);
        *level = ((part.abs().powf(bend).copysign(part) * multiply + offset) * max).clamp(min, max);
    }))
}

#[derive(Clone, Copy)]
enum Shape {
    Sine,
    Triangle,
    Saw,
    Random,
}

/// The LFO's shapes by name; all but the random one start at the centre, rising.
pub const SHAPES: &[&str] = &["sine", "triangle", "saw", "random"];

fn lfo(s: &mut Session, p: &Value) -> Result<Value> {
    const BY_NAME: [Shape; 4] = [Shape::Sine, Shape::Triangle, Shape::Saw, Shape::Random];
    let (min, max, of) = level(p)?;
    let shapes: Vec<(&str, Shape)> = SHAPES.iter().copied().zip(BY_NAME).collect();
    let shape = choice(p, "shape", &shapes, Some(Shape::Sine))?;
    let cycle = ranged(p, "rate", 1.0 / 16.0, 64.0, None)? * f64::from(PPQ);
    let depth = ranged(p, "depth", 0.0, 1.0, None)?;
    let phase = ranged(p, "phase", 0.0, 1.0, Some(0.0))?;
    let center = match p.get("center").filter(|v| !v.is_null()) {
        None => None,
        Some(_) => Some(ranged(p, "center", f64::from(min), f64::from(max), None)? as f32),
    };
    let mut random = seeded(s, p)?;
    let (notes, indexes) = picked(s, p)?;
    // The cycle starts with the first of the picked notes.
    let origin = indexes.iter().filter_map(|i| notes.get(*i)).map(|n| n.start).min().unwrap_or(0);
    Ok(change(notes, &indexes, |n| {
        let turn = (f64::from(n.start.saturating_sub(origin)) / cycle + phase).fract();
        let wave = match shape {
            Shape::Sine => (turn * std::f64::consts::TAU).sin(),
            Shape::Triangle => 4.0 * ((turn + 0.75).fract() - 0.5).abs() - 1.0,
            Shape::Saw => 2.0 * (turn + 0.5).fract() - 1.0,
            Shape::Random => random.signed(),
        };
        let level = of(n);
        *level = (center.unwrap_or(*level) + (wave * depth) as f32 * max).clamp(min, max);
    }))
}

fn thin(s: &mut Session, p: &Value) -> Result<Value> {
    let every = ranged(p, "every", 2.0, 64.0, None)? as usize;
    let offset = ranged(p, "offset", 0.0, 63.0, Some(0.0))? as usize % every;
    let (notes, mut indexes) = picked(s, p)?;
    indexes.sort_by_key(|i| notes.get(*i).map(|n| (n.start, n.key)));
    let mut gone: Vec<usize> = indexes.into_iter().skip(offset).step_by(every).collect();
    gone.sort_unstable();
    remove(notes, &gone);
    Ok(json!({"removed": gone.len()}))
}

fn chop(s: &mut Session, p: &Value) -> Result<Value> {
    let grid = ranged(p, "grid", 1.0, MAX_GRID, Some(f64::from(STEP)))? as u32;
    let gate = ranged(p, "gate", 0.0, 1.0, Some(1.0))?;
    let sounding = |len: u32| to_len((f64::from(len) * gate).round() as i64);
    let score = choice(p, "align", &[("note", false), ("score", true)], Some(false))?;
    let (notes, indexes) = picked(s, p)?;
    let from = notes.len();
    for i in indexes {
        let Some(whole) = notes.get(i).cloned() else { continue };
        let end = whole.start.saturating_add(whole.len);
        // The first cut: a grid line of the score, or a grid step past the note's own start.
        let first = if score { (whole.start / grid).saturating_add(1).saturating_mul(grid) } else { whole.start.saturating_add(grid) };
        // Only cuts a note may start at count; past the last one the final piece keeps the rest.
        let cuts_end = end.min(TICK_END + 1);
        if first >= cuts_end {
            continue;
        }
        let pieces = (cuts_end - first).div_ceil(grid) + 1;
        if (notes.len() - from).saturating_add(pieces as usize) > MAX_NEW {
            return Err(bad(format!("'grid' {grid} would make more than {MAX_NEW} notes; use a coarser grid")));
        }
        let bound = |nth: u32| match nth {
            0 => whole.start,
            _ if nth == pieces => end,
            _ => first + (nth - 1) * grid,
        };
        // The first piece is the note itself, so it keeps its place among the others.
        let piece = |nth: u32| Note { start: bound(nth), len: sounding(bound(nth + 1) - bound(nth)), ..whole.clone() };
        if let Some(n) = notes.get_mut(i) {
            *n = piece(0);
        }
        notes.extend((1..pieces).map(piece));
    }
    Ok(json!({"indexes": new_indexes(from, notes)}))
}

/// The last tick a note may lie at.
const TICK_END: u32 = loopcraft_project::MAX_TICK;

/// Where the fraction `s` (0..1) of a period lands under a time spread of `t` (-1..1): above 0 the
/// period runs fast at its start and slow at its end, its start `(1 + 101^t) / 2` times as fast;
/// below 0 the same, mirrored in time. 0 leaves it.
fn spread(s: f64, t: f64) -> f64 {
    if t.abs() < 1e-9 {
        return s;
    }
    let rate = (1.0 + 101f64.powf(t.abs())) / 2.0;
    let bend = |s: f64| (1.0 - rate.powf(-s)) / (1.0 - 1.0 / rate);
    if t > 0.0 { bend(s) } else { 1.0 - bend(1.0 - s) }
}

/// The claw machine: one part of every period is cut out and the gap closed (or what is left
/// stretched back over the whole period), then time is bent inside each period. A note that lay
/// wholly in the cut goes; one squeezed shorter than a 64th goes too, unless `keep_short`.
fn claw(s: &mut Session, p: &Value) -> Result<Value> {
    let beats = named_number(p, "period", 1.0)?;
    if ![1.0, 2.0, 4.0, 8.0, 16.0].contains(&beats) {
        return Err(bad("'period' must be 1, 2, 4, 8 or 16 beats".into()));
    }
    let parts = named_number(p, "parts", 4.0)?;
    if ![0.0, 2.0, 3.0, 4.0].contains(&parts) {
        return Err(bad("'parts' must be 2, 3 or 4, or 0 to cut nothing".into()));
    }
    let nth = ranged(p, "cut", 1.0, parts.max(1.0), Some(parts.max(1.0)))?.round();
    let cut = (parts > 0.0).then_some((nth as u32, parts as u32));
    let bend = ranged(p, "spread", -1.0, 1.0, Some(0.0))?;
    let (stretch, drop_short) = (!flag(p, "close_up")?.unwrap_or(false), !flag(p, "keep_short")?.unwrap_or(false));
    let period = beats * f64::from(PPQ);
    let (from, width) = cut.map_or((0.0, 0.0), |(k, n)| (period * f64::from(k - 1) / f64::from(n), period / f64::from(n)));
    let left = period - width;
    // A tick's place once the cut is closed.
    let kept = |x: f64| {
        let (whole, part) = ((x / period).floor(), x - (x / period).floor() * period);
        whole * left
            + if part <= from {
                part
            } else if part <= from + width {
                from
            } else {
                part - width
            }
    };
    let to = |x: f64| {
        let y = if stretch && left > 0.0 { kept(x) * period / left } else { kept(x) };
        let whole = (y / period).floor();
        (whole * period + period * spread(y / period - whole, bend)).round_ties_even().clamp(0.0, f64::from(TICK_END)) as u32
    };
    let shortest = PPQ / 16;
    let (notes, indexes) = picked(s, p)?;
    let mut gone = vec![false; notes.len()];
    for i in indexes {
        let (Some(n), Some(goes)) = (notes.get_mut(i), gone.get_mut(i)) else { continue };
        let (start, stop) = (f64::from(n.start), f64::from(n.start) + f64::from(n.len));
        if kept(stop) - kept(start) < 1e-9 {
            *goes = true;
            continue;
        }
        let (a, b) = (to(start), to(stop));
        let len = b.saturating_sub(a);
        if len < shortest && drop_short {
            *goes = true;
            continue;
        }
        (n.start, n.len) = (a, len.max(shortest));
    }
    let before = notes.len();
    let mut at = 0;
    notes.retain(|_| {
        at += 1;
        !gone.get(at - 1).copied().unwrap_or(false)
    });
    Ok(json!({"removed": before - notes.len()}))
}

/// A whole number given as a number or as the text of one (a dialog's choice, where "none" is 0);
/// `default` when left out.
fn named_number(p: &Value, key: &str, default: f64) -> Result<f64> {
    match p.get(key) {
        Some(Value::String(named)) if named == "none" => Ok(0.0),
        Some(Value::String(named)) => named.parse::<f64>().map_err(|_| bad(format!("'{key}' must be a number"))),
        _ => ranged(p, key, 0.0, 64.0, Some(default)),
    }
}

/// Flams: each note gets a second stroke, `ticks` apart, at `velocity` of its own. Leading
/// (negative), the added stroke is a grace note on the note's start and the note itself moves
/// later; following (positive), the note stays and the stroke comes after it. `early` moves the
/// pair the other way, so that the later stroke falls where the note was.
fn flam(s: &mut Session, p: &Value) -> Result<Value> {
    let ticks = match (p.get("ticks").filter(|v| !v.is_null()), p.get("ms").filter(|v| !v.is_null())) {
        (Some(_), Some(_)) => return Err(bad("give 'ms' or 'ticks', not both".into())),
        (Some(_), None) => ranged(p, "ticks", -f64::from(PPQ), f64::from(PPQ), None)?,
        (None, _) => ranged(p, "ms", -100.0, 100.0, Some(-33.0))? * f64::from(s.project.tempo) * f64::from(PPQ) / 60_000.0,
    }
    .round() as i64;
    let early = flag(p, "early")?.unwrap_or(false);
    let share = ranged(p, "velocity", 0.0, 1.0, Some(0.66))? as f32;
    let (notes, indexes) = picked(s, p)?;
    if ticks == 0 {
        return Ok(json!({"indexes": []}));
    }
    if indexes.len() > MAX_NEW {
        return Err(bad(format!("a flam adds a note to each of the {} notes, more than {MAX_NEW}", indexes.len())));
    }
    let apart = ticks.unsigned_abs().min(u64::from(TICK_END)) as u32;
    let from = notes.len();
    for i in indexes {
        let Some(n) = notes.get_mut(i) else { continue };
        let at = n.start;
        let stroke = Note { vel: (n.vel * share).clamp(0.0, 1.0), ..n.clone() };
        let added = match (ticks < 0, early) {
            // A grace note on the beat, the stroke after it.
            (true, false) => {
                n.start = at.saturating_add(apart).min(TICK_END);
                Note { len: apart, ..stroke }
            }
            // A grace note before the beat, the stroke on it; nothing before the pattern's start.
            (true, true) if at == 0 => continue,
            (true, true) => {
                let lead = at.saturating_sub(apart);
                Note { start: lead, len: at - lead, ..stroke }
            }
            // The stroke on the beat, a second after it.
            (false, false) => Note { start: at.saturating_add(apart).min(TICK_END), ..stroke },
            // The stroke early, the second on the beat.
            (false, true) => {
                n.start = at.saturating_sub(apart);
                stroke
            }
        };
        notes.push(added);
    }
    Ok(json!({"indexes": new_indexes(from, notes)}))
}

fn slice(s: &mut Session, p: &Value) -> Result<Value> {
    let at = ranged(p, "tick", 0.0, MAX_TICK as f64, None)? as u32;
    let (notes, indexes) = picked(s, p)?;
    let from = notes.len();
    for i in indexes {
        let Some(n) = notes.get_mut(i) else { continue };
        let stop = n.start.saturating_add(n.len);
        if n.start < at && at < stop {
            n.len = at - n.start;
            let tail = Note { start: at, len: stop - at, ..n.clone() };
            notes.push(tail);
        }
    }
    Ok(json!({"indexes": new_indexes(from, notes)}))
}

fn glue(s: &mut Session, p: &Value) -> Result<Value> {
    let (notes, mut indexes) = picked(s, p)?;
    indexes.sort_by_key(|i| notes.get(*i).map(|n| (n.key, n.start)));
    let (mut gone, mut head) = (Vec::new(), None::<usize>);
    for i in indexes {
        let Some(n) = notes.get(i).cloned() else { continue };
        match head.and_then(|h| notes.get_mut(h)) {
            Some(h) if h.key == n.key && i64::from(n.start) <= end(h) => {
                h.len = to_len(end(h).max(end(&n)) - i64::from(h.start));
                gone.push(i);
            }
            _ => head = Some(i),
        }
    }
    gone.sort_unstable();
    remove(notes, &gone);
    Ok(json!({"removed": gone.len()}))
}

/// The range a time edit of the score works on: the one it is given, else the time selection.
fn time_range(s: &Session, p: &Value) -> Result<(Tick, Tick)> {
    let none = || bad("no time is selected: select some on the piano roll's ruler or pass 'start' and 'end' (ticks)".into());
    crate::arrange::range(p)?.or(s.view.piano.range).ok_or_else(none)
}

/// Opens a gap the length of the range at its start in one channel's notes; the other channels
/// of the pattern keep their timing.
fn insert_space(s: &mut Session, p: &Value) -> Result<Value> {
    let (from, to) = time_range(s, p)?;
    let slice = flag(p, "slice")?.unwrap_or(false);
    let later = |t: u32| to_tick(i64::from(t) + i64::from(to - from));
    let notes = notes_mut(s, p)?;
    let mut tails = Vec::new();
    for n in notes.iter_mut() {
        let stop = n.start.saturating_add(n.len);
        if n.start >= from {
            n.start = later(n.start);
        } else if slice && stop > from {
            n.len = from - n.start;
            tails.push(Note { start: later(from), len: stop - from, ..n.clone() });
        }
    }
    let made = notes.len();
    notes.extend(tails);
    Ok(json!({"start": from, "end": to, "indexes": new_indexes(made, notes)}))
}

/// Takes the range out of one channel's notes and closes the gap; the other channels of the
/// pattern keep their timing.
fn delete_space(s: &mut Session, p: &Value) -> Result<Value> {
    let (from, to) = time_range(s, p)?;
    // Where a moment of the score lands once the range is gone.
    let land = |t: u32| if t <= from { t } else { t.saturating_sub(to - from).max(from) };
    let notes = notes_mut(s, p)?;
    let before = notes.len();
    notes.retain_mut(|n| {
        let stop = n.start.saturating_add(n.len);
        let inside = from <= n.start && n.start < to && stop <= to;
        (n.start, n.len) = (land(n.start), land(stop) - land(n.start));
        !inside
    });
    let removed = before - notes.len();
    s.view.piano.range = None;
    Ok(json!({"start": from, "end": to, "removed": removed}))
}

/// The time `notes` take up, from the earliest start to the latest end; `None` for no notes.
pub fn time_of<'a>(notes: impl Iterator<Item = &'a Note>) -> Option<(Tick, Tick)> {
    notes.map(|n| (n.start, n.start.saturating_add(n.len))).reduce(|(a, b), (start, end)| (a.min(start), b.max(end)))
}

/// Sets the time selection to the time the named notes take up; with none named it stays.
fn time_of_notes(s: &mut Session, p: &Value) -> Result<Value> {
    let list = p.get("indexes").and_then(Value::as_array).ok_or_else(|| bad("'indexes' must be a list of note indexes".into()))?;
    let (ch, pattern) = (index(p, "channel", s.channel)?, index(p, "pattern", s.pattern)?);
    let id = s.project.channels.get(ch).ok_or_else(|| missing("channel", ch))?.id;
    let notes = s.project.patterns.get(pattern).ok_or_else(|| missing("pattern", pattern))?.notes.get(&id).map_or(&[][..], Vec::as_slice);
    let picked = list.iter().map(|v| whole(v).and_then(|i| notes.get(i)).ok_or_else(|| Error::NotFound(format!("note {v}")))).collect::<Result<Vec<_>>>()?;
    if let Some(range) = time_of(picked.into_iter()) {
        s.view.piano.range = Some(range);
    }
    Ok(json!({"range": s.view.piano.range}))
}

/// A switch parameter: on, off, or left out.
fn on_or_off(p: &Value, key: &str) -> Result<Option<bool>> {
    match p.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| bad(format!("'{key}' must be true or false"))),
    }
}

/// Sets one switch of the picked notes to `key`, or flips each when that is left out.
fn switch(s: &mut Session, p: &Value, key: &str, of: fn(&mut Note) -> &mut bool) -> Result<Value> {
    let to = on_or_off(p, key)?;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| {
        let on = of(n);
        *on = to.unwrap_or(!*on);
    }))
}

/// The colour group `color` names, 0 to [`NOTE_COLORS`] − 1.
fn color_of(p: &Value) -> Result<u8> {
    let color = p.get("color").and_then(whole).and_then(|c| u8::try_from(c).ok()).filter(|c| *c < NOTE_COLORS);
    color.ok_or_else(|| bad(format!("'color' must be a whole number from 0 to {}", NOTE_COLORS - 1)))
}

fn recolor(s: &mut Session, p: &Value) -> Result<Value> {
    let color = color_of(p)?;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| n.color = color))
}

/// Finds the notes of one colour group; changes nothing, as `note.stacked`.
fn select_color(s: &mut Session, p: &Value) -> Result<Value> {
    let color = color_of(p)?;
    let (ch, pat) = (index(p, "channel", s.channel)?, index(p, "pattern", s.pattern)?);
    let id = s.project.channels.get(ch).ok_or_else(|| missing("channel", ch))?.id;
    let notes = s.project.patterns.get(pat).ok_or_else(|| missing("pattern", pat))?.notes.get(&id);
    let found: Vec<usize> = notes.into_iter().flatten().enumerate().filter(|(_, n)| n.color == color).map(|(i, _)| i).collect();
    Ok(json!({"indexes": found}))
}

fn transpose(s: &mut Session, p: &Value) -> Result<Value> {
    let semitones = ranged(p, "semitones", -127.0, 127.0, None)? as i64;
    let (notes, indexes) = picked(s, p)?;
    // Every note moves by the same amount, so chords keep their shape at the keyboard's ends.
    let keys = || indexes.iter().filter_map(|i| notes.get(*i)).map(|n| i64::from(n.key));
    let by = semitones.clamp(-keys().min().unwrap_or(0), 127 - keys().max().unwrap_or(127));
    Ok(change(notes, &indexes, |n| n.key = (i64::from(n.key) + by).clamp(0, 127) as u8))
}

fn set_length(s: &mut Session, p: &Value) -> Result<Value> {
    let len = ranged(p, "len", 1.0, MAX_TICK as f64, None)? as u32;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| n.len = len))
}

fn fine(s: &mut Session, p: &Value) -> Result<Value> {
    let cents = ranged(p, "cents", -100.0, 100.0, None)? as f32;
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| n.fine = cents))
}

fn props(s: &mut Session, p: &Value) -> Result<Value> {
    let relative = flag(p, "relative")?.unwrap_or(false);
    // A number that was given: a value in `min..=max`, or with `relative` a change that large at most.
    let given = |key: &str, min: f64, max: f64| match p.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(_) if relative => ranged(p, key, min - max, max - min, None).map(Some),
        Some(_) => ranged(p, key, min, max, None).map(Some),
    };
    let levels = LEVELS.iter().map(|(key, (min, max, of))| Ok((given(key, f64::from(*min), f64::from(*max))?, *min, *max, *of))).collect::<Result<Vec<_>>>()?;
    let (start, len) = (given("start", 0.0, MAX_TICK as f64)?, given("len", 1.0, MAX_TICK as f64)?);
    let (muted, slide, porta) = (on_or_off(p, "muted")?, on_or_off(p, "slide")?, on_or_off(p, "porta")?);
    let (notes, indexes) = picked(s, p)?;
    Ok(change(notes, &indexes, |n| {
        for (value, min, max, of) in &levels {
            let level = of(n);
            if let Some(value) = value {
                *level = (if relative { *level } else { 0.0 } + *value as f32).clamp(*min, *max);
            }
        }
        let from = |own: u32| if relative { i64::from(own) } else { 0 };
        if let Some(start) = start {
            n.start = to_tick(from(n.start) + start as i64);
        }
        if let Some(len) = len {
            n.len = to_len(from(n.len) + len as i64);
        }
        (n.muted, n.slide, n.porta) = (muted.unwrap_or(n.muted), slide.unwrap_or(n.slide), porta.unwrap_or(n.porta));
    }))
}

fn set_scale(s: &mut Session, p: &Value) -> Result<Value> {
    let piano = &mut s.view.piano;
    let root = index(p, "root", usize::from(piano.root))?;
    if root >= 12 {
        return Err(bad("'root' must be between 0 and 11".into()));
    }
    let scale = match p.get("scale") {
        None => piano.scale.as_str(),
        Some(v) => match v.as_str() {
            Some("off") => "",
            Some(name) if SCALES.iter().any(|s| s.0 == name) => name,
            _ => return Err(bad("unknown piano roll scale".into())),
        },
    };
    let switches = (
        on_or_off(p, "draw")?.unwrap_or(piano.snap_to_scale),
        on_or_off(p, "midi")?.unwrap_or(piano.snap_midi),
        on_or_off(p, "typing")?.unwrap_or(piano.snap_typing),
    );
    (piano.root, piano.scale) = (root as u8, scale.to_owned());
    (piano.snap_to_scale, piano.snap_midi, piano.snap_typing) = switches;
    Ok(json!(piano))
}

/// A physical keyboard, or a note control on screen. MIDI channels are zero-based. Only the
/// keyboards snap to the scale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputSource {
    Typing,
    Midi(std::sync::Arc<str>, u8),
    /// The touch controller's keys.
    Touch,
    /// A drum kit's pads.
    Pad,
}

impl InputSource {
    pub(crate) fn from_params(p: &Value) -> Result<Option<Self>> {
        match p.get("source").map(Value::as_str) {
            None => Ok(None),
            Some(Some("typing")) => Ok(Some(Self::Typing)),
            Some(Some("midi")) => {
                let channel = index(p, "midiChannel", 0)?;
                if channel > 15 {
                    return Err(bad("midiChannel must be between 0 and 15".into()));
                }
                let port = match p.get("port") {
                    None => "",
                    Some(v) => v.as_str().ok_or_else(|| bad("port must be a string".into()))?,
                };
                Ok(Some(Self::Midi(port.into(), channel as u8)))
            }
            _ => Err(bad("source must be midi or typing".into())),
        }
    }
}

/// A physical key keeps its sounding pitch until release, even when the highlighted scale changes.
#[derive(Default)]
pub struct InputKeys(Vec<(InputSource, u8, u8)>);

impl InputKeys {
    pub(crate) fn sounding_count(&self) -> usize {
        self.0.iter().map(|k| k.2).collect::<BTreeSet<_>>().len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn sounding(&self, source: &InputSource, key: u8) -> Option<u8> {
        self.0.iter().find(|(s, k, _)| s == source && *k == key).map(|k| k.2)
    }

    /// Only the first press and the last release of a shared pitch need to reach the instrument.
    pub fn event(&mut self, piano: &State, source: InputSource, key: u8, on: bool) -> Option<u8> {
        let down = self.0.iter().position(|(s, k, _)| *s == source && *k == key);
        if !on {
            let note = self.0.swap_remove(down?).2;
            return (!self.0.iter().any(|k| k.2 == note)).then_some(note);
        }
        if down.is_some() {
            return None;
        }
        let snap = match source {
            InputSource::Typing => piano.snap_typing,
            InputSource::Midi(..) => piano.snap_midi,
            InputSource::Touch | InputSource::Pad => false,
        };
        let note = piano.highlighted().filter(|_| snap).map_or(key, |(_, tones)| nearest_in_scale(key, piano.root, tones));
        let sounding = self.0.iter().any(|k| k.2 == note);
        self.0.push((source, key, note));
        (!sounding).then_some(note)
    }
}

/// The shortest and the tallest a key row of the piano roll gets, in points.
pub const KEY_HEIGHTS: std::ops::RangeInclusive<f32> = 8.0..=28.0;

/// What the piano roll is set to beyond its notes. Serde data, as the rest of [`crate::View`] is,
/// so `inspect` shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// What the draw tool stamps from the clicked key: a chord of [`CHORDS`] or [`STAMP_RUN`];
    /// empty for single notes.
    pub stamp: String,
    /// Notes drawn and moved land on the highlighted scale.
    pub snap_to_scale: bool,
    /// Notes played on a MIDI keyboard sound and record on the highlighted scale.
    pub snap_midi: bool,
    /// Notes played on the typing keyboard sound and record on the highlighted scale.
    pub snap_typing: bool,
    /// Ghost notes cannot be grabbed. Unlocked, a click on one edits its channel.
    pub ghost_lock: bool,
    /// Notes are filled by how hard they are played.
    pub velocity_shade: bool,
    /// Height of a key row, in [`KEY_HEIGHTS`].
    pub key_height: f32,
    /// Inclusive bounds fitted to the keyboard and grid, or None for free scrolling.
    pub keyboard_range: Option<(u8, u8)>,
    /// The time selection (start, end) in ticks: what the tools and Select all keep to.
    pub range: Option<(Tick, Tick)>,
    /// The tool dialog: closed, or open on these settings.
    pub dialog: Option<Dialog>,
    /// What the pointer does on the grid.
    pub tool: crate::views::Tool,
    /// The highlighted scale, by its name in [`SCALES`]; empty for none.
    pub scale: String,
    /// The highlighted scale's root, 0 (C) to 11 (B).
    pub root: u8,
    /// Whether the pattern's other channels show behind the grid.
    pub ghosts: bool,
    /// The notes the draw and paint tools lay down are slide notes ([`Note::slide`]).
    pub slide: bool,
    /// The notes the draw and paint tools lay down are portamento notes ([`Note::porta`]).
    pub porta: bool,
    /// The current colour group ([`Note::color`]): what the notes drawn, painted and stamped
    /// join, what Change color gives the notes and what Select by color picks.
    pub color: u8,
    /// What notes snap to here; `None` follows the toolbar's snap ([`crate::View::snap`]).
    pub snap: Option<crate::views::Snap>,
}

impl Default for State {
    fn default() -> Self {
        State {
            stamp: String::new(),
            snap_to_scale: false,
            snap_midi: false,
            snap_typing: false,
            ghost_lock: true,
            velocity_shade: true,
            key_height: 13.0,
            keyboard_range: None,
            range: None,
            dialog: None,
            tool: crate::views::Tool::default(),
            scale: String::new(),
            root: 0,
            ghosts: true,
            slide: false,
            porta: false,
            color: 0,
            snap: None,
        }
    }
}

impl State {
    /// The highlighted scale as its name and tones; `None` when off.
    pub fn highlighted(&self) -> Option<(&'static str, &'static [u8])> {
        SCALES.iter().find(|scale| scale.0 == self.scale).copied()
    }
}

/// A piano-roll tool's dialog: which tool (the interface's name for it), and the parameters its
/// command will be run with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Dialog {
    pub tool: String,
    pub params: serde_json::Map<String, Value>,
    /// The notes the dialog was opened on, for Properties: its Apply acts on them, whatever is
    /// selected or shown by then, and the dialog closes once anything edits the project
    /// ([`Target`]). `None` for the tools, which act on what the piano roll's tools act on when
    /// applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<Target>,
}

/// Some of one channel's notes in one pattern, by place, as they were when picked.
///
/// Notes have no identity but their place and value, and a command can remove notes and add
/// others just like them: a rack fill run twice leaves the project as it was, which the history
/// counts as no change at all. So these are the notes picked only while nothing has edited the
/// project since: no command has taken it to edit (whatever it left), no step of history has been
/// taken and no other project opened, and the row (their channel's notes in their pattern) is as
/// it was. Selecting notes, a channel or a pattern, and the view, edit no project.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    /// The channel, by id: the same channel however the rack is reordered.
    pub channel: u32,
    pub pattern: usize,
    /// The notes' indexes in the row.
    pub indexes: Vec<usize>,
    /// The row as it was when they were picked, which the interface checks each frame.
    pub row: Vec<Note>,
    /// Set once the row may hold other notes, however alike: by any command that took the project
    /// to edit ([`follow`]), a step of history and another project ([`forget`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
}

impl Target {
    /// The channel's place in the rack while the row is as it was; `None` once it may hold
    /// other notes ([`Target::gone`]) or is other than it was (or its channel or pattern is gone).
    pub fn live(&self, project: &loopcraft_project::Project) -> Option<usize> {
        if self.gone || !self.kept(project) {
            return None;
        }
        project.channels.iter().position(|c| c.id == self.channel)
    }

    /// Whether its channel is there and the row is as it was, each index in it.
    fn kept(&self, project: &loopcraft_project::Project) -> bool {
        let row = project.patterns.get(self.pattern).and_then(|p| p.notes.get(&self.channel)).map_or(&[][..], Vec::as_slice);
        project.channels.iter().any(|c| c.id == self.channel) && row == self.row.as_slice() && self.indexes.iter().all(|i| *i < row.len())
    }

    /// The notes' indexes, as a note command takes them.
    pub fn indexes(&self) -> Vec<usize> {
        self.indexes.clone()
    }
}

/// The open Properties dialog's notes, if it has any.
fn target(s: &mut Session) -> Option<&mut Target> {
    s.view.piano.dialog.as_mut().and_then(|dialog| dialog.on.as_mut())
}

/// After each command that took the project to edit, whether or not it left it as it was: an
/// open Properties dialog's notes ([`Target`]) may be other notes now, however alike.
pub(crate) fn follow(s: &mut Session) {
    if let Some(on) = target(s) {
        on.gone = true;
    }
}

/// After a step of history or another project: an open Properties dialog's places may hold other
/// notes now.
pub(crate) fn forget(s: &mut Session) {
    if let Some(on) = target(s) {
        on.gone = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_listing_names_every_level_a_note_command_takes() {
        let params = |id: &str| crate::COMMANDS.iter().find(|c| c.id == id).map_or("", |c| c.params);
        // The level tools take every level by name; adding and changing a note take each but the
        // velocity (`vel`) and the fine pitch (`note.fine`) by its own name.
        for (name, _) in LEVELS {
            for id in ["note.scaleLevels", "note.lfo", "note.props"] {
                assert!(params(id).contains(name), "{id} does not name {name}");
            }
            for id in ["note.add", "note.set"].iter().filter(|_| !matches!(*name, "velocity" | "fine")) {
                assert!(params(id).contains(&format!("{name}?")), "{id} does not name {name}");
            }
        }
    }

    #[test]
    fn a_target_is_live_while_its_row_is_as_it_was_and_follows_its_channel_in_the_rack() {
        let s = session(&[(0, 96, 60), (192, 96, 64)]);
        let id = s.project.channels[0].id;
        let on = Target { channel: id, pattern: 0, indexes: vec![1], row: s.project.patterns[0].notes[&id].clone(), gone: false };
        assert_eq!((on.live(&s.project), on.indexes()), (Some(0), vec![1]));
        // Its channel moved down the rack: where the channel is now.
        let moved = || {
            let mut s = session(&[(0, 96, 60), (192, 96, 64)]);
            run(&mut s, "channel.moveDown", json!({"channel": 0}));
            s
        };
        assert_eq!(on.live(&moved().project), Some(1));
        // Its note changed, another note changed, a note added or deleted, or its channel gone.
        for (id, p) in [
            ("note.props", json!({"channel": 1, "indexes": [1], "velocity": 0.5})),
            ("note.props", json!({"channel": 1, "indexes": [0], "velocity": 0.5})),
            ("note.add", json!({"channel": 1, "start": 384, "key": 67})),
            ("note.remove", json!({"channel": 1, "index": 0})),
            ("channel.remove", json!({"channel": 1})),
        ] {
            let mut changed = moved();
            run(&mut changed, id, p.clone());
            assert_eq!(on.live(&changed.project), None, "after {id} {p}");
        }
        assert_eq!(Target { pattern: 9, ..on }.live(&s.project), None, "a pattern that is not there");
    }

    /// A one-bar pattern whose selected channel has its first four rack steps on (or, `filled`,
    /// is filled each 4 steps), with an open Properties dialog on the first note.
    fn rack_with_properties(filled: bool) -> Session {
        let mut s = Session::default();
        if filled {
            run(&mut s, "channel.fillSteps", json!({"every": 4}));
        } else {
            for step in 0..4 {
                run(&mut s, "channel.step", json!({"step": step, "on": true}));
            }
        }
        let id = s.project.channels[s.channel].id;
        let on = Target { channel: id, pattern: 0, indexes: vec![0], row: s.project.patterns[0].notes[&id].clone(), gone: false };
        s.view.piano.dialog = Some(Dialog { tool: "props".into(), params: serde_json::Map::new(), on: Some(on) });
        s
    }

    /// The open Properties dialog's notes.
    fn properties(s: &Session) -> Option<Target> {
        s.view.piano.dialog.as_ref().and_then(|d| d.on.clone())
    }

    #[test]
    fn properties_notes_are_gone_once_anything_edits_the_project() {
        let opened = |filled: bool, steps: &[(&str, Value)]| {
            let mut s = rack_with_properties(filled);
            for (id, p) in steps {
                run(&mut s, id, p.clone());
            }
            let on = properties(&s).unwrap_or_default();
            (on.gone, on.live(&s.project))
        };
        // The row filled each 4 steps again: the fill removes its notes and adds them again just as
        // they were, which leaves the project as it was and makes no step of history.
        let mut s = rack_with_properties(true);
        let (before, steps) = (s.project.clone(), s.history().0.len());
        run(&mut s, "channel.fillSteps", json!({"every": 4}));
        assert!(*before == *s.project && s.history().0.len() == steps, "the fill again changes nothing anyone can see");
        assert_eq!(opened(true, &[("channel.fillSteps", json!({"every": 4}))]), (true, None), "yet the notes may be others");
        // Each of these may leave notes alike in its places, or edits the project elsewhere:
        // - Fill each 4 steps over the four steps (the first new note just like its note);
        // - its note deleted after a note alike was added before it (the copy slides into place);
        // - a note deleted and put back, in two commands;
        // - its pattern deleted after a clone of it took the place after it, or a pattern put before it;
        // - a step back in history, or forward;
        // - another note of the row, another channel's notes, or the mixer edited.
        for steps in [
            vec![("channel.fillSteps", json!({"every": 4}))],
            vec![("note.add", json!({"start": 0, "key": 60})), ("note.remove", json!({"index": 0}))],
            vec![("note.remove", json!({"index": 3})), ("channel.step", json!({"step": 3, "on": true}))],
            vec![("pattern.clone", json!({"pattern": 0})), ("pattern.remove", json!({"pattern": 0}))],
            vec![("pattern.insert", json!({"pattern": 0}))],
            vec![("edit.undo", json!({}))],
            vec![("edit.undo", json!({})), ("edit.redo", json!({}))],
            vec![("note.props", json!({"indexes": [2], "velocity": 0.5}))],
            vec![("note.add", json!({"channel": 1, "start": 0, "key": 60}))],
            vec![("mixer.set", json!({"insert": 1, "volume": 0.5}))],
        ] {
            assert_eq!(opened(false, &steps), (true, None), "after {steps:?}");
        }
        // Another channel or pattern selected: no project edited, its notes stay live.
        assert_eq!(opened(false, &[("channel.select", json!({"channel": 1}))]), (false, Some(0)));
        assert_eq!(opened(false, &[("pattern.select", json!({"pattern": 0}))]), (false, Some(0)));
    }

    #[test]
    fn no_command_that_edits_the_project_leaves_properties_open_on_its_notes() {
        // Every command that takes no file, device or plugin, run with each of a few common
        // parameter sets on a fresh rack row with Properties open: wherever it edited the project
        // or stepped the history, the dialog's notes are gone.
        let offline = |id: &str| {
            !["file.", "help.", "browser.", "script.", "audio.", "plugin.", "preset.", "options.", "sampler.", "slicer.", "job."]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        };
        let params = [
            json!({}),
            json!({"every": 4}),
            json!({"index": 0}),
            json!({"indexes": [1]}),
            json!({"step": 1}),
            json!({"pattern": 0}),
            json!({"to": 1}),
            json!({"delta": 1}),
            json!({"start": 0, "key": 60}),
        ];
        let mut edited = BTreeSet::new();
        for c in crate::COMMANDS.iter().filter(|c| offline(c.id)) {
            for (filled, p) in [false, true].into_iter().flat_map(|filled| params.iter().map(move |p| (filled, p))) {
                let mut s = rack_with_properties(filled);
                let (before, revision) = (s.project.clone(), s.revision);
                let Ok(out) = s.execute(c.id, p) else { continue };
                let Some(on) = properties(&s) else { continue };
                let stepped = matches!(c.id, "edit.undo" | "edit.redo") && out["changed"] == true;
                if !std::sync::Arc::ptr_eq(&before, &s.project) || s.revision != revision || stepped {
                    edited.insert(c.id);
                    assert!(on.gone && on.live(&s.project).is_none(), "{} {p} edited the project but left Properties on its notes", c.id);
                }
            }
        }
        for id in ["channel.fillSteps", "channel.step", "note.add", "note.remove", "note.props", "note.glue", "pianoRoll.moveRight", "record.pass", "edit.undo"]
        {
            assert!(edited.contains(id), "{id} did not edit the project: {edited:?}");
        }
    }

    /// A session whose selected channel holds `notes` as (start, len, key).
    fn session(notes: &[(u32, u32, u8)]) -> Session {
        let mut s = Session::default();
        for (start, len, key) in notes {
            s.execute("note.add", &json!({"start": start, "len": len, "key": key})).unwrap();
        }
        s
    }

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    /// The notes as (start, len, key), in stored order.
    fn notes(s: &Session) -> Vec<(u32, u32, u8)> {
        let id = s.project.channels[s.channel].id;
        s.project.patterns[s.pattern].notes.get(&id).map(|ns| ns.iter().map(|n| (n.start, n.len, n.key)).collect()).unwrap_or_default()
    }

    #[test]
    fn quantize_moves_starts_by_strength_and_can_fix_ends() {
        let mut s = session(&[(10, 20, 60), (40, 5, 62)]);
        assert_eq!(run(&mut s, "note.quantize", json!({"strength": 0.5}))["changed"], 2);
        assert_eq!(notes(&s), [(5, 20, 60), (44, 5, 62)]);
        run(&mut s, "note.quantize", json!({"indexes": [1], "lengths": "snap-end"}));
        assert_eq!(notes(&s), [(5, 20, 60), (48, 24, 62)]);
        run(&mut s, "note.quantize", json!({"grid": 96}));
        assert_eq!(notes(&s), [(0, 20, 60), (96, 24, 62)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(5, 20, 60), (48, 24, 62)]);
    }

    #[test]
    fn quantize_moves_only_starts_within_the_tolerance() {
        let mut s = session(&[(23, 10, 60), (40, 10, 62)]);
        assert_eq!(run(&mut s, "note.quantize", json!({"tolerance": 3, "lengths": "snap-length"}))["changed"], 1);
        assert_eq!(notes(&s), [(24, 24, 60), (40, 10, 62)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(23, 10, 60), (40, 10, 62)]);
        // Tolerance asks how close a start must be; strength still says how far it goes.
        let mut s = session(&[(22, 10, 60)]);
        run(&mut s, "note.quantize", json!({"tolerance": 3, "strength": 0.5}));
        assert_eq!(notes(&s), [(23, 10, 60)]);
        // No tolerance leaves every note alone but those already on the grid.
        let mut s = session(&[(24, 10, 60), (25, 10, 62)]);
        assert_eq!(run(&mut s, "note.quantize", json!({"tolerance": 0}))["changed"], 0);
        // A kept end that sends the start back to an earlier line still asks how close the
        // nearest line is.
        let mut s = session(&[(23, 1, 60)]);
        run(&mut s, "note.quantize", json!({"tolerance": 3, "lengths": "keep-end"}));
        assert_eq!(notes(&s), [(0, 24, 60)]);
    }

    #[test]
    fn quantize_keeps_or_snaps_a_notes_length_or_end_and_undo_restores_it() {
        for (lengths, len) in [("keep-length", 27), ("keep-end", 37), ("snap-length", 24), ("snap-end", 48)] {
            let mut s = session(&[(10, 27, 60)]);
            run(&mut s, "note.quantize", json!({"lengths": lengths}));
            assert_eq!(notes(&s), [(0, len, 60)], "{lengths}");
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(notes(&s), [(10, 27, 60)], "{lengths}");
        }
        // Half strength goes half way for the length too; a short note snaps to a whole step.
        let mut s = session(&[(10, 27, 60), (30, 5, 62)]);
        run(&mut s, "note.quantize", json!({"lengths": "snap-length", "strength": 0.5}));
        assert_eq!(notes(&s), [(5, 25, 60), (27, 15, 62)]);
        // A kept end stays put even when the nearest grid line lies past it: the start goes to
        // the last line before the end instead.
        let mut s = session(&[(13, 2, 60)]);
        run(&mut s, "note.quantize", json!({"grid": 48, "lengths": "keep-end"}));
        assert_eq!(notes(&s), [(0, 15, 60)]);
        let mut s = session(&[(40, 2, 60)]);
        run(&mut s, "note.quantize", json!({"lengths": "keep-end"}));
        assert_eq!(notes(&s), [(24, 18, 60)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(40, 2, 60)]);
        // The older `ends: true` still snaps the end; an explicit mode wins over it.
        let mut s = session(&[(10, 27, 60)]);
        run(&mut s, "note.quantize", json!({"ends": true}));
        assert_eq!(notes(&s), [(0, 48, 60)]);
        let mut s = session(&[(10, 27, 60)]);
        run(&mut s, "note.quantize", json!({"ends": true, "lengths": "keep-end"}));
        assert_eq!(notes(&s), [(0, 37, 60)]);
    }

    #[test]
    fn legato_reaches_the_next_start_and_staccato_shortens() {
        let mut s = session(&[(0, 10, 60), (0, 10, 64), (48, 10, 62), (96, 10, 60)]);
        assert_eq!(run(&mut s, "note.legato", json!({}))["changed"], 3);
        assert_eq!(notes(&s), [(0, 48, 60), (0, 48, 64), (48, 48, 62), (96, 10, 60)]);
        run(&mut s, "note.staccato", json!({"indexes": [0]}));
        run(&mut s, "note.staccato", json!({"indexes": [3], "factor": 0}));
        assert_eq!(notes(&s), [(0, 24, 60), (0, 48, 64), (48, 48, 62), (96, 1, 60)]);
    }

    #[test]
    fn chord_adds_tones_once_and_stays_in_range() {
        let mut s = session(&[(0, 24, 60), (48, 24, 125)]);
        assert_eq!(run(&mut s, "note.chord", json!({"kind": "min7", "indexes": [0]}))["indexes"], json!([2, 3, 4]));
        assert_eq!(notes(&s)[2..], [(0, 24, 63), (0, 24, 67), (0, 24, 70)]);
        // The tones are there already: nothing is added twice.
        assert_eq!(run(&mut s, "note.chord", json!({"kind": "min7", "indexes": [0]}))["indexes"], json!([]));
        // 125 + 4 and 125 + 7 both clamp to 127: one note.
        assert_eq!(run(&mut s, "note.chord", json!({"kind": "major", "indexes": [1]}))["indexes"], json!([5]));
        assert_eq!(notes(&s)[5], (48, 24, 127));
    }

    #[test]
    fn arpeggiate_runs_across_the_chord() {
        let chord = [(0, 96, 60), (0, 96, 64), (0, 96, 67), (200, 24, 50)];
        let mut s = session(&chord);
        let r = run(&mut s, "note.arpeggiate", json!({}));
        assert_eq!((r["removed"].clone(), r["indexes"].clone()), (json!(3), json!([1, 2, 3, 4])));
        assert_eq!(notes(&s), [(200, 24, 50), (0, 24, 60), (24, 24, 64), (48, 24, 67), (72, 24, 60)]);
        let mut s = session(&chord);
        run(&mut s, "note.arpeggiate", json!({"direction": "updown", "grid": 20}));
        assert_eq!(notes(&s)[1..], [(0, 20, 60), (20, 20, 64), (40, 20, 67), (60, 20, 64), (80, 16, 60)]);
        let mut s = session(&chord);
        run(&mut s, "note.arpeggiate", json!({"direction": "down", "grid": 48}));
        assert_eq!(notes(&s)[1..], [(0, 48, 67), (48, 48, 64)]);
    }

    #[test]
    fn stretch_scales_a_phrase_from_its_earliest_start_in_one_step() {
        let source = [(24, 12, 60), (72, 24, 64), (192, 24, 67)];
        let mut s = session(&source);
        let (steps, revision) = (s.history().0.len(), s.revision);
        assert_eq!(run(&mut s, "note.stretch", json!({"indexes": [1, 0], "end": 168}))["changed"], 2);
        assert_eq!(notes(&s), [(24, 24, 60), (120, 48, 64), (192, 24, 67)], "twice as long from 24; the note left out stays");
        assert_eq!((s.history().0.len() - steps, s.revision - revision), (1, 1), "one undo step, one update");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), source);
        // Squeezed, the phrase stops at the shortest asked for; bad ends are refused.
        run(&mut s, "note.stretch", json!({"indexes": [0, 1], "end": 0, "shortest": 24}));
        assert_eq!(notes(&s)[..2], [(24, 4, 60), (40, 8, 64)]);
        for bad in [json!({}), json!({"end": -1}), json!({"end": 96, "shortest": 0}), json!({"end": 96, "indexes": [9]})] {
            assert!(s.execute("note.stretch", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_squeezed_phrase_keeps_its_last_note_inside_the_target() {
        // Rounding brings both ends of the last note to 24: the boundary they share moves back a tick.
        let source = [(0, 95, 60), (95, 1, 64)];
        let mut s = session(&source);
        run(&mut s, "note.stretch", json!({"end": 24, "shortest": 24}));
        assert_eq!(notes(&s), [(0, 23, 60), (23, 1, 64)], "still adjacent, ending on 24");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), source);
        // Two starts a tick apart round together: the note that ends at the second still meets it.
        let source = [(0, 4, 60), (4, 92, 64), (5, 91, 67)];
        let mut s = session(&source);
        run(&mut s, "note.stretch", json!({"end": 24, "shortest": 24}));
        assert_eq!(notes(&s), [(0, 1, 60), (1, 23, 64), (1, 23, 67)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), source);
    }

    #[test]
    fn a_bar_of_the_longest_time_signature_is_a_floor_a_stretch_takes() {
        let mut s = session(&[(0, 24, 60), (24, 24, 64)]);
        run(&mut s, "pattern.timeSignature", json!({"name": "32/1"}));
        let bar = s.project.bar_ticks();
        run(&mut s, "note.stretch", json!({"end": 0, "shortest": bar}));
        assert_eq!(notes(&s), [(0, bar / 2, 60), (bar / 2, bar / 2, 64)]);
        assert!(s.execute("note.stretch", &json!({"end": 0, "shortest": bar + 1})).is_err(), "longer than the longest bar");
    }

    #[test]
    fn stretched_notes_that_met_still_meet_and_the_phrase_ends_on_the_target() {
        let note = |start, len| Note { start, len, ..Note::default() };
        let places = |notes: &[Note], end, shortest| stretched(notes, end, shortest).iter().map(|n| (n.start, n.len)).collect::<Vec<_>>();
        // 0..32 made 0..48: the shared boundary at 7 goes to 11 for both notes.
        assert_eq!(places(&[note(0, 7), note(7, 25)], 48, 24), [(0, 11), (11, 37)]);
        let phrase = [note(72, 24), note(24, 12)];
        assert_eq!(places(&phrase, 168, 24), [(120, 48), (24, 24)]);
        assert_eq!(places(&phrase, 60, 24), [(48, 12), (24, 6)]);
        // No note is shorter than a tick; one note alone is resized from its start; nothing ends past the last tick.
        assert_eq!(places(&[note(0, 96), note(95, 1)], 1, 1), [(0, 1), (0, 1)], "two notes in one tick share it");
        assert_eq!(places(&phrase[1..], 72, 24), [(24, 48)]);
        assert_eq!(places(&phrase[1..], u32::MAX, 24), [(24, loopcraft_project::MAX_TICK - 24)]);
        assert!(stretched(&[], 96, 24).is_empty());
    }

    #[test]
    fn strum_staggers_a_chord_and_keeps_its_end() {
        let mut s = session(&[(0, 96, 67), (0, 96, 60), (0, 4, 64)]);
        assert_eq!(run(&mut s, "note.strum", json!({"amount": 6}))["changed"], 2);
        assert_eq!(notes(&s), [(12, 84, 67), (0, 96, 60), (3, 1, 64)]);
        let mut s = session(&[(0, 96, 67), (0, 96, 60)]);
        run(&mut s, "note.strum", json!({"amount": -10}));
        assert_eq!(notes(&s), [(0, 96, 67), (10, 86, 60)]);
    }

    #[test]
    fn strum_alternates_chords_past_lone_notes_and_undoes() {
        let source = [(0, 96, 60), (0, 96, 64), (0, 96, 67), (96, 48, 72), (192, 96, 60), (192, 96, 64), (192, 96, 67), (384, 96, 62), (384, 96, 65)];
        let mut s = session(&source);
        assert_eq!(run(&mut s, "note.strum", json!({"amount": 6, "alternate": true}))["changed"], 5);
        // Up, the lone note stays, down, then up again.
        let strummed = [(0, 96, 60), (6, 90, 64), (12, 84, 67), (96, 48, 72), (204, 84, 60), (198, 90, 64), (192, 96, 67), (384, 96, 62), (390, 90, 65)];
        assert_eq!(notes(&s), strummed);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), source, "the attacks are together again");
        // A negative amount starts downwards.
        run(&mut s, "note.strum", json!({"amount": -6, "alternate": true}));
        assert_eq!(notes(&s)[..3], [(12, 84, 60), (6, 90, 64), (0, 96, 67)]);
        assert_eq!(notes(&s)[4..7], [(192, 96, 60), (198, 90, 64), (204, 84, 67)]);
    }

    #[test]
    fn randomize_is_reproducible_and_bounded() {
        let source = [(96, 24, 60), (192, 24, 62), (288, 24, 64)];
        let (mut a, mut b, mut c) = (session(&source), session(&source), session(&source));
        let p = json!({"velocity": 0.5, "timing": 10, "seed": 7});
        assert_eq!(run(&mut a, "note.randomize", p.clone())["changed"], 3);
        run(&mut b, "note.randomize", p);
        run(&mut c, "note.randomize", json!({"velocity": 0.5, "timing": 10, "seed": -8}));
        assert_eq!(a.project, b.project);
        assert_ne!(a.project, c.project);
        let id = a.project.channels[a.channel].id;
        for (n, (start, ..)) in a.project.patterns[0].notes[&id].iter().zip(source) {
            assert!(n.start.abs_diff(start) <= 10 && (0.0..=1.0).contains(&n.vel));
        }
        // No amounts: nothing moves.
        assert_eq!(run(&mut a, "note.randomize", json!({}))["changed"], 0);
    }

    #[test]
    fn rotate_wraps_round_the_score_and_back() {
        let mut s = session(&[(0, 48, 60), (336, 48, 64)]);
        run(&mut s, "note.rotate", json!({"by": 48}));
        assert_eq!(notes(&s), [(48, 48, 60), (0, 48, 64)]);
        run(&mut s, "note.rotate", json!({"by": -48}));
        assert_eq!(notes(&s), [(0, 48, 60), (336, 48, 64)]);
        // An automatic two-bar length becomes one as the last note comes round: passing the
        // answered span on keeps going round two bars, and left undoes right.
        let mut s = session(&[(0, 48, 60), (720, 48, 64)]);
        let span = run(&mut s, "note.rotate", json!({"by": 48}))["span"].clone();
        assert_eq!((notes(&s), span.clone()), (vec![(48, 48, 60), (0, 48, 64)], json!(768)));
        run(&mut s, "note.rotate", json!({"by": -48, "span": span}));
        assert_eq!(notes(&s), [(0, 48, 60), (720, 48, 64)]);
        // A set length is the span, whatever starts later (here on another channel, and on this
        // one, which stays put); only the selection moves, one undo step.
        let mut s = session(&[(0, 24, 60), (96, 24, 62), (500, 24, 64)]);
        run(&mut s, "note.add", json!({"channel": 1, "start": 1000, "key": 60}));
        run(&mut s, "pattern.length", json!({"bars": 1}));
        let undo = s.undo.len();
        let out = run(&mut s, "note.rotate", json!({"indexes": [1, 2], "by": -192}));
        assert_eq!((notes(&s), s.undo.len(), out), (vec![(0, 24, 60), (288, 24, 62), (500, 24, 64)], undo + 1, json!({"changed": 1, "span": 384})));
        assert!(s.execute("note.rotate", &json!({})).is_err() && s.execute("note.rotate", &json!({"by": 24, "indexes": [9]})).is_err());
        assert!(s.execute("note.rotate", &json!({"by": 24, "span": 0})).is_err());
    }

    #[test]
    fn flip_mirrors_in_time_and_pitch() {
        let mut s = session(&[(0, 24, 60), (48, 48, 64), (96, 24, 67)]);
        run(&mut s, "note.flip", json!({"axis": "time"}));
        assert_eq!(notes(&s), [(96, 24, 60), (24, 48, 64), (0, 24, 67)]);
        run(&mut s, "note.flip", json!({"axis": "pitch"}));
        assert_eq!(notes(&s), [(96, 24, 67), (24, 48, 63), (0, 24, 60)]);
    }

    #[test]
    fn scale_snaps_to_the_nearest_tone() {
        let mut s = session(&[(0, 24, 61), (0, 24, 64), (0, 24, 66), (0, 24, 127), (0, 24, 0)]);
        // C major: C#→C, E stays, F#→F (the lower of two equally near), 127 (G) stays.
        assert_eq!(run(&mut s, "note.scale", json!({"root": 0, "kind": "major"}))["changed"], 2);
        assert_eq!(notes(&s).iter().map(|n| n.2).collect::<Vec<_>>(), [60, 64, 65, 127, 0]);
        // D pentatonic minor (D F G A C): the bottom C stays, and nothing leaves 0..=127.
        run(&mut s, "note.scale", json!({"root": 2, "kind": "pentatonic-minor"}));
        assert_eq!(notes(&s).iter().map(|n| n.2).collect::<Vec<_>>(), [60, 65, 65, 127, 0]);
        assert!(in_scale(62, 2, SCALES[8].1) && !in_scale(61, 2, SCALES[8].1));
    }

    #[test]
    fn slice_cuts_spanning_notes_and_glue_joins_them_again() {
        let source = [(0, 96, 60), (48, 96, 64), (96, 24, 60), (200, 24, 60)];
        let mut s = session(&source);
        assert_eq!(run(&mut s, "note.slice", json!({"tick": 72}))["indexes"], json!([4, 5]));
        assert_eq!(notes(&s), [(0, 72, 60), (48, 24, 64), (96, 24, 60), (200, 24, 60), (72, 24, 60), (72, 72, 64)]);
        // On an edge or outside: nothing to cut.
        assert_eq!(run(&mut s, "note.slice", json!({"tick": 72}))["indexes"], json!([]));
        assert_eq!(run(&mut s, "note.glue", json!({}))["removed"], 3);
        assert_eq!(notes(&s), [(0, 120, 60), (48, 96, 64), (200, 24, 60)]);
    }

    /// The stored notes of the selected channel.
    fn stored(s: &Session) -> &[Note] {
        &s.project.patterns[s.pattern].notes[&s.project.channels[s.channel].id]
    }

    #[test]
    fn mute_and_slide_flip_each_note_or_set_them_all() {
        let mut s = session(&[(0, 24, 60), (24, 24, 62), (48, 24, 64)]);
        let muted = |s: &Session| stored(s).iter().map(|n| n.muted).collect::<Vec<_>>();
        assert_eq!(run(&mut s, "note.mute", json!({"indexes": [1]}))["changed"], 1);
        assert_eq!(muted(&s), [false, true, false]);
        run(&mut s, "note.mute", json!({}));
        assert_eq!(muted(&s), [true, false, true]);
        assert_eq!(run(&mut s, "note.mute", json!({"muted": true}))["changed"], 1);
        assert_eq!(run(&mut s, "note.mute", json!({"muted": false, "indexes": [0, 2]}))["changed"], 2);
        assert_eq!(muted(&s), [false, true, false]);
        run(&mut s, "note.slide", json!({"indexes": [2]}));
        assert_eq!(run(&mut s, "note.slide", json!({"on": true}))["changed"], 2);
        run(&mut s, "note.slide", json!({"indexes": [0]}));
        assert_eq!(stored(&s).iter().map(|n| n.slide).collect::<Vec<_>>(), [false, true, true]);
        // The switches travel with a note through the tools that copy it.
        run(&mut s, "note.slice", json!({"tick": 36}));
        assert!(stored(&s)[3].muted && stored(&s)[3].slide);
    }

    #[test]
    fn portamento_flips_each_note_or_sets_them_all_and_is_copied_pasted_and_undone() {
        let mut s = session(&[(0, 24, 60), (24, 24, 62), (48, 24, 64)]);
        let porta = |s: &Session| stored(s).iter().map(|n| n.porta).collect::<Vec<_>>();
        assert_eq!(run(&mut s, "note.porta", json!({"indexes": [1]}))["changed"], 1);
        assert_eq!(porta(&s), [false, true, false]);
        run(&mut s, "note.porta", json!({}));
        assert_eq!(porta(&s), [true, false, true]);
        assert_eq!(run(&mut s, "note.porta", json!({"on": false, "indexes": [0, 1]}))["changed"], 1);
        assert_eq!(porta(&s), [false, false, true]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(porta(&s), [true, false, true], "an undo step like any other");
        assert!(stored(&s).iter().all(|n| !n.slide), "apart from slide");
        // Copied and pasted with the note, and by the tools that copy a note.
        run(&mut s, "edit.copy", json!({"indexes": [2]}));
        run(&mut s, "edit.paste", json!({"start": 96}));
        assert!(stored(&s)[3].porta && stored(&s)[3].start == 96);
        run(&mut s, "note.slice", json!({"tick": 108, "indexes": [3]}));
        assert!(stored(&s)[4].porta);
        // Laid down so by the draw tool's switch, a note or a stamp; changed as any other property.
        let added = run(&mut s, "note.add", json!({"start": 192, "key": 60, "porta": true}))["index"].as_u64().unwrap_or(0) as usize;
        assert!(stored(&s)[added].porta);
        run(&mut s, "note.set", json!({"index": added, "porta": false}));
        assert!(!stored(&s)[added].porta);
        // The draw tool's other switch lays down slide notes the same way.
        let slide = run(&mut s, "note.add", json!({"start": 240, "key": 64, "slide": true}))["index"].as_u64().unwrap_or(0) as usize;
        assert!(stored(&s)[slide].slide && !stored(&s)[slide].porta);
        let chord = run(&mut s, "note.stamp", json!({"start": 288, "key": 60, "kind": "major", "porta": true}));
        let made: Vec<usize> = chord["indexes"].as_array().into_iter().flatten().filter_map(|i| i.as_u64()).map(|i| i as usize).collect();
        assert!(made.len() == 3 && made.iter().all(|i| stored(&s)[*i].porta));
    }

    #[test]
    fn color_groups_change_on_the_addressed_notes_or_all_and_select_their_notes() {
        let mut s = session(&[(0, 24, 60), (24, 24, 62), (48, 24, 64)]);
        let colors = |s: &Session| stored(s).iter().map(|n| n.color).collect::<Vec<_>>();
        // Drawn in the current group.
        for start in [96, 120] {
            run(&mut s, "note.add", json!({"start": start, "key": 60, "color": 3}));
        }
        assert_eq!(colors(&s), [0, 0, 0, 3, 3]);
        // Saved and opened again, they keep it.
        let saved = serde_json::to_string(&*s.project).unwrap();
        assert_eq!(serde_json::from_str::<loopcraft_project::Project>(&saved).unwrap(), *s.project);
        // Finding a group's notes changes nothing.
        let undo = s.history().0.len();
        assert_eq!(run(&mut s, "note.selectColor", json!({"color": 3}))["indexes"], json!([3, 4]));
        assert_eq!(run(&mut s, "note.selectColor", json!({"color": 9}))["indexes"], json!([]));
        assert_eq!(s.history().0.len(), undo);
        // The addressed notes join a group as one undo step.
        assert_eq!(run(&mut s, "note.color", json!({"color": 3, "indexes": [1]}))["changed"], 1);
        assert_eq!(colors(&s), [0, 3, 0, 3, 3]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(colors(&s), [0, 0, 0, 3, 3]);
        // With none addressed, every note does.
        assert_eq!(run(&mut s, "note.color", json!({"color": 3}))["changed"], 3);
        assert_eq!(colors(&s), [3; 5]);
        // The group travels with a note through copy and paste, duplicate and the tools that copy it.
        run(&mut s, "note.color", json!({"color": 5, "indexes": [0]}));
        run(&mut s, "edit.copy", json!({"indexes": [0]}));
        run(&mut s, "edit.paste", json!({"start": 192}));
        run(&mut s, "note.duplicate", json!({"indexes": [5]}));
        run(&mut s, "note.slice", json!({"tick": 228, "indexes": [6]}));
        assert_eq!(colors(&s)[5..], [5, 5, 5]);
        // A stamp and a note written at the keyboard's cursor are laid down in it too.
        let made = |s: &Session, out: Value| {
            out["indexes"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|i| stored(s)[i as usize].color).collect::<Vec<_>>()
        };
        let chord = run(&mut s, "note.stamp", json!({"start": 384, "key": 60, "kind": "major", "color": 7}));
        assert_eq!(made(&s, chord), [7, 7, 7]);
        let typed = run(&mut s, "pianoRoll.addNote", json!({"start": 480, "key": 60, "color": 2}));
        assert_eq!(made(&s, typed), [2]);
        // A note given a group past the last is in the last.
        run(&mut s, "note.set", json!({"index": 0, "color": 99}));
        assert_eq!(stored(&s)[0].color, 15);
    }

    #[test]
    fn transpose_moves_every_note_alike_and_stops_at_the_keyboard_ends() {
        let mut s = session(&[(0, 24, 60), (0, 24, 64), (0, 24, 120)]);
        assert_eq!(run(&mut s, "note.transpose", json!({"semitones": -12, "indexes": [0, 1]}))["changed"], 2);
        assert_eq!(notes(&s).iter().map(|n| n.2).collect::<Vec<_>>(), [48, 52, 120]);
        // An octave does not fit under the top key: the chord goes as far as it can, in shape.
        run(&mut s, "note.transpose", json!({"semitones": 12}));
        assert_eq!(notes(&s).iter().map(|n| n.2).collect::<Vec<_>>(), [55, 59, 127]);
        assert_eq!(run(&mut s, "note.transpose", json!({"semitones": 1}))["changed"], 0);
        run(&mut s, "note.transpose", json!({"semitones": -127}));
        assert_eq!(notes(&s).iter().map(|n| n.2).collect::<Vec<_>>(), [0, 4, 72]);
    }

    #[test]
    fn set_length_and_fine_give_the_picked_notes_one_value() {
        let mut s = session(&[(0, 24, 60), (24, 10, 62)]);
        assert_eq!(run(&mut s, "note.setLength", json!({"len": 24}))["changed"], 1);
        run(&mut s, "note.setLength", json!({"len": 5, "indexes": [0]}));
        assert_eq!(notes(&s), [(0, 5, 60), (24, 24, 62)]);
        run(&mut s, "note.fine", json!({"cents": -37.5, "indexes": [1]}));
        assert_eq!(stored(&s).iter().map(|n| n.fine).collect::<Vec<_>>(), [0.0, -37.5]);
        // A drag is one undo step.
        for cents in [10, 20, 30] {
            run(&mut s, "note.fine", json!({"cents": cents, "indexes": [0], "drag": "lane#1"}));
        }
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(stored(&s)[0].fine, 0.0);
    }

    #[test]
    fn notes_saved_before_the_new_properties_load_with_them_off() {
        let old: Note = serde_json::from_value(json!({"start": 48, "len": 24, "key": 64, "vel": 0.5, "pan": -0.25})).unwrap();
        assert_eq!(
            old,
            Note {
                start: 48,
                len: 24,
                key: 64,
                vel: 0.5,
                pan: -0.25,
                fine: 0.0,
                cutoff: 0.0,
                resonance: 0.0,
                release: 0.0,
                muted: false,
                slide: false,
                porta: false,
                color: 0
            }
        );
    }

    #[test]
    fn empty_selections_and_empty_patterns_change_nothing() {
        let params = |extra: Value| {
            let mut p = json!({"snap": "step", "kind": "major", "amount": 6, "axis": "time", "root": 0, "tick": 10, "velocity": 1, "timing": 9, "semitones": 3, "len": 7, "cents": 5, "every": 2, "rate": 1, "depth": 0.5, "key": 0, "scale": "major", "end": 96, "by": 24, "color": 3});
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            p
        };
        for id in ["pianoRoll.insertSpace", "pianoRoll.deleteSpace"] {
            let mut empty = Session::default();
            run(&mut empty, id, json!({"start": 96, "end": 192}));
            assert!(notes(&empty).is_empty(), "{id}");
        }
        // Note tools work on indexes, except the stamp, which only adds.
        for c in COMMANDS.iter().filter(|c| c.id.starts_with("note.") && c.id != "note.stamp") {
            let mut empty = Session::default();
            run(&mut empty, c.id, params(json!({})));
            assert!(notes(&empty).is_empty(), "{}", c.id);
            let mut s = session(&[(5, 30, 61), (5, 30, 66)]);
            let before = s.project.clone();
            run(&mut s, c.id, params(json!({"indexes": []})));
            assert_eq!(s.project, before, "{}", c.id);
        }
    }

    #[test]
    fn the_claw_machine_cuts_a_part_of_every_period_and_closes_the_gap() {
        // Sixteen steps over four beats, a key each.
        let steps: Vec<(u32, u32, u8)> = (0..16).map(|i| (i * STEP, STEP, 60 + i as u8)).collect();
        let keys = |s: &Session| notes(s).iter().map(|n| n.2).collect::<Vec<_>>();
        // The last quarter of each beat goes, and the rest is stretched over the beat: steps of a third of a beat.
        let mut s = session(&steps);
        assert_eq!(run(&mut s, "note.claw", json!({}))["removed"], 4);
        assert_eq!(keys(&s), (60..76).filter(|k| (k - 60) % 4 != 3).collect::<Vec<_>>());
        assert_eq!(notes(&s)[..3], [(0, 32, 60), (32, 32, 61), (64, 32, 62)]);
        // Without stretching the gap is closed and the steps keep their length.
        let mut s = session(&steps);
        run(&mut s, "note.claw", json!({"close_up": true, "cut": 2}));
        assert_eq!(notes(&s)[..3], [(0, 24, 60), (24, 24, 62), (48, 24, 63)]);
        // Nothing cut: the notes stay where they are.
        let mut s = session(&steps);
        run(&mut s, "note.claw", json!({"parts": "none"}));
        assert_eq!(notes(&s), steps);
        // Thirds of two beats, the middle one cut: the two steps wholly inside it go, in each period;
        // those it only overlaps stay, shortened.
        let mut s = session(&steps);
        run(&mut s, "note.claw", json!({"period": "2", "parts": 3, "cut": 2}));
        assert_eq!(keys(&s), (60..76).filter(|k| ![63, 64, 71, 72].contains(k)).collect::<Vec<_>>());
        // A spread bends time inside the beat but keeps its ends.
        let mut s = session(&steps);
        run(&mut s, "note.claw", json!({"parts": 0, "spread": 0.5}));
        let starts: Vec<u32> = notes(&s).iter().map(|n| n.0).collect();
        assert_eq!((starts[0], starts[4]), (0, 96));
        assert!(starts[1] > 24 && starts[2] > 48, "runs fast at the beat's start: {starts:?}");
        assert!(s.execute("note.claw", &json!({"period": 3})).is_err());
        assert!(s.execute("note.claw", &json!({"parts": 5})).is_err());
        assert!(s.execute("note.claw", &json!({"parts": 3, "cut": 4})).is_err());
    }

    #[test]
    fn a_flam_adds_a_grace_note_or_a_second_stroke_at_a_share_of_the_velocity() {
        let shown = |s: &Session| {
            let id = s.project.channels[s.channel].id;
            let mut v: Vec<(u32, u32, u8, u32)> =
                s.project.patterns[s.pattern].notes[&id].iter().map(|n| (n.start, n.len, n.key, (n.vel * 100.0).round() as u32)).collect();
            v.sort_unstable();
            v
        };
        let mut s = session(&[(96, 96, 60)]);
        s.execute("note.props", &json!({"velocity": 1.0})).unwrap();
        // A grace note 8 ticks long on the beat, the stroke after it.
        run(&mut s, "note.flam", json!({"ticks": -8, "velocity": 0.5}));
        assert_eq!(shown(&s), [(96, 8, 60, 50), (104, 96, 60, 100)]);
        // Early: the grace note before the beat, the stroke on it.
        let mut s = session(&[(96, 96, 60)]);
        s.execute("note.props", &json!({"velocity": 1.0})).unwrap();
        run(&mut s, "note.flam", json!({"ticks": -8, "early": true, "velocity": 0.5}));
        assert_eq!(shown(&s), [(88, 8, 60, 50), (96, 96, 60, 100)]);
        // A second stroke a step later, and one a step early.
        let mut s = session(&[(96, 96, 60)]);
        s.execute("note.props", &json!({"velocity": 1.0})).unwrap();
        run(&mut s, "note.flam", json!({"ticks": 24, "velocity": 0.5}));
        assert_eq!(shown(&s), [(96, 96, 60, 100), (120, 96, 60, 50)]);
        let mut s = session(&[(96, 96, 60)]);
        s.execute("note.props", &json!({"velocity": 1.0})).unwrap();
        run(&mut s, "note.flam", json!({"ticks": 24, "early": true, "velocity": 0.5}));
        assert_eq!(shown(&s), [(72, 96, 60, 100), (96, 96, 60, 50)]);
        // In milliseconds at the tempo: 100 ms at 150 BPM is 24 ticks.
        let mut s = session(&[(96, 96, 60)]);
        s.execute("transport.tempo", &json!({"bpm": 150})).unwrap();
        run(&mut s, "note.flam", json!({"ms": 100}));
        assert_eq!(notes(&s), [(96, 96, 60), (120, 96, 60)]);
        assert!(s.execute("note.flam", &json!({"ms": 10, "ticks": 4})).is_err());
    }

    #[test]
    fn bad_input_is_refused_and_changes_nothing() {
        let mut s = session(&[(0, 24, 60), (0, 24, 64)]);
        let before = s.project.clone();
        for (id, p) in [
            ("note.quantize", json!({"grid": 0})),
            ("note.quantize", json!({"grid": "wide"})),
            ("note.quantize", json!({"strength": 1.5})),
            ("note.quantize", json!({"lengths": "ends"})),
            ("note.quantize", json!({"lengths": true})),
            ("note.quantize", json!({"indexes": [2]})),
            ("note.quantize", json!({"indexes": 0})),
            ("note.quantize", json!({"channel": 99})),
            ("note.legato", json!({"pattern": 99})),
            ("note.legato", json!({"indexes": [-1]})),
            ("note.staccato", json!({"factor": 2})),
            ("note.chord", json!({})),
            ("note.chord", json!({"kind": "jazz"})),
            ("note.arpeggiate", json!({"direction": "sideways"})),
            ("note.arpeggiate", json!({"grid": 1e9})),
            ("note.strum", json!({})),
            ("note.strum", json!({"amount": 1e9})),
            ("note.strum", json!({"amount": 6, "alternate": "yes"})),
            ("note.randomize", json!({"velocity": -1})),
            ("note.randomize", json!({"seed": 1.5})),
            ("note.flip", json!({})),
            ("note.flip", json!({"axis": "diagonal"})),
            ("note.scale", json!({"root": 12, "kind": "major"})),
            ("note.scale", json!({"root": 0})),
            ("note.scale", json!({"root": 0, "kind": 3})),
            ("note.slice", json!({})),
            ("note.slice", json!({"tick": -1})),
            ("note.glue", json!({"indexes": ["a"]})),
            ("note.mute", json!({"muted": 1})),
            ("note.mute", json!({"indexes": [9]})),
            ("note.slide", json!({"on": "yes"})),
            ("note.porta", json!({"on": "yes"})),
            ("note.color", json!({})),
            ("note.color", json!({"color": 16})),
            ("note.color", json!({"color": 1.5})),
            ("note.color", json!({"color": 2, "indexes": [9]})),
            ("note.selectColor", json!({"color": -1})),
            ("note.selectColor", json!({"color": 0, "channel": 99})),
            ("note.props", json!({"porta": 1})),
            ("note.transpose", json!({})),
            ("note.transpose", json!({"semitones": 128})),
            ("note.setLength", json!({})),
            ("note.setLength", json!({"len": 0})),
            ("note.fine", json!({})),
            ("note.fine", json!({"cents": 101})),
            ("note.arpeggiate", json!({"range": 5})),
            ("note.humanize", json!({"timing": -1})),
            ("note.scaleLevels", json!({"field": "key"})),
            ("note.scaleLevels", json!({"multiply": 5})),
            ("note.lfo", json!({})),
            ("note.lfo", json!({"rate": 0, "depth": 1})),
            ("note.lfo", json!({"rate": 1, "depth": 1, "shape": "square"})),
            ("note.lfo", json!({"rate": 1, "depth": 1, "field": "pan", "center": 2})),
            ("note.thin", json!({})),
            ("note.thin", json!({"every": 1})),
            ("note.chop", json!({"grid": 0})),
            ("note.chop", json!({"gate": 2})),
            ("note.limit", json!({"key": 0})),
            ("note.props", json!({"velocity": 2})),
            ("note.props", json!({"muted": 1})),
            ("note.props", json!({"relative": true, "pan": 3})),
            ("note.stamp", json!({"start": 0, "key": 60})),
            ("note.stamp", json!({"key": 60, "kind": "major"})),
            ("note.stamp", json!({"start": 0, "key": 60, "kind": "jazz"})),
            ("note.stamp", json!({"start": 0, "key": 60, "kind": "scale", "scale": "jazz"})),
        ] {
            let failure = s.execute(id, &p).expect_err(&format!("{id} {p} should fail"));
            assert!(matches!(failure, Error::BadParam(_) | Error::NotFound(_)), "{id} {p}: {failure}");
            assert_eq!(s.project, before, "{id} {p}");
        }
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    fn levels(s: &Session, of: fn(&Note) -> f32) -> Vec<f32> {
        stored(s).iter().map(of).collect()
    }

    #[test]
    fn humanize_is_reproducible_and_strays_a_little_by_default() {
        let source = [(96, 24, 60), (192, 24, 62), (288, 24, 64)];
        let (mut a, mut b, mut c) = (session(&source), session(&source), session(&source));
        assert_eq!(run(&mut a, "note.humanize", json!({"seed": 3}))["changed"], 3);
        run(&mut b, "note.humanize", json!({"seed": 3}));
        run(&mut c, "note.humanize", json!({"seed": 4}));
        assert_eq!(a.project, b.project);
        assert_ne!(a.project, c.project);
        for (n, (start, ..)) in stored(&a).iter().zip(source) {
            assert!(n.start.abs_diff(start) <= 4 && (n.vel - Note::default().vel).abs() <= 0.0801 && (0.0..=1.0).contains(&n.vel));
        }
        assert_eq!(run(&mut a, "note.humanize", json!({"velocity": 0, "timing": 0}))["changed"], 0);
    }

    #[test]
    fn scale_levels_multiplies_offsets_and_bends_inside_the_range() {
        let mut s = session(&[(0, 24, 60), (24, 24, 62)]);
        run(&mut s, "note.props", json!({"velocity": 0.25, "pan": -0.5, "indexes": [0]}));
        run(&mut s, "note.props", json!({"velocity": 0.8, "pan": 0.5, "indexes": [1]}));
        assert_eq!(run(&mut s, "note.scaleLevels", json!({"multiply": 2}))["changed"], 2);
        assert!(close(&levels(&s, |n| n.vel), &[0.5, 1.0]), "the loud one stops at full");
        run(&mut s, "note.scaleLevels", json!({"offset": -0.25}));
        assert!(close(&levels(&s, |n| n.vel), &[0.25, 0.75]));
        run(&mut s, "note.scaleLevels", json!({"field": "pan", "multiply": 0.5, "offset": 0.25}));
        assert!(close(&levels(&s, |n| n.pan), &[0.0, 0.5]));
        // Tension lifts quiet levels (the fourth root at 1) or holds them down (the fourth power at -1).
        run(&mut s, "note.scaleLevels", json!({"tension": 1, "indexes": [0]}));
        run(&mut s, "note.scaleLevels", json!({"tension": -1, "indexes": [1]}));
        assert!(close(&levels(&s, |n| n.vel), &[0.25f32.powf(0.25), 0.75f32.powi(4)]));
        // A bent pan keeps its side, and no amount leaves the range.
        run(&mut s, "note.props", json!({"pan": -0.25}));
        run(&mut s, "note.scaleLevels", json!({"field": "pan", "tension": 1, "multiply": 4, "offset": -1}));
        assert_eq!(levels(&s, |n| n.pan), [-1.0, -1.0]);
    }

    #[test]
    fn the_lfo_writes_its_shape_along_the_notes() {
        // Four notes a quarter of a one-beat cycle apart.
        let mut s = session(&[(0, 24, 60), (24, 24, 60), (48, 24, 60), (72, 24, 60)]);
        let mut pans = |p: Value| {
            let mut params = json!({"field": "pan", "rate": 1, "center": 0});
            params.as_object_mut().unwrap().extend(p.as_object().unwrap().clone());
            run(&mut s, "note.lfo", params);
            levels(&s, |n| n.pan)
        };
        assert!(close(&pans(json!({"depth": 0.5})), &[0.0, 0.5, 0.0, -0.5]));
        assert!(close(&pans(json!({"depth": 1, "shape": "triangle"})), &[0.0, 1.0, 0.0, -1.0]));
        assert!(close(&pans(json!({"depth": 1, "shape": "saw"})), &[0.0, 0.5, -1.0, -0.5]));
        assert!(close(&pans(json!({"depth": 1, "phase": 0.25})), &[1.0, 0.0, -1.0, 0.0]));
        assert!(close(&pans(json!({"depth": 1, "rate": 2, "indexes": [1, 3]})), &[1.0, 0.0, -1.0, 1.0]), "the cycle starts with the first picked note");
        // Without a centre the shape is added to what each note has, and stops at the range's ends.
        let own = Note::default().vel;
        run(&mut s, "note.lfo", json!({"rate": 1, "depth": 1}));
        assert!(close(&levels(&s, |n| n.vel), &[own, 1.0, own, 0.0]));
        // The random shape is the seed's, whoever asks.
        let random = |seed: i64| {
            let mut s = session(&[(0, 24, 60), (24, 24, 60), (48, 24, 60)]);
            assert_eq!(run(&mut s, "note.lfo", json!({"field": "fine", "shape": "random", "rate": 1, "depth": 1, "seed": seed}))["changed"], 3);
            levels(&s, |n| n.fine)
        };
        assert!(random(5) == random(5) && random(5) != random(6) && random(5).iter().all(|cents| (-100.0..=100.0).contains(cents)));
    }

    #[test]
    fn thin_drops_every_nth_note_in_time_order() {
        let mut s = session(&[(72, 24, 60), (0, 24, 60), (24, 24, 62), (48, 24, 64), (96, 24, 65)]);
        assert_eq!(run(&mut s, "note.thin", json!({"every": 2}))["removed"], 3);
        assert_eq!(notes(&s), [(72, 24, 60), (24, 24, 62)]);
        assert_eq!(run(&mut s, "note.thin", json!({"every": 2, "offset": 1}))["removed"], 1);
        assert_eq!(notes(&s), [(24, 24, 62)]);
        // An offset past the group counts round it.
        assert_eq!(run(&mut s, "note.thin", json!({"every": 3, "offset": 5}))["removed"], 0);
    }

    #[test]
    fn chop_repeats_long_notes_on_the_grid_and_refuses_to_flood() {
        let mut s = session(&[(10, 60, 60), (200, 24, 62)]);
        assert_eq!(run(&mut s, "note.chop", json!({}))["indexes"], json!([2, 3]));
        assert_eq!(notes(&s), [(10, 24, 60), (200, 24, 62), (34, 24, 60), (58, 12, 60)]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "note.chop", json!({"grid": 30, "gate": 0.5, "indexes": [0]}));
        assert_eq!(notes(&s), [(10, 15, 60), (200, 24, 62), (40, 15, 60)]);
        // A gate of nothing still leaves notes that sound.
        run(&mut s, "note.chop", json!({"grid": 12, "gate": 0, "indexes": [1]}));
        assert_eq!(notes(&s)[1], (200, 1, 62));
        let mut s = session(&[(0, u32::MAX / 2, 60)]);
        assert!(matches!(s.execute("note.chop", &json!({"grid": 1})), Err(Error::BadParam(_))));
        assert_eq!(notes(&s).len(), 1);
    }

    #[test]
    fn chop_cuts_on_the_score_grid_or_from_each_notes_start() {
        let id = |s: &Session| s.project.channels[s.channel].id;
        let velocity = |s: &Session| s.project.patterns[s.pattern].notes[&id(s)].iter().map(|n| n.vel).collect::<Vec<_>>();
        let mut s = session(&[(10, 60, 60)]);
        let (channel, pattern) = (id(&s), s.pattern);
        if let Some(n) = s.edit().patterns[pattern].notes.get_mut(&channel).and_then(|ns| ns.first_mut()) {
            n.vel = 0.5;
        }
        run(&mut s, "note.chop", json!({"align": "score"}));
        assert_eq!(notes(&s), [(10, 14, 60), (24, 24, 60), (48, 22, 60)]);
        assert_eq!(velocity(&s), [0.5; 3]);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "note.chop", json!({"align": "note"}));
        assert_eq!(notes(&s), [(10, 24, 60), (34, 24, 60), (58, 12, 60)]);
        assert_eq!(velocity(&s), [0.5; 3]);
        // A short note that crosses a grid line is cut on the score's grid; one inside a step is left.
        let mut s = session(&[(20, 10, 60), (0, 24, 62)]);
        assert_eq!(run(&mut s, "note.chop", json!({"align": "score"}))["indexes"], json!([2]));
        assert_eq!(notes(&s), [(20, 4, 60), (0, 24, 62), (24, 6, 60)]);
        assert!(matches!(s.execute("note.chop", &json!({"align": "bar"})), Err(Error::BadParam(_))));
        // Cuts past the last tick a note may start at are left out; the last piece keeps the rest.
        let last = loopcraft_project::MAX_TICK;
        for align in ["score", "note"] {
            let mut s = session(&[(last - 1, 20, 60)]);
            run(&mut s, "note.chop", json!({"align": align}));
            assert_eq!(notes(&s), [(last - 1, 20, 60)], "{align}");
        }
        let mut s = session(&[(last - 30, 60, 60)]);
        run(&mut s, "note.chop", json!({"align": "score"}));
        assert_eq!(notes(&s), [(last - 30, 23, 60), (last - 7, 37, 60)]);
    }

    #[test]
    fn limit_is_scale_snapping_by_the_generators_names() {
        let source = [(0, 24, 61), (0, 24, 66), (0, 24, 127)];
        let (mut a, mut b) = (session(&source), session(&source));
        assert_eq!(run(&mut a, "note.limit", json!({"key": 0, "scale": "major"}))["changed"], 2);
        run(&mut b, "note.scale", json!({"root": 0, "kind": "major"}));
        assert_eq!(a.project, b.project);
        assert_eq!((nearest_in_scale(61, 0, SCALES[0].1), nearest_in_scale(127, 1, SCALES[8].1), nearest_in_scale(0, 1, SCALES[8].1)), (60, 126, 1));
    }

    #[test]
    fn props_set_everything_at_once_or_change_it_by_an_amount() {
        let mut s = session(&[(0, 24, 60), (48, 24, 62)]);
        let all = json!({"velocity": 0.5, "pan": -0.25, "fine": 30, "cutoff": -0.5, "resonance": 0.25, "release": -0.75, "start": 12, "len": 36, "muted": true, "slide": true, "porta": true, "indexes": [0]});
        assert_eq!(run(&mut s, "note.props", all)["changed"], 1);
        assert_eq!(
            stored(&s)[0],
            Note {
                start: 12,
                len: 36,
                key: 60,
                vel: 0.5,
                pan: -0.25,
                fine: 30.0,
                cutoff: -0.5,
                resonance: 0.25,
                release: -0.75,
                muted: true,
                slide: true,
                porta: true,
                color: 0
            }
        );
        // Relative filter changes stop at the ends of their range.
        run(&mut s, "note.props", json!({"relative": true, "cutoff": -2, "resonance": 1, "release": 2, "indexes": [0]}));
        assert_eq!((stored(&s)[0].cutoff, stored(&s)[0].resonance, stored(&s)[0].release), (-1.0, 1.0, 1.0));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "note.props", json!({"relative": true, "velocity": 0.75, "start": -30, "len": -100, "fine": -50}))["changed"], 2);
        assert_eq!((notes(&s), levels(&s, |n| n.fine), stored(&s)[0].vel), (vec![(0, 1, 60), (18, 1, 62)], vec![-20.0, -50.0], 1.0));
        assert!(stored(&s)[0].muted && !stored(&s)[1].muted, "what was not given stays");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(12, 36, 60), (48, 24, 62)], "one step to undo");
        assert_eq!(run(&mut s, "note.props", json!({}))["changed"], 0);
    }

    #[test]
    fn stamp_lays_down_a_chord_or_a_scale_run_as_one_step() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "note.stamp", json!({"start": 0, "key": 60, "len": 24, "kind": "dom7"}))["indexes"], json!([0, 1, 2, 3]));
        assert_eq!(notes(&s), [(0, 24, 60), (0, 24, 64), (0, 24, 67), (0, 24, 70)]);
        run(&mut s, "note.stamp", json!({"start": 96, "key": 62, "len": 12, "kind": "scale", "scale": "pentatonic-minor"}));
        assert_eq!(notes(&s)[4..], [(96, 12, 62), (108, 12, 65), (120, 12, 67), (132, 12, 69), (144, 12, 72), (156, 12, 74)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s).len(), 4);
        // At the top of the keyboard the tones that do not fit meet on the last key.
        assert_eq!(run(&mut s, "note.stamp", json!({"start": 0, "key": 126, "kind": "major"}))["indexes"], json!([4, 5]));
        assert_eq!(stamped("octave", "", &Note::default()).map(|made| made.len()), Some(2));
        assert!(stamped("scale", "major", &Note::default()).is_some_and(|run| run.len() == 8) && stamped("", "major", &Note::default()).is_none());
    }

    #[test]
    fn arpeggiate_climbs_through_the_octaves_of_its_range() {
        let mut s = session(&[(0, 96, 60), (0, 96, 64)]);
        run(&mut s, "note.arpeggiate", json!({"range": 2}));
        assert_eq!(notes(&s), [(0, 24, 60), (24, 24, 64), (48, 24, 72), (72, 24, 76)]);
        // Octaves that would leave the keyboard are left out.
        let mut s = session(&[(0, 48, 110), (0, 48, 120)]);
        run(&mut s, "note.arpeggiate", json!({"range": 4, "grid": 12}));
        assert_eq!(notes(&s).iter().map(|n| n.2).collect::<Vec<_>>(), [110, 120, 122, 110]);
    }

    #[test]
    fn closing_all_windows_closes_the_tool_dialog_and_keeps_the_switches() {
        let mut s = Session::default();
        s.view.piano = State { stamp: "major".into(), key_height: 20.0, dialog: Some(Dialog::default()), ..State::default() };
        run(&mut s, "view.closeAll", json!({}));
        assert_eq!(s.view.piano, State { stamp: "major".into(), key_height: 20.0, ..State::default() });
        assert_eq!(s.inspect()["view"]["piano"]["stamp"], "major", "inspect shows them");
    }

    #[test]
    fn inserting_and_deleting_space_moves_one_channels_score() {
        let mut s = session(&[(0, 192, 60), (192, 24, 64), (48, 24, 67)]);
        let mine = s.channel;
        let other = run(&mut s, "channel.add", json!({"kind": "pluck"}))["channel"].as_u64().unwrap() as usize;
        run(&mut s, "note.add", json!({"channel": other, "start": 192, "len": 24, "key": 50}));
        s.channel = mine;
        let theirs = |s: &Session| s.project.patterns[0].notes[&s.project.channels[other].id].clone();
        let (before, kept) = (s.project.clone(), theirs(&s));
        // One beat selected through the sustained note: its second half and what follows move a beat later.
        s.view.piano.range = Some((96, 192));
        assert_eq!(run(&mut s, "pianoRoll.insertSpace", json!({"slice": true}))["indexes"], json!([3]));
        assert_eq!(notes(&s), [(0, 96, 60), (288, 24, 64), (48, 24, 67), (192, 96, 60)]);
        assert_eq!((theirs(&s), s.view.piano.range), (kept.clone(), Some((96, 192))), "other channels keep their timing");
        // The empty beat goes and the gap closes.
        assert_eq!(run(&mut s, "pianoRoll.deleteSpace", json!({}))["removed"], 0);
        assert_eq!(notes(&s), [(0, 96, 60), (192, 24, 64), (48, 24, 67), (96, 96, 60)]);
        assert_eq!((theirs(&s), s.view.piano.range), (kept, None));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step each");
        // Without slicing, a note across the start stays as it is.
        run(&mut s, "pianoRoll.insertSpace", json!({"start": 96, "end": 120}));
        assert_eq!(notes(&s), [(0, 192, 60), (216, 24, 64), (48, 24, 67)]);
    }

    #[test]
    fn the_time_selection_fits_the_named_notes_and_keeps_without_any() {
        let mut s = session(&[(24, 120, 60), (72, 24, 64), (300, 24, 62)]);
        s.view.piano.range = Some((0, 12));
        let (before, history) = (s.project.clone(), s.history());
        assert_eq!(run(&mut s, "pianoRoll.timeOfNotes", json!({"indexes": []}))["range"], json!([0, 12]));
        assert_eq!(run(&mut s, "pianoRoll.timeOfNotes", json!({"indexes": [1, 0]}))["range"], json!([24, 144]));
        assert_eq!(s.view.piano.range, Some((24, 144)));
        assert_eq!((s.project.clone(), s.history()), (before, history), "the notes stay as they are, and no undo step is made");
        for params in [json!({}), json!({"indexes": [3]}), json!({"indexes": ["0"]})] {
            assert!(s.execute("pianoRoll.timeOfNotes", &params).is_err(), "{params}");
            assert_eq!(s.view.piano.range, Some((24, 144)));
        }
    }

    #[test]
    fn malformed_time_edits_preserve_the_selected_beat_and_history() {
        let mut s = session(&[(96, 24, 60)]);
        s.view.piano.range = Some((96, 192));
        let before = s.project.clone();
        let history = s.history();
        for id in ["pianoRoll.insertSpace", "pianoRoll.deleteSpace"] {
            for params in [json!({"start": "288", "end": "384"}), json!({"start": null}), json!({"end": false})] {
                assert!(matches!(s.execute(id, &params), Err(Error::BadParam(_))), "{id} {params}");
                assert_eq!(s.project, before);
                assert_eq!(s.view.piano.range, Some((96, 192)));
                assert_eq!(s.history(), history);
            }
        }
    }

    #[test]
    fn deleting_space_cuts_the_notes_across_its_edges() {
        let mut s = session(&[(0, 96, 60), (40, 10, 62), (30, 40, 64), (60, 40, 65), (100, 4, 67), (55, 10, 69)]);
        // 50–80 goes, with the note inside it; the notes across its edges lose what lay inside.
        assert_eq!(run(&mut s, "pianoRoll.deleteSpace", json!({"start": 50, "end": 80}))["removed"], 1);
        assert_eq!(notes(&s), [(0, 66, 60), (40, 10, 62), (30, 20, 64), (50, 20, 65), (70, 4, 67)]);
        assert_eq!(run(&mut s, "pianoRoll.deleteSpace", json!({"start": 39, "end": 50}))["removed"], 1);
        assert_eq!(notes(&s), [(0, 55, 60), (30, 9, 64), (39, 20, 65), (59, 4, 67)]);
        for bad in [json!({}), json!({"start": 10}), json!({"start": 20, "end": 20}), json!({"start": 30, "end": 10})] {
            for id in ["pianoRoll.insertSpace", "pianoRoll.deleteSpace"] {
                assert!(matches!(s.execute(id, &bad), Err(Error::BadParam(_))), "{id} {bad}");
            }
        }
        // Nothing lands past the end of time.
        let end = loopcraft_project::MAX_TICK;
        run(&mut s, "pianoRoll.insertSpace", json!({"start": 0, "end": end}));
        assert!(notes(&s).iter().all(|n| n.0 == end));
    }

    #[test]
    fn arpeggiate_refuses_to_flood_the_pattern() {
        let mut s = session(&[(0, u32::MAX / 2, 60), (0, 24, 64)]);
        assert!(matches!(s.execute("note.arpeggiate", &json!({"grid": 1})), Err(Error::BadParam(_))));
        assert_eq!(notes(&s).len(), 2);
    }
}
