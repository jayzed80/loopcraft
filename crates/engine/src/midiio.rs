//! MIDI files in and out of a project.
//!
//! **Import** (`file.importMidi`) turns each track or channel of a file into a channel with an
//! instrument of the General MIDI family its program names (or a SoundFont's preset), its notes
//! into patterns with clips that play them as the file does, the tempo map into the project tempo
//! and a tempo automation clip, the first time signature into the project's, markers into
//! playlist markers. The sustain pedal lengthens the notes held under it. A channel's first volume
//! (CC 7 times expression, CC 11) and pan (CC 10) are its settings, and its later changes become
//! automation clips of steps on them (expression and modulation start at rest and move where the
//! file moves them); so does modulation (CC 1), on the instrument's parameter it plainly moves (the
//! Wavetable's LFO depth, the String Ensemble's vibrato depth). The pitch wheel becomes a curve of
//! steps on the channel's pitch, in semitones of the bend range the file sets (registered parameter
//! 0; two semitones until it does). A channel's controllers on a track
//! without its notes go to the one part that plays it; a part that merges several MIDI channels
//! follows the controllers of the one that plays most of its notes. What a project has no place for (
//! modulation of the other instruments, pressure, other controllers, later program changes) is
//! counted in the answer's `dropped`, never passed over in silence.
//!
//! **Export** (`file.exportMidi`) writes the song (the playlist's pattern clips, as they play: a
//! clip plays the notes that start inside it, once; muted clips and tracks are left out), one
//! pattern, or one channel of a pattern (the score of a piano roll), a track per channel, with
//! the tempo map of the tempo automation, the time signature and the markers. In song mode it also
//! writes each channel's volume (CC 7), pan (CC 10), modulation (CC 1, for instruments with a
//! modulation parameter) and pitch (pitch bend, with RPN 0 bend range when beyond ±2 semitones)
//! automation curves, stopping at the song's end marker. `expand` writes what is heard instead of
//! what is written: arpeggios, echoes and layers played out, swing and the channel's time shift
//! applied, silent channels left out. Cut groups, mono and polyphony limits end sounds, not notes,
//! and are not written. Muted notes and slide notes are never written; a note's own pan and fine
//! pitch are dropped (a pan would be a controller for the whole MIDI channel, not for the note) and
//! counted.
//!
//! Songs and patterns use General MIDI percussion keys on channel 10 for drums. A piano-roll
//! score keeps each drum note at its written pitch on a pitched MIDI channel.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use loopcraft_audio::channel::{self, Event, Played, Tone};
use loopcraft_dsp::SoundFont;
use loopcraft_midi::{self as midi, What, cc};
use loopcraft_project::{
    AudioProps, AutoPoint, AutomationClip, BEAT_UNITS, Channel, Clip, ClipSource, CurveMode, MAX_POINTS, MAX_TICK, Marker, MarkerKind, Note, PITCH_RANGE, PPQ,
    Pattern, Plugin, PluginKind, Project, ROOT_KEY, STEP, Scale, TEMPO_RANGE, Target, drum, drum_machine, drum_pads, soundfont, strings, wavetable,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, describe_target, flag, free_track, index, missing, no_history, num, path_of, text, tick};
use crate::destination::Destination;
use crate::package::choice;
use crate::{Error, Result, Session, prefs};

/// The parameters of `file.importMidi` and `file.exportMidi`, which keep their places in the File
/// menu (the order of `commands::CORE`) and run [`import_midi`] and [`export_midi`].
pub(crate) const IMPORT_PARAMS: &str = "path, mode? (appendChannels|newProject|intoPattern), split? (byTrack|byChannel|single; by track unless the file is format 0), \
     patterns? (one|perBars(N)|byMarkers; `bars` gives N too), tempo? (take the file's tempo map; false for intoPattern unless given), quantize? (a grid in ticks), \
     soundfont? (path of an .sf2: every channel plays its preset of the file's program), \
     parts? (not for intoPattern: the places of the parts brought in, as view.midiImport lists them, from 0; all when omitted), tick? (where it lands), track? (the playlist track of its clips), \
     intoPattern: channel?, pattern?, part? (one track or channel of the file; all of them merged when omitted), channels? (the MIDI channels 1 to 16 whose notes are taken; all when omitted). Answers channels, patterns, notes, bpm, dropped, warnings";

pub(crate) const EXPORT_PARAMS: &str = "path, what? (song|pattern|channel; channel is the piano roll's score, one channel of the selected pattern; `mode` says the same), channel? (for channel: the selected one when omitted), split? (byChannel|single: one track for all), expand? (true writes what is heard: arpeggios, echoes, layers, swing)";

pub const COMMANDS: &[Command] = &[
    no_history(cmd("file.midiInfo", "MIDI file summary", "", "", "path: answers summary, tracks, notes, seconds, bpm, signature, warnings", |s, p| {
        let path = path_of(p)?;
        Ok(info(&load(s, path)?, path))
    })),
    cmd(
        "view.midiImport",
        "MIDI import options",
        "",
        "",
        "path?, open? (false closes), choose? (true imports at once a file that holds one part, of one MIDI channel for intoPattern) and the options of file.importMidi: opens the import dialog on them",
        dialog,
    ),
];

/// The largest file read: far more than any piece of music, far less than memory.
const MAX_FILE: u64 = 64 << 20;
/// The most notes one import brings in; the rest is counted as dropped.
const MAX_NOTES: usize = 500_000;
/// The most channels one import makes.
const MAX_PARTS: usize = 256;
/// The most stretches a file is cut into for patterns.
const MAX_SLICES: usize = 1024;
/// The most markers one import adds.
const MAX_MARKERS: usize = 256;
const MAX_NAME: usize = 64;
/// How far apart a bending tempo curve is read for the file's tempo map, in ticks; how many
/// readings one clip gets at most; and the change in BPM that is worth a tempo event.
const TEMPO_GRID: u32 = 12;
const MAX_TEMPO_READINGS: u32 = 1 << 15;
pub const TEMPO_TOLERANCE: f64 = 0.05;
/// How far apart a bending controller or pitch curve is read for the file, in ticks; how many
/// readings one clip gets at most; and the null registered parameter number that closes RPN entry.
const CONTROLLER_GRID: u32 = 6;
const MAX_CONTROLLER_READINGS: u32 = 1 << 14;
const RPN_NULL: u8 = 127;

/// What the file becomes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// A project of its own, in song mode.
    NewProject,
    /// New channels, patterns and clips in the open project.
    #[default]
    AppendChannels,
    /// Notes for one channel of a pattern that is there.
    IntoPattern,
}

/// What becomes a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Split {
    ByTrack,
    ByChannel,
    Single,
}

/// How the notes are cut into patterns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Patterns {
    #[default]
    One,
    /// A pattern every [`ImportOptions::bars`] bars; stretches that hold the same notes share one.
    PerBars,
    /// A pattern from each marker to the next.
    ByMarkers,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportOptions {
    pub mode: Mode,
    /// By track when not given, by channel for a format 0 file (which is one track).
    pub split: Option<Split>,
    pub patterns: Patterns,
    pub bars: u32,
    /// Whether the file's tempo map becomes the project's: yes unless the notes go into a pattern.
    /// A file with no tempo event leaves a project it is added to at its own tempo (and gives a new one 120).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tempo: Option<bool>,
    /// The grid note starts are moved to, in ticks; 0 leaves them.
    pub quantize: u32,
    pub soundfont: String,
    /// Where the file's start lands, and the playlist track its clips go to (a free one when not given).
    pub tick: u32,
    pub track: Option<usize>,
    /// [`Mode::IntoPattern`]: the channel and pattern (the selected ones when not given) and the
    /// one part of the file that is taken (all of them otherwise).
    pub channel: Option<usize>,
    pub pattern: Option<usize>,
    pub part: Option<usize>,
    /// [`Mode::NewProject`] and [`Mode::AppendChannels`]: the parts brought in, by their places in
    /// the dialog's list (sorted, each once); all of them when not given.
    pub parts: Option<Vec<usize>>,
    /// [`Mode::IntoPattern`]: the MIDI channels (1 to 16) of the file whose notes are taken, before
    /// any are merged: all of them unless chosen.
    pub channels: Vec<u8>,
    /// The channel by its id, over `channel`: it stays the channel a file was dropped on however
    /// the rack is reordered while the dialog is open, and the import fails once it is gone.
    pub channel_id: Option<u32>,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions {
            mode: Mode::default(),
            split: None,
            patterns: Patterns::default(),
            bars: 4,
            tempo: None,
            quantize: 0,
            soundfont: String::new(),
            tick: 0,
            track: None,
            channel: None,
            pattern: None,
            part: None,
            parts: None,
            channels: (1..=16).collect(),
            channel_id: None,
        }
    }
}

impl ImportOptions {
    /// These options with the ones in a command's parameters laid over them.
    fn with(mut self, p: &Value) -> Result<Self> {
        let place = |key: &str, default: Option<usize>| match p.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(_) => index(p, key, 0).map(Some),
        };
        self.mode = choice(p, "mode", self.mode)?;
        self.split = choice(p, "split", self.split)?;
        self.bars = num(p, "bars").map_or(self.bars, |bars| bars as u32);
        // `perBars(4)` carries its count; `perBars` goes by `bars`.
        if let Some(patterns) = text(p, "patterns") {
            let count = patterns.strip_prefix("perBars").map(|rest| rest.trim_start_matches(['(', ':']).trim_end_matches(')'));
            (self.patterns, self.bars) = match (patterns, count) {
                ("one", _) => (Patterns::One, self.bars),
                ("byMarkers", _) => (Patterns::ByMarkers, self.bars),
                (_, Some("")) => (Patterns::PerBars, self.bars),
                (_, Some(bars)) => (Patterns::PerBars, bars.parse().map_err(|_| Error::BadParam(format!("'patterns': '{patterns}' names no number of bars")))?),
                _ => return Err(Error::BadParam(format!("'patterns' is one, perBars(N) or byMarkers, not '{patterns}'"))),
            };
        }
        self.bars = self.bars.clamp(1, loopcraft_project::MAX_PATTERN_BARS);
        self.tempo = flag(p, "tempo")?.or(self.tempo);
        self.quantize = num(p, "quantize").map_or(self.quantize, |grid| grid.clamp(0.0, f64::from(PPQ * 16)) as u32);
        if let Some(font) = text(p, "soundfont") {
            self.soundfont = font.to_string();
        }
        self.tick = tick(p, "tick").unwrap_or(self.tick);
        (self.track, self.channel, self.pattern, self.part) =
            (place("track", self.track)?, place("channel", self.channel)?, place("pattern", self.pattern)?, place("part", self.part)?);
        match p.get("channels") {
            None => {}
            Some(Value::Null) => self.channels = ImportOptions::default().channels,
            Some(list) => {
                let bad = || Error::BadParam("'channels' must be a list of MIDI channels, 1 to 16".into());
                let list = list.as_array().ok_or_else(bad)?;
                let mut channels =
                    list.iter().map(|c| c.as_u64().filter(|c| (1..=16).contains(c)).map(|c| c as u8).ok_or_else(bad)).collect::<Result<Vec<u8>>>()?;
                channels.sort_unstable();
                channels.dedup();
                self.channels = channels;
            }
        }
        match p.get("parts") {
            None => {}
            Some(Value::Null) => self.parts = None,
            Some(list) => {
                let bad = || Error::BadParam("'parts' must be a list of the places of parts in the file, from 0".into());
                let list = list.as_array().ok_or_else(bad)?;
                let mut parts = list.iter().map(|at| at.as_u64().and_then(|at| usize::try_from(at).ok()).ok_or_else(bad)).collect::<Result<Vec<usize>>>()?;
                parts.sort_unstable();
                parts.dedup();
                self.parts = Some(parts);
            }
        }
        self.channel_id = match p.get("channel_id") {
            None => self.channel_id,
            Some(Value::Null) => None,
            Some(id) => Some(id.as_u64().and_then(|id| u32::try_from(id).ok()).ok_or_else(|| Error::BadParam("'channel_id' must be a channel's id".into()))?),
        };
        Ok(self)
    }

    /// The chosen MIDI channels as bits, the first channel lowest: every channel unless the notes go into a pattern.
    fn chosen(&self) -> u16 {
        match self.mode {
            Mode::IntoPattern => self.channels.iter().fold(0, |bits, c| bits | 1u16.checked_shl(u32::from(c.saturating_sub(1))).unwrap_or(0)),
            _ => u16::MAX,
        }
    }
}

/// The import dialog: the file it is open on, the options set so far, and what the file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dialog {
    pub path: String,
    pub options: ImportOptions,
    /// Tracks, notes, length and tempo in one line.
    pub summary: String,
    /// The names of the parts the file splits into under the options.
    pub parts: Vec<String>,
}

/// What an import or an export left out, by kind, and what else is worth a word.
#[derive(Default)]
struct Report {
    dropped: BTreeMap<&'static str, usize>,
    warnings: Vec<String>,
}

impl Report {
    fn lost(&mut self, what: &'static str, count: usize) {
        if count > 0 {
            *self.dropped.entry(what).or_default() += count;
        }
    }

    fn warn(&mut self, what: String) {
        self.warnings.push(what);
    }

    /// Lays the report into a command's answer.
    fn onto(self, mut answer: Value) -> Value {
        answer["dropped"] = json!(self.dropped);
        answer["warnings"] = json!(self.warnings);
        answer
    }
}

// ---- instruments ----

/// The built-in synth nearest to each General MIDI family of eight programs: piano, chromatic
/// percussion, organ, guitar, bass, strings, ensemble, brass, reed, pipe, synth lead, synth pad,
/// synth effects, ethnic, percussive, sound effects.
const FAMILIES: [PluginKind; 16] = [
    PluginKind::Pluck,
    PluginKind::Fm,
    PluginKind::Additive,
    PluginKind::Pluck,
    PluginKind::BassLine,
    PluginKind::Strings,
    PluginKind::Strings,
    PluginKind::SuperSaw,
    PluginKind::TripleOsc,
    PluginKind::TripleOsc,
    PluginKind::TripleOsc,
    PluginKind::SuperSaw,
    PluginKind::Wavetable,
    PluginKind::Pluck,
    PluginKind::Fm,
    PluginKind::Wavetable,
];

/// The instrument that plays General MIDI program `program` (0..=127).
pub fn instrument(program: u8) -> PluginKind {
    match program {
        // The electric pianos ring like FM; pizzicato strings and the harp are plucked.
        4 | 5 => PluginKind::Fm,
        45 | 46 => PluginKind::Pluck,
        _ => FAMILIES.get(usize::from(program / 8)).copied().unwrap_or(PluginKind::TripleOsc),
    }
}

/// A program of the family [`instrument`] reads as `kind`, so that a file written here comes back
/// on the same synths; none for an instrument no family stands for.
fn program_of(kind: PluginKind) -> Option<u8> {
    Some(match kind {
        PluginKind::Fm => 4,
        PluginKind::Additive => 16,
        PluginKind::Pluck => 24,
        PluginKind::BassLine => 38,
        PluginKind::Strings => 48,
        PluginKind::TripleOsc => 80,
        PluginKind::SuperSaw => 90,
        PluginKind::Wavetable => 96,
        _ => return None,
    })
}

/// The General MIDI percussion keys of the Drum Machine's pieces, in the order of
/// [`drum_machine::PIECES`], and of the Drum Synth's kinds.
const KIT_KEYS: [u8; drum_machine::PIECES.len()] = [36, 38, 42, 46, 39, 41, 45, 48, 37, 56, 49];
const DRUM_KEYS: [u8; 9] = [36, 38, 39, 42, 46, 45, 37, 56, 49];

/// The Drum Machine piece nearest to a General MIDI percussion key; none for a sound it has
/// nothing like.
fn kit_piece(key: u8) -> Option<u8> {
    Some(match key {
        35 | 36 => 0,
        38 | 40 => 1,
        // Closed and pedal hat, and what shakes: tambourine, cabasa, maracas, the muted triangle.
        42 | 44 | 54 | 69 | 70 | 80 => 2,
        46 | 81 => 3,
        39 => 4,
        // Toms, low to high, with the congas, bongos and timbales among them.
        41 | 43 | 64 => 5,
        45 | 47 | 61 | 63 | 66 => 6,
        48 | 50 | 60 | 62 | 65 => 7,
        // Side stick, claves and wood blocks.
        37 | 75..=77 => 8,
        56 | 67 | 68 => 9,
        49 | 51..=53 | 55 | 57 | 59 => 10,
        _ => return None,
    })
}

