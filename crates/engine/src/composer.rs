//! The Tools menu's generators and housekeeping: the riff machine and the chord progression tool
//! (both write notes for one channel of one pattern, and both are plain functions of their
//! settings: the same settings and seeds always give the same notes), getting a project ready
//! for a MIDI file, smart disable for every effect and the locks on the playlist's tracks. Also
//! what the Patterns menu asks of the playlist and the browser.
//!
//! Harmony is worked in scale steps, not semitones: a chord is every other step of the scale
//! from its degree (the textbook diatonic chords), so whatever is generated stays in the scale.

use std::collections::BTreeSet;

use loopcraft_project::{Clip, ClipSource, Note, STEP, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, index, missing, notes_mut, text};
use crate::pianoroll::{DIRECTIONS, MAX_NEW, Rng, SCALES, bad, run_of};
use crate::{Result, Session};

/// What both generators take, after the channel and pattern they write to.
macro_rules! harmony {
    ($rest:literal) => {
        concat!(
            "open? (alone: shows or hides the window) | channel?, pattern?, root? (0–11), scale? (as note.scale's kind), progression? (scale degrees, \"1 5 6 4\")",
            ", octave? (0–10; 5 puts C on key 60), voicing? (triad|seventh|open|power), inversion? (0–3), chord_bars? (1–8), velocity? (0–1)",
            $rest
        )
    };
}

pub const COMMANDS: &[Command] = &[
    cmd(
        "tools.riffMachine",
        "Riff machine",
        "Tools/Riff machine",
        "",
        harmony!(
            ", bars? (1–64), arp? (off|up|down|updown|random), range? (octaves, 1–4), step? (ticks), gate? (0–1), flip_time?, flip_pitch?, accent? (every nth step; 0 = none), humanize? (0–1), seed?, arp_seed?, level_seed? (a blank progression is picked by seed); replaces the channel's notes in the pattern | cancel + drag (takes back the riff previewed under that drag key)"
        ),
        riff_machine,
    ),
    cmd(
        "tools.chordProgression",
        "Chord progression tool",
        "Tools/Chord progression tool",
        "",
        harmony!("; replaces the channel's notes in the pattern with block chords"),
        chord_progression,
    ),
    cmd("tools.prepareMidiExport", "Prepare for MIDI export", "Tools/Macros/Prepare for MIDI export", "", "", prepare_midi_export),
    cmd(
        "tools.smartDisable",
        "Switch smart disable for all plugins",
        "Tools/Macros/Switch smart disable for all plugins",
        "",
        "on? (when omitted: on, unless every effect has it on already)",
        smart_disable,
    ),
    cmd("playlist.lockTracks", "Lock all playlist tracks to content", "Tools/Macros/Lock all playlist tracks to content", "", "", |s, _| lock_tracks(s, true)),
    cmd("playlist.unlockTracks", "Unlock all playlist tracks from content", "Tools/Macros/Unlock all playlist tracks from content", "", "", |s, _| {
        lock_tracks(s, false)
    }),
    cmd("pattern.selectInPlaylist", "Select in playlist", "Patterns/Select in playlist", "", "pattern?", select_in_playlist),
    cmd("pattern.showInBrowser", "Open in project browser", "Patterns/Open in project browser", "", "pattern?", show_in_browser),
];

/// Chord progressions to pick from, by scale degree.
pub const PROGRESSIONS: &[(&str, &str)] = &[
    ("I–V–vi–IV", "1 5 6 4"),
    ("vi–IV–I–V", "6 4 1 5"),
    ("I–vi–IV–V", "1 6 4 5"),
    ("I–IV–V–IV", "1 4 5 4"),
    ("I–IV–vi–V", "1 4 6 5"),
    ("I–vi–ii–V", "1 6 2 5"),
    ("I–iii–IV–V", "1 3 4 5"),
    ("IV–V–iii–vi", "4 5 3 6"),
    ("ii–V–I", "2 5 1"),
    ("I–IV–V", "1 4 5"),
    ("i–VII–VI–V", "1 7 6 5"),
    ("i–VI–III–VII", "1 6 3 7"),
    ("Canon", "1 5 6 3 4 1 4 5"),
    ("Twelve-bar blues", "1 1 1 1 4 4 1 1 5 4 1 5"),
];

/// How a chord is laid out, in scale steps above its root (seven steps are an octave in the
/// seven-note scales).
pub const VOICINGS: &[(&str, &[i32])] = &[("triad", &[0, 2, 4]), ("seventh", &[0, 2, 4, 6]), ("open", &[0, 4, 9]), ("power", &[0, 4, 7])];

/// The arpeggio patterns of the riff machine: block chords, the runs of `note.arpeggiate`, or
/// tones picked by `arp_seed`.
pub const ARPS: &[&str] = &["off", "up", "down", "updown", "random"];

/// The longest progression and riff.
const MAX_CHORDS: usize = 64;
const MAX_BARS: u32 = 64;
/// The shortest arpeggio step: a sixty-fourth note.
const MIN_STEP: Tick = STEP / 4;
/// How much louder an accented step is.
const ACCENT: f32 = 0.2;

/// Key, scale and chords: what the chord progression tool is set to, and the first half of the
/// riff machine's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Harmony {
    /// The key: 0 (C) to 11 (B).
    pub root: u8,
    /// One of [`SCALES`], by name.
    pub scale: String,
    /// The chords by scale degree, 1–7, as digits or roman numerals: "1 5 6 4". Left blank, the
    /// riff machine picks one of [`PROGRESSIONS`] by its seed.
    pub progression: String,
    /// The octave the chords are built in: 5 puts C on key 60.
    pub octave: u8,
    /// One of [`VOICINGS`], by name.
    pub voicing: String,
    /// How many times the lowest tone goes up an octave.
    pub inversion: u8,
    /// Bars each chord lasts.
    pub chord_bars: u32,
    pub velocity: f32,
}

impl Default for Harmony {
    fn default() -> Self {
        Harmony {
            root: 0,
            scale: "major".into(),
            progression: "1 5 6 4".into(),
            octave: 5,
            voicing: "triad".into(),
            inversion: 0,
            chord_bars: 1,
            velocity: 0.78,
        }
    }
}