fn is_drums(kind: PluginKind) -> bool {
    matches!(kind, PluginKind::DrumMachine | PluginKind::DrumSynth | PluginKind::DrumPads)
}

/// The key a note of `plugin` is in a file: a drum's General MIDI percussion key (the pads of a
/// kit from the first of them up), any other instrument's own.
fn file_key(plugin: &Plugin, key: u8) -> u8 {
    let piece = (i32::from(key) - i32::from(ROOT_KEY)).rem_euclid(KIT_KEYS.len() as i32) as usize;
    match plugin.kind {
        PluginKind::DrumMachine => KIT_KEYS.get(piece).copied().unwrap_or(key),
        PluginKind::DrumSynth => DRUM_KEYS.get(plugin.get(drum::KIND) as usize).copied().unwrap_or(DRUM_KEYS[0]),
        PluginKind::DrumPads => (i32::from(key) - i32::from(ROOT_KEY) + 36).clamp(0, 127) as u8,
        _ => key,
    }
}

/// The MIDI channel (from 0) channel `index` is written on: drums on the tenth, the others on
/// the fifteen that are left, in turn.
pub(crate) fn midi_channel(project: &Project, index: usize) -> u8 {
    const MELODIC: [u8; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15];
    let melodic = |c: &&Channel| !is_drums(c.plugin.kind);
    match project.channels.get(index).filter(melodic) {
        Some(_) => MELODIC.get(project.channels.iter().take(index).filter(melodic).count() % MELODIC.len()).copied().unwrap_or(0),
        None => midi::DRUMS,
    }
}

/// Whether the project has more melodic channels than a file has MIDI channels for them.
pub(crate) fn shares_midi_channels(project: &Project) -> bool {
    project.channels.iter().filter(|c| !is_drums(c.plugin.kind)).count() > 15
}

// ---- reading ----

fn stem(path: &str) -> String {
    Path::new(path).file_stem().and_then(|name| name.to_str()).unwrap_or("MIDI").chars().take(MAX_NAME - 16).collect()
}

/// The file at `path`, its ticks counted as the project's.
fn load(s: &Session, path: &str) -> Result<midi::Smf> {
    project_midi(path, &read_midi_bytes(s, path)?)
}

fn project_midi(path: &str, bytes: &[u8]) -> Result<midi::Smf> {
    Ok(in_order(path, bytes)?.0)
}

/// The file at `path`, its ticks counted as the project's, and the file's own tick of each of
/// each track's changes: changes at two of its ticks may meet at one of the project's.
fn load_in_order(s: &Session, path: &str) -> Result<(midi::Smf, Vec<Vec<u32>>)> {
    in_order(path, &read_midi_bytes(s, path)?)
}

fn in_order(path: &str, bytes: &[u8]) -> Result<(midi::Smf, Vec<Vec<u32>>)> {
    let mut smf = midi::read(bytes).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    // The reader passes ticks through 960 PPQ, which merges ticks of a finer file, and only the
    // pitch-wheel events (see [`is_wheel`]) are ordered by the file's own ticks. Both readers read
    // every one of those, in the file's order (track by track, each track in its own order), and
    // nothing else is one: so each MIDI channel's wheel events in the reader pair one to one with
    // the exact reader's, whatever other events (polyphonic aftertouch, which only the reader
    // keeps, as a stand-in) or tracks either has. A channel whose two lists differ (a file
    // damaged or past the readers' limits) keeps the reader's rounded ticks.
    let mut order: Vec<Vec<u32>> = smf.tracks.iter().map(|t| t.changes.iter().map(|c| c.tick).collect()).collect();
    // A signature after the file's start stays after the project's, as a change, however close.
    let mut late: Vec<bool> = smf.time_signatures.iter().map(|s| s.tick > 0).collect();
    if let Ok(exact) = midi::read_legacy(bytes) {
        if exact.time_signatures.len() == late.len() {
            // Rounding keeps ticks in order, so signatures that meet at one rounded tick take the
            // same places in both lists, in the file's track order here and in its tick order
            // there: the exact reader's order stands for them.
            let mut at = 0;
            for group in smf.time_signatures.chunk_by_mut(|a, b| a.tick == b.tick) {
                let (from, to) = (at, at + group.len());
                at = to;
                let (Some(theirs), Some(late)) = (exact.time_signatures.get(from..to), late.get_mut(from..to)) else { break };
                let meters = |list: &[midi::TimeSignature]| {
                    let mut meters: Vec<_> = list.iter().map(|s| (s.beats, s.unit)).collect();
                    meters.sort_unstable();
                    meters
                };
                if meters(group) == meters(theirs) {
                    for ((ours, theirs), late) in group.iter_mut().zip(theirs).zip(late) {
                        (ours.beats, ours.unit, *late) = (theirs.beats, theirs.unit, theirs.tick > 0);
                    }
                }
            }
        }
        let wheel = |smf: &midi::Smf, channel: u8| -> Vec<(usize, usize, What, i16, u32)> {
            let changes = smf.tracks.iter().enumerate().flat_map(|(t, track)| track.changes.iter().enumerate().map(move |(i, c)| (t, i, c)));
            changes.filter(|(_, _, c)| c.channel & 15 == channel && is_wheel(c.what)).map(|(t, i, c)| (t, i, c.what, c.value, c.tick)).collect()
        };
        for channel in 0..16 {
            let (ours, theirs) = (wheel(&smf, channel), wheel(&exact, channel));
            let same = ours.len() == theirs.len() && ours.iter().zip(&theirs).all(|(a, b)| (a.2, a.3) == (b.2, b.3));
            if same {
                for (a, b) in ours.iter().zip(&theirs) {
                    if let Some(tick) = order.get_mut(a.0).and_then(|ticks| ticks.get_mut(a.1)) {
                        *tick = b.4;
                    }
                }
            }
        }
    }
    smf.rescale(PPQ as u16);
    for (signature, late) in smf.time_signatures.iter_mut().zip(late) {
        if late {
            signature.tick = signature.tick.max(1);
        }
    }
    smf.time_signatures.sort_by_key(|s| s.tick);
    Ok((smf, order))
}

/// Whether a change is a pitch-wheel event: a move, or a parameter choice or data entry (which
/// set the bend range).
fn is_wheel(what: What) -> bool {
    matches!(what, What::Bend | What::Control(RPN | RPN_FINE | NRPN | NRPN_FINE | DATA_ENTRY | DATA_ENTRY_FINE | RESET_ALL))
}

fn read_midi_bytes(s: &Session, path: &str) -> Result<Vec<u8>> {
    s.may_read(path)?;
    let failed = |e: &dyn std::fmt::Display| Error::Io(format!("{path}: {e}"));
    if std::fs::metadata(path).map_err(|e| failed(&e))?.len() > MAX_FILE {
        return Err(failed(&format!("a MIDI file of more than {} MB is not read", MAX_FILE >> 20)));
    }
    s.read_file(path)
}

/// When a tick of the file plays, in seconds from its start, by its tempo map.
fn clock(smf: &midi::Smf) -> impl Fn(u32) -> f64 {
    let per_tick = move |bpm: f64| 60.0 / (bpm.max(1e-3) * f64::from(smf.ppq));
    // (tick, seconds there, BPM from there on) at each tempo change.
    let mut marks = vec![(0u32, 0.0f64, 120.0f64)];
    for t in &smf.tempos {
        let (at, secs, bpm) = marks.last().copied().unwrap_or((0, 0.0, 120.0));
        let tick = t.tick.max(at);
        marks.push((tick, secs + f64::from(tick - at) * per_tick(bpm), t.bpm));
    }
    move |tick| {
        let i = marks.partition_point(|m| m.0 <= tick).saturating_sub(1);
        marks.get(i).map_or(0.0, |&(at, secs, bpm)| secs + f64::from(tick.saturating_sub(at)) * per_tick(bpm))
    }
}

/// How long the file plays, by its tempo map.
fn seconds(smf: &midi::Smf) -> f64 {
    clock(smf)(smf.ticks)
}

/// The sample rate of a MIDI file's preview: enough for its plain tone.
const PREVIEW_RATE: u32 = 32_000;
/// The most of a MIDI file a preview plays, the most notes it sounds, and the longest one note
/// rings (the tone has died away by then), so that a huge file costs a bounded moment and memory.
const PREVIEW_SECONDS: f64 = 300.0;
const PREVIEW_NOTES: usize = 20_000;
const PREVIEW_RING: f64 = 1.0;
/// The fade in and out of each note of the preview tone.
const PREVIEW_ATTACK: f64 = 0.005;
const PREVIEW_RELEASE: f64 = 0.05;

/// The notes of the MIDI file at `path` played at its timing by a plain, soft tone (no channel,
/// no instrument, nothing in the project), and what the file holds as `file.midiInfo` says it.
pub(crate) fn preview(s: &Session, path: &str) -> Result<(loopcraft_dsp::AudioBuffer, Value)> {
    // The import reader normalizes through 960 PPQ. Audition the original event ticks.
    let bytes = read_midi_bytes(s, path)?;
    let mut result = info(&project_midi(path, &bytes)?, path);
    let source = midi::read_legacy(&bytes).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    let (audio, limits) = render_preview(&source);
    let mut warnings = source.warnings;
    if !limits.is_empty() {
        let notice = limits.join(", ");
        result["summary"] = json!(format!("{notice} · Partial preview · {}", result["summary"].as_str().unwrap_or_default()));
        warnings.insert(0, notice);
    }
    result["warnings"] = json!(warnings);
    Ok((audio, result))
}

fn render_preview(smf: &midi::Smf) -> (loopcraft_dsp::AudioBuffer, Vec<String>) {
    let time = clock(smf);
    let mut notes: Vec<_> = smf.tracks.iter().flat_map(|t| &t.notes).collect();
    notes.sort_by_key(|n| n.start);
    let mut limits = Vec::new();
    if notes.len() > PREVIEW_NOTES {
        limits.push(format!("first {PREVIEW_NOTES} notes"));
        notes.truncate(PREVIEW_NOTES);
    }
    let mut time_limited = false;
    let mut ring_limited = false;
    let rate = f64::from(PREVIEW_RATE);
    let length = time(smf.ticks).min(PREVIEW_SECONDS) + PREVIEW_RELEASE;
    let mut out = vec![0.0f32; (length * rate) as usize];
    for n in notes {
        let from = time(n.start);
        if from >= PREVIEW_SECONDS {
            time_limited = true;
            break;
        }
        let duration = time(n.start.saturating_add(n.len)) - from;
        ring_limited |= duration > PREVIEW_RING;
        let held = duration.clamp(PREVIEW_ATTACK, PREVIEW_RING);
        time_limited |= from + held > PREVIEW_SECONDS;
        let hz = f64::from(loopcraft_dsp::note_hz(f32::from(n.key & 127)));
        let w = std::f64::consts::TAU * hz;
        let harmonic = if 2.0 * hz < rate / 2.0 { 0.3 } else { 0.0 };
        let gain = f64::from(n.vel.clamp(1, 127)) / 127.0 * 0.25;
        let first = (from * rate) as usize;
        for (i, x) in out.iter_mut().skip(first).take(((held + PREVIEW_RELEASE) * rate) as usize).enumerate() {
            let t = i as f64 / rate;
            let envelope = (t / PREVIEW_ATTACK).min(1.0) * ((held + PREVIEW_RELEASE - t) / PREVIEW_RELEASE).clamp(0.0, 1.0) * (-3.0 * t).exp();
            *x += (gain * envelope * ((w * t).sin() + harmonic * (2.0 * w * t).sin())) as f32;
        }
    }
    // Many notes at once are turned down together, never clipped.
    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak > 0.9 {
        out.iter_mut().for_each(|x| *x *= 0.9 / peak);
    }
    if time_limited {
        limits.push(format!("first {PREVIEW_SECONDS} seconds"));
    }
    if ring_limited {
        limits.push(format!("{PREVIEW_RING} s hold limit"));
    }
    (loopcraft_dsp::AudioBuffer { sample_rate: PREVIEW_RATE, channels: vec![out] }, limits)
}

/// The signature the file starts in: 4/4 unless it sets one at its start.
fn signature(smf: &midi::Smf) -> (u32, u32) {
    // A file without a signature at its start is in 4/4 there.
    smf.time_signatures.first().filter(|s| s.tick == 0).map_or((4, 4), |s| (u32::from(s.beats), s.unit))
}

/// What a file holds, for the browser, the import dialog and agents.
fn info(smf: &midi::Smf, path: &str) -> Value {
    let tracks: Vec<Value> = (smf.tracks.iter())
        .map(|t| {
            let mut channels: Vec<u8> = t.notes.iter().map(|n| n.channel + 1).collect();
            channels.sort_unstable();
            channels.dedup();
            json!({"name": t.name, "notes": t.notes.len(), "channels": channels})
        })
        .collect();
    let notes: usize = smf.tracks.iter().map(|t| t.notes.len()).sum();
    let (secs, (beats, unit)) = (seconds(smf), signature(smf));
    let plural = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let tempo =
        if smf.tempos.len() > 1 { format!("{:.0} BPM, {}", smf.tempo(), plural(smf.tempos.len() - 1, "change")) } else { format!("{:.0} BPM", smf.tempo()) };
    let name = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
    let summary = format!(
        "{name} · {} · {} · {}:{:02} · {tempo} · {beats}/{unit}",
        plural(tracks.len(), "track"),
        plural(notes, "note"),
        (secs / 60.0) as u64,
        (secs % 60.0) as u64
    );
    json!({
        "summary": summary, "format": smf.format, "tracks": tracks, "notes": notes, "ticks": smf.ticks, "seconds": secs, "bpm": smf.tempo(),
        "tempo_changes": smf.tempos.len().saturating_sub(1), "signature": format!("{beats}/{unit}"), "markers": smf.markers.len(), "warnings": smf.warnings,
    })
}

/// What one MIDI channel of a track is set to, and where its sustain pedal is down.
#[derive(Default)]
struct Setup {
    program: Option<u8>,
    bank: Option<u8>,
    /// (tick, controller, value) of every volume (CC 7), pan (CC 10), expression (CC 11) and
    /// modulation (CC 1) change, in order.
    controls: Vec<Control>,
    /// (down, up), in order.
    pedal: Vec<(u32, u32)>,
    down: Option<u32>,
    /// (tick, the file's own tick, what) of every pitch-wheel move, parameter choice and data
    /// entry, in the track's order. (Which parameter data entry sets is read once the tracks of
    /// a channel are merged: a track may choose it for another track's data entry.)
    wheel: Vec<WheelEvent>,
}

/// A pitch-wheel event: where the wheel is (-8192..=8191, 0 at rest), or a parameter number or
/// data entry control change (CC 6, 38, 98 to 101) and its value.
#[derive(Clone, Copy)]
enum Wheel {
    Bend(i16),
    Control(u8, u8),
}

/// (tick, the file's own tick, what) of a pitch-wheel event.
type WheelEvent = (u32, u32, Wheel);

/// The bend range a channel has until a file sets one (General MIDI's default): (semitones, cents).
const DEFAULT_BEND_RANGE: (u8, u8) = (2, 0);

/// Registered and non-registered parameter numbers and data entry (MIDI 1.0's control changes 6,
/// 38, 98 to 101).
const DATA_ENTRY: u8 = 6;
const DATA_ENTRY_FINE: u8 = 38;
const NRPN_FINE: u8 = 98;
const NRPN: u8 = 99;
const RPN_FINE: u8 = 100;
const RPN: u8 = 101;
/// Reset All Controllers (CC 121): among other things, it centres the wheel and chooses no parameter.
const RESET_ALL: u8 = 121;

/// Where the wheel `events` of a channel (in the file's order) bend its pitch, in semitones: from
/// 0 at the start, a point wherever the bend changes (at one tick, the last stands); how many
/// wheel moves there were; and how many data entries set something other than the bend range
/// (registered parameter 0, chosen by CC 101 and CC 100). A move bends down to its range at -8192
/// and up to it at 8191; CC 6 sets the range's semitones (and no cents), CC 38 its cents.
fn bends(events: &[WheelEvent]) -> (Vec<(u32, f32)>, usize, usize) {
    let (mut range, mut wheel, mut moves, mut lost) = (DEFAULT_BEND_RANGE, 0i16, 0, 0);
    let mut chosen: (Option<u8>, Option<u8>) = (None, None);
    let mut curve = vec![(0, 0.0)];
    for &(tick, _, event) in events {
        match event {
            Wheel::Bend(value) => {
                wheel = value.clamp(-8192, 8191);
                moves += 1;
            }
            Wheel::Control(RPN, value) => chosen.0 = Some(value),
            Wheel::Control(RPN_FINE, value) => chosen.1 = Some(value),
            Wheel::Control(n @ (DATA_ENTRY | DATA_ENTRY_FINE), value) if chosen == (Some(0), Some(0)) => {
                range = if n == DATA_ENTRY { (value, 0) } else { (range.0, value) };
            }
            Wheel::Control(DATA_ENTRY | DATA_ENTRY_FINE, _) => lost += 1,
            Wheel::Control(RESET_ALL, _) => (wheel, chosen) = (0, (None, None)),
            Wheel::Control(_, _) => chosen = (None, None),
        }
        let range = f32::from(range.0) + f32::from(range.1.min(99)) / 100.0;
        let full = if wheel < 0 { 8192.0 } else { 8191.0 };
        let semitones = (f32::from(wheel) / full * range).clamp(-PITCH_RANGE, PITCH_RANGE);
        let tick = tick.min(MAX_TICK);
        if curve.last().is_some_and(|last| last.0 == tick) {
            curve.pop();
        }
        if curve.last().is_none_or(|last| last.1 != semitones) {
            curve.push((tick, semitones));
        }
    }
    (curve, moves, lost)
}

/// A controller change: (tick, controller, value).
type Control = (u32, u8, u8);

/// The controllers that become curves, by their place in a [`State`] (and bit of a mask).
const CONTROLLERS: [u8; 4] = [cc::MODULATION, cc::VOLUME, cc::PAN, cc::EXPRESSION];
const ALL: u8 = 0b1111;
/// The modulation wheel's bit.
const WHEEL: u8 = 1;

fn slot(n: u8) -> Option<usize> {
    CONTROLLERS.iter().position(|c| *c == n)
}

/// What each of [`CONTROLLERS`] is set to, if anything.
type State = [Option<u8>; 4];

/// Where controller changes come from: (the sequence, which is 0 but in a file of independent
/// sequences, format 2; the MIDI channel).
type Stream = (usize, usize);

/// The last setting of each controller (its tick and value), if any.
type Settled = [Option<(u32, u8)>; 4];

/// What one track sets a channel to up to the channel's first note: the last of each controller,
/// and how many changes of each it makes.
struct Setting {
    track: usize,
    last: Settled,
    counts: [usize; 4],
}

/// The controllers of [`Lane`]s: volume (CC 7 times the expression, CC 11), pan (CC 10) and the
/// modulation wheel (CC 1).
const LANES: [&[u8]; 3] = [&[cc::VOLUME, cc::EXPRESSION], &[cc::PAN], &[cc::MODULATION]];
const VOLUME: usize = 0;
const PAN: usize = 1;
const MODULATION: usize = 2;

/// Where a curve changes in a channel's playing, made once for every part that follows the
/// channel. Until the playing has set every controller of the curve (`head`), a part's own start
/// holds for the ones it has not: there, at each tick where the playing changes what it says, what
/// it has set each controller to by then. Only one of the volume curve's two controllers moves
/// there, and the other scales it: a part hears each of those changes, or (scaled by nothing)
/// none. From then on (`tail`) the curve is the same for every part: its level, wherever it
/// changes (where the controllers move but the level stays, as when the expression moves while the
/// volume is down, there is no point).
#[derive(Default)]
struct Lane {
    head: Vec<(u32, State)>,
    tail: Vec<(u32, f32)>,
}

/// The level of lane `lane` when its controllers say `s` (none: at rest, the volume at `rest`):
/// the volume (CC 7 times the expression, CC 11), the pan (CC 10, in -1..1) or the modulation
/// wheel (CC 1, in 0..1).
fn heard(lane: usize, s: &State, rest: f32) -> f32 {
    let value = |n: u8| slot(n).and_then(|i| s.get(i).copied().flatten());
    let level = |value: Option<u8>, none: f32| value.map_or(none, |v| f32::from(v) / 127.0);
    match lane {
        VOLUME => level(value(cc::VOLUME), rest) * level(value(cc::EXPRESSION), 1.0),
        PAN => value(cc::PAN).map_or(0.0, |v| ((f32::from(v) - 64.0) / 63.0).clamp(-1.0, 1.0)),
        _ => level(value(cc::MODULATION), 0.0),
    }
}

/// Where the controllers `ccs` of `play` change what they say: at each tick (the last of the
/// changes at one tick stands), what they are set to by then, where that differs from before (a
/// change that sets a controller to what it already is moves nothing).
fn states<'a>(play: &'a [Control], ccs: &'a [u8]) -> impl Iterator<Item = (u32, State)> + 'a {
    let mut changes = play.iter().filter(|c| ccs.contains(&c.1)).peekable();
    let (mut running, mut said): (State, State) = ([None; 4], [None; 4]);
    std::iter::from_fn(move || {
        while let Some(&(tick, n, value)) = changes.next() {
            if let Some(at) = slot(n).and_then(|i| running.get_mut(i)) {
                *at = Some(value);
            }
            let tick = tick.min(MAX_TICK);
            if changes.peek().is_some_and(|next| next.0.min(MAX_TICK) == tick) || running == said {
                continue;
            }
            said = running;
            return Some((tick, running));
        }
        None
    })
}

impl Lane {
    fn of(play: &[Control], lane: usize, rest: f32) -> Lane {
        let ccs = LANES.get(lane).copied().unwrap_or_default();
        let all_set = |s: &State| ccs.iter().filter_map(|n| slot(*n)).all(|i| s.get(i).copied().flatten().is_some());
        let (mut head, mut tail): (Vec<(u32, State)>, Vec<(u32, f32)>) = (Vec::new(), Vec::new());
        for (tick, s) in states(play, ccs) {
            if !tail.is_empty() || all_set(&s) {
                let level = heard(lane, &s, rest);
                if tail.last().is_none_or(|last: &(u32, f32)| last.1 != level) {
                    tail.push((tick, level));
                }
            } else {
                head.push((tick, s));
            }
        }
        Lane { head, tail }
    }
}

/// The controllers of one MIDI channel (of one sequence). What a track sets up to the channel's
/// first note (on any track) is its settings: files give each of the tracks that share a channel
/// its own. The changes after that, of every track, are the channel's playing, which moves every
/// part that follows the channel where it moves.
#[derive(Default)]
struct Feed {
    settings: Vec<Setting>,
    /// In order of time (at one tick, in the order of the tracks), until [`Feed::prepare`] makes
    /// what the parts need of it.
    play: Vec<Control>,
    /// How many changes of each controller the playing has, and its lanes.
    play_counts: [usize; 4],
    lanes: [Lane; 3],
    /// A channel's volume at rest.
    rest: f32,
    /// The last setting of each controller of all the tracks.
    all: Settled,
    /// The first channel whose playing is the same as this one's.
    class: Stream,
    /// The pitch-wheel events of every track, in the file's order of time (at one of its ticks, in
    /// the order of the tracks), until [`Feed::prepare`] makes the bend of them: in semitones, from
    /// 0 at the start ([`bends`]); how many wheel moves it has; and how many data entries set no
    /// bend range.
    wheel: Vec<WheelEvent>,
    bend: Vec<(u32, f32)>,
    moves: usize,
    entries_lost: usize,
}

/// The later of two settings (at one tick, `b`, of a later track).
fn later(a: Option<(u32, u8)>, b: Option<(u32, u8)>) -> Option<(u32, u8)> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b.0 >= a.0 { b } else { a }),
        _ => a.or(b),
    }
}

impl Feed {
    /// Adds the settings of track `track`.
    fn set(&mut self, track: usize, events: &[Control]) {
        let (mut last, mut counts): (Settled, [usize; 4]) = ([None; 4], [0; 4]);
        for &(tick, n, value) in events {
            if let Some(i) = slot(n) {
                last.get_mut(i).into_iter().for_each(|at| *at = later(*at, Some((tick, value))));
                counts.get_mut(i).into_iter().for_each(|count| *count += 1);
            }
        }
        self.all = std::array::from_fn(|i| later(self.all.get(i).copied().flatten(), last.get(i).copied().flatten()));
        self.settings.push(Setting { track, last, counts });
    }

    /// Makes the counts and the lanes of the playing, which is let go.
    fn prepare(&mut self) {
        for &(_, n, _) in &self.play {
            if let Some(i) = slot(n) {
                self.play_counts.get_mut(i).into_iter().for_each(|count| *count += 1);
            }
        }
        self.rest = Channel::default().volume;
        self.lanes = std::array::from_fn(|lane| Lane::of(&self.play, lane, self.rest));
        self.play = Vec::new();
        (self.bend, self.moves, self.entries_lost) = bends(&std::mem::take(&mut self.wheel));
    }

    /// The bend's curve, when the wheel moves the pitch at all.
    fn bend_curve(&self) -> Option<Curve> {
        self.bend.iter().any(|(_, semitones)| *semitones != 0.0).then(|| thin(self.bend.clone()))
    }

    /// Where a part whose notes are on `tracks` starts each controller: at the tracks' own
    /// setting, or for one they do not set, at the channel's (any track's); and which are its own.
    fn state(&self, tracks: &[usize]) -> (State, [bool; 4]) {
        let own = self
            .settings
            .iter()
            .filter(|s| tracks.contains(&s.track))
            .fold([None; 4], |own: Settled, s| std::array::from_fn(|i| later(own.get(i).copied().flatten(), s.last.get(i).copied().flatten())));
        let state = std::array::from_fn(|i| own.get(i).copied().flatten().or_else(|| self.all.get(i).copied().flatten()).map(|(_, value)| value));
        (state, own.map(|set| set.is_some()))
    }

    /// Of each track's settings, the controllers (bits by [`CONTROLLERS`]) a part on `tracks` takes.
    fn masks(&self, tracks: &[usize]) -> Vec<u8> {
        let (_, own) = self.state(tracks);
        let shared = own.iter().enumerate().filter(|(_, own)| !**own).fold(0, |mask, (i, _)| mask | 1 << i);
        self.settings.iter().map(|s| if tracks.contains(&s.track) { ALL } else { shared }).collect()
    }

    /// How many changes of the controllers in `only` the settings `masks` take and the playing has.
    fn count(&self, masks: &[u8], only: u8) -> usize {
        let of = |counts: &[usize; 4], mask: u8| counts.iter().enumerate().filter(|(i, _)| mask & only & (1 << i) != 0).map(|(_, n)| n).sum::<usize>();
        self.settings.iter().zip(masks).map(|(s, mask)| of(&s.counts, *mask)).sum::<usize>() + of(&self.play_counts, ALL)
    }

    /// How many of its changes a part on `tracks` takes (of the controllers in `only`).
    fn used(&self, tracks: &[usize], only: u8) -> usize {
        self.count(&self.masks(tracks), only)
    }

    /// The curve of lane `index` for a part that starts at `start`: the level at the start (where
    /// `start` has none, at rest), then a point wherever the level changes, at its tick. Where the
    /// level changes more often than a clip holds, every so many of those points and the last.
    /// None when none of its controllers is set. (Its work is the points kept, not the file's.)
    fn curve(&self, index: usize, start: State) -> Option<Curve> {
        let (ccs, lane) = (LANES.get(index)?, self.lanes.get(index)?);
        let set = |values: &State| ccs.iter().filter_map(|n| slot(*n)).any(|i| values.get(i).copied().flatten().is_some());
        if !set(&start) && lane.head.is_empty() && lane.tail.is_empty() {
            return None;
        }
        let level = |values: &State| {
            let values: State = std::array::from_fn(|i| values.get(i).copied().flatten().or_else(|| start.get(i).copied().flatten()));
            heard(index, &values, self.rest)
        };
        let first = level(&start);
        let head = |i: usize| lane.head.get(i).map(|(tick, values)| (*tick, level(values)));
        // The head's changes are all heard or (when its first two are one level) none are.
        let heads = match (head(0), head(1)) {
            (Some(a), Some(b)) if a.1 == b.1 => 1,
            _ => lane.head.len(),
        };
        // Where the start, the head and the tail meet at one level, the later is no change.
        let skip_head = usize::from(head(0).is_some_and(|(_, level)| level == first));
        let before_tail = heads.checked_sub(1).and_then(head).map_or(first, |(_, level)| level);
        let skip_tail = usize::from(lane.tail.first().is_some_and(|(_, level)| *level == before_tail));
        let (in_head, in_tail) = (heads - skip_head.min(heads), lane.tail.len() - skip_tail.min(lane.tail.len()));
        let points = 1 + in_head + in_tail;
        let at = |i: usize| match i {
            0 => Some((0, first)),
            i if i <= in_head => head(i - 1 + skip_head),
            i => lane.tail.get(i - 1 - in_head + skip_tail).copied(),
        };
        let every = every(points);
        let kept = (0..points - 1).step_by(every).chain(std::iter::once(points - 1));
        let mut curve: Vec<(u32, f32)> = kept.filter_map(at).collect();
        // (Ticks of the playing come after the start, each once; what thinning kept may meet at one level.)
        curve.dedup_by(|later, earlier| later.1 == earlier.1);
        Some((curve, points))
    }

    /// The curves a part that starts at `state` follows: its volume, its pan (in -1..1) and the
    /// modulation wheel (in 0..1).
    fn curves(&self, state: State) -> Curves {
        Curves { volume: self.curve(VOLUME, state), pan: self.curve(PAN, state), wheel: self.curve(MODULATION, state) }
    }
}

/// The controllers of the file, by where they come from.
type Feeds = BTreeMap<Stream, Feed>;

/// A curve held to the points a clip holds, and how many points it had.
type Curve = (Vec<(u32, f32)>, usize);

/// What a channel's controllers make for one part.
struct Curves {
    volume: Option<Curve>,
    pan: Option<Curve>,
    wheel: Option<Curve>,
}

impl Setup {
    /// Where a note that is released at `end` stops sounding: when the pedal comes up, if it is down then.
    fn held(&self, end: u32) -> u32 {
        let before = self.pedal.partition_point(|(down, _)| *down <= end);
        before.checked_sub(1).and_then(|i| self.pedal.get(i)).map_or(end, |(_, up)| end.max(*up))
    }
}

/// What a track says about each of its sixteen channels. The first of each setting is the
/// channel's; later ones that differ, and everything a project has no place for, are counted.
/// Volume, pan, expression, modulation and the pitch wheel are kept only with `controllers`.
/// `source` is the file's own tick of each of the track's changes, where it is known.
fn setups(track: &midi::Track, source: &[u32], end: u32, controllers: bool, r: &mut Report) -> [Setup; 16] {
    let mut setups: [Setup; 16] = Default::default();
    for (i, c) in track.changes.iter().enumerate() {
        let Some(setup) = setups.get_mut(usize::from(c.channel & 15)) else { continue };
        let value = c.value.clamp(0, 127) as u8;
        let mut first = |slot: &mut Option<u8>, what: &'static str| r.lost(what, usize::from(*slot.get_or_insert(value) != value));
        match c.what {
            What::Program => first(&mut setup.program, "program changes after the first"),
            What::Control(cc::BANK) => first(&mut setup.bank, "bank changes after the first"),
            What::Control(cc::BANK_FINE) => {}
            What::Control(n @ (cc::VOLUME | cc::PAN | cc::EXPRESSION | cc::MODULATION)) => {
                if controllers {
                    setup.controls.push((c.tick, n, value));
                }
            }
            What::Control(cc::SUSTAIN) => match (setup.down, value >= 64) {
                (None, true) => setup.down = Some(c.tick),
                (Some(down), false) => {
                    setup.pedal.push((down, c.tick));
                    setup.down = None;
                }
                _ => {}
            },
            // Choosing a registered parameter loses nothing; data entry for the bend range sets
            // it, for any other parameter it is lost ([`bends`] counts it).
            What::Control(n @ (RPN | RPN_FINE | NRPN | NRPN_FINE | DATA_ENTRY | DATA_ENTRY_FINE)) => {
                if matches!(n, NRPN | NRPN_FINE) {
                    r.lost("other controllers", 1);
                }
                if controllers {
                    setup.wheel.push((c.tick, source.get(i).copied().unwrap_or(c.tick), Wheel::Control(n, value)));
                }
            }
            // Reset All Controllers centres the wheel; what else it resets is counted.
            What::Control(RESET_ALL) => {
                r.lost("other controllers", 1);
                if controllers {
                    setup.wheel.push((c.tick, source.get(i).copied().unwrap_or(c.tick), Wheel::Control(RESET_ALL, value)));
                }
            }
            What::Control(_) => r.lost("other controllers", 1),
            What::Bend => {
                if controllers {
                    setup.wheel.push((c.tick, source.get(i).copied().unwrap_or(c.tick), Wheel::Bend(c.value)));
                }
            }
            What::Pressure => r.lost("channel pressure", 1),
        }
    }
    // A pedal that never comes up holds to the end.
    for setup in &mut setups {
        setup.pedal.extend(setup.down.take().map(|down| (down, end)));
    }
    setups
}