/// The riff machine's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RiffParams {
    #[serde(flatten)]
    pub harmony: Harmony,
    /// Length in bars: the progression goes round until they are full.
    pub bars: u32,
    /// One of [`ARPS`].
    pub arp: String,
    /// Octaves an arpeggio spans.
    pub range: u8,
    /// Ticks from one arpeggio note to the next.
    pub step: Tick,
    /// How much of its step (or, without an arpeggio, of its chord) a note sounds for.
    pub gate: f32,
    /// Mirrors: the riff backwards, and upside down within the scale.
    pub flip_time: bool,
    pub flip_pitch: bool,
    /// Every nth step of a bar is louder; 0 accents none.
    pub accent: u32,
    /// How far velocities stray, by `level_seed`.
    pub humanize: f32,
    /// Picks the progression when none is written.
    pub seed: u32,
    /// Picks the tones of a random arpeggio.
    pub arp_seed: u32,
    pub level_seed: u32,
}

impl Default for RiffParams {
    fn default() -> Self {
        RiffParams {
            harmony: Harmony::default(),
            bars: 4,
            arp: "up".into(),
            range: 1,
            step: STEP,
            gate: 1.0,
            flip_time: false,
            flip_pitch: false,
            accent: 4,
            humanize: 0.0,
            seed: 1,
            arp_seed: 1,
            level_seed: 1,
        }
    }
}

/// The generator windows, and what the Patterns menu asks of other panels. Serde data, as the
/// rest of [`crate::View`] is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The riff machine: closed, or open on these settings.
    pub riff: Option<RiffParams>,
    /// Names the riff machine's sitting: what it previews goes under one undo step, `"drag":
    /// "riff<sitting>"`, which Cancel takes back.
    pub sitting: u64,
    /// The chord progression tool: closed, or open on these settings.
    pub chords: Option<Harmony>,
    /// The pending render targets a pattern identity in this session.
    #[serde(skip_deserializing)]
    pub render: Option<crate::bounce::RenderDialog>,
    /// Pattern renders leave the master track's effects out: the last choice made, which Quick
    /// render keeps to.
    pub bypass_master: bool,
    /// The clips `pattern.selectInPlaylist` wants selected, until the playlist takes them.
    #[serde(skip)]
    pub select: Option<Vec<usize>>,
    /// The pattern `pattern.showInBrowser` wants shown, until the browser takes it.
    #[serde(skip)]
    pub browse: Option<usize>,
}

/// The seed a throw of the dice turns `seed` into.
pub fn roll(seed: u32) -> u32 {
    Rng(u64::from(seed)).next() as u32
}

/// The progression a blank one stands for under `seed`.
pub fn thrown(seed: u32) -> &'static str {
    PROGRESSIONS.get(roll(seed) as usize % PROGRESSIONS.len().max(1)).map_or("1", |p| p.1)
}

/// The chords `text` names, as scale steps above the root (degree 1 is step 0); `None` when
/// something in it is not a degree.
fn degrees(text: &str) -> Option<Vec<i32>> {
    const NUMERALS: [&str; 7] = ["i", "ii", "iii", "iv", "v", "vi", "vii"];
    let degree = |token: &str| {
        let token = token.to_lowercase();
        let step =
            NUMERALS.iter().position(|n| *n == token).or_else(|| token.parse::<usize>().ok().filter(|d| (1..=NUMERALS.len()).contains(d)).map(|d| d - 1));
        step.map(|step| step as i32)
    };
    text.split(|c: char| !c.is_alphanumeric()).filter(|token| !token.is_empty()).take(MAX_CHORDS).map(degree).collect()
}

fn named<T: Copy>(table: &[(&str, T)], key: &str, name: &str) -> Result<T> {
    let found = table.iter().find(|entry| entry.0 == name).map(|entry| entry.1);
    found.ok_or_else(|| bad(format!("'{key}' must be one of: {}", table.iter().map(|entry| entry.0).collect::<Vec<_>>().join(", "))))
}

/// A [`Harmony`] looked up: the scale to place keys in, and the chords as scale steps.
struct Chords<'a> {
    /// The key of step 0.
    base: i32,
    tones: &'a [u8],
    /// Each chord's steps, lowest first.
    chords: Vec<Vec<i32>>,
    /// Ticks a chord lasts.
    len: Tick,
    velocity: f32,
}

impl Chords<'_> {
    /// `seed` picks the progression when none is written; `None` wants one written.
    fn of(h: &Harmony, bar: Tick, seed: Option<u32>) -> Result<Chords<'static>> {
        let tones = named(SCALES, "scale", &h.scale)?;
        let shape = named(VOICINGS, "voicing", &h.voicing)?;
        let written =
            degrees(&h.progression).ok_or_else(|| bad(format!("'progression' is scale degrees from 1 to 7, like \"1 5 6 4\", not \"{}\"", h.progression)))?;
        let roots = match (written.is_empty(), seed) {
            (false, _) => written,
            (true, Some(seed)) => degrees(thrown(seed)).unwrap_or_default(),
            (true, None) => return Err(bad("'progression' is required: scale degrees from 1 to 7, like \"1 5 6 4\"".into())),
        };
        let octave = tones.len() as i32;
        let voiced = |root: i32| {
            let mut steps: Vec<i32> = shape.iter().map(|above| root + above).collect();
            for _ in 0..h.inversion.min(3) {
                if let Some(lowest) = steps.first_mut() {
                    *lowest += octave;
                }
                steps.sort_unstable();
                // A raised tone can land on one the voicing already has (power, open): play it once.
                steps.dedup();
            }
            // A tone turned over onto one the voicing already holds (a power chord's root onto
            // its octave) is not struck twice.
            steps.dedup();
            steps
        };
        Ok(Chords {
            base: 12 * i32::from(h.octave.min(10)) + i32::from(h.root % 12),
            tones,
            chords: roots.into_iter().map(voiced).collect(),
            len: bar.clamp(1, 96 * 128).saturating_mul(h.chord_bars.clamp(1, 8)),
            velocity: h.velocity.clamp(0.0, 1.0),
        })
    }

    /// The key of a scale step. What would leave the keyboard comes back by octaves, so it is
    /// still in the scale.
    fn key(&self, step: i32) -> u8 {
        let octave = (self.tones.len() as i32).max(1);
        let tone = self.tones.get(step.rem_euclid(octave) as usize).copied().unwrap_or(0);
        let key = self.base + 12 * step.div_euclid(octave) + i32::from(tone);
        let key = key - 12 * (key - 116).div_euclid(12).max(0) + 12 * (11 - key).div_euclid(12).max(0);
        key.clamp(0, 127) as u8
    }
}