/// A track or a channel of the file on its way to becoming a channel of the project. Its notes
/// keep the file's keys.
#[derive(Default)]
struct Part {
    /// The name of the track it comes from; empty when it comes from several that disagree.
    name: Option<String>,
    fallback: String,
    notes: Vec<Note>,
    /// Whether each of its notes (by its place in `notes`) is on the MIDI percussion channel.
    percussion: Vec<bool>,
    /// Its program, bank and pedal (its controllers are in `feeds`, as `follows` says).
    setup: Setup,
    sustained: usize,
    /// How many of its notes (of those the import brings in) each [`Stream`] plays, and the
    /// tracks that bring them in.
    sources: BTreeMap<Stream, usize>,
    own: BTreeMap<Stream, Vec<usize>>,
    /// The track or channel it is of (by the split): the same part whichever MIDI channels are chosen.
    key: usize,
    /// Once settled: the controllers it follows and where it starts them, and every source whose
    /// changes it takes (that one, and others merged with it that are the same: one curve plays
    /// them all, and where it cannot, they are counted with it).
    follows: Option<(Stream, State)>,
    uses: Vec<Stream>,
}

impl Part {
    fn tracks(&self, source: &Stream) -> &[usize] {
        self.own.get(source).map_or(&[], Vec::as_slice)
    }

    /// Follows the controllers of the source that plays most of its notes, whether it has any or
    /// not; those of other sources, which a channel of the project cannot follow at once, are
    /// counted unless they are the same: how many of their changes it leaves out.
    fn settle(&mut self, feeds: &Feeds) -> usize {
        let lead = self
            .sources
            .iter()
            .filter(|(_, notes)| **notes > 0)
            .max_by_key(|(source, notes)| (**notes, std::cmp::Reverse(**source)))
            .map(|(source, _)| *source);
        let followed = lead.and_then(|source| Some((source, feeds.get(&source)?)));
        self.follows = followed.map(|(source, feed)| (source, feed.state(self.tracks(&source)).0));
        self.uses = self.follows.iter().map(|(source, _)| *source).collect();
        let mut others = 0;
        for (source, _) in self.sources.iter().filter(|(source, notes)| **notes > 0 && Some(**source) != lead) {
            let Some(feed) = feeds.get(source) else { continue };
            let tracks = self.tracks(source);
            let same = followed.is_some_and(|(_, lead)| lead.class == feed.class) && self.follows.is_some_and(|(_, state)| state == feed.state(tracks).0);
            if same {
                self.uses.push(*source);
            } else {
                others += feed.used(tracks, ALL);
            }
        }
        others
    }

    /// The bend of the channel it follows, and how many wheel moves of the other channels merged
    /// into it it leaves out (those that do not bend just as that one does).
    fn bend(&self, feeds: &Feeds) -> (Option<Curve>, usize) {
        let lead = self.follows.and_then(|(source, _)| feeds.get(&source));
        let curve = lead.and_then(Feed::bend_curve);
        // (A channel with no controllers at all is not bent.)
        let centred = [(0, 0.0)];
        let lead_bend = lead.map_or(&centred[..], |lead| &lead.bend);
        let others = self
            .sources
            .iter()
            .filter(|(source, notes)| **notes > 0 && self.follows.is_none_or(|(lead, _)| lead != **source))
            .filter_map(|(source, _)| feeds.get(source))
            .filter(|feed| lead_bend != feed.bend.as_slice())
            .map(|feed| feed.moves)
            .sum();
        (curve, others)
    }

    /// How many of the changes of the controllers in `only` it takes.
    fn used(&self, feeds: &Feeds, only: u8) -> usize {
        self.uses.iter().filter_map(|source| Some(feeds.get(source)?.used(self.tracks(source), only))).sum()
    }

    fn drums(&self) -> bool {
        self.percussion.iter().filter(|drum| **drum).count() * 2 > self.notes.len()
    }

    fn name(&self) -> String {
        let name = self.name.as_deref().unwrap_or_default();
        let name = if !name.is_empty() {
            name
        } else if self.drums() {
            "Drums"
        } else {
            &self.fallback
        };
        name.chars().take(MAX_NAME).collect()
    }

    /// The notes as a drum channel of `kind` plays its percussion keys, the inverse of
    /// [`file_key`]: a Drum Machine takes each on the key of its nearest piece, Drum Pads on the
    /// pad from the first of them up, a Drum Synth untuned. Any other kind keeps the keys, and so
    /// do the notes of other MIDI channels unless `all` maps them too.
    fn keyed(self, kind: Option<PluginKind>, all: bool, r: &mut Report) -> Vec<Note> {
        let (map, lost): (fn(u8) -> Option<u8>, &'static str) = match kind {
            Some(PluginKind::DrumMachine) => (|key| Some(ROOT_KEY + kit_piece(key)?), "drum notes of a sound the Drum Machine has no piece for"),
            Some(PluginKind::DrumPads) => {
                (|key| drum_pads::pad_of(key.checked_add(ROOT_KEY - 36)?).map(drum_pads::key_of), "drum notes of a sound the Drum Pads have no pad for")
            }
            Some(PluginKind::DrumSynth) => (|_| Some(ROOT_KEY), ""),
            _ => return self.notes,
        };
        let before = self.notes.len();
        let notes: Vec<Note> = self
            .notes
            .into_iter()
            .zip(self.percussion)
            .filter_map(|(n, drum)| Some(Note { key: if drum || all { map(n.key)? } else { n.key }, ..n }))
            .collect();
        r.lost(lost, before - notes.len());
        notes
    }
}

/// The parts of the file under `split`, each with its notes in order. The sustain pedal has
/// lengthened the notes held under it, and `grid` (ticks, above 1) has moved their starts. With
/// `controllers`, the file's controllers too (what no part takes of them is counted); without,
/// none (the dialog lists the parts by name). Only the notes and controllers of the MIDI channels
/// in `chosen` (bits, the first channel lowest) are taken, and none of the parts whose keys are
/// `left_out` (their notes are counted). `order` is the file's own tick of each track's changes
/// ([`load_in_order`]).
fn parts(
    (smf, order): (&midi::Smf, &[Vec<u32>]),
    split: Split,
    stem: &str,
    grid: u32,
    controllers: bool,
    chosen: u16,
    left_out: &BTreeSet<usize>,
    r: &mut Report,
) -> (Vec<Part>, Feeds) {
    let chose = |ch: usize| chosen & 1u16.checked_shl(ch as u32).unwrap_or(0) != 0;
    let mut parts: BTreeMap<usize, Part> = BTreeMap::new();
    let mut room = MAX_NOTES;
    // Each track's controllers of a channel; the first note of each channel.
    let mut raw: Vec<(Stream, usize, Vec<Control>)> = Vec::new();
    // Each channel's pitch-wheel events, of the chosen channels and of the others.
    let mut wheels: BTreeMap<(bool, Stream), Vec<WheelEvent>> = BTreeMap::new();
    let mut first_notes: BTreeMap<Stream, u32> = BTreeMap::new();
    for (t, track) in smf.tracks.iter().enumerate() {
        // The tracks of a format 2 file are sequences of their own: a channel of one is not of another.
        let sequence = if smf.format == 2 { t } else { 0 };
        let mut by_channel: [Vec<&midi::Note>; 16] = Default::default();
        for n in &track.notes {
            if let Some(list) = by_channel.get_mut(usize::from(n.channel & 15)) {
                list.push(n);
            }
        }
        let mut setups = setups(track, order.get(t).map_or(&[], Vec::as_slice), smf.ticks, controllers, r);
        // A mixing track has no selectable part, so its controllers still reach the selected tracks.
        let excluded_track = split == Split::ByTrack && left_out.contains(&t);
        for (ch, (notes, setup)) in by_channel.iter().zip(&mut setups).enumerate() {
            if excluded_track {
                r.lost("controller changes of parts left out", setup.controls.len());
                if !setup.wheel.is_empty() {
                    let (_, moves, lost) = bends(&setup.wheel);
                    r.lost("pitch bend of parts left out", moves);
                    r.lost("other controllers", lost);
                }
                continue;
            }
            if let Some(first) = notes.iter().map(|n| n.start).min() {
                let at = first_notes.entry((sequence, ch)).or_insert(first);
                *at = (*at).min(first);
            }
            if !setup.controls.is_empty() && chose(ch) {
                raw.push(((sequence, ch), t, std::mem::take(&mut setup.controls)));
            }
            if !setup.wheel.is_empty() {
                wheels.entry((chose(ch), (sequence, ch))).or_default().append(&mut setup.wheel);
            }
        }
        // A track of several channels names none of them.
        let shared = split == Split::ByChannel && by_channel.iter().filter(|notes| !notes.is_empty()).count() > 1;
        for (ch, (notes, setup)) in by_channel.iter().zip(setups).enumerate().filter(|(_, (notes, _))| !notes.is_empty()) {
            let (key, fallback) = match split {
                Split::ByTrack => (t, format!("MIDI {}", t + 1)),
                Split::ByChannel => (ch, format!("Channel {}", ch + 1)),
                Split::Single => (0, stem.to_string()),
            };
            if parts.len() >= MAX_PARTS && !parts.contains_key(&key) {
                r.lost("notes of tracks past the most that become channels", notes.len());
                continue;
            }
            let part = parts.entry(key).or_insert_with(|| Part { key, fallback, ..Part::default() });
            let named = if track.name.is_empty() { &track.instrument } else { &track.name };
            part.name = Some(match part.name.take() {
                None if split != Split::Single && !shared => named.clone(),
                Some(name) if name == *named => name,
                _ => String::new(),
            });
            if !chose(ch) {
                continue;
            }
            if left_out.contains(&key) {
                r.lost("notes of parts left out", notes.len());
                continue;
            }
            let drums = ch == usize::from(midi::DRUMS);
            // The note of each key that the pedal holds on, by its place among the part's notes.
            let mut ringing = [None::<usize>; 128];
            let taken = room;
            for n in notes.iter().take(room) {
                let (start, end) = (n.start.min(MAX_TICK), n.start.saturating_add(n.len).min(MAX_TICK));
                let held = if drums { end } else { setup.held(end).min(MAX_TICK) };
                let ring = ringing.get_mut(usize::from(n.key & 127));
                // A key struck again under the pedal ends the note that rings on it.
                if let Some(before) = ring.as_ref().and_then(|ring| **ring).and_then(|i| part.notes.get_mut(i))
                    && before.start.saturating_add(before.len) > start
                {
                    before.len = start.saturating_sub(before.start).max(1);
                }
                if let Some(ring) = ring {
                    *ring = (held > end).then_some(part.notes.len());
                }
                part.sustained += usize::from(held > end);
                part.percussion.push(drums);
                part.notes.push(Note {
                    start,
                    len: held.saturating_sub(start).max(1),
                    key: n.key & 127,
                    vel: f32::from(n.vel.clamp(1, 127)) / 127.0,
                    ..Note::default()
                });
            }
            r.lost("notes past the most one import brings in", notes.len().saturating_sub(room));
            room = room.saturating_sub(notes.len());
            // (Only the notes brought in count towards which channel's controllers the part follows.)
            *part.sources.entry((sequence, ch)).or_default() += notes.len().min(taken);
            if notes.len().min(taken) > 0 {
                part.own.entry((sequence, ch)).or_default().push(t);
            }
            let (mine, theirs) = (&mut part.setup, setup);
            (mine.program, mine.bank) = (mine.program.or(theirs.program), mine.bank.or(theirs.bank));
        }
    }
    // Each channel's controllers: the tracks' settings, up to the channel's first note, and the playing after.
    let mut feeds = Feeds::new();
    for (source, t, controls) in raw {
        let until = first_notes.get(&source).copied().unwrap_or(u32::MAX);
        let (settings, play): (Vec<Control>, Vec<Control>) = controls.into_iter().partition(|c| c.0 <= until);
        let feed = feeds.entry(source).or_default();
        if !settings.is_empty() {
            feed.set(t, &settings);
        }
        feed.play.extend(play);
    }
    // A channel's wheel events are read in the file's order of time, whichever track they are on
    // (a sort that keeps the order of events at one of its ticks: the tracks', each in its own).
    for ((chosen, source), mut wheel) in wheels {
        wheel.sort_by_key(|w| w.1);
        if chosen {
            feeds.entry(source).or_default().wheel = wheel;
        } else {
            // (Only a pattern's notes leave channels out.)
            let (_, moves, lost) = bends(&wheel);
            r.lost("pitch bend a pattern has no place for", moves);
            r.lost("other controllers", lost);
        }
    }
    // (The tracks came in order, each in order of time: at one tick, the tracks keep theirs.)
    let mut seen: BTreeMap<(usize, u64), Vec<Stream>> = BTreeMap::new();
    let mut classes = Vec::new();
    for (source, feed) in &mut feeds {
        feed.play.sort_by_key(|c| c.0);
        let mut hash = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&feed.play, &mut hash);
        classes.push((*source, (feed.play.len(), std::hash::Hasher::finish(&hash))));
    }
    for (source, key) in classes {
        let bucket = seen.entry(key).or_default();
        let play = |s: &Stream| feeds.get(s).map(|feed| &feed.play);
        let class = bucket.iter().copied().find(|other| play(other) == play(&source)).unwrap_or(source);
        if class == source {
            bucket.push(source);
        }
        if let Some(feed) = feeds.get_mut(&source) {
            feed.class = class;
        }
    }
    feeds.values_mut().for_each(Feed::prepare);
    // What no part that brings in notes of a channel takes is counted: all of it, with none; else
    // the settings of other tracks of the controllers every such part's own tracks set.
    for (source, feed) in &feeds {
        r.lost("other controllers", feed.entries_lost);
        let mut masks = vec![0; feed.settings.len()];
        let mut taken = false;
        for part in parts.values().filter(|part| part.sources.get(source).is_some_and(|notes| *notes > 0)) {
            taken = true;
            masks.iter_mut().zip(feed.masks(part.tracks(source))).for_each(|(all, mask)| *all |= mask);
        }
        let all = feed.count(&vec![ALL; feed.settings.len()], ALL);
        let untaken = all - feed.count(&masks, ALL);
        if taken {
            r.lost("controller changes on other tracks of a MIDI channel whose tracks set their own", untaken);
        } else {
            r.lost("controller changes of a MIDI channel no notes are brought in for", all);
            r.lost("pitch bend of a MIDI channel no notes are brought in for", feed.moves);
        }
    }
    let mut parts: Vec<Part> = parts.into_values().filter(|part| !part.notes.is_empty()).collect();
    for part in &mut parts {
        if grid > 1 {
            part.notes.iter_mut().for_each(|n| n.start = ((n.start.saturating_add(grid / 2)) / grid).saturating_mul(grid).min(MAX_TICK));
        }
        let mut notes: Vec<(Note, bool)> = std::mem::take(&mut part.notes).into_iter().zip(std::mem::take(&mut part.percussion)).collect();
        notes.sort_by_key(|(n, _)| (n.start, n.key));
        (part.notes, part.percussion) = notes.into_iter().unzip();
    }
    (parts, feeds)
}

/// The parts of a file as the dialog lists them: every one, by name only.
fn listed(smf: &midi::Smf, split: Split, stem: &str) -> Vec<Part> {
    parts((smf, &[]), split, stem, 0, false, u16::MAX, &BTreeSet::new(), &mut Report::default()).0
}

/// The keys of the parts of `listed` that `parts` (places in that list) leaves out: none when it
/// is not given. A place past the end of the list is refused.
fn left_out(listed: &[Part], parts: Option<&[usize]>) -> Result<BTreeSet<usize>> {
    let Some(parts) = parts else { return Ok(BTreeSet::new()) };
    if let Some(at) = parts.iter().find(|at| **at >= listed.len()) {
        return Err(Error::BadParam(format!("'parts': the file has {} parts, none at {at}", listed.len())));
    }
    Ok(listed.iter().enumerate().filter(|(at, _)| !parts.contains(at)).map(|(_, part)| part.key).collect())
}

/// The SoundFont at `path`, loaded if the session does not hold it yet; none for no path.
fn font(s: &mut Session, path: &str) -> Result<Option<Arc<SoundFont>>> {
    if path.is_empty() {
        return Ok(None);
    }
    if s.soundfont(path).is_none() {
        let failed = |e: &dyn std::fmt::Display| Error::Io(format!("{path}: {e}"));
        let parsed = loopcraft_audiofile::parse_sf2(&s.read_file(path)?).map_err(|e| failed(&e))?;
        s.add_soundfont(path, parsed);
    }
    Ok(s.soundfont(path).cloned())
}

/// The channel that plays `part`: a built-in instrument of its program's family (the Drum Machine
/// for drums), or the SoundFont player on the font's preset of its bank and program.
fn channel_for(part: &Part, font: Option<(&str, &SoundFont)>, r: &mut Report) -> Channel {
    let (drums, program) = (part.drums(), part.setup.program.unwrap_or(0));
    let plugin = match font {
        Some((path, font)) => {
            let bank = if drums { 128 } else { u16::from(part.setup.bank.unwrap_or(0)) };
            let at = |bank: u16, program: Option<u8>| font.presets.iter().position(|p| p.bank == bank && program.is_none_or(|x| p.program == u16::from(x)));
            let exact = at(bank, Some(program));
            // Failing that, the program in the first bank, then anything of the bank.
            let preset = exact.or_else(|| at(0, Some(program)).filter(|_| !drums)).or_else(|| at(bank, None));
            r.lost("programs the SoundFont has no preset for", usize::from(exact.is_none()));
            let mut plugin = Plugin::new(PluginKind::SoundFont);
            plugin.sample = path.to_string();
            plugin.set(soundfont::PRESET, preset.unwrap_or(0) as f32);
            plugin
        }
        None => Plugin::new(if drums { PluginKind::DrumMachine } else { instrument(program) }),
    };
    Channel { name: part.name(), plugin, ..Channel::default() }
}

/// The parameter the modulation wheel (CC 1) plainly moves on an instrument: the Wavetable's LFO
/// depth and the String Ensemble's vibrato depth. The others have none.
fn modulation_param(kind: PluginKind) -> Option<usize> {
    match kind {
        PluginKind::Wavetable => Some(wavetable::LFO_DEPTH),
        PluginKind::Strings => Some(strings::VIBRATO),
        _ => None,
    }
}

// ---- import ----

/// A tempo the project can keep. (A file keeps whole microseconds a beat: the noise of that is rounded away.)
fn tempo_of(bpm: f64) -> f32 {
    let bpm = if bpm.is_finite() { (bpm * 1000.0).round() / 1000.0 } else { 120.0 };
    (bpm as f32).clamp(TEMPO_RANGE.0, TEMPO_RANGE.1)
}

fn clip(track: usize, start: u32, len: u32, source: ClipSource) -> Clip {
    Clip { track, start, len: len.clamp(1, MAX_TICK), offset: 0, source, muted: false, group: 0, audio: AudioProps::default() }
}

/// How many points of a curve of `points` thinning steps over (1 when it holds them all).
fn every(points: usize) -> usize {
    if points <= MAX_POINTS { 1 } else { (points - 1).div_ceil(MAX_POINTS - 1) }
}

/// `map` with every so many of its points kept when there are more than a curve holds, its first
/// and its last always (where it ends up is where the file leaves it); and how many it had.
fn thin(map: Vec<(u32, f32)>) -> Curve {
    let (points, every) = (map.len(), every(map.len()));
    if every == 1 {
        return (map, points);
    }
    let last = map.last().copied();
    let mut kept: Vec<(u32, f32)> = map.into_iter().take(points - 1).step_by(every).collect();
    kept.extend(last);
    (kept, points)
}

/// Says that a curve of `points` was thinned, if it was.
fn said(what: &str, points: usize, r: &mut Report) {
    if every(points) > 1 {
        r.warn(format!("{what} changes {} times in the file: every {}th change was kept, and the last", points - 1, every(points)));
    }
}

/// [`thin`], said.
fn thinned(map: Vec<(u32, f32)>, what: &str, r: &mut Report) -> Vec<(u32, f32)> {
    let (kept, points) = thin(map);
    said(what, points, r);
    kept
}

/// The playlist track an imported curve from `from` to `to` goes on: one that is neither locked
/// nor muted (automation on a muted track does not play) and has nothing between those ticks, so
/// the clip covers no other; failing that, a track added at the end. None when the playlist
/// holds as many tracks as it can.
fn playing_track(project: &mut Project, from: u32, to: u32) -> Option<usize> {
    let clear = |t: usize| !project.clips.iter().any(|c| c.track == t && c.start < to && c.start.saturating_add(c.len) > from);
    let open = project.tracks.iter().enumerate().find(|(t, track)| !track.locked && project.track_audible(*t) && clear(*t)).map(|(t, _)| t);
    open.or_else(|| {
        (project.tracks.len() < loopcraft_project::MAX_TRACKS).then(|| {
            project.tracks.push(loopcraft_project::Track::default());
            project.tracks.len() - 1
        })
    })
}

/// What an import made.
#[derive(Default)]
struct Made {
    channels: Vec<usize>,
    patterns: Vec<usize>,
    clips: usize,
    notes: usize,
    sustained: usize,
    tempo_changes: usize,
    markers: usize,
}

/// A file that was read: what it holds, what its patterns are named after, and the SoundFont that plays it.
struct Source<'a> {
    smf: &'a midi::Smf,
    name: &'a str,
    font: Option<&'a SoundFont>,
}

/// Lays the parts of a file into `project`: channels, patterns, clips, and what of the tempo map,
/// the signatures and the markers the options ask for. `new` is a project made for the file,
/// which takes its time signature.
fn place(project: &mut Project, (parts, feeds): (Vec<Part>, &Feeds), file: &Source, o: &ImportOptions, new: bool, r: &mut Report) -> Made {
    let Source { smf, name, font } = *file;
    let mut made = Made::default();
    let at = o.tick.min(MAX_TICK);
    let later = |tick: u32| at.saturating_add(tick).min(MAX_TICK);

    // The signature first: bars are counted by it. (The one in force where the file lands.)
    let in_force = |project: &Project| {
        let bars = project.bars();
        let section = bars.at(at);
        (section.beats, section.unit)
    };
    let ours = in_force(project);
    let mut signatures = smf.time_signatures.iter().map(|s| (s.tick, (u32::from(s.beats), s.unit))).peekable();
    // A file without a signature at its start is in 4/4 there; a later one is a change.
    let first = signatures.next_if(|(tick, _)| *tick == 0).map_or((4, 4), |(_, signature)| signature);
    let fits = |signature: &(u32, u32)| (1..=32).contains(&signature.0) && BEAT_UNITS.contains(&signature.1);
    if new && fits(&first) {
        (project.beats_per_bar, project.beat_unit) = first;
    } else if first != ours {
        r.warn(format!("the file is in {}/{}: the project stays in {}/{}", first.0, first.1, ours.0, ours.1));
    }
    // Where the file's signature changes, a signature marker changes the song's.
    // (A change that would leave the song in the signature it is in there already is left out: the
    // song's is the file's last change, or the project's, if one of its markers comes after that.)
    let song = project.bars();
    let mut last: Option<(u32, (u32, u32))> = None;
    let (changes, odd): (Vec<_>, Vec<_>) = signatures.partition(|(_, signature)| fits(signature));
    r.lost("time signatures a project cannot keep", odd.len());
    let changes = changes.into_iter().filter(|&(tick, signature)| {
        let (tick, section) = (later(tick), song.at(later(tick)));
        let before = match last {
            Some((ours, signature)) if ours >= section.tick => signature,
            _ => (section.beats, section.unit),
        };
        last = Some((tick, signature));
        before != signature
    });
    let mut marks: Vec<Marker> = changes.map(|(tick, (beats, unit))| Marker::signature(tick, beats, unit)).collect();
    let named = |m: &midi::Marker| if m.name.is_empty() { "Marker".to_string() } else { m.name.chars().take(MAX_NAME).collect() };
    marks.extend(smf.markers.iter().map(|m| Marker { tick: m.tick, name: named(m), ..Marker::default() }));
    marks.sort_by_key(|m| m.tick);

    // Channels, each with its notes as its instrument plays them.
    // Its controllers' first values are the channel's settings; the changes after them make curves (in levels).
    let mut notes: Vec<(u32, Vec<Note>)> = Vec::new();
    // (Each part's curves come from its channel's lanes, which were made and held to the points a
    // clip holds once, with the part's own start.)
    let mut curves: Vec<(String, Target, Vec<(u32, f32)>)> = Vec::new();
    for part in parts {
        let channel = channel_for(&part, font.map(|font| (o.soundfont.as_str(), font)), r);
        let kind = channel.plugin.kind;
        // (A new project has room for every part; the open one was asked for it first.)
        let Some(index) = project.add_channel(channel) else { break };
        let id = project.channels.get(index).map_or(0, |c| c.id);
        let followed = part.follows.and_then(|(source, state)| Some(feeds.get(&source)?.curves(state)));
        // The modulation wheel moves the instrument's parameter for it, if it has one; else it is counted.
        let wheel = modulation_param(kind).and_then(|param| Some((param, kind.params().get(param)?)));
        if wheel.is_none() {
            r.lost("modulation (CC 1)", part.used(feeds, WHEEL));
        }
        // The pitch wheel bends the channel's pitch, in semitones.
        let (bend, unbent) = part.bend(feeds);
        r.lost("pitch bend of another MIDI channel merged into a channel", unbent);
        let bend = bend.map(|curve| (Target::ChannelPitch { channel: id }, curve, None));
        let targets = followed.into_iter().flat_map(|curves| {
            let volume = curves.volume.map(|curve| (Target::ChannelVolume { channel: id }, curve, None));
            let pan = curves.pan.map(|curve| (Target::ChannelPan { channel: id }, curve, None));
            let modulation = wheel.zip(curves.wheel).map(|((param, desc), curve)| (Target::ChannelParam { channel: id, param }, curve, Some(desc)));
            [volume, pan, modulation].into_iter().flatten()
        });
        let targets = targets.chain(bend);
        for (target, (points, had), desc) in targets {
            let Some(scale) = project.automation_scale(&target) else { continue };
            let units = |value: f32| desc.map_or(value, |desc| Scale::linear(desc.min, desc.max).units(value));
            let levels: Vec<(u32, f32)> = points.iter().map(|(tick, value)| (*tick, scale.level(units(*value)))).collect();
            // A controller's first value is the channel's setting; a bend is played, never the
            // channel's own pitch, so its clip is kept even when it holds one bend throughout.
            let bend = matches!(target, Target::ChannelPitch { .. });
            if let Some((_, first)) = levels.first().filter(|_| !bend) {
                project.apply_automation(&target, *first);
            }
            // (Thinning that left out changes is said, even where what is kept holds still.)
            let name = describe_target(project, &loopcraft_audio::Hosts::default(), &target).map_or_else(|_| String::new(), |(name, _)| name);
            said(&name, had, r);
            if levels.len() > 1 || bend {
                curves.push((name, target, levels));
            }
        }
        made.channels.push(index);
        made.sustained += part.sustained;
        notes.push((id, part.keyed((kind == PluginKind::DrumMachine).then_some(kind), true, r)));
    }
    made.notes = notes.iter().map(|(_, notes)| notes.len()).sum();
    let end = notes.iter().flat_map(|(_, notes)| notes).map(|n| n.start.saturating_add(n.len)).max().unwrap_or(0).min(MAX_TICK);

    // The markers and signature changes first: bars are counted by the song's signatures.
    r.lost("markers past the most one import adds", marks.len().saturating_sub(MAX_MARKERS));
    made.markers = marks.len().min(MAX_MARKERS);
    project.markers.extend(marks.into_iter().take(MAX_MARKERS).map(|m| Marker { tick: later(m.tick), ..m }));
    project.markers.sort_by_key(|m| m.tick);
    // A change the file makes off the bar line counts from the next one.
    project.settle_signatures();
    let bars = project.bars();
    // The song's tick `n` bars on from the bar `tick` is in: bars are counted from `origin`, and
    // from each signature change after it, in the bar length in force there. (A start and a
    // length are each at most `MAX_TICK`, so an end past it is kept.)
    let bars_on = |origin: u32, mut tick: u32, mut n: u32| loop {
        let section = bars.at(tick);
        let (from, len) = (section.tick.max(origin), section.len.max(1));
        let line = from.saturating_add((tick.saturating_sub(from) / len).saturating_mul(len));
        let ahead = line.saturating_add(n.saturating_mul(len));
        match bars.sections().map(|s| s.tick).find(|change| *change > tick && *change < ahead) {
            Some(change) => {
                n = n.saturating_sub((change - line).div_ceil(len));
                tick = change;
                if n == 0 {
                    break change;
                }
            }
            None => break ahead,
        }
    };
    // From `origin` to the first bar line counted from it at or after `ticks` on: a bar at least.
    let whole_from = |origin: u32, ticks: u32| {
        let tick = origin.saturating_add(ticks);
        let up = if bars_on(origin, tick, 0) < tick { bars_on(origin, tick, 1) } else { tick };
        up.max(bars_on(origin, origin, 1)).saturating_sub(origin)
    };
    let whole = |ticks: u32| whole_from(at, ticks);
    // A curve of steps, as a file's changes are, in a clip `length` long (given its last point)
    // from where the file lands, on a playlist track that plays it and is free there
    // ([`playing_track`]); false when no track takes it.
    let steps = |project: &mut Project, name: String, target: Target, levels: Vec<(u32, f32)>, length: &dyn Fn(u32) -> u32| {
        let curve_end = levels.last().map_or(0, |(tick, _)| *tick);
        let length = length(curve_end).clamp(1, MAX_TICK);
        let Some(lane) = playing_track(project, at, at.saturating_add(length)) else { return false };
        let points = levels.into_iter().map(|(tick, level)| AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(tick, level) }).collect();
        project.automation.push(AutomationClip { name, target, points, ..AutomationClip::default() });
        let mut placement = clip(lane, at, length, ClipSource::Automation { index: project.automation.len() - 1 });
        placement.audio.automation_trimmed = Some(length != curve_end.max(project.bars().at(at).len));
        project.clips.push(placement);
        true
    };

    // Where the patterns start, and what each is called.
    let mut bounds: Vec<(u32, Option<&str>)> = match o.patterns {
        Patterns::One => Vec::new(),
        Patterns::PerBars => std::iter::successors(Some(at), |tick| Some(bars_on(at, *tick, o.bars.max(1))).filter(|next| next > tick))
            .skip(1)
            .map(|tick| tick - at)
            .take_while(|tick| *tick < end)
            .take(MAX_SLICES)
            .map(|tick| (tick, None))
            .collect(),
        Patterns::ByMarkers => smf.markers.iter().filter(|m| m.tick > 0 && m.tick < end).take(MAX_SLICES).map(|m| (m.tick, Some(m.name.as_str()))).collect(),
    };
    bounds.dedup_by_key(|(tick, _)| *tick);
    if bounds.len() >= MAX_SLICES {
        r.warn(format!("more than {MAX_SLICES} patterns would be made of the file: it is one pattern instead"));
        bounds.clear();
    } else if bounds.is_empty() && o.patterns == Patterns::ByMarkers {
        r.warn("the file has no markers to cut it at: it is one pattern".into());
    }
    let opening = smf.markers.iter().find(|m| m.tick == 0 && o.patterns == Patterns::ByMarkers).map(|m| m.name.as_str());
    bounds.insert(0, (0, opening));
    let mut slices: Vec<BTreeMap<u32, Vec<Note>>> = vec![BTreeMap::new(); bounds.len()];
    for (id, notes) in notes {
        for n in notes {
            let slice = bounds.partition_point(|(from, _)| *from <= n.start).saturating_sub(1);
            if let (Some(notes), Some((from, _))) = (slices.get_mut(slice), bounds.get(slice)) {
                notes.entry(id).or_default().push(Note { start: n.start - from, ..n });
            }
        }
    }
    let track = o.track.unwrap_or_else(|| free_track(project));
    if track >= project.tracks.len() {
        r.warn(format!("there is no playlist track {track}: the patterns were made, but no clips"));
    }
    // Where the patterns' clips end, from where the file lands. (The last clip runs to the end of
    // the file's notes, past cuts after it that no note starts in.)
    let mut arranged = 0;
    let closing = slices.iter().rposition(|notes| !notes.is_empty());
    for (i, notes) in slices.into_iter().enumerate().filter(|(_, notes)| !notes.is_empty()) {
        let Some((from, named)) = bounds.get(i).copied() else { continue };
        let to = bounds
            .get(i + 1)
            .filter(|_| Some(i) != closing)
            .map_or_else(|| from.saturating_add(whole_from(later(from), end.saturating_sub(from))), |(to, _)| *to);
        arranged = arranged.max(to);
        // A stretch that holds the notes of an earlier one plays that one's pattern again.
        let same = made.patterns.iter().copied().find(|p| project.patterns.get(*p).is_some_and(|pattern| pattern.notes == notes));
        let pattern = same.unwrap_or_else(|| {
            let name = match named.filter(|name| !name.is_empty()) {
                Some(name) => name.chars().take(MAX_NAME).collect(),
                None if bounds.len() == 1 => name.to_string(),
                None => format!("{name} {}", made.patterns.len() + 1),
            };
            project.patterns.push(Pattern { name, notes, ..Pattern::default() });
            made.patterns.push(project.patterns.len() - 1);
            project.patterns.len() - 1
        });
        if track < project.tracks.len() && at.saturating_add(from) <= MAX_TICK {
            project.clips.push(clip(track, later(from), to.saturating_sub(from), ClipSource::Pattern { index: pattern }));
            made.clips += 1;
        }
    }

    // The tempo map: the project's tempo is the file's first, and a file that changes its tempo
    // gets a curve of steps, as a file's tempo changes are. A file with no tempo at all plays at
    // 120 on its own, as a new project for it does; a project it is added to keeps its own.
    if o.tempo.unwrap_or(true) && (new || !smf.tempos.is_empty()) {
        let mut map: Vec<(u32, f32)> = smf.tempos.iter().map(|t| (t.tick.min(MAX_TICK), tempo_of(t.bpm))).collect();
        if smf.tempos.iter().any(|t| !(f64::from(TEMPO_RANGE.0)..=f64::from(TEMPO_RANGE.1)).contains(&t.bpm)) {
            r.warn(format!("a tempo outside {} to {} BPM was brought into that range", TEMPO_RANGE.0, TEMPO_RANGE.1));
        }
        // Of tempos at the same tick the file plays the last.
        map.dedup_by(|later, earlier| {
            let same = later.0 == earlier.0;
            if same {
                *earlier = *later;
            }
            same
        });
        if map.first().is_none_or(|(tick, _)| *tick > 0) {
            map.insert(0, (0, 120.0));
        }
        map.dedup_by_key(|(_, bpm)| bpm.to_bits());
        let map = thinned(map, "the tempo", r);
        project.tempo = map.first().map_or(project.tempo, |(_, bpm)| *bpm);
        made.tempo_changes = map.len() - 1;
        if let (true, Some(scale)) = (map.len() > 1, project.automation_scale(&Target::Tempo))
            && !steps(project, "Tempo".into(), Target::Tempo, map.into_iter().map(|(tick, bpm)| (tick, scale.level(bpm))).collect(), &|last| {
                whole(end.max(last.saturating_add(bars.at(later(last)).len.max(1))))
            })
        {
            r.lost("tempo changes with no playlist track to play them on", made.tempo_changes);
        }
    }

    // The controller curves, a clip each, on tracks of their own: as long as the patterns' clips,
    // and longer only to the bar of a change past them, so the song is no longer for them.
    let arranged = if arranged > 0 { arranged } else { whole(end) };
    let fitted = |last: u32| if last < arranged { arranged } else { whole(last.saturating_add(1)) };
    for (name, target, levels) in curves {
        // (A bend held from the start is one change.)
        let changes = levels.len().saturating_sub(1).max(1);
        if !steps(project, name, target, levels, &fitted) {
            r.lost("controller changes with no playlist track to play them on", changes);
        }
    }
    made
}