/// `notes` with each key struck once at each start: a tone folded back onto the keyboard can
/// land on a key the chord already holds.
fn struck_once(mut notes: Vec<Note>) -> Vec<Note> {
    let mut struck = BTreeSet::new();
    notes.retain(|note| struck.insert((note.start, note.key)));
    notes
}

/// The block chords of `h`, one after the other, in a project whose bars are `bar` ticks.
pub fn chords(h: &Harmony, bar: Tick) -> Result<Vec<Note>> {
    let c = Chords::of(h, bar, None)?;
    let note = |start: Tick, step: &i32| Note { start, len: c.len, key: c.key(*step), vel: c.velocity, ..Note::default() };
    Ok(struck_once(
        (0u32..)
            .zip(&c.chords)
            .flat_map(|(n, chord)| chord.iter().map(move |step| note(n.saturating_mul(c.len).min(loopcraft_project::MAX_TICK), step)))
            .collect(),
    ))
}

/// The riff `p` describes, in a project whose bars are `bar` ticks: its chords, arpeggiated,
/// mirrored and given their levels. The same settings always give the same notes, every one in
/// the scale and inside the riff's bars.
pub fn riff(p: &RiffParams, bar: Tick) -> Result<Vec<Note>> {
    let c = Chords::of(&p.harmony, bar, Some(p.seed))?;
    if !ARPS.contains(&p.arp.as_str()) {
        return Err(bad(format!("'arp' must be one of: {}", ARPS.join(", "))));
    }
    let bar = bar.clamp(1, 96 * 128);
    let total = bar * p.bars.clamp(1, MAX_BARS);
    let step = p.step.clamp(MIN_STEP, bar);
    let gate = if p.gate.is_finite() { p.gate.clamp(0.05, 1.0) } else { 1.0 };
    let sounding = |len: Tick| ((len as f32 * gate) as Tick).max(1);
    let direction = DIRECTIONS.iter().find(|d| d.0 == p.arp).map(|d| d.1);
    let (mut picks, octave) = (Rng(u64::from(p.arp_seed)), c.tones.len() as i32);

    // (start, length, scale step)
    let mut made: Vec<(Tick, Tick, i32)> = Vec::new();
    for (start, chord) in (0..total).step_by(c.len as usize).zip(c.chords.iter().cycle()) {
        let len = c.len.min(total - start);
        if p.arp == "off" {
            made.extend(chord.iter().map(|tone| (start, sounding(len), *tone)));
            continue;
        }
        // The chord over the octaves of the range, lowest first, then in the order it runs.
        let mut tones: Vec<i32> = (0..i32::from(p.range.clamp(1, 4))).flat_map(|up| chord.iter().map(move |tone| tone + up * octave)).collect();
        tones.sort_unstable();
        tones.dedup();
        let run = direction.map_or_else(|| tones.clone(), |d| run_of(tones.clone(), d));
        for (n, at) in (0..len).step_by(step as usize).enumerate() {
            let tone = if direction.is_some() { run.get(n % run.len().max(1)) } else { run.get(picks.next() as usize % run.len().max(1)) };
            made.extend(tone.map(|tone| (start + at, sounding(step.min(len - at)), *tone)));
        }
        if made.len() >= MAX_NEW {
            return Err(bad(format!("that riff has more than {MAX_NEW} notes: use fewer bars or a longer step")));
        }
    }

    if p.flip_time {
        for note in &mut made {
            note.0 = total.saturating_sub(note.0 + note.1);
        }
    }
    if p.flip_pitch {
        let around = made.iter().map(|n| n.2).min().unwrap_or(0) + made.iter().map(|n| n.2).max().unwrap_or(0);
        for note in &mut made {
            note.2 = around - note.2;
        }
    }
    made.sort_unstable();

    let (mut levels, humanize) = (Rng(u64::from(p.level_seed)), if p.humanize.is_finite() { p.humanize.clamp(0.0, 1.0) } else { 0.0 });
    let note = |(start, len, tone): (Tick, Tick, i32)| {
        let accent = if p.accent > 0 && (start % bar / step).is_multiple_of(p.accent) { ACCENT } else { 0.0 };
        let vel = (c.velocity + accent + levels.signed() as f32 * humanize * 0.5).clamp(0.05, 1.0);
        Note { start, len, key: c.key(tone), vel, ..Note::default() }
    };
    Ok(struck_once(made.into_iter().map(note).collect()))
}

/// The settings a generator command was given, over the defaults.
fn settings<T: serde::de::DeserializeOwned>(p: &Value) -> Result<T> {
    serde_json::from_value(p.clone()).map_err(|e| bad(e.to_string()))
}

/// Whether a generator command was asked for its window only: by the menu (no parameters), or with `open`.
fn window_only(p: &Value) -> bool {
    p.as_object().is_none_or(|given| given.keys().all(|key| key == "open"))
}

/// Shows or hides a generator's window: it is open while it has settings.
fn window<T: Default>(open: Option<bool>, settings: &mut Option<T>) -> Value {
    let open = open.unwrap_or(settings.is_none());
    if !open {
        *settings = None;
    } else if settings.is_none() {
        *settings = Some(T::default());
    }
    json!({"open": open})
}

/// Puts `made` in place of the addressed channel's notes in the addressed pattern.
fn write(s: &mut Session, p: &Value, made: Vec<Note>) -> Result<Value> {
    let notes = notes_mut(s, p)?;
    let replaced = std::mem::replace(notes, made).len();
    Ok(json!({"notes": notes.len(), "replaced": replaced}))
}

fn riff_machine(s: &mut Session, p: &Value) -> Result<Value> {
    let open = flag(p, "open")?;
    if window_only(p) {
        if s.view.composer.riff.is_none() {
            s.view.composer.sitting = s.revision;
        }
        return Ok(window(open, &mut s.view.composer.riff));
    }
    if flag(p, "cancel")? == Some(true) {
        // The preview is one undo step, kept open by its drag key: while it is still the last
        // edit, dropping that step is all there is to taking it back.
        // shortcut: an edit made elsewhere while the window is open ends the preview's step, and
        // Cancel then leaves the riff in (Undo still takes it out); keep the notes from before
        // the sitting if that is missed.
        let preview = text(p, "drag").map(|drag| format!("tools.riffMachine:{drag}"));
        let previewed = preview.is_some() && preview == s.last_drag;
        if previewed && let Some((before, ..)) = s.undo.pop() {
            s.project = before;
        }
        s.view.composer.riff = None;
        return Ok(json!({"cancelled": previewed}));
    }
    let params: RiffParams = settings(p)?;
    let made = riff(&params, s.project.bar_ticks())?;
    let mut out = write(s, p, made)?;
    if params.harmony.progression.trim().is_empty() {
        out["progression"] = json!(thrown(params.seed));
    }
    // An open window shows what was written, whoever asked for it.
    if let Some(shown) = &mut s.view.composer.riff {
        *shown = params;
    }
    Ok(out)
}