/// Notes for one channel of a pattern that is there: every part of the file merged, or the one
/// asked for (by its [`Part::key`]), of the chosen MIDI channels.
fn into_pattern(s: &mut Session, parts: Vec<Part>, feeds: &Feeds, o: &ImportOptions, part: Option<usize>, mut r: Report) -> Result<Value> {
    let at = match o.channel_id {
        Some(id) => s.project.channels.iter().position(|c| c.id == id).ok_or_else(|| Error::NotFound(format!("channel with id {id}")))?,
        None => o.channel.unwrap_or(s.channel),
    };
    let pattern = o.pattern.unwrap_or(s.pattern);
    let channel = s.project.channels.get(at).ok_or_else(|| missing("channel", at))?;
    let (id, kind) = (channel.id, channel.plugin.kind);
    // Every bend of a channel some part plays is left out, the parts not asked for too (`parts`
    // counted those of channels no part plays).
    let bent: BTreeSet<Stream> = parts.iter().flat_map(|p| p.sources.iter().filter(|(_, notes)| **notes > 0).map(|(source, _)| *source)).collect();
    let parts: Vec<Part> = parts.into_iter().filter(|p| part.is_none_or(|key| p.key == key)).collect();
    // (Nothing to bring in leaves the project as it is.)
    if parts.iter().all(|part| part.notes.is_empty()) {
        return Err(Error::BadParam("no notes of the file are on the chosen MIDI channels".into()));
    }
    // A pattern's notes have no place for the controllers the parts take, their settings or their
    // changes: each change is counted once, however many of the parts take it.
    let mut taken: BTreeMap<Stream, Vec<u8>> = BTreeMap::new();
    for part in &parts {
        for source in part.sources.iter().filter(|(_, notes)| **notes > 0).map(|(source, _)| source) {
            let Some(feed) = feeds.get(source) else { continue };
            let all = taken.entry(*source).or_insert_with(|| vec![0; feed.settings.len()]);
            all.iter_mut().zip(feed.masks(part.tracks(source))).for_each(|(all, mask)| *all |= mask);
        }
    }
    r.lost("controller changes a pattern has no place for", taken.iter().filter_map(|(source, masks)| Some(feeds.get(source)?.count(masks, ALL))).sum());
    r.lost("pitch bend a pattern has no place for", bent.iter().filter_map(|source| Some(feeds.get(source)?.moves)).sum());
    let mut notes = Vec::new();
    for part in parts {
        // (A Drum Machine maps a whole part that is mostly drums, as it always has; Drum Pads and a
        // Drum Synth only the notes of the percussion channel, since a part can merge it with melodic ones.)
        let (map, all) = if kind == PluginKind::DrumMachine { (part.drums().then_some(kind), true) } else { (is_drums(kind).then_some(kind), false) };
        notes.extend(part.keyed(map, all, &mut r).into_iter().map(|n| Note { start: n.start.saturating_add(o.tick).min(MAX_TICK), ..n }));
    }
    let into = s.edit().patterns.get_mut(pattern).ok_or_else(|| missing("pattern", pattern))?.notes.entry(id).or_default();
    let first = into.len();
    into.extend(notes);
    let indexes: Vec<usize> = (first..into.len()).collect();
    Ok(r.onto(json!({"mode": Mode::IntoPattern, "pattern": pattern, "channel": at, "notes": indexes.len(), "indexes": indexes})))
}

pub(crate) fn import_midi(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    let done = import(s, path, &ImportOptions::default().with(p)?)?;
    // An import dialog left open on the file is done with: its import ran apart from it, once
    // the question about unsaved work was answered.
    if s.view.midi_import.as_ref().is_some_and(|dialog| dialog.path == path) {
        s.view.midi_import = None;
    }
    Ok(done)
}

fn import(s: &mut Session, path: &str, o: &ImportOptions) -> Result<Value> {
    let (mut smf, order) = load_in_order(s, path)?;
    let name = stem(path);
    let mut r = Report { warnings: std::mem::take(&mut smf.warnings), ..Report::default() };
    let split = o.split.unwrap_or(if smf.format == 0 { Split::ByChannel } else { Split::ByTrack });
    // Into a pattern, the part asked for is the one at that place in the dialog's list, which is of
    // every channel: what the chosen ones leave out of the file can move the others up.
    let part = match o.part.filter(|_| o.mode == Mode::IntoPattern) {
        Some(at) => Some(listed(&smf, split, &name).get(at).map(|part| part.key).ok_or_else(|| missing("part", at))?),
        None => None,
    };
    // Into a project, the parts asked for are those at their places in the dialog's list too.
    let left_out = match o.parts.as_deref().filter(|_| o.mode != Mode::IntoPattern) {
        Some([]) => return Err(Error::BadParam("'parts' leaves out every part of the file".into())),
        Some(parts) => left_out(&listed(&smf, split, &name), Some(parts))?,
        None => BTreeSet::new(),
    };
    let (mut parts, feeds) = parts((&smf, &order), split, &name, o.quantize, true, o.chosen(), &left_out, &mut r);
    // (Only notes for a pattern are of chosen channels: those of the others may be all there are.)
    if parts.is_empty() && o.chosen() == u16::MAX {
        return Err(Error::Io(format!("{path}: the file holds no notes")));
    }
    if o.mode == Mode::IntoPattern {
        return into_pattern(s, parts, &feeds, o, part, r);
    }
    // A channel a part: all of them fit the rack, or none is added.
    if o.mode != Mode::NewProject {
        crate::commands::room_in_rack(s, parts.len())?;
    }
    let merged = parts.iter_mut().map(|part| part.settle(&feeds)).sum();
    r.lost("controller changes of MIDI channels merged into a channel that follows another's", merged);
    let font = font(s, &o.soundfont)?;
    let file = Source { smf: &smf, name: &name, font: font.as_deref() };
    let made = if o.mode == Mode::NewProject {
        let mut project = Project { channels: Vec::new(), patterns: Vec::new(), title: name.clone(), ..prefs::new_project() };
        let made = place(&mut project, (parts, &feeds), &file, o, true, &mut r);
        r.warnings.extend(s.replace_project(project, None)?);
        // The file is a song: it plays as one.
        s.song_mode = true;
        made
    } else {
        let made = place(s.edit(), (parts, &feeds), &file, o, false, &mut r);
        r.warnings.extend(s.load_samples());
        made
    };
    (s.pattern, s.channel) = (made.patterns.first().copied().unwrap_or(s.pattern), made.channels.first().copied().unwrap_or(s.channel));
    let project = &s.project;
    Ok(r.onto(json!({
        "mode": o.mode, "channels": made.channels, "pattern": s.pattern, "patterns": made.patterns, "clips": made.clips, "notes": made.notes,
        "sustained": made.sustained, "bpm": project.tempo, "tempo_changes": made.tempo_changes,
        "signature": format!("{}/{}", project.beats_per_bar, project.beat_unit), "markers": made.markers,
    })))
}

/// Keeps an open import dialog that names its pattern (a file dropped on the piano roll) on that
/// pattern as the patterns move: `now` gives a pattern's new place by its old one, or nothing when
/// it is gone, and then the dialog closes rather than import into whatever took its place.
pub(crate) fn follow_patterns(s: &mut Session, now: impl Fn(usize) -> Option<usize>) {
    s.live.follow_patterns(&now);
    let Some(dialog) = &mut s.view.midi_import else { return };
    let Some(was) = dialog.options.pattern else { return };
    match now(was) {
        Some(to) => dialog.options.pattern = Some(to),
        None => s.view.midi_import = None,
    }
}

/// After a step of history or another project: the places an open import dialog names (a file
/// dropped on the piano roll) may now hold other patterns and channels, so it closes; so may an
/// open Properties dialog's ([`crate::pianoroll::forget`]).
pub(crate) fn forget_places(s: &mut Session) {
    crate::pianoroll::forget(s);
    if s.view.midi_import.as_ref().is_some_and(|dialog| dialog.options.pattern.is_some() || dialog.options.channel_id.is_some()) {
        s.view.midi_import = None;
    }
}

/// After any command: an open import dialog whose channel (named by its id) is gone closes.
pub(crate) fn follow_channel(s: &mut Session) {
    let gone = |id: u32| !s.project.channels.iter().any(|c| c.id == id);
    if s.view.midi_import.as_ref().and_then(|dialog| dialog.options.channel_id).is_some_and(gone) {
        s.view.midi_import = None;
    }
}

/// Opens the import dialog on a file and the options given (over the ones it was open on), or
/// with `choose` imports at once a file that leaves nothing to choose: one part.
fn dialog(s: &mut Session, p: &Value) -> Result<Value> {
    let choose = flag(p, "choose")?;
    if flag(p, "open")? == Some(false) {
        flag(p, "tempo")?;
        s.view.midi_import = None;
        return Ok(json!({"open": false}));
    }
    let shown = s.view.midi_import.clone();
    let requested_path = text(p, "path");
    let path = match (requested_path, &shown) {
        (Some(path), _) => path.to_string(),
        (None, Some(shown)) => shown.path.clone(),
        (None, None) => return Err(Error::BadParam("'path' is required".into())),
    };
    let kept = shown.filter(|shown| shown.path == path).map(|shown| shown.options);
    let mut o = kept.clone().unwrap_or_default().with(p)?;
    // Opening a file again or changing its split starts with every part selected.
    if p.get("parts").is_none() && (requested_path.is_some() || kept.is_some_and(|kept| kept.split != o.split)) {
        o.parts = None;
    }
    let smf = load(s, &path)?;
    let split = o.split.unwrap_or(if smf.format == 0 { Split::ByChannel } else { Split::ByTrack });
    let listed = listed(&smf, split, &stem(&path));
    if listed.is_empty() {
        return Err(Error::Io(format!("{path}: the file holds no notes")));
    }
    left_out(&listed, o.parts.as_deref())?;
    // Into a pattern, a part of several MIDI channels leaves the channels to choose.
    let channels: BTreeSet<usize> = listed.iter().flat_map(|part| part.sources.iter()).filter(|(_, notes)| **notes > 0).map(|((_, ch), _)| *ch).collect();
    if choose == Some(true) && listed.len() == 1 && (o.mode != Mode::IntoPattern || channels.len() == 1) {
        return import(s, &path, &o);
    }
    let parts: Vec<String> = listed.iter().map(Part::name).collect();
    let summary = info(&smf, &path)["summary"].as_str().unwrap_or_default().to_string();
    let answer = json!({"open": true, "summary": summary, "parts": parts});
    s.view.midi_import = Some(Dialog { path, options: ImportOptions { part: o.part.filter(|part| *part < parts.len()), ..o }, summary, parts });
    Ok(answer)
}

// ---- export ----

/// The exact tempo at song position `pos`: the stored one unless a tempo clip plays there.
pub fn tempo_at(project: &Project, pos: f64) -> f64 {
    f64::from(loopcraft_audio::tempo_at(project, pos))
}

fn plays(project: &Project, clip: &Clip) -> bool {
    !clip.muted && project.track_audible(clip.track)
}

/// The tempo map of the song: the tempo wherever a tempo clip starts, ends or has a point, and
/// along a curve that bends every [`TEMPO_GRID`] ticks, thinned to the changes of more than
/// [`TEMPO_TOLERANCE`]. A pattern has the one stored tempo.
fn tempo_map(project: &Project, song: bool) -> Result<Vec<midi::Tempo>> {
    let initial = if song { loopcraft_audio::tempo_after(project, 0.0) } else { project.tempo };
    let mut map = vec![midi::Tempo { tick: 0, bpm: f64::from(initial) }];
    if song {
        let mut last_tick = 0;
        for run in loopcraft_audio::tempo_runs(project, 0.0, f64::from(MAX_TICK) + 1.0) {
            let grid = run.placement.and_then(|(clip, auto)| {
                let bends = auto.lfo.on || auto.points.windows(2).any(|w| matches!(w, [a, b] if !a.mode.held() && !a.mode.stepped() && a.value != b.value));
                bends.then_some((TEMPO_GRID.max(clip.len / MAX_TEMPO_READINGS), usize::MAX))
            });
            for (at, _) in run.intervals(grid) {
                let tick = (at.ceil() as u32).min(MAX_TICK);
                if tick == last_tick {
                    continue;
                }
                last_tick = tick;
                let bpm = f64::from(loopcraft_audio::tempo_after(project, f64::from(tick)));
                if map.last().is_none_or(|last| (last.bpm - bpm).abs() > TEMPO_TOLERANCE) {
                    if map.len() >= midi::MAX_META {
                        return Err(Error::BadParam(format!("MIDI export exceeds the limit of {} tempo changes", midi::MAX_META)));
                    }
                    map.push(midi::Tempo { tick, bpm });
                }
            }
        }
    }
    Ok(map)
}

fn cc_byte(unit: f32) -> i16 {
    if !unit.is_finite() {
        return 0;
    }
    (unit * 127.0).round().clamp(0.0, 127.0) as i16
}

fn pan_byte(pan: f32) -> i16 {
    if !pan.is_finite() {
        return 64;
    }
    (64.0 + pan * 63.0).round().clamp(0.0, 127.0) as i16
}

fn bend_value(semitones: f32, range: u8) -> i16 {
    if !semitones.is_finite() {
        return 0;
    }
    let norm = (semitones / f32::from(range.max(1))).clamp(-1.0, 1.0);
    let full = if norm < 0.0 { 8192.0 } else { 8191.0 };
    (norm * full).round().clamp(-8192.0, 8191.0) as i16
}