fn chord_progression(s: &mut Session, p: &Value) -> Result<Value> {
    let open = flag(p, "open")?;
    if window_only(p) {
        return Ok(window(open, &mut s.view.composer.chords));
    }
    let harmony: Harmony = settings(p)?;
    let made = chords(&harmony, s.project.bar_ticks())?;
    let out = write(s, p, made)?;
    if let Some(shown) = &mut s.view.composer.chords {
        *shown = harmony;
    }
    Ok(out)
}

/// A MIDI file holds named tracks of plain notes, and `file.exportMidi` writes one per channel
/// that has notes, drums on MIDI channel 10 and the others on the fifteen that are left, in turn
/// ([`crate::midiio`]). So that the file says what the project plays,
/// this gives every channel a name of its own and deletes what a MIDI note cannot be: muted
/// notes and slide notes, which the file would play as ordinary ones. Instruments stay as they
/// are (the project has no MIDI programs to assign), and the answer lists what goes where.
fn prepare_midi_export(s: &mut Session, _: &Value) -> Result<Value> {
    let project = &s.project;
    let mut taken = BTreeSet::new();
    let names: Vec<String> = (project.channels.iter().enumerate())
        .map(|(i, ch)| {
            let base = if ch.name.trim().is_empty() { format!("Channel {}", i + 1) } else { ch.name.trim().to_string() };
            let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") }).find(|name| !taken.contains(name)).unwrap_or_default();
            taken.insert(name.clone());
            name
        })
        .collect();
    let renamed = project.channels.iter().zip(&names).filter(|(ch, name)| ch.name != **name).count();
    let count = |silent: fn(&Note) -> bool| project.patterns.iter().flat_map(|pat| pat.notes.values().flatten()).filter(|n| silent(n)).count();
    let (muted, slides) = (count(|n| n.muted), count(|n| n.slide && !n.muted));
    if renamed + muted + slides > 0 {
        let project = s.edit();
        for (ch, name) in project.channels.iter_mut().zip(&names) {
            ch.name.clone_from(name);
        }
        for notes in project.patterns.iter_mut().flat_map(|pat| pat.notes.values_mut()) {
            notes.retain(|n| !n.muted && !n.slide);
        }
    }
    let project = &s.project;
    let tracks: Vec<Value> = (project.channels.iter().enumerate())
        .map(|(i, ch)| {
            let notes: usize = project.patterns.iter().filter_map(|pat| pat.notes.get(&ch.id)).map(Vec::len).sum();
            json!({"channel": i, "name": ch.name, "midi_channel": crate::midiio::midi_channel(project, i) + 1, "notes": notes})
        })
        .collect();
    let shared = crate::midiio::shares_midi_channels(project);
    Ok(json!({"renamed": renamed, "removed": {"muted": muted, "slides": slides}, "tracks": tracks, "shared_midi_channels": shared}))
}

fn smart_disable(s: &mut Session, p: &Value) -> Result<Value> {
    let slots = || s.project.mixer.iter().flat_map(|insert| &insert.effects);
    let on = flag(p, "on")?.unwrap_or_else(|| !slots().all(|slot| slot.smart_disable));
    let (effects, differ) = (slots().count(), slots().any(|slot| slot.smart_disable != on));
    if differ {
        for slot in s.edit().mixer.iter_mut().flat_map(|insert| &mut insert.effects) {
            slot.smart_disable = on;
        }
    }
    Ok(json!({"on": on, "effects": effects}))
}

/// Locks every track that holds clips to what it holds (an empty track stays free to take
/// anything), or unlocks them all.
fn lock_tracks(s: &mut Session, lock: bool) -> Result<Value> {
    let used: BTreeSet<usize> = s.project.clips.iter().map(|c| c.track).collect();
    let wanted = |track: usize| lock && used.contains(&track);
    if s.project.tracks.iter().enumerate().any(|(i, track)| track.locked != wanted(i)) {
        for (i, track) in s.edit().tracks.iter_mut().enumerate() {
            track.locked = wanted(i);
        }
    }
    Ok(json!({"locked": if lock { used.into_iter().filter(|track| *track < s.project.tracks.len()).collect() } else { Vec::new() }}))
}

fn pattern_index(s: &Session, p: &Value) -> Result<usize> {
    let i = index(p, "pattern", s.pattern)?;
    if i < s.project.patterns.len() { Ok(i) } else { Err(missing("pattern", i)) }
}

/// Which clips are selected is the playlist's to know, so the engine only passes the request on.
fn select_in_playlist(s: &mut Session, p: &Value) -> Result<Value> {
    let pattern = pattern_index(s, p)?;
    let shown = |c: &Clip| c.source == ClipSource::Pattern { index: pattern } && !c.frozen_original();
    let clips: Vec<usize> = s.project.clips.iter().enumerate().filter(|(_, c)| shown(c)).map(|(i, _)| i).collect();
    s.view.playlist = true;
    s.view.composer.select = Some(clips.clone());
    Ok(json!({"clips": clips}))
}