fn audible_end(project: &Project, target: &Target, end: Option<u32>) -> Option<u32> {
    project
        .clips
        .iter()
        .filter(|c| plays(project, c) && c.len > 0 && end.is_none_or(|e| c.start < e))
        .filter_map(|c| {
            let ClipSource::Automation { index } = c.source else { return None };
            let auto = project.automation.get(index)?;
            (&auto.target == target && !auto.points.is_empty()).then_some(c.end().min(MAX_TICK))
        })
        .max()
        .map(|to| end.map_or(to, |e| to.min(e)))
}

fn event_limit_err() -> Error {
    Error::BadParam(format!("MIDI export exceeds the limit of {} events", midi::MAX_EVENTS))
}

struct WithFallback<I> {
    inner: I,
    emitted: bool,
    fallback: Option<(u32, f32)>,
}

impl<I: Iterator<Item = (u32, f32)>> Iterator for WithFallback<I> {
    type Item = (u32, f32);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(item) = self.inner.next() {
            self.emitted = true;
            return Some(item);
        }
        if self.emitted { None } else { self.fallback.take() }
    }
}

fn target_events<'a, F>(project: &'a Project, target: &Target, horizon: u32, fallback: f32, map: F) -> impl Iterator<Item = (u32, f32)> + use<'a, F>
where
    F: Fn(f32) -> f32 + 'a,
{
    let runs = loopcraft_audio::automation_runs(project, target, 0.0, f64::from(horizon));
    let mut last_tick: Option<u32> = None;
    let inner = runs
        .into_iter()
        .flat_map(move |run| {
            let grid = run.placement.and_then(|(clip, auto)| {
                let bends = auto.lfo.on || auto.points.windows(2).any(|w| matches!(w, [a, b] if !a.mode.held() && !a.mode.stepped() && a.value != b.value));
                bends.then_some((CONTROLLER_GRID.max(clip.len / MAX_CONTROLLER_READINGS), usize::MAX))
            });
            run.intervals(grid).map(move |(at, _)| (at, run))
        })
        .filter_map(move |(at, run)| {
            let tick = (at.max(0.0).ceil() as u32).min(MAX_TICK);
            if last_tick == Some(tick) || tick >= horizon || f64::from(tick) >= run.end() {
                return None;
            }
            last_tick = Some(tick);
            let value = run.value_after(f64::from(tick), project.tempo).map(&map).unwrap_or(fallback);
            Some((tick, value))
        });
    WithFallback { inner, emitted: false, fallback: Some((0, fallback)) }
}

struct CcSpec {
    target: Target,
    controller: u8,
    fallback: f32,
    pan: bool,
}

impl CcSpec {
    fn quantize(&self, value: f32) -> i16 {
        if self.pan { pan_byte(Scale::linear(-1.0, 1.0).units(value)) } else { cc_byte(value) }
    }

    fn static_byte(&self) -> i16 {
        self.quantize(self.fallback)
    }

    fn events<'a>(&self, project: &'a Project, horizon: u32) -> impl Iterator<Item = (u32, i16)> + 'a {
        let pan = self.pan;
        let mut last: Option<i16> = None;
        target_events(project, &self.target, horizon, self.fallback, |v| v).filter_map(move |(tick, value)| {
            let byte = if pan { pan_byte(Scale::linear(-1.0, 1.0).units(value)) } else { cc_byte(value) };
            if last == Some(byte) {
                return None;
            }
            last = Some(byte);
            Some((tick, byte))
        })
    }
}

fn cc_spec_for(project: &Project, ch: &Channel, kind: u8) -> Option<CcSpec> {
    match kind {
        cc::VOLUME => Some(CcSpec { target: Target::ChannelVolume { channel: ch.id }, controller: cc::VOLUME, fallback: ch.volume, pan: false }),
        cc::PAN => {
            Some(CcSpec { target: Target::ChannelPan { channel: ch.id }, controller: cc::PAN, fallback: Scale::linear(-1.0, 1.0).level(ch.pan), pan: true })
        }
        cc::MODULATION => {
            let param = modulation_param(ch.plugin.kind)?;
            let target = Target::ChannelParam { channel: ch.id, param };
            let scale = project.automation_scale(&target)?;
            Some(CcSpec { target, controller: cc::MODULATION, fallback: scale.level(ch.plugin.get(param)), pan: false })
        }
        _ => None,
    }
}

fn pitch_range_for(project: &Project, ch: &Channel, horizon: u32, end: Option<u32>) -> Option<u8> {
    let target = Target::ChannelPitch { channel: ch.id };
    let stored = if ch.pitch.is_finite() { ch.pitch.clamp(-PITCH_RANGE, PITCH_RANGE) } else { 0.0 };
    let (mut min_semi, mut max_semi) = (0.0f32, 0.0f32);
    let mut any = false;
    if audible_end(project, &target, end).is_some() {
        let pitch_scale = Scale::linear(-PITCH_RANGE, PITCH_RANGE);
        for (_, semi) in target_events(project, &target, horizon, stored, move |v| pitch_scale.units(v)) {
            let semi = if semi.is_finite() { semi.clamp(-PITCH_RANGE, PITCH_RANGE) } else { 0.0 };
            if any {
                min_semi = min_semi.min(semi);
                max_semi = max_semi.max(semi);
            } else {
                (min_semi, max_semi, any) = (semi, semi, true);
            }
        }
    } else if stored != 0.0 {
        (min_semi, max_semi, any) = (stored, stored, true);
    }
    if !any {
        return None;
    }
    let max_abs = min_semi.abs().max(max_semi.abs());
    if max_abs == 0.0 {
        return None;
    }
    let range = max_abs.ceil().clamp(2.0, PITCH_RANGE) as u8;
    (bend_value(min_semi, range) != 0 || bend_value(max_semi, range) != 0).then_some(range)
}

fn quantized_pitch_events<'a>(project: &'a Project, ch: &Channel, horizon: u32, end: Option<u32>, range: u8) -> impl Iterator<Item = (u32, i16)> + 'a {
    let target = Target::ChannelPitch { channel: ch.id };
    let stored = if ch.pitch.is_finite() { ch.pitch.clamp(-PITCH_RANGE, PITCH_RANGE) } else { 0.0 };
    let has_clip = audible_end(project, &target, end).is_some();
    let pitch_scale = Scale::linear(-PITCH_RANGE, PITCH_RANGE);
    let mut automated = if has_clip { Some(target_events(project, &target, horizon, stored, move |v| pitch_scale.units(v))) } else { None };
    let mut static_one = (!has_clip).then_some((0u32, stored));
    let mut last_wheel = 0i16;
    std::iter::from_fn(move || {
        loop {
            let (tick, semi) = match &mut automated {
                Some(iter) => iter.next()?,
                None => static_one.take()?,
            };
            let semi = if semi.is_finite() { semi.clamp(-PITCH_RANGE, PITCH_RANGE) } else { 0.0 };
            let wheel = bend_value(semi, range);
            if wheel != last_wheel {
                last_wheel = wheel;
                return Some((tick, wheel));
            }
        }
    })
}

struct ChangeOut<'a> {
    changes: &'a mut Vec<midi::Change>,
    channel: u8,
    remaining: &'a mut usize,
}

impl ChangeOut<'_> {
    fn push(&mut self, tick: u32, what: What, value: i16) -> Result<()> {
        if *self.remaining == 0 {
            return Err(event_limit_err());
        }
        *self.remaining -= 1;
        self.changes.push(midi::Change { tick, channel: self.channel, what, value });
        Ok(())
    }

    fn emit_rpn_range(&mut self, range: u8) -> Result<()> {
        if range > 2 {
            for (ctrl, val) in
                [(RPN, 0), (RPN_FINE, 0), (DATA_ENTRY, i16::from(range)), (DATA_ENTRY_FINE, 0), (RPN, i16::from(RPN_NULL)), (RPN_FINE, i16::from(RPN_NULL))]
            {
                self.push(0, What::Control(ctrl), val)?;
            }
        }
        Ok(())
    }
}

fn push_static_cc(track: &mut Vec<midi::Change>, on: u8, remaining: &mut usize, spec: &CcSpec) -> Result<()> {
    ChangeOut { changes: track, channel: on, remaining }.push(0, What::Control(spec.controller), spec.static_byte())
}

struct SharedCtx<'a> {
    project: &'a Project,
    exported: &'a [(&'a Channel, Vec<midi::Note>, u8)],
    horizon: u32,
    first_note: u32,
    end: Option<u32>,
}

fn emit_shared_cc_group(
    ctx: &SharedCtx<'_>,
    group: &[usize],
    controller: u8,
    track_changes: &mut [Vec<midi::Change>],
    remaining: &mut usize,
    r: &mut Report,
) -> Result<bool> {
    let SharedCtx { project, exported, horizon, first_note, end } = *ctx;
    let required = controller != cc::MODULATION;
    let specs: Vec<(usize, Option<CcSpec>)> =
        group.iter().map(|&idx| (idx, exported.get(idx).and_then(|(ch, _, _)| cc_spec_for(project, ch, controller)))).collect();
    let active = specs.iter().filter(|(_, spec)| spec.as_ref().is_some_and(|s| audible_end(project, &s.target, end).is_some())).count();
    let emit_all_static = |track_changes: &mut [Vec<midi::Change>], remaining: &mut usize| -> Result<()> {
        if required {
            for &(idx, ref spec) in &specs {
                if let (Some(spec), Some(changes), Some((_, _, on))) = (spec, track_changes.get_mut(idx), exported.get(idx)) {
                    push_static_cc(changes, *on, remaining, spec)?;
                }
            }
        }
        Ok(())
    };
    if active == 0 {
        emit_all_static(track_changes, remaining)?;
        return Ok(false);
    }
    if active < group.len() {
        r.lost("controller curves on a shared MIDI channel", active);
        emit_all_static(track_changes, remaining)?;
        return Ok(true);
    }
    let Some((_, Some(first_spec))) = specs.first() else {
        return Ok(false);
    };
    let agrees =
        specs.iter().skip(1).all(|(_, spec)| spec.as_ref().is_some_and(|other| first_spec.events(project, horizon).eq(other.events(project, horizon))));
    if !agrees {
        r.lost("controller curves on a shared MIDI channel", group.len());
        emit_all_static(track_changes, remaining)?;
        return Ok(true);
    }
    let mut setup: Option<(u32, i16)> = None;
    if let (Some(&(first_idx, _)), Some((_, _, on))) = (specs.first(), specs.first().and_then(|&(i, _)| exported.get(i)))
        && let Some(changes) = track_changes.get_mut(first_idx)
    {
        let mut out = ChangeOut { changes, channel: *on, remaining };
        for (tick, val) in first_spec.events(project, horizon) {
            out.push(tick, What::Control(controller), val)?;
            if tick <= first_note || setup.is_none() {
                setup = Some((tick, val));
            }
        }
    }
    if let Some((setup_tick, setup_val)) = setup {
        for &(idx, _) in specs.iter().skip(1) {
            if let (Some(changes), Some((_, _, on))) = (track_changes.get_mut(idx), exported.get(idx)) {
                ChangeOut { changes, channel: *on, remaining }.push(setup_tick, What::Control(controller), setup_val)?;
            }
        }
    }
    Ok(false)
}

fn emit_shared_pitch_group(
    ctx: &SharedCtx<'_>,
    group: &[usize],
    track_changes: &mut [Vec<midi::Change>],
    remaining: &mut usize,
    r: &mut Report,
) -> Result<bool> {
    let SharedCtx { project, exported, horizon, end, .. } = *ctx;
    let ranges: Vec<(usize, Option<u8>)> =
        group.iter().map(|&idx| (idx, exported.get(idx).and_then(|(ch, _, _)| pitch_range_for(project, ch, horizon, end)))).collect();
    let active = ranges.iter().filter(|(_, range)| range.is_some()).count();
    if active == 0 {
        return Ok(false);
    }
    let Some(&(first_idx, Some(range))) = ranges.first() else {
        r.lost("pitch bends on a shared MIDI channel", active);
        return Ok(true);
    };
    if active < group.len() || ranges.iter().skip(1).any(|&(_, other)| other != Some(range)) {
        r.lost("pitch bends on a shared MIDI channel", active);
        return Ok(true);
    }
    let Some((first_ch, _, first_on)) = exported.get(first_idx) else {
        return Ok(false);
    };
    let agrees = ranges.iter().skip(1).all(|&(idx, _)| {
        exported.get(idx).is_some_and(|(ch, _, _)| {
            quantized_pitch_events(project, first_ch, horizon, end, range).eq(quantized_pitch_events(project, ch, horizon, end, range))
        })
    });
    if !agrees {
        r.lost("pitch bends on a shared MIDI channel", group.len());
        return Ok(true);
    }
    if let Some(changes) = track_changes.get_mut(first_idx) {
        let mut out = ChangeOut { changes, channel: *first_on, remaining };
        out.emit_rpn_range(range)?;
        for (tick, wheel) in quantized_pitch_events(project, first_ch, horizon, end, range) {
            out.push(tick, What::Bend, wheel)?;
        }
    }
    Ok(false)
}

/// The file of the song (or of pattern `pattern`, or of its channel `only`): see the module documentation for what is in it.
fn file_of(project: &Project, pattern: usize, song: bool, only: Option<usize>, single: bool, expand: bool, r: &mut Report) -> Result<midi::Smf> {
    // (pattern, first tick taken, one past the last tick taken, shift into song time, clip)
    let mut spans: Vec<(usize, u32, u32, i64, Option<&Clip>)> = if song {
        let clips = project.clips.iter().filter(|c| plays(project, c));
        clips
            .filter_map(|c| match c.source {
                ClipSource::Pattern { index } => Some((index, c.offset, c.offset.saturating_add(c.len), i64::from(c.start) - i64::from(c.offset), Some(c))),
                _ => None,
            })
            .collect()
    } else {
        vec![(pattern, 0, u32::MAX, 0, None)]
    };
    // As playback does, a clip that starts inside a note plays what is left of it, unless the
    // piece of the same placement right before it played the note (from its start or carried on).
    let resumes = expand && project.play_cut_notes;
    if expand {
        // In song order, so each piece finds what the one before it played.
        spans.sort_by_key(|&(_, from, _, shift, _)| i64::from(from) + shift);
    }
    // Where the pieces that played each written note start and end, and the song tick its
    // note-off falls on, by (pattern, channel id, instrument id, note start, written note (none
    // for an arpeggio's chord, which any of its keys leads), placement origin, track): one entry
    // for each aligned copy that plays it.
    let mut playing: BTreeMap<(usize, u32, u32, u32, Option<usize>, i64, usize), Vec<(u32, u32, f64)>> = BTreeMap::new();
    let score = only.is_some() && !expand;
    // A drum score carries piano-roll keys. Channel ten would make a kit interpret them as GM pieces.
    let midi_channels: Vec<u8> =
        project.channels.iter().enumerate().map(|(i, ch)| if score && is_drums(ch.plugin.kind) { 0 } else { midi_channel(project, i) }).collect();
    let mut notes: Vec<Vec<midi::Note>> = vec![Vec::new(); project.channels.len()];
    let tempos = tempo_map(project, song)?;
    // Spend the delay in milliseconds across the tempo changes the file will actually play.
    // Only changes between the swung note and its delayed onset need to be visited.
    let delayed = |mut tick: f64, mut ms: f64| {
        let next = tempos.partition_point(|t| f64::from(t.tick) <= tick);
        let per_ms = |bpm: f64| bpm * f64::from(PPQ) / 60_000.0;
        let mut rate = per_ms(tempos.get(next.saturating_sub(1)).map_or(f64::from(project.tempo), |t| t.bpm));
        for change in tempos.iter().skip(next) {
            let until = (f64::from(change.tick) - tick) / rate;
            if ms <= until {
                break;
            }
            ms -= until;
            tick = f64::from(change.tick);
            rate = per_ms(change.bpm);
        }
        tick + ms * rate
    };
    // Swing delays every second sixteenth by up to a third of a step, as playback does.
    let swing = f64::from(project.swing.clamp(0.0, 1.0)) * f64::from(STEP) / 3.0;
    let (mut events, mut chord) = (Vec::with_capacity(channel::MAX_EVENTS), Vec::new());
    // A written note's chord is looked up among the notes that start with it, as playback does.
    let onsets = channel::Onsets::of(project);
    let end = project.end_marker().filter(|_| song);
    for &(index, from, to, shift, clip) in &spans {
        let resume = clip.is_some_and(|c| resumes && c.offset > 0);
        let Some(pattern) = project.patterns.get(index) else { continue };
        for (id, written) in &pattern.notes {
            let Some((ch, live)) = project.channels.iter().enumerate().find(|(_, c)| c.id == *id) else { continue };
            if only.is_some_and(|only| only != ch) || expand && !project.channel_audible(ch) {
                continue;
            }
            let sounds = |n: &&Note| !n.muted && !n.slide;
            for (i, n) in written.iter().enumerate() {
                let at = if expand && song && live.settings.offset() > 0.0 {
                    let swung = channel::start(live, n.start, swing, 0.0);
                    delayed(shift as f64 + swung, f64::from(live.settings.offset())) - shift as f64
                } else if expand {
                    // The channel's time shift is in milliseconds: so many ticks at the tempo there.
                    let tempo = if song { loopcraft_audio::tempo_after(project, (shift + i64::from(n.start)) as f64) } else { project.tempo };
                    channel::start(live, n.start, swing, f64::from(tempo) * f64::from(PPQ) / 60_000.0)
                } else {
                    f64::from(n.start)
                };
                let tick = channel::placement_tick(live, n.start, at);
                let cut = tick < f64::from(from);
                if tick >= f64::from(to) || (cut && (!sounds(&n) || !resume && at < f64::from(from))) {
                    continue;
                }
                // A delayed note can be cut before it sounds, with its entire gate still to play.
                let (at, into) = (at.max(f64::from(from)), (f64::from(from) - at).max(0.0));
                if !sounds(&n) {
                    r.lost(if n.muted { "muted notes" } else { "slide notes" }, 1);
                    continue;
                }
                events.clear();
                if expand {
                    let seed = n.start.wrapping_mul(131).wrapping_add(*id);
                    let played = Played {
                        key: n.key,
                        vel: n.vel,
                        pan: n.pan,
                        fine: n.fine.clamp(-100.0, 100.0) / 100.0,
                        cutoff: 0.0,
                        resonance: 0.0,
                        release: 0.0,
                        len: f64::from(n.len.max(1)),
                        seed,
                        porta: false,
                    };
                    // A chord is one arpeggio: its first note still held plays it, on each instrument.
                    // (A MIDI file has no note filter: the tones are their keys.)
                    let tone = |m: &Note| Tone::of(m.key);
                    let together = onsets.with(index, *id, written, n);
                    channel::written(&project.channels, ch, (together, n), into, &mut chord, tone, |at_rack, instrument, chord, len, room| {
                        let Some(c) = clip.filter(|_| resumes || live.settings.offset() > 0.0) else {
                            channel::own_within(instrument, at_rack, &played, chord, len, &mut events, room);
                            return;
                        };
                        // Each instrument carries on what it played in the piece just before, while that still sounds.
                        let key = (index, *id, instrument.id, n.start, (instrument.settings.arp() == 0).then_some(i), shift, c.track);
                        // A placement that still plays past the cut from where that piece started
                        // is another copy, stacked over it: this piece starts its own note.
                        let stacked = |start: u32| {
                            project.clips.iter().any(|p| {
                                p.track == c.track
                                    && p.start == start
                                    && p.source == c.source
                                    && i64::from(p.start) - i64::from(p.offset) == shift
                                    && p.end() > c.start
                                    && plays(project, p)
                            })
                        };
                        let pieces = playing.entry(key).or_default();
                        // Each aligned copy's piece carries one note on: a match is used up.
                        let carried =
                            cut.then(|| pieces.iter().position(|&(start, end, off)| end == c.start && off > f64::from(c.start) && !stacked(start))).flatten();
                        let off = match carried {
                            Some(k) => pieces.swap_remove(k).2,
                            // Neither the written start nor the onset lies in this
                            // piece. Only a hit from a preceding piece can cross it.
                            None if cut && at >= f64::from(to) => return,
                            None => {
                                let before = events.len();
                                channel::own_within(instrument, at_rack, &played, chord, len, &mut events, room);
                                // An instrument left no room by the note's others still plays it, and so does
                                // an arpeggio whose steps land off the keyboard (as playback does).
                                if events.len() == before && before < room && instrument.settings.arp() == 0 {
                                    return;
                                }
                                shift as f64 + at + len
                            }
                        };
                        pieces.push((c.start, c.end(), off));
                    });
                } else {
                    events.push(Event {
                        channel: ch,
                        at: 0.0,
                        key: n.key,
                        vel: n.vel,
                        pan: 0.0,
                        fine: 0.0,
                        cutoff: 0.0,
                        resonance: 0.0,
                        release: 0.0,
                        len: f64::from(n.len.max(1)),
                        porta: false,
                    });
                }
                // Count each setting once per written note that emits a new event.
                if !events.is_empty() {
                    r.lost("note pans", usize::from(n.pan != 0.0));
                    r.lost("note fine pitches", usize::from(n.fine != 0.0));
                    r.lost("note filter cutoffs and resonances", usize::from(n.cutoff != 0.0 || n.resonance != 0.0));
                    r.lost("note releases", usize::from(n.release != 0.0));
                }
                for e in &events {
                    let (Some(out), Some(owner), Some(on)) = (notes.get_mut(e.channel), project.channels.get(e.channel), midi_channels.get(e.channel)) else {
                        continue;
                    };
                    let start = (shift as f64 + at + e.at).round().clamp(0.0, f64::from(MAX_TICK)) as u32;
                    let len = e.len.round().clamp(1.0, f64::from(MAX_TICK)) as u32;
                    // Playback stops at the song's end marker: what lies past it is never heard.
                    let len = match end {
                        Some(end) if start >= end => continue,
                        Some(end) => len.min(end - start),
                        None => len,
                    };
                    out.push(midi::Note {
                        start,
                        len,
                        key: if score { e.key } else { file_key(&owner.plugin, e.key) },
                        vel: (e.vel * 127.0).round().clamp(1.0, 127.0) as u8,
                        channel: *on,
                    });
                }
            }
        }
    }
    // A pattern is in the project's own signature; the song has every change of it, which is no marker of the file's.
    let bars = project.bars();
    let sections: Vec<_> = if song { bars.sections().collect() } else { vec![&bars.base] };
    let max_signature = if song { sections.last().map_or(0, |s| s.tick.min(MAX_TICK)) } else { 0 };
    let exported: Vec<(&Channel, Vec<midi::Note>, u8)> = project
        .channels
        .iter()
        .zip(notes)
        .zip(&midi_channels)
        .filter(|((_, ns), _)| !ns.is_empty())
        .map(|((ch, mut ns), on)| {
            ns.sort_by_key(|n| (n.start, n.key));
            (ch, ns, *on)
        })
        .collect();
    let total_notes: usize = exported.iter().map(|(_, ns, _)| ns.len()).sum();
    let song_end = exported.iter().flat_map(|(_, ns, _)| ns.iter()).map(|n| n.start.saturating_add(n.len)).max().unwrap_or(0);
    let max_clip_end = if song {
        exported
            .iter()
            .flat_map(|(ch, _, _)| {
                let mod_target = modulation_param(ch.plugin.kind).map(|param| Target::ChannelParam { channel: ch.id, param });
                [Target::ChannelVolume { channel: ch.id }, Target::ChannelPan { channel: ch.id }, Target::ChannelPitch { channel: ch.id }]
                    .into_iter()
                    .chain(mod_target)
            })
            .filter_map(|target| audible_end(project, &target, end))
            .max()
            .unwrap_or(0)
    } else {
        0
    };
    let max_marker = project.markers.iter().filter(|m| song && m.kind != MarkerKind::Signature).map(|m| m.tick.min(MAX_TICK)).max().unwrap_or(0);
    let max_tempo = tempos.last().map_or(0, |t| t.tick.min(MAX_TICK));
    let song_horizon = match end {
        Some(e) => e.min(MAX_TICK),
        None => song_end.max(max_clip_end).max(max_marker).max(max_tempo).max(max_signature),
    };
    let mut remaining = midi::MAX_EVENTS.saturating_sub(total_notes);
    let mut track_changes: Vec<Vec<midi::Change>> = vec![Vec::new(); exported.len()];
    if !song {
        for (idx, (ch, _, on)) in exported.iter().enumerate() {
            if let Some(changes) = track_changes.get_mut(idx) {
                let mut out = ChangeOut { changes, channel: *on, remaining: &mut remaining };
                if let Some(program) = program_of(ch.plugin.kind) {
                    out.push(0, What::Program, i16::from(program))?;
                }
                out.push(0, What::Control(cc::VOLUME), cc_byte(ch.volume))?;
                out.push(0, What::Control(cc::PAN), pan_byte(ch.pan))?;
            }
        }
    } else {
        let mut by_channel: [Vec<usize>; 16] = std::array::from_fn(|_| Vec::new());
        for (i, (_, _, on)) in exported.iter().enumerate() {
            if let Some(group) = by_channel.get_mut(usize::from(*on & 15)) {
                group.push(i);
            }
        }
        let mut shared_conflict = false;
        for group in &by_channel {
            if group.is_empty() {
                continue;
            }
            for &idx in group {
                if let (Some((ch, _, on)), Some(changes)) = (exported.get(idx), track_changes.get_mut(idx))
                    && let Some(program) = program_of(ch.plugin.kind)
                {
                    ChangeOut { changes, channel: *on, remaining: &mut remaining }.push(0, What::Program, i16::from(program))?;
                }
            }
            if let [idx] = group.as_slice() {
                let (Some((ch, _, on)), Some(changes)) = (exported.get(*idx), track_changes.get_mut(*idx)) else {
                    continue;
                };
                let mut out = ChangeOut { changes, channel: *on, remaining: &mut remaining };
                for controller in [cc::VOLUME, cc::PAN, cc::MODULATION] {
                    if let Some(spec) = cc_spec_for(project, ch, controller) {
                        if audible_end(project, &spec.target, end).is_some() {
                            for (tick, byte) in spec.events(project, song_horizon) {
                                out.push(tick, What::Control(controller), byte)?;
                            }
                        } else if controller != cc::MODULATION {
                            out.push(0, What::Control(controller), spec.static_byte())?;
                        }
                    }
                }
                if let Some(range) = pitch_range_for(project, ch, song_horizon, end) {
                    out.emit_rpn_range(range)?;
                    for (tick, wheel) in quantized_pitch_events(project, ch, song_horizon, end, range) {
                        out.push(tick, What::Bend, wheel)?;
                    }
                }
                out.changes.sort_by_key(|c| c.tick);
            } else {
                let first_note = group.iter().filter_map(|&idx| exported.get(idx)?.1.first().map(|n| n.start)).min().unwrap_or(0);
                let ctx = SharedCtx { project, exported: &exported, horizon: song_horizon, first_note, end };
                for controller in [cc::VOLUME, cc::PAN, cc::MODULATION] {
                    shared_conflict |= emit_shared_cc_group(&ctx, group, controller, &mut track_changes, &mut remaining, r)?;
                }
                shared_conflict |= emit_shared_pitch_group(&ctx, group, &mut track_changes, &mut remaining, r)?;
                for &idx in group {
                    if let Some(changes) = track_changes.get_mut(idx) {
                        changes.sort_by_key(|c| c.tick);
                    }
                }
            }
        }
        if shared_conflict {
            r.warn("some exported channels share a MIDI channel; differing controller or pitch curves were omitted".into());
        }
    }
    let tracks = exported
        .into_iter()
        .zip(track_changes)
        .map(|((ch, notes, _), changes)| midi::Track { name: ch.name.clone(), notes, changes, ..midi::Track::default() })
        .collect();
    let time_signatures = sections.into_iter().map(|s| midi::TimeSignature { tick: s.tick, beats: s.beats as u8, unit: s.unit });
    let markers =
        project.markers.iter().filter(|m| song && m.kind != MarkerKind::Signature).map(|m| midi::Marker { tick: m.tick, name: m.name.clone() }).collect();
    Ok(midi::Smf { format: u16::from(!single), ppq: PPQ as u16, tempos, time_signatures: time_signatures.collect(), markers, tracks, ..midi::Smf::default() })
}

/// A note-off ends the oldest note of its key on its MIDI channel. For a written score,
/// give notes that end out of start order another channel with the same instrument settings.
/// When the pitched channels run out, format 1 can use another track.
fn separate_score_notes(smf: &mut midi::Smf) -> Result<()> {
    let [score] = smf.tracks.as_mut_slice() else { return Ok(()) };
    let Some(first) = score.notes.first() else { return Ok(()) };
    let primary = first.channel;
    let mut channels = vec![primary];
    channels.extend((0..16).filter(|&ch| ch != primary && ch != midi::DRUMS));

    // For each key, the last end on each voice, in descending order. Reuse the first
    // voice whose note-off can precede this one's, even if both notes are still sounding.
    let mut ends: [Vec<u32>; 128] = std::array::from_fn(|_| Vec::new());
    let mut tracks = Vec::new();
    let mut voices = 0;
    for mut note in std::mem::take(&mut score.notes) {
        let end = note.start.saturating_add(note.len);
        let last = &mut ends[usize::from(note.key & 127)];
        let voice = last.partition_point(|&previous| previous > end);
        if let Some(previous) = last.get_mut(voice) {
            *previous = end;
        } else {
            last.push(end);
        }
        let track = voice / channels.len();
        if track == tracks.len() {
            if track > 0 && smf.format == 0 {
                return Err(Error::BadParam("nested notes of one pitch need more MIDI channels than a single track allows; use split byChannel".into()));
            }
            if track >= MAX_PARTS {
                return Err(Error::BadParam("too many nested notes of one pitch to round-trip this score".into()));
            }
            tracks.push(midi::Track { name: score.name.clone(), ..midi::Track::default() });
        }
        note.channel = channels[voice % channels.len()];
        let output = &mut tracks[track];
        if voice == voices {
            output.changes.extend(score.changes.iter().cloned().map(|c| midi::Change { channel: note.channel, ..c }));
            voices += 1;
        }
        output.notes.push(note);
    }
    smf.tracks = tracks;
    Ok(())
}

pub(crate) fn export_midi(s: &mut Session, p: &Value) -> Result<Value> {
    export_midi_with(s, p, Destination::write)
}

/// How the bytes of a MIDI file get to their path.
pub(crate) type Publish = fn(&Destination, &[u8]) -> Result<()>;

/// [`export_midi`], writing the file with `publish`.
pub(crate) fn export_midi_with(s: &mut Session, p: &Value, publish: Publish) -> Result<Value> {
    let path = path_of(p)?;
    let to = s.destination(path)?;
    let project = &s.project;
    let (song, only) = match text(p, "what").or(text(p, "mode")) {
        Some("song") => (true, None),
        Some("pattern") => (false, None),
        Some("channel") => {
            let ch = index(p, "channel", s.channel)?;
            if ch >= project.channels.len() {
                return Err(missing("channel", ch));
            }
            (false, Some(ch))
        }
        None => (!project.clips.is_empty(), None),
        Some(what) => return Err(Error::BadParam(format!("'{what}' is not song, pattern or channel"))),
    };
    let single = match text(p, "split") {
        None | Some("byChannel") => false,
        Some("single") => true,
        Some(split) => return Err(Error::BadParam(format!("'split' is byChannel or single, not '{split}'"))),
    };
    let mut r = Report::default();
    let expand = flag(p, "expand")?.unwrap_or(false);
    let mut smf = file_of(project, s.pattern, song, only, single, expand, &mut r)?;
    let mut used = BTreeSet::new();
    if smf.tracks.iter().filter_map(|t| t.notes.first()).any(|n| n.channel != midi::DRUMS && !used.insert(n.channel)) {
        r.warn("some exported instruments share a melodic MIDI channel".into());
    }
    if only.is_some() && !expand {
        let omissions = r.dropped.iter().map(|(what, count)| format!("{what} ({count})")).collect::<Vec<_>>().join(", ");
        if smf.tracks.is_empty() {
            let detail = if omissions.is_empty() { String::new() } else { format!(": {omissions}") };
            return Err(Error::BadParam(format!("No exportable notes in the piano roll{detail}")));
        }
        if !omissions.is_empty() {
            r.warn(format!("MIDI score omitted {omissions}"));
        }
        separate_score_notes(&mut smf)?;
    }
    let notes: usize = smf.tracks.iter().map(|t| t.notes.len()).sum();
    let bytes = midi::try_write(&smf).map_err(|e| Error::Io(format!("{path}: MIDI encoding failed: {e}")))?;
    publish(&to, &bytes)?;
    Ok(r.onto(json!({"path": path, "tracks": smf.tracks.len(), "notes": notes, "tempo_changes": smf.tempos.len().saturating_sub(1)})))
}

#[cfg(test)]
#[path = "tests_midiio.rs"]
mod tests;