fn show_in_browser(s: &mut Session, p: &Value) -> Result<Value> {
    let pattern = pattern_index(s, p)?;
    s.view.browser = true;
    s.view.composer.browse = Some(pattern);
    Ok(json!({"pattern": pattern}))
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{EffectSlot, PPQ};

    use super::*;
    use crate::Error;
    use crate::pianoroll::in_scale;

    const BAR: Tick = PPQ * 4;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    /// The selected channel's notes in the selected pattern, as (start, len, key).
    fn notes(s: &Session) -> Vec<(u32, u32, u8)> {
        let id = s.project.channels[s.channel].id;
        s.project.patterns[s.pattern].notes.get(&id).map(|ns| ns.iter().map(|n| (n.start, n.len, n.key)).collect()).unwrap_or_default()
    }

    fn keys(notes: &[Note]) -> Vec<u8> {
        notes.iter().map(|n| n.key).collect()
    }

    #[test]
    fn a_riff_stays_in_its_scale_its_bars_and_on_the_keyboard() {
        let mut seen = 0;
        for (scale, tones) in SCALES {
            for (n, arp) in ARPS.iter().enumerate() {
                for root in [0, 5, 11] {
                    let harmony = Harmony {
                        root,
                        scale: scale.to_string(),
                        progression: if n % 2 == 0 { String::new() } else { "1 4 vii 5".into() },
                        octave: [0, 5, 10][n % 3],
                        voicing: VOICINGS[n % VOICINGS.len()].0.into(),
                        inversion: n as u8,
                        chord_bars: 1 + n as u32 % 2,
                        velocity: 0.7,
                    };
                    let p = RiffParams {
                        harmony,
                        bars: 3,
                        arp: arp.to_string(),
                        range: 4,
                        step: [12, 24, 36, 500][n % 4],
                        gate: 0.5,
                        flip_time: n % 2 == 1,
                        flip_pitch: root == 5,
                        accent: n as u32,
                        humanize: 1.0,
                        seed: u32::from(root),
                        arp_seed: 7,
                        level_seed: 9,
                    };
                    let made = riff(&p, BAR).unwrap();
                    assert!(!made.is_empty(), "{p:?}");
                    for note in &made {
                        assert!(note.key <= 127 && in_scale(note.key, root, tones), "{} is not in {root} {scale}: {p:?}", note.key);
                        assert!(note.len >= 1 && note.start + note.len <= 3 * BAR, "{note:?} leaves the three bars: {p:?}");
                        assert!((0.05..=1.0).contains(&note.vel));
                    }
                    assert_eq!(made, riff(&p, BAR).unwrap(), "the same settings give the same riff");
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, SCALES.len() * ARPS.len() * 3);
    }

    #[test]
    fn a_riff_follows_its_settings_and_its_seeds() {
        let base = RiffParams { bars: 2, accent: 0, ..RiffParams::default() };
        // C major, I then V, a triad run upwards in sixteenths.
        let made = riff(&base, BAR).unwrap();
        assert_eq!(made.len(), 32);
        assert_eq!((keys(&made[..4]), keys(&made[16..20])), (vec![60, 64, 67, 60], vec![67, 71, 74, 67]));
        assert!(made.iter().zip(0..).all(|(n, i)| n.start == i * STEP && n.len == STEP && n.vel == 0.78));

        let with = |change: fn(&mut RiffParams)| {
            let mut p = base.clone();
            change(&mut p);
            riff(&p, BAR).unwrap()
        };
        assert_eq!(keys(&with(|p| p.arp = "down".into())[..4]), [67, 64, 60, 67]);
        assert_eq!(keys(&with(|p| p.arp = "updown".into())[..5]), [60, 64, 67, 64, 60]);
        assert_eq!(keys(&with(|p| p.range = 2)[..7]), [60, 64, 67, 72, 76, 79, 60]);
        assert_eq!(keys(&with(|p| p.harmony.inversion = 1)[..3]), [64, 67, 72]);
        assert_eq!(keys(&with(|p| p.harmony.voicing = "seventh".into())[..4]), [60, 64, 67, 71]);
        // Block chords, each for the half of its bar the gate leaves.
        let blocks = with(|p| (p.arp, p.gate) = ("off".into(), 0.5));
        assert_eq!(
            blocks.iter().map(|n| (n.start, n.len, n.key)).collect::<Vec<_>>(),
            [(0, 192, 60), (0, 192, 64), (0, 192, 67), (384, 192, 67), (384, 192, 71), (384, 192, 74)]
        );
        // Backwards the riff ends on its first note; upside down the run falls from the top.
        let (back, under) = (with(|p| p.flip_time = true), with(|p| p.flip_pitch = true));
        assert_eq!((back[31].key, back[31].start, back[0].key), (60, 31 * STEP, made[31].key));
        assert_eq!(keys(&under[..3]), [74, 71, 67]);
        // A longer step, two bars a chord, and every other step accented.
        assert_eq!(with(|p| p.step = 96).len(), 8);
        assert_eq!(keys(&with(|p| p.harmony.chord_bars = 2)[16..20]), [64, 67, 60, 64]);
        let accented = with(|p| p.accent = 2);
        assert_eq!((accented[0].vel, accented[1].vel, accented[2].vel), (0.78 + ACCENT, 0.78, 0.78 + ACCENT));

        // Each seed moves its own part of the riff and nothing else.
        let random = |arp_seed: u32, level_seed: u32| with_seeds(&base, arp_seed, level_seed);
        fn with_seeds(base: &RiffParams, arp_seed: u32, level_seed: u32) -> Vec<Note> {
            riff(&RiffParams { arp: "random".into(), humanize: 0.5, arp_seed, level_seed, ..base.clone() }, BAR).unwrap()
        }
        assert_eq!(random(3, 4), random(3, 4));
        assert_ne!(keys(&random(3, 4)), keys(&random(5, 4)));
        assert_eq!(keys(&random(3, 4)), keys(&random(3, 9)));
        assert_ne!(random(3, 4), random(3, 9));
        // A blank progression is the one its seed throws; the next throw is another.
        let blank = |seed: u32| RiffParams { harmony: Harmony { progression: " ".into(), ..Harmony::default() }, seed, ..base.clone() };
        let thrown_by = |seed: u32| RiffParams { harmony: Harmony { progression: thrown(seed).into(), ..Harmony::default() }, ..base.clone() };
        assert_eq!(riff(&blank(1), BAR).unwrap(), riff(&thrown_by(1), BAR).unwrap());
        assert!((1..20).any(|seed| thrown(seed) != thrown(roll(seed))) && roll(1) == roll(1));
        // In three-four a bar is three beats; bars too long to fill with short steps are refused.
        assert_eq!(riff(&base, 288).unwrap().len(), 24);
        assert!(matches!(riff(&RiffParams { bars: 64, step: 1, ..base.clone() }, 96 * 32), Err(Error::BadParam(_))));
    }

    #[test]
    fn progressions_are_read_as_degrees_or_numerals() {
        assert_eq!(degrees("1 5 6 4"), Some(vec![0, 4, 5, 3]));
        assert_eq!(degrees(" I–V–vi–IV, 7"), Some(vec![0, 4, 5, 3, 6]));
        assert_eq!((degrees(""), degrees("  - ")), (Some(vec![]), Some(vec![])));
        assert_eq!((degrees("1 8"), degrees("0"), degrees("1 x"), degrees("viii")), (None, None, None, None));
        assert_eq!(degrees(&"1 ".repeat(500)).unwrap().len(), MAX_CHORDS);
        for (name, written) in PROGRESSIONS {
            assert!(degrees(written).is_some_and(|d| !d.is_empty()), "{name}");
        }
    }

    #[test]
    fn an_inverted_chord_never_plays_a_key_twice_at_once() {
        for (scale, _) in SCALES {
            for (voicing, _) in VOICINGS {
                for inversion in 0..=3 {
                    let harmony = Harmony { scale: scale.to_string(), voicing: voicing.to_string(), inversion, ..Harmony::default() };
                    let block = chords(&harmony, BAR).unwrap();
                    let off = riff(&RiffParams { harmony: harmony.clone(), arp: "off".into(), ..RiffParams::default() }, BAR).unwrap();
                    for made in [block, off] {
                        let mut struck: Vec<(Tick, u8)> = made.iter().map(|n| (n.start, n.key)).collect();
                        struck.sort_unstable();
                        let all = struck.len();
                        struck.dedup();
                        assert_eq!(struck.len(), all, "{scale} {voicing} inversion {inversion}: {:?}", keys(&made));
                    }
                }
            }
        }
        // A power chord turned over keeps its two tones: the fifth under the octave.
        let power = Harmony { progression: "1".into(), voicing: "power".into(), inversion: 1, ..Harmony::default() };
        assert_eq!(keys(&chords(&power, BAR).unwrap()), [67, 72]);
        // Folded back onto the keyboard, a tone can land on a key the chord already holds:
        // B major, VI, power, third inversion, octave 7 makes 116, 123 and 128, and 128 folds to 116.
        let high = Harmony { root: 11, progression: "6".into(), voicing: "power".into(), inversion: 3, octave: 7, ..Harmony::default() };
        let off = riff(&RiffParams { harmony: high.clone(), arp: "off".into(), ..RiffParams::default() }, BAR).unwrap();
        for made in [chords(&high, BAR).unwrap(), off] {
            let mut at_start: Vec<u8> = made.iter().filter(|n| n.start == 0).map(|n| n.key).collect();
            at_start.sort_unstable();
            assert_eq!(at_start, [116, 123]);
        }
    }

    #[test]
    fn the_chord_progression_tool_writes_block_chords_as_one_undo_step() {
        let mut s = Session::default();
        run(&mut s, "note.add", json!({"start": 0, "key": 40}));
        let out = run(&mut s, "tools.chordProgression", json!({"progression": "1 5 6 4"}));
        assert_eq!(out, json!({"notes": 12, "replaced": 1}));
        let chord = |n: usize| notes(&s)[n * 3..n * 3 + 3].to_vec();
        assert_eq!(chord(0), [(0, 384, 60), (0, 384, 64), (0, 384, 67)]);
        assert_eq!(chord(1), [(384, 384, 67), (384, 384, 71), (384, 384, 74)]);
        assert_eq!(chord(2), [(768, 384, 69), (768, 384, 72), (768, 384, 76)]);
        assert_eq!(chord(3), [(1152, 384, 65), (1152, 384, 69), (1152, 384, 72)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(0, 24, 40)]);

        // A minor, an octave down, first inversion sevenths, two bars each, on another channel and pattern.
        run(&mut s, "pattern.add", json!({}));
        let p = json!({"channel": 2, "pattern": 1, "root": 9, "scale": "minor", "progression": "i, VI", "octave": 4, "voicing": "seventh", "inversion": 1, "chord_bars": 2, "velocity": 0.5});
        assert_eq!(run(&mut s, "tools.chordProgression", p)["notes"], 8);
        let written = &s.project.patterns[1].notes[&s.project.channels[2].id];
        assert_eq!(keys(written), [60, 64, 67, 69, 69, 72, 76, 77]);
        assert!(written.iter().all(|n| n.len == 768 && n.vel == 0.5) && written[4].start == 768);

        // An inverted power chord raises its root onto its own octave tone: that tone sounds once.
        for (inversion, chord) in [(1, vec![(0, 384, 67), (0, 384, 72)]), (2, vec![(0, 384, 72), (0, 384, 79)])] {
            let mut power = Session::default();
            run(&mut power, "tools.chordProgression", json!({"progression": "1", "voicing": "power", "inversion": inversion}));
            assert_eq!(notes(&power), chord, "inversion {inversion}");
        }

        let before = s.project.clone();
        for bad in [
            json!({"progression": ""}),
            json!({"progression": "1 9"}),
            json!({"scale": "wholetone"}),
            json!({"voicing": "cluster"}),
            json!({"root": "C"}),
            json!({"root": 300}),
            json!({"scale": "major", "channel": 99}),
            json!({"scale": "major", "pattern": 99}),
        ] {
            let failure = s.execute("tools.chordProgression", &bad).expect_err(&format!("{bad} should fail"));
            assert!(matches!(failure, Error::BadParam(_) | Error::NotFound(_)), "{bad}: {failure}");
        }
        assert!(std::sync::Arc::ptr_eq(&before, &s.project));
    }

    #[test]
    fn invalid_open_preserves_notes_with_generation_settings() {
        let mut s = Session::default();
        run(&mut s, "tools.chordProgression", json!({"progression": "1"}));
        let before = s.project.clone();
        for (id, params) in [("tools.riffMachine", json!({"bars": 2, "open": "yes"})), ("tools.chordProgression", json!({"progression": "5", "open": "yes"}))] {
            assert!(matches!(s.execute(id, &params), Err(Error::BadParam(_))), "{id}");
            assert_eq!(s.project.patterns, before.patterns);
        }
    }

    #[test]
    fn the_riff_machine_previews_as_one_undo_step_that_cancel_takes_back() {
        let mut s = Session::default();
        run(&mut s, "note.add", json!({"start": 0, "key": 40}));
        let (history, original) = (s.history().0.len(), s.project.clone());

        // The menu opens the window; nothing is written yet.
        assert_eq!(run(&mut s, "tools.riffMachine", json!({})), json!({"open": true}));
        assert_eq!(s.inspect()["view"]["composer"]["riff"], json!(RiffParams::default()));
        assert!(std::sync::Arc::ptr_eq(&original, &s.project));
        let drag = format!("riff{}", s.view.composer.sitting);

        // Every change of a setting writes the riff again, into the same undo step.
        for bars in [1, 2, 8] {
            let out = run(&mut s, "tools.riffMachine", json!({"bars": bars, "drag": drag}));
            assert_eq!((out["notes"].as_u64(), s.view.composer.riff.as_ref().map(|shown| shown.bars)), (Some(bars * 16), Some(bars as u32)));
        }
        assert_eq!((notes(&s).len(), s.history().0.len()), (128, history + 1));
        assert_eq!(run(&mut s, "tools.riffMachine", json!({"cancel": true, "drag": drag})), json!({"cancelled": true}));
        assert!(std::sync::Arc::ptr_eq(&original, &s.project) && s.history().0.len() == history && s.view.composer.riff.is_none());

        // Accepting is closing the window: the riff stays, one step to undo.
        run(&mut s, "tools.riffMachine", json!({"open": true}));
        let drag = format!("riff{}", s.view.composer.sitting);
        run(&mut s, "tools.riffMachine", json!({"seed": 3, "progression": "", "drag": drag}));
        let out = run(&mut s, "tools.riffMachine", json!({"seed": 4, "progression": "", "drag": drag}));
        assert_eq!((out["progression"].as_str(), out["replaced"].as_u64()), (Some(thrown(4)), Some(64)));
        assert_eq!(run(&mut s, "tools.riffMachine", json!({"open": false})), json!({"open": false}));
        assert_eq!((notes(&s).len(), s.history().0.len()), (64, history + 1));
        // The next sitting is a step of its own, and a cancel that names no preview changes nothing.
        run(&mut s, "tools.riffMachine", json!({}));
        let next = format!("riff{}", s.view.composer.sitting);
        assert_ne!(drag, next);
        run(&mut s, "tools.riffMachine", json!({"arp": "off", "drag": next}));
        assert_eq!((notes(&s).len(), s.history().0.len()), (12, history + 2));
        assert_eq!(run(&mut s, "tools.riffMachine", json!({"cancel": true, "drag": "riff0"})), json!({"cancelled": false}));
        assert_eq!(run(&mut s, "tools.riffMachine", json!({"cancel": true})), json!({"cancelled": false}));
        assert_eq!((notes(&s).len(), s.history().0.len()), (12, history + 2));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s).len(), 64);

        // Headless, without a window: one call, one step; nonsense is refused.
        let kept = s.project.clone();
        for bad in [json!({"arp": "sideways"}), json!({"scale": "x"}), json!({"progression": "one"}), json!({"bars": "many"})] {
            assert!(matches!(s.execute("tools.riffMachine", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project) && s.view.composer.riff.is_none());
        // What is out of range is brought into it.
        assert_eq!(run(&mut s, "tools.riffMachine", json!({"bars": 900, "step": 1_000_000, "range": 99, "gate": -3}))["notes"], 64);
        assert_eq!(notes(&s)[63], (63 * 384, 19, 65));
    }

    #[test]
    fn the_generator_windows_open_and_close_like_the_others() {
        let mut s = Session::default();
        assert_eq!(s.inspect()["view"]["composer"], json!(State::default()));
        for id in ["tools.riffMachine", "tools.chordProgression"] {
            assert_eq!(run(&mut s, id, json!({}))["open"], true, "{id}");
            assert_eq!(run(&mut s, id, json!({"open": true}))["open"], true, "{id}");
        }
        assert_eq!(s.inspect()["view"]["composer"]["chords"], json!(Harmony::default()));
        // The chord tool shows what a command wrote while it is open.
        run(&mut s, "tools.chordProgression", json!({"root": 7}));
        assert_eq!(s.view.composer.chords.as_ref().map(|shown| shown.root), Some(7));
        assert_eq!(run(&mut s, "tools.chordProgression", json!({}))["open"], false);
        run(&mut s, "view.closeAll", json!({}));
        assert_eq!(s.view.composer, State::default());
    }

    #[test]
    fn preparing_for_midi_names_every_track_and_drops_what_midi_cannot_hold() {
        let mut s = Session::default();
        run(&mut s, "channel.set", json!({"channel": 1, "name": "Kick"}));
        run(&mut s, "channel.set", json!({"channel": 2, "name": "  "}));
        for (start, channel) in [(0, 0), (24, 0), (48, 0), (0, 3)] {
            run(&mut s, "note.add", json!({"start": start, "key": 60, "channel": channel}));
        }
        run(&mut s, "note.mute", json!({"channel": 0, "indexes": [1]}));
        run(&mut s, "note.slide", json!({"channel": 0, "indexes": [2]}));
        let out = run(&mut s, "tools.prepareMidiExport", json!({}));
        assert_eq!((&out["renamed"], &out["removed"], &out["shared_midi_channels"]), (&json!(2), &json!({"muted": 1, "slides": 1}), &json!(false)));
        assert_eq!(out["tracks"][0], json!({"channel": 0, "name": "Kick", "midi_channel": 10, "notes": 1}));
        let names: Vec<&str> = s.project.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Kick", "Kick 2", "Channel 3", "Snare"]);

        // The file then holds what the report says: a track per channel with notes, by those names.
        let path = std::env::temp_dir().join(format!("loopcraft-prepare-{}.mid", std::process::id()));
        run(&mut s, "file.exportMidi", json!({"path": path.to_str().unwrap(), "mode": "pattern"}));
        let smf = loopcraft_midi::read(&std::fs::read(&path).unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();
        // (Drums are on the tenth MIDI channel, each on its General MIDI key: a kick and a snare.)
        let written: Vec<(&str, usize, u8, u8)> = smf.tracks.iter().map(|t| (t.name.as_str(), t.notes.len(), t.notes[0].channel, t.notes[0].key)).collect();
        assert_eq!(written, [("Kick", 1, 9, 36), ("Snare", 1, 9, 38)]);

        // A project that is ready is left alone; one step undoes the preparation.
        let ready = s.project.clone();
        assert_eq!(run(&mut s, "tools.prepareMidiExport", json!({}))["renamed"], 0);
        assert!(std::sync::Arc::ptr_eq(&ready, &s.project));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.channels[1].name.as_str(), notes(&s).len()), ("Kick", 3));
        // Sixteen melodic channels on the fifteen MIDI channels left to them: the last shares the first's.
        for _ in 0..16 {
            run(&mut s, "channel.add", json!({"kind": "triple-osc"}));
        }
        let crowded = run(&mut s, "tools.prepareMidiExport", json!({}));
        let on = |track: usize| crowded["tracks"][track]["midi_channel"].clone();
        assert_eq!((&crowded["shared_midi_channels"], on(4), on(13), on(19)), (&json!(true), json!(1), json!(11), json!(1)));
    }

    #[test]
    fn smart_disable_switches_for_every_effect_at_once() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "tools.smartDisable", json!({})), json!({"on": false, "effects": 0}));
        assert!(!s.can_undo(), "nothing to switch is not an edit");
        for (insert, kind) in [(0, "limiter"), (2, "reverb"), (2, "delay")] {
            run(&mut s, "mixer.addEffect", json!({"insert": insert, "kind": kind}));
        }
        let flags = |s: &Session| s.project.mixer.iter().flat_map(|m| &m.effects).map(|fx| fx.smart_disable).collect::<Vec<_>>();
        assert_eq!(flags(&s), [false; 3], "off until asked for");
        assert_eq!(run(&mut s, "tools.smartDisable", json!({})), json!({"on": true, "effects": 3}));
        assert_eq!(flags(&s), [true; 3]);
        assert_eq!(run(&mut s, "tools.smartDisable", json!({}))["on"], false);
        // One that is on does not make the switch turn the rest off.
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 1, "smart_disable": true}));
        assert_eq!(flags(&s), [false, false, true]);
        assert_eq!(run(&mut s, "tools.smartDisable", json!({}))["on"], true);
        assert_eq!(flags(&s), [true; 3]);
        run(&mut s, "tools.smartDisable", json!({"on": false}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(flags(&s), [true; 3]);
        // Projects from before the switch load with it off.
        let old: EffectSlot = serde_json::from_value(json!({"enabled": true, "mix": 0.5})).unwrap();
        assert!(!old.smart_disable && s.inspect()["project"]["mixer"][2]["effects"][0]["smart_disable"] == true);
    }

    #[test]
    fn a_locked_track_takes_only_what_it_holds() {
        let mut s = Session::default();
        run(&mut s, "pattern.add", json!({}));
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "pattern": 0}));
        run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0, "pattern": 1}));
        assert_eq!(run(&mut s, "playlist.lockTracks", json!({})), json!({"locked": [0, 1]}));
        let locked = |s: &Session| s.project.tracks.iter().take(3).map(|t| t.locked).collect::<Vec<_>>();
        assert_eq!(locked(&s), [true, true, false], "an empty track stays free");
        assert_eq!(s.inspect()["project"]["tracks"][0]["locked"], true);

        // More of the same is welcome; anything else is turned away, however it arrives.
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 384, "pattern": 0}));
        run(&mut s, "playlist.addClip", json!({"track": 2, "start": 0, "pattern": 1}));
        let before = s.project.clone();
        for (id, p) in [
            ("playlist.addClip", json!({"track": 0, "start": 768, "pattern": 1})),
            ("playlist.setClip", json!({"clip": 1, "track": 0})),
            ("playlist.moveClips", json!({"clips": [1], "dtrack": -1})),
            ("playlist.moveClips", json!({"clips": [0, 1], "dtrack": 1})),
            // Its own copy of its pattern is a pattern the clip's track does not hold.
            ("playlist.makeUnique", json!({"clip": 0})),
        ] {
            let failure = s.execute(id, &p).expect_err(&format!("{id} {p} should fail"));
            assert!(failure.to_string().contains("locked to its content"), "{id} {p}: {failure}");
        }
        assert_eq!(s.project, before);
        // What finds its own track passes the locked ones over: the fourth is free, and now locked.
        run(&mut s, "playlist.track", json!({"track": 3, "locked": true}));
        let placed = run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "place": true}));
        assert_eq!(s.project.clips[placed["clip"].as_u64().unwrap() as usize].track, 4);
        // With every track locked there is none to find, and nothing is made.
        for track in 0..s.project.tracks.len() {
            run(&mut s, "playlist.track", json!({"track": track, "locked": true}));
        }
        assert!(s.execute("automation.add", &json!({"target": {"type": "tempo"}, "place": true})).is_err());
        while s.can_undo() && s.project != before {
            run(&mut s, "edit.undo", json!({}));
        }
        assert_eq!(s.project, before);
        // Within its track, onto a track holding the same pattern, or onto a free one, a clip moves as ever.
        run(&mut s, "playlist.setClip", json!({"clip": 1, "track": 1, "start": 96}));
        run(&mut s, "playlist.moveClips", json!({"clips": [0], "dstart": 96}));
        run(&mut s, "playlist.moveClips", json!({"clips": [3], "dtrack": -1}));
        run(&mut s, "playlist.setClip", json!({"clip": 3, "track": 5}));
        assert_eq!(s.project.clips.iter().map(|c| (c.track, c.start)).collect::<Vec<_>>(), [(0, 96), (1, 96), (0, 384), (5, 0)]);

        assert_eq!(run(&mut s, "playlist.unlockTracks", json!({})), json!({"locked": []}));
        assert_eq!(locked(&s), [false; 3]);
        run(&mut s, "playlist.setClip", json!({"clip": 1, "track": 0}));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(locked(&s), [true, true, false], "locking and unlocking are undo steps");
        // Tracks from before the lock load unlocked.
        assert!(!serde_json::from_value::<loopcraft_project::Track>(json!({"name": "Drums"})).unwrap().locked);
    }

    #[test]
    fn the_patterns_menu_asks_the_playlist_and_the_browser() {
        let mut s = Session::default();
        run(&mut s, "pattern.add", json!({}));
        for (start, pattern) in [(0, 0), (384, 1), (768, 0)] {
            run(&mut s, "playlist.addClip", json!({"start": start, "pattern": pattern}));
        }
        run(&mut s, "pattern.select", json!({"pattern": 0}));
        s.view.playlist = false;
        s.view.browser = false;
        let history = s.history().0.len();
        assert_eq!(run(&mut s, "pattern.selectInPlaylist", json!({})), json!({"clips": [0, 2]}));
        assert!(s.view.playlist && s.view.composer.select.take() == Some(vec![0, 2]));
        assert_eq!(run(&mut s, "pattern.selectInPlaylist", json!({"pattern": 1}))["clips"], json!([1]));
        assert_eq!(run(&mut s, "pattern.showInBrowser", json!({"pattern": 1})), json!({"pattern": 1}));
        assert!(s.view.browser && s.view.composer.browse.take() == Some(1));
        // Requests are not part of what `inspect` shows of the windows, nor edits.
        run(&mut s, "pattern.showInBrowser", json!({}));
        assert_eq!(s.inspect()["view"]["composer"], json!(State::default()));
        assert_eq!(s.history().0.len(), history);
        for id in ["pattern.selectInPlaylist", "pattern.showInBrowser"] {
            assert!(matches!(s.execute(id, &json!({"pattern": 9})), Err(Error::NotFound(_))), "{id}");
        }
    }
}
