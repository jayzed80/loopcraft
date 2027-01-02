//! The audio editor and the properties of audio clips.
//!
//! The editor works on the sample of a sampler channel (or of one pad of a Drum Pads channel) and
//! never on the user's file. Its edits (`loopcraft_dsp::edit`, `audio.op`) make a chain of their
//! own, kept in memory with its own undo and redo (`crate::audiochain`): nothing is written
//! while the sample is being worked on. Applying the chain (`audio.commit`, or closing the editor
//! with edits in it) writes one new WAV into the recordings folder (an exit that no one was asked
//! about: next to the recovery copies), `<name> edit <n>.wav`, with
//! the gain envelope drawn over it, and points the channel at it, as one undo step of the
//! project. Undo points the channel back; the files stay. `audio.apply` is one edit made and
//! applied at once. A clip's own gain, fades and direction are part of the clip, played by the renderer.
//!
//! shortcut: an edit needs a folder to write into, so the web app (no file system) cannot apply
//! edits; keep them in the sample bank and in the project package when the web build wants them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use loopcraft_audio::{CLIP_GAIN_DB, FxRender};
use loopcraft_audiofile::WavFormat;
use loopcraft_dsp::edit::{self, CURVES, Curve, Edit, MAX_REPAIR, RATES};
use loopcraft_dsp::{AudioBuffer, Quality};
use loopcraft_project::{
    CLIP_FINE, CLIP_STRETCH, CLIP_TRANSPOSE, Channel, Clip, ClipSource, EffectSlot, MAX_TICK, Plugin, PluginKind, Tick, Untrimmed, drum_pads, sampler, slicer,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::audiochain::{BatchJob, EffectJob, MAX_BATCH, Marks, Op, PendingEdits, Work};
use crate::commands::{Command, cmd, flag, index, missing, need, need_index, no_history, num, set_f32, text, tick, whole};
use crate::{Error, Result, Session, jobs};

pub const COMMANDS: &[Command] = &[
    cmd(
        "audio.edit",
        "Edit sample",
        "",
        "",
        "channel? (a sampler channel with a sample, or a Drum Pads channel), pad? (of the Drum Pads, 0–15), open? (false closes the editor); closing it, or opening it on another sample, applies the edits made in it",
        open,
    ),
    no_history(cmd(
        "audio.select",
        "Select audio",
        "",
        "",
        "channel?, from?, to? (frames; neither clears the selection), cursor? (frame), snap? (edges to the nearest zero crossings)",
        select,
    )),
    no_history(cmd(
        "audio.preview",
        "Play the sample",
        "",
        "",
        "channel?, from?, to? (frames; the selection, else the whole file; from alone plays on to the end), stop?",
        preview,
    )),
    no_history(cmd(
        "audio.op",
        "Edit in the editor",
        "",
        "",
        "channel?, pad?, op (cut|copy|paste|pasteMix|draw|effect, or any op of audio.apply), from?, to? (frames: the selection, else the whole file), cursor? (where paste, pasteMix and insertSilence go with nothing selected); draw: from, values ([-1–1, …]), lane? (a channel; every one when omitted); effect: insert + slot (a mixer slot's effect as it is set) | kind (an effect's plugin id) + preset?, tail? (seconds rung on after the selection, 0–30), background?; the edit joins the editor's chain: nothing is written until audio.commit",
        op,
    )),
    no_history(cmd("audio.undo", "Undo edit", "", "", "steps back in the editor's own edits", |s, _| step(s, true))),
    no_history(cmd("audio.redo", "Redo edit", "", "", "steps on again in the editor's own edits", |s, _| step(s, false))),
    no_history(cmd("audio.revert", "Revert edits", "", "", "drops the editor's edits and gain envelope: the sample as it was opened", revert)),
    cmd("audio.commit", "Apply edits", "", "", "writes the editor's edits, under its gain envelope, as one new file and points the channel at it", |s, _| {
        Ok(commit(s)?.unwrap_or_else(|| json!({"path": null})))
    }),
    cmd(
        "audio.apply",
        "Edit audio",
        "",
        "",
        "channel?, pad?, op (trim|delete|silence|insertSilence|fadeIn|fadeOut|reverse|normalize|loudness|gain|removeDc|gate|trimSilence|crossfadeLoop|repair|stretch|pitch|resample|mono), from?, to? (frames; the editor's selection, else the whole file), curve? (linear|equalPower|sCurve|fast|slow), db? (normalize: the peak in dBFS, 0; gain: decibels; gate: the threshold, -50; trimSilence: the floor, -60), lufs? (loudness: -14), secs? (insertSilence: 1), ratio? (stretch: times as long, 1/16–16), semitones? (pitch, -24–24), quality? (tonal|rhythmic), rate? (resample: Hz), fade? (crossfadeLoop: frames crossed over, a tenth of the range); writes a new file (with the editor's edits, when it is open on that sample) and points the channel at it",
        apply,
    ),
    no_history(cmd(
        "audio.envelope",
        "Gain envelope",
        "",
        "",
        "points ([[frame, dB −60–12], …]; none clears it): applied to the sample when the edits are",
        envelope,
    )),
    no_history(cmd(
        "audio.marker",
        "Marker",
        "",
        "",
        "at? (frame; the cursor) adds one | remove (its index) | clear: markers in the sample, kept with the editor",
        marker,
    )),
    cmd(
        "audio.markersToPads",
        "Markers to pads",
        "",
        "",
        "a new Drum Pads channel with a pad for each stretch between the editor's markers (16 at most), on the sample with its edits applied",
        markers_to_pads,
    ),
    cmd(
        "audio.markersToSlicer",
        "Markers to slicer",
        "",
        "",
        "a new Slicer channel, in Markers mode, on a new file of the sample as the editor plays it (its edits, under its gain envelope) with the editor's markers written in: a slice starts at each marker; the edits stay in the editor",
        markers_to_slicer,
    ),
    cmd(
        "audio.toPlaylist",
        "Send to playlist",
        "",
        "",
        "channel?, pad?, from?, to? (frames: the selection, else the whole sample), tick? (the song position), track? (as record.import picks one: the first unlocked track that plays (neither it nor its track group muted; a soloed track plays even when its group is muted) with no clips first): a new sampler channel and an audio clip of it, on a new file of that audio as the editor plays it (its edits, under its gain envelope); the edits stay in the editor",
        to_playlist,
    ),
    no_history(cmd(
        "audio.measure",
        "Measure audio",
        "",
        "",
        "channel?, from?, to? (the selection, else the whole file): peak and RMS in dBFS, integrated loudness in LUFS",
        measure,
    )),
    cmd(
        "audio.tempo",
        "Detect tempo",
        "",
        "",
        "channel?, from?, to? (the selection, else the whole file), set? (the sampler's stretch tempo to what was found)",
        detect_tempo,
    ),
    no_history(cmd(
        "audio.batch",
        "Process folder",
        "",
        "",
        "folder, out? (\"<folder> processed\"; never the folder itself), ops? ([{op, …}, …] as audio.apply takes them, on each whole file: normalize, loudness, gain, removeDc, gate, trimSilence, reverse, fadeIn, fadeOut, stretch, pitch, resample, mono; the dialog's when omitted), background?; every audio file of the folder (not its subfolders) is written as a WAV into out",
        batch,
    )),
    cmd(
        "playlist.clipProps",
        "Audio clip properties",
        "",
        "",
        "clip (an audio clip), gain? (dB, -48–24), fade_in?, fade_out? (ticks), fade_out_past? (ticks past the clip's end the fade out reaches silence; 0 with a new fade_out; given, fade_out may begin before the clip), curve_in?, curve_out? (linear|equalPower|sCurve), reversed?, transpose? (semitones, -24–24), fine? (cents, -100–100), keep_length? (repitch at the clip's length at a stretch of 1), resample? (true changes speed and pitch together when stretched; false preserves pitch), stretch? (0.25–4 times as long; 1 = none) | len? (ticks the clip is stretched to last) | bars? (likewise, in bars) | reset_stretch? (reset the stretch while preserving the source span), anchor_end? (true keeps the clip's end fixed when stretching, moving start instead)",
        clip_props,
    ),
];

/// The editor's keys, two rows of them: the edits by the name `audio.op` takes, each with its
/// caption and what it does. (`copy` makes no edit.)
pub const EDITS: &[(&str, &str, &str)] = &[
    ("cut", "Cut", "Cuts the selection out into the editor's clipboard (Ctrl+X)"),
    ("copy", "Copy", "Copies the selection into the editor's clipboard, for this sample or another (Ctrl+C)"),
    ("paste", "Paste", "Puts what was cut or copied in place of the selection, or in at the cursor (Ctrl+V)"),
    ("pasteMix", "Mix paste", "Mixes what was cut or copied into the sound from the cursor, or the selection's start"),
    ("trim", "Trim", "Keeps the selection and drops the rest"),
    ("delete", "Delete", "Cuts the selection out and closes the gap"),
    ("silence", "Silence", "Mutes the selection"),
    ("insertSilence", "Insert silence", "Puts the length of silence chosen in at the cursor"),
    ("reverse", "Reverse", "Turns the selection around"),
    ("fadeIn", "Fade in", "Fades the selection in from nothing, along the shape chosen"),
    ("fadeOut", "Fade out", "Fades the selection out to nothing, along the shape chosen"),
    ("crossfadeLoop", "Loop", "Crosses the selection's end over into its start and loops the sampler over it, seamlessly"),
    ("repair", "Repair", "Draws a smooth curve across a short selection: what a click leaves when it is taken out"),
];

/// The second row: level, time and processing.
pub const PROCESSES: &[(&str, &str, &str)] = &[
    ("normalize", "Normalise", "Brings the selection's peak to the level chosen"),
    ("loudness", "Loudness", "Brings the selection's integrated loudness to the LUFS chosen, its peak held to full scale"),
    ("gain", "Gain", "Makes the selection louder or quieter by the decibels chosen"),
    ("removeDc", "Remove DC", "Centres the selection on zero"),
    ("gate", "Gate", "Silences what in the selection stays under the threshold chosen"),
    ("trimSilence", "Trim silence", "Drops what lies under the threshold at both ends of the sample"),
    ("stretch", "Stretch", "Makes the selection as many times as long as chosen, at its own pitch"),
    ("pitch", "Pitch", "Moves the selection up or down by the semitones chosen, as long as it was"),
    ("effect", "Effect", "Runs the effect chosen over the selection and puts what comes out in its place"),
    ("resample", "Resample", "Converts the whole sample to the rate chosen"),
    ("mono", "To mono", "Mixes the sample's channels into one"),
];

/// The furthest gain and normalise go, in decibels.
const MAX_DB: f32 = 60.0;
/// The most silence one edit puts in, in seconds, and the most frames one stroke of the pencil draws.
const MAX_SILENCE_SECS: f64 = 600.0;
const MAX_DRAW: usize = 1 << 16;
/// The most markers a sample keeps.
const MAX_MARKERS: usize = 256;
/// The floor under which a batch trims the ends of a file, in dBFS.
const TRIM_DB: f32 = -60.0;

/// The batch dialog: the folder whose files it processes, where they go and what is done to each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Batch {
    pub folder: String,
    pub out: String,
    pub trim: bool,
    pub mono: bool,
    /// The rate to convert to, in Hz; 0 keeps each file's.
    pub rate: u32,
    pub normalize: bool,
}

impl Default for Batch {
    fn default() -> Self {
        Batch::new("")
    }
}

impl Batch {
    /// The dialog on `folder`, writing beside it.
    pub fn new(folder: &str) -> Self {
        Batch { folder: folder.to_string(), out: processed(folder), trim: true, mono: false, rate: 0, normalize: true }
    }
}

/// Where a folder's files go when nobody says: a folder beside it.
fn processed(folder: &str) -> String {
    format!("{} processed", folder.trim_end_matches(['/', '\\']))
}

/// The audio editor's window. Serde data, as the rest of [`crate::View`] is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The id of the sampler channel the editor is open on; closed without one.
    pub channel: Option<u32>,
    /// The pad whose file it is open on, of a Drum Pads channel.
    pub pad: usize,
    /// The selected frames, start before end.
    pub selection: Option<(usize, usize)>,
    /// Where an insert or a paste goes with nothing selected, and an audition starts.
    pub cursor: usize,
    /// Frames to a pixel (0 fits the whole file into the window), and the first frame shown.
    pub zoom: f64,
    pub scroll: f64,
    /// What the keys are set to: the fades' shape (an id of `CURVES`), the peak and the gain in
    /// decibels, the loudness in LUFS, the gate's and the silence trim's threshold in dBFS, the
    /// silence put in in seconds, the stretch (times as long), the pitch (semitones) and how
    /// both are made, the rate to convert to.
    pub curve: String,
    pub normalize_db: f32,
    pub gain_db: f32,
    pub lufs: f32,
    pub gate_db: f32,
    pub silence_secs: f32,
    pub ratio: f32,
    pub semitones: f32,
    pub rhythmic: bool,
    pub rate: u32,
    /// The effect the Effect key runs: a mixer slot's (insert, slot) as it is set, else a kind
    /// (its plugin id) with a factory or user preset (empty for its defaults); and how long it
    /// may ring on after the selection, in seconds.
    pub effect_slot: Option<(usize, usize)>,
    pub effect_kind: String,
    pub effect_preset: String,
    pub tail_secs: f32,
    /// The frame the audition under way started at.
    pub preview_from: usize,
    /// How it is shown: the spectrum over time instead of the waveform, the channels summed into
    /// one, the ruler in bars and beats, the selection's edges on zero crossings, the pencil in
    /// hand, the gain envelope to draw.
    pub spectrogram: bool,
    pub summed: bool,
    pub bars: bool,
    pub snap: bool,
    pub pencil: bool,
    pub show_envelope: bool,
    /// The gain envelope over the sample: (frame, decibels), in order. Applied with the edits.
    pub envelope: Vec<(usize, f32)>,
    /// The file the gain envelope was drawn on: it goes when its channel does or plays another file.
    pub envelope_file: Option<String>,
    /// Frames marked in the sample, in order.
    pub markers: Vec<usize>,
    /// The editor's own edits not yet applied, oldest first, and those undone, the next first.
    pub edits: Vec<String>,
    pub undone: Vec<String>,
    /// The tempo last found in the sample, in BPM.
    pub tempo: Option<f64>,
    /// The batch dialog, when it is open.
    pub batch: Option<Batch>,
}

impl State {
    /// The editor open on another sample: its own selection, view and marks, the same settings.
    fn on(&self, channel: Option<u32>, pad: usize) -> State {
        State {
            channel,
            pad,
            selection: None,
            cursor: 0,
            zoom: 0.0,
            scroll: 0.0,
            envelope: Vec::new(),
            envelope_file: None,
            markers: Vec::new(),
            tempo: None,
            ..self.clone()
        }
    }
}

impl Default for State {
    fn default() -> Self {
        State {
            channel: None,
            pad: 0,
            selection: None,
            cursor: 0,
            zoom: 0.0,
            scroll: 0.0,
            curve: "linear".into(),
            normalize_db: 0.0,
            gain_db: -3.0,
            lufs: -14.0,
            gate_db: -50.0,
            silence_secs: 1.0,
            ratio: 2.0,
            semitones: 2.0,
            rhythmic: false,
            rate: 44100,
            effect_slot: None,
            effect_kind: PluginKind::Reverb.id().into(),
            effect_preset: String::new(),
            tail_secs: 0.0,
            preview_from: 0,
            spectrogram: false,
            summed: false,
            bars: false,
            snap: false,
            pencil: false,
            show_envelope: false,
            envelope: Vec::new(),
            envelope_file: None,
            markers: Vec::new(),
            edits: Vec::new(),
            undone: Vec::new(),
            tempo: None,
            batch: None,
        }
    }
}

impl State {
    /// The parameters of `audio.op` for the key `op`, as the editor's settings have them.
    pub fn params(&self, op: &str) -> Value {
        let mut p = json!({
            "op": op,
            "curve": self.curve,
            "db": match op {
                "gain" => self.gain_db,
                "gate" | "trimSilence" => self.gate_db,
                _ => self.normalize_db,
            },
            "lufs": self.lufs,
            "secs": self.silence_secs,
            "ratio": self.ratio,
            "semitones": self.semitones,
            "quality": if self.rhythmic { "rhythmic" } else { "tonal" },
            "rate": self.rate,
            "tail": self.tail_secs,
            "background": true,
        });
        match self.effect_slot {
            Some((insert, slot)) => (p["insert"], p["slot"]) = (json!(insert), json!(slot)),
            None => (p["kind"], p["preset"]) = (json!(self.effect_kind), json!(self.effect_preset)),
        }
        p
    }
}

/// The file of `plugin` the editor works on: a sampler's sample, or that of pad `pad` of the Drum Pads.
pub fn file_of(plugin: &Plugin, pad: usize) -> Option<&str> {
    match plugin.kind {
        PluginKind::Sampler => Some(plugin.sample.as_str()),
        PluginKind::DrumPads => plugin.samples.get(pad).map(String::as_str),
        _ => None,
    }
}

fn file_at(s: &Session, i: usize, pad: usize) -> Option<&str> {
    s.project.channels.get(i).and_then(|c| file_of(&c.plugin, pad))
}

/// The channel a command means and the pad of it (of the Drum Pads): `channel` and `pad`, else
/// what the editor is open on, else the selected channel. Its sample must be loaded.
fn target(s: &Session, p: &Value) -> Result<(usize, usize)> {
    let editor = &s.view.audio_editor;
    let open = editor.channel.and_then(|id| s.project.channels.iter().position(|c| c.id == id));
    let i = index(p, "channel", open.unwrap_or(s.channel))?;
    let pad = index(p, "pad", if open == Some(i) { editor.pad } else { 0 })?;
    let file = file_at(s, i, pad).ok_or_else(|| Error::NotFound(format!("sampler channel {i}")))?;
    s.sample(file).ok_or_else(|| Error::NotFound(format!("channel {i} has no sample loaded")))?;
    Ok((i, pad))
}

/// Whether the editor is open on pad `pad` of channel `i`.
fn shown(s: &Session, i: usize, pad: usize) -> bool {
    let editor = &s.view.audio_editor;
    editor.channel.is_some() && editor.channel == s.project.channels.get(i).map(|c| c.id) && editor.pad == pad
}

/// Whether `w` holds the edits of pad `pad` of channel `i` as it is now.
fn holds(w: &Work, s: &Session, i: usize, pad: usize) -> bool {
    s.project.channels.get(i).is_some_and(|c| c.id == w.channel) && w.pad == pad && file_at(s, i, pad) == Some(w.file.as_str())
}

/// The audio of pad `pad` of channel `i` as the editor has it: with its edits, when it is open on it.
fn audio(s: &Session, i: usize, pad: usize) -> Result<Arc<AudioBuffer>> {
    if let Some(w) = s.editing.work.as_ref().filter(|w| holds(w, s, i, pad)) {
        return Ok(w.current());
    }
    let file = file_at(s, i, pad).ok_or_else(|| Error::NotFound(format!("sampler channel {i}")))?;
    s.sample(file).cloned().ok_or_else(|| Error::NotFound(format!("channel {i} has no sample loaded")))
}

/// [`audio`] as it is heard: under the editor's gain envelope, when it is open on it. What applying would write.
fn heard(s: &Session, i: usize, pad: usize, buf: Arc<AudioBuffer>) -> Arc<AudioBuffer> {
    let points = &s.view.audio_editor.envelope;
    if shown(s, i, pad) && !points.is_empty() { Arc::new(edit::envelope(&buf, points)) } else { buf }
}

/// A chain of edits for pad `pad` of channel `i`, starting from its file.
fn new_work(s: &Session, i: usize, pad: usize) -> Result<Work> {
    let channel = s.project.channels.get(i).ok_or_else(|| missing("channel", i))?;
    let file = file_of(&channel.plugin, pad).ok_or_else(|| Error::NotFound(format!("sampler channel {i}")))?;
    let base = s.sample(file).cloned().ok_or_else(|| Error::NotFound(format!("channel {i} has no sample loaded")))?;
    let mut work = Work::new(channel.id, pad, file.to_string(), base, s.editing.budget);
    work.most_frames = s.editing.most_frames;
    Ok(work)
}

/// The selection a command means: `from` and `to`, else the editor's selection when it is open on
/// channel `i`. In order and inside the file; `None` for neither.
fn selection(s: &Session, p: &Value, i: usize, pad: usize, frames: usize) -> Option<(usize, usize)> {
    let editor = &s.view.audio_editor;
    let chosen = editor.selection.filter(|_| shown(s, i, pad));
    if p.get("from").is_none() && p.get("to").is_none() {
        return chosen.map(|(from, to)| (from.min(to).min(frames), from.max(to).min(frames)));
    }
    let (from, to) = chosen.unwrap_or((0, frames));
    let frame = |key: &str, default: usize| num(p, key).map_or(default, |v| v.max(0.0) as usize).min(frames);
    let (from, to) = (frame("from", from), frame("to", to));
    Some((from.min(to), from.max(to)))
}

/// The frames a command means: [`selection`], else the whole file.
fn range(s: &Session, p: &Value, i: usize, pad: usize, frames: usize) -> (usize, usize) {
    selection(s, p, i, pad, frames).unwrap_or((0, frames))
}

/// Where a command puts something with nothing selected: `cursor`, else the editor's.
fn cursor(s: &Session, p: &Value, i: usize, pad: usize, frames: usize) -> usize {
    let own = if shown(s, i, pad) { s.view.audio_editor.cursor } else { 0 };
    num(p, "cursor").map_or(own, |v| v.max(0.0) as usize).min(frames)
}

/// The view's list of the edits, as the chain has them.
fn mirror(s: &mut Session) {
    let label = |step: &crate::audiochain::Step| step.label.clone();
    let (edits, undone) =
        s.editing.work.as_ref().map_or_else(Default::default, |w| (w.steps.iter().map(label).collect(), w.redo.iter().rev().map(label).collect()));
    (s.view.audio_editor.edits, s.view.audio_editor.undone) = (edits, undone);
}

/// Drops the edits and the gain envelope of a sample the editor is no longer open on, or whose
/// channel now plays another file (an undo, a project opened): run after every command.
pub(crate) fn check(s: &mut Session) {
    let editor = &s.view.audio_editor;
    let stale = s.editing.work.as_ref().is_some_and(|w| {
        let channel = s.project.channels.iter().find(|c| c.id == w.channel);
        editor.channel != Some(w.channel) || editor.pad != w.pad || channel.and_then(|c| file_of(&c.plugin, w.pad)) != Some(w.file.as_str())
    });
    if stale {
        s.editing.work = None;
        s.view.audio_editor.envelope.clear();
        mirror(s);
    }
    // The gain envelope too, once its channel is gone or plays another file.
    let editor = &s.view.audio_editor;
    if !editor.envelope.is_empty() {
        let file = s.editor_file();
        if file.is_none() || editor.envelope_file.as_deref().is_some_and(|drawn| file != Some(drawn)) {
            s.view.audio_editor.envelope.clear();
        }
    }
}

/// Drops the edits, gain envelope, marks and selection: the project they were made in goes.
pub(crate) fn forget(s: &mut Session) {
    let editor = &s.view.audio_editor;
    s.view.audio_editor = editor.on(editor.channel, editor.pad);
    s.editing.work = None;
    mirror(s);
}

/// Starts the editor afresh on a sample whose file is in `paths`, as on another sample, and drops
/// the edits of any of them: its edits, gain envelope, marks and selection were made on audio the
/// file no longer holds (a package unpacked again where one was), and [`check`] sees the same path.
pub(crate) fn forget_files(s: &mut Session, paths: &[String]) {
    let rewritten = |file: &str| paths.iter().any(|path| path == file);
    let editor = &s.view.audio_editor;
    let shown = s.project.channels.iter().find(|c| Some(c.id) == editor.channel).and_then(|c| file_of(&c.plugin, editor.pad));
    let shown = shown.is_some_and(rewritten);
    if shown {
        s.view.audio_editor = editor.on(editor.channel, editor.pad);
    }
    if shown || s.editing.work.as_ref().is_some_and(|w| rewritten(&w.file)) {
        s.editing.work = None;
        mirror(s);
        s.with_renderer(|r| r.preview(None));
    }
}

impl Session {
    /// The audio the editor shows: the sample it is open on, with the edits not yet applied.
    pub fn editor_audio(&self) -> Option<Arc<AudioBuffer>> {
        let editor = &self.view.audio_editor;
        let i = self.project.channels.iter().position(|c| Some(c.id) == editor.channel)?;
        audio(self, i, editor.pad).ok()
    }

    /// The file the editor is open on, as its channel plays it now.
    pub fn editor_file(&self) -> Option<&str> {
        let editor = &self.view.audio_editor;
        self.project.channels.iter().find(|c| Some(c.id) == editor.channel).and_then(|c| file_of(&c.plugin, editor.pad))
    }

    /// Whether the editor has edits or a gain envelope not yet applied. (An envelope over a sample
    /// its channel no longer plays, once an undo took it back, is none.)
    pub fn editor_pending(&self) -> bool {
        let envelope = !self.view.audio_editor.envelope.is_empty() && self.envelope_is_over_its_sample();
        envelope || self.editing.work.as_ref().is_some_and(|w| w.has_edits())
    }

    /// Whether the editor still shows the sample its gain envelope was drawn over, which its work tells.
    fn envelope_is_over_its_sample(&self) -> bool {
        let editor = &self.view.audio_editor;
        let shown = self.project.channels.iter().position(|c| Some(c.id) == editor.channel);
        shown.zip(self.editing.work.as_ref()).is_some_and(|(i, w)| holds(w, self, i, editor.pad))
    }

    /// Puts the gain envelope `points` over the sample the editor shows, unless the file it would make
    /// could not be loaded again.
    pub fn draw_envelope(&mut self, points: Vec<(usize, f32)>) -> Result<()> {
        if let Some(audio) = self.editor_audio().filter(|_| !points.is_empty()) {
            fits_file(&audio, self.editing.most_frames)?;
            if !self.envelope_is_over_its_sample() {
                let editor = &self.view.audio_editor;
                let shown = self.project.channels.iter().position(|c| Some(c.id) == editor.channel);
                self.editing.work = shown.map(|i| new_work(self, i, editor.pad)).transpose()?.map(Arc::new);
            }
        }
        self.view.audio_editor.envelope = points;
        Ok(())
    }

    /// The edits of the editor that are not applied yet, if any: unsaved work, though no change of
    /// the project.
    pub fn editor_edits(&self) -> Option<PendingEdits> {
        let work = self.editing.work.as_ref().filter(|_| self.editor_pending())?;
        Some(PendingEdits { version: work.version, envelope: self.view.audio_editor.envelope.clone() })
    }

    /// Applies the editor's edits with their audio next to the recovery copies, for an exit without
    /// an answer about them.
    pub fn keep_editor_edits(&mut self) -> Result<()> {
        let dir = crate::autosave::data_dir().ok_or_else(|| Error::Io("no user data folder to keep the edits in".into()))?;
        if commit_in(self, &dir)?.is_some() {
            // No command did it, so nothing else counts it as a change.
            (self.dirty, self.revision) = (true, self.revision + 1);
        }
        Ok(())
    }
}

fn open(s: &mut Session, p: &Value) -> Result<Value> {
    if flag(p, "open")? == Some(false) {
        let applied = commit(s)?;
        s.view.audio_editor.channel = None;
        s.editing.work = None;
        mirror(s);
        s.with_renderer(|r| r.preview(None));
        return Ok(json!({"open": false, "applied": applied}));
    }
    let (i, pad) = target(s, p)?;
    let applied = if shown(s, i, pad) { None } else { commit(s)? };
    let mut answer = json!({"open": true, "channel": i, "pad": pad});
    if let Some(applied) = applied {
        answer["applied"] = applied;
    }
    let id = s.project.channels.get(i).map(|c| c.id);
    let editor = &mut s.view.audio_editor;
    if (editor.channel, editor.pad) != (id, pad) {
        *editor = editor.on(id, pad);
        s.editing.work = None;
        mirror(s);
    }
    Ok(answer)
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, pad) = target(s, p)?;
    let buf = audio(s, i, pad)?;
    let frames = buf.frames();
    let reach = (buf.sample_rate / 100) as usize;
    let snap = flag(p, "snap")?.unwrap_or(false);
    let snap = |frame: usize| if snap { edit::zero_crossing(&buf, frame, reach) } else { frame };
    let (from, to) = range(s, p, i, pad, frames);
    let chosen = (p.get("from").is_some() || p.get("to").is_some()) && from < to;
    let put = num(p, "cursor").map(|_| cursor(s, p, i, pad, frames));
    let editor = &mut s.view.audio_editor;
    editor.selection = chosen.then(|| (snap(from), snap(to))).filter(|(from, to)| from < to);
    editor.cursor = put.unwrap_or(editor.cursor);
    Ok(json!({"selection": editor.selection, "cursor": editor.cursor}))
}

fn preview(s: &mut Session, p: &Value) -> Result<Value> {
    if flag(p, "stop")? == Some(true) {
        s.with_renderer(|r| r.preview(None));
        return Ok(json!({"playing": false}));
    }
    let (i, pad) = target(s, p)?;
    let buf = heard(s, i, pad, audio(s, i, pad)?);
    let frames = buf.frames();
    let (from, to) = range(s, p, i, pad, frames);
    let to = if to == from { frames } else { to };
    let audio = if (from, to) == (0, frames) { buf } else { Arc::new(edit::cut(&buf, from, to)) };
    s.view.audio_editor.preview_from = from;
    s.with_renderer(|r| r.preview(Some(audio)));
    Ok(json!({"playing": true, "from": from, "to": to}))
}

/// The name of an op's key, else the op itself.
fn caption(op: &str) -> String {
    EDITS.iter().chain(PROCESSES).find(|o| o.0 == op).map_or(op, |o| o.1).to_string()
}

fn curve_of(p: &Value) -> Result<Curve> {
    match text(p, "curve") {
        None => Ok(Curve::Linear),
        Some(id) => CURVES.iter().find(|c| c.1 == id).map(|c| c.0).ok_or_else(|| {
            let known: Vec<&str> = CURVES.iter().map(|c| c.1).collect();
            Error::BadParam(format!("curve '{id}' is none of {}", known.join(", ")))
        }),
    }
}

/// The edit `op` names, with its settings from `p`, over `from..to` of audio at `rate`.
fn parse(op: &str, p: &Value, (from, to): (usize, usize), rate: u32) -> Result<Edit> {
    let curve = curve_of(p)?;
    let db = num(p, "db").map(|v| (v as f32).clamp(-MAX_DB, MAX_DB));
    let quality = match text(p, "quality") {
        None | Some("tonal") => Quality::Tonal,
        Some("rhythmic") => Quality::Rhythmic,
        Some(other) => return Err(Error::BadParam(format!("quality '{other}' is neither tonal nor rhythmic"))),
    };
    let finite = |key: &str| need(p, key).and_then(|v| if v.is_finite() { Ok(v) } else { Err(Error::BadParam(format!("'{key}' must be a number"))) });
    Ok(match op {
        "trim" => Edit::Trim,
        "delete" => Edit::Delete,
        "silence" => Edit::Silence,
        "insertSilence" => {
            let secs = num(p, "secs").unwrap_or(1.0);
            Edit::InsertSilence((if secs.is_finite() { secs.clamp(0.0, MAX_SILENCE_SECS) } else { 0.0 } * f64::from(rate)) as usize)
        }
        "fadeIn" => Edit::FadeIn(curve),
        "fadeOut" => Edit::FadeOut(curve),
        "reverse" => Edit::Reverse,
        "normalize" => Edit::Normalize(db.unwrap_or(0.0)),
        "loudness" => Edit::Loudness(num(p, "lufs").map_or(-14.0, |v| (v as f32).clamp(-60.0, 0.0))),
        "gain" => Edit::Gain(db.ok_or_else(|| Error::BadParam("'db' (decibels) is required for gain".into()))?),
        "removeDc" => Edit::RemoveDc,
        "gate" => Edit::Gate(db.unwrap_or(-50.0)),
        "trimSilence" => Edit::TrimSilence(db.unwrap_or(TRIM_DB)),
        "crossfadeLoop" => Edit::CrossfadeLoop(num(p, "fade").map_or((to - from) / 10, |v| v.max(0.0) as usize)),
        "repair" => Edit::Repair,
        "stretch" => Edit::Stretch(finite("ratio")?.clamp(1.0 / 16.0, 16.0), quality),
        "pitch" => Edit::Pitch(finite("semitones")?.clamp(-24.0, 24.0) as f32, quality),
        "resample" => Edit::Resample(finite("rate")?.clamp(f64::from(RATES.0), f64::from(RATES.1)) as u32),
        "mono" => Edit::Mono,
        other => {
            let known: Vec<&str> = EDITS.iter().chain(PROCESSES).map(|op| op.0).chain(["draw"]).collect();
            return Err(Error::BadParam(format!("op '{other}' is none of {}", known.join(", "))));
        }
    })
}

/// The edit `p` asks of pad `pad` of channel `i` whose audio is `buf`, as a step of the chain
/// and its label. `None` for what makes no step (a copy, an effect still rendering) and the answer to give.
fn step_of(s: &mut Session, p: &Value, (i, pad): (usize, usize), buf: &Arc<AudioBuffer>) -> Result<std::result::Result<(String, Op), Value>> {
    let frames = buf.frames();
    let op = text(p, "op").ok_or_else(|| Error::BadParam("'op' is required".into()))?;
    let chosen = selection(s, p, i, pad, frames);
    let (from, to) = chosen.unwrap_or((0, frames));
    let at = chosen.map_or_else(|| cursor(s, p, i, pad, frames), |(from, _)| from);
    let picked = || chosen.filter(|(from, to)| from < to).ok_or_else(|| Error::BadParam(format!("{}: select something first", caption(op))));
    let label = caption(op);
    let made = match op {
        "copy" | "cut" => {
            let (from, to) = picked()?;
            // Work::push refuses an empty sample. Keep the last copy if the cut cannot go ahead.
            if op == "cut" && (from, to) == (0, frames) {
                return Err(Error::BadParam("that would leave no audio at all".into()));
            }
            s.editing.clipboard = Some(Arc::new(edit::cut(buf, from, to)));
            if op == "copy" {
                return Ok(Err(json!({"copied": to - from})));
            }
            Op::Edit(Edit::Delete, from, to)
        }
        "paste" | "pasteMix" => {
            let audio = s.editing.clipboard.clone().ok_or_else(|| Error::BadParam("nothing has been cut or copied yet".into()))?;
            let mix = op == "pasteMix";
            let (from, to) = if mix { (at, at) } else { chosen.unwrap_or((at, at)) };
            Op::Paste { from, to, audio, mix }
        }
        "draw" => {
            let values: Vec<f32> = p
                .get("values")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(MAX_DRAW)
                .map(|v| v.as_f64().unwrap_or(0.0).clamp(-1.0, 1.0) as f32)
                .collect();
            let from = num(p, "from").ok_or_else(|| Error::BadParam("'from' (frame) is required for draw".into()))?.max(0.0) as usize;
            let (from, lane) = (from.min(frames), p.get("lane").and_then(whole));
            let to = (from + values.len()).min(frames);
            if from == to {
                return Err(Error::BadParam("nothing was drawn: 'values' are the samples from 'from' on".into()));
            }
            let mut drawn = edit::cut(buf, from, to);
            for (_, channel) in drawn.channels.iter_mut().enumerate().filter(|(c, _)| lane.is_none_or(|lane| lane == *c)) {
                channel.iter_mut().zip(&values).for_each(|(s, v)| *s = *v);
            }
            Op::Paste { from, to, audio: Arc::new(drawn), mix: false }
        }
        "effect" => return effect(s, p, (i, pad), buf, picked().ok().unwrap_or((from, to))),
        _ => {
            let what = parse(op, p, (from, to), buf.sample_rate)?;
            let (from, to) = if matches!(what, Edit::InsertSilence(_)) { (at, at) } else { (from, to) };
            if from == to && !what.at_a_point() {
                return Err(Error::BadParam("there is no audio in that range".into()));
            }
            if what == Edit::Repair && to - from > MAX_REPAIR {
                return Err(Error::BadParam(format!("Repair is for a click: select {MAX_REPAIR} frames or fewer (zoom in)")));
            }
            Op::Edit(what, from, to)
        }
    };
    Ok(Ok((label, made)))
}

/// Runs an effect over `from..to`, on a job (in the background with `background`), and once it
/// is rendered makes the step that puts it in: the selection replaced by what came out, its tail
/// mixed over what follows. The job hands it back here with `job`, `from`, `to` and the chain's
/// version as they were when it started: the audio must not have changed meanwhile.
fn effect(
    s: &mut Session,
    p: &Value,
    (i, pad): (usize, usize),
    buf: &Arc<AudioBuffer>,
    (from, to): (usize, usize),
) -> Result<std::result::Result<(String, Op), Value>> {
    let version = s.editing.work.as_ref().filter(|w| holds(w, s, i, pad)).map_or(0, |w| w.version);
    let (slots, name) = effect_slots(s, p)?;
    let mut asked = p.clone();
    if p.get("job").is_none() {
        if from == to {
            return Err(Error::BadParam("there is no audio in that range".into()));
        }
        // Placed where it was taken from, whatever the editor is on by then.
        (asked["channel"], asked["pad"], asked["from"], asked["to"], asked["version"]) = (json!(i), json!(pad), json!(from), json!(to), json!(version));
    } else if p.get("version").and_then(Value::as_u64) != Some(version) {
        return Err(Error::BadParam("the sample was edited while the effect rendered: run it again".into()));
    }
    // The effects run at the audio's own rate: one far outside the usual is not rendered at.
    if !loopcraft_audio::IMPULSE_RATES.contains(&buf.sample_rate) {
        let (lo, hi) = (loopcraft_audio::IMPULSE_RATES.start(), loopcraft_audio::IMPULSE_RATES.end());
        return Err(Error::BadParam(format!("effects cannot be applied to audio at {} Hz: its rate must be {lo} to {hi} Hz", buf.sample_rate)));
    }
    // Nor is a reverb's impulse response taken to a rate it cannot be resampled to.
    for path in slots.iter().filter(|slot| slot.plugin.kind == PluginKind::Convolution).flat_map(|slot| slot.plugin.files()) {
        if let Some(why) = s.sample(path).and_then(|ir| loopcraft_audio::impulse_rate_problem(ir.sample_rate, buf.sample_rate)) {
            return Err(Error::BadParam(format!("{path}: {why}")));
        }
    }
    s.may_load(slots.iter().map(|slot| &slot.plugin))?;
    let tail = num(p, "tail").map_or(0.0, |t| if t.is_finite() { t.clamp(0.0, 30.0) as f32 } else { 0.0 });
    let tempo = s.project.tempo;
    let (input, bank) = (edit::cut(buf, from, to), s.bank());
    let mut out = jobs::run(s, &asked, format!("Effect: {name}"), Some("audio.op"), |_| Ok(EffectJob(Some(FxRender::new(slots, input, tail, tempo, &bank)))))?;
    let Some(rendered) = out.audio.pop() else { return Ok(Err(out.value)) };
    // What follows the selection, under the tail.
    let under = edit::cut(buf, to, (from + rendered.frames()).min(buf.frames()));
    let audio = edit::mix(&rendered, to - from, &under);
    Ok(Ok((format!("Effect: {name}"), Op::Paste { from, to: to + under.frames(), audio: Arc::new(audio), mix: false })))
}

/// The effect `p` names: a mixer slot's as it is set (`insert`, `slot`), else a `kind` with its
/// `preset`. And what to call it.
fn effect_slots(s: &Session, p: &Value) -> Result<(Vec<EffectSlot>, String)> {
    if p.get("insert").is_some_and(|v| !v.is_null()) {
        let (insert, slot) = (index(p, "insert", 0)?, index(p, "slot", 0)?);
        let fx = s.project.mixer.get(insert).ok_or_else(|| missing("mixer track", insert))?.effects.get(slot).ok_or_else(|| missing("effect slot", slot))?;
        let name = fx.plugin.kind.label().to_string();
        return Ok((vec![EffectSlot { enabled: true, ..fx.clone() }], name));
    }
    let id = text(p, "kind").ok_or_else(|| Error::BadParam("'kind' (an effect's plugin id), or 'insert' and 'slot' (a mixer slot), is required".into()))?;
    let kind = PluginKind::from_id(id).filter(|k| !k.is_generator()).ok_or_else(|| Error::BadParam(format!("'{id}' is no effect")))?;
    let mut plugin = Plugin::new(kind);
    let preset = text(p, "preset").filter(|name| !name.is_empty());
    if let Some(name) = preset {
        crate::presets::load(&mut plugin, name, s.grants())?;
    }
    let name = preset.map_or_else(|| kind.label().to_string(), |preset| format!("{} {preset}", kind.label()));
    Ok((vec![EffectSlot { plugin, ..EffectSlot::default() }], name))
}

/// Moves the editor's markers and envelope along with what `op` did to `before`.
fn follow(state: &mut State, op: &Op, before: &AudioBuffer, after: usize) {
    for at in &mut state.markers {
        *at = op.moves(*at, before, after);
    }
    state.markers.dedup();
    for (at, _) in &mut state.envelope {
        *at = op.moves(*at, before, after);
    }
}

fn op(s: &mut Session, p: &Value) -> Result<Value> {
    if text(p, "op") == Some("effect") {
        flag(p, "background")?;
    }
    let (i, pad) = target(s, p)?;
    if !shown(s, i, pad) {
        if s.editor_pending() {
            return Err(Error::BadParam("the editor has edits on another sample: apply or revert them first".into()));
        }
        open(s, &json!({"channel": i, "pad": pad}))?;
    }
    if !s.editing.work.as_ref().is_some_and(|w| holds(w, s, i, pad)) {
        s.editing.work = Some(new_work(s, i, pad)?.into());
    }
    let buf = audio(s, i, pad)?;
    let (label, made) = match step_of(s, p, (i, pad), &buf)? {
        Ok(step) => step,
        Err(answer) => return Ok(answer),
    };
    let editor = &s.view.audio_editor;
    let marks: Marks = (editor.markers.clone(), editor.envelope.clone());
    let Some(w) = s.editing.work.as_mut().map(Arc::make_mut) else { return Err(Error::NotFound("the editor's edits".into())) };
    let (after, moved) = w.push(label, made.clone(), marks)?;
    let editor = &mut s.view.audio_editor;
    follow(editor, &made, &buf, after.frames());
    if moved {
        // What was selected is somewhere else now, or gone.
        let at = match made {
            Op::Edit(_, from, _) | Op::Paste { from, .. } => from,
        };
        (editor.selection, editor.cursor) = (None, at.min(after.frames()));
    }
    mirror(s);
    Ok(json!({"channel": i, "pad": pad, "frames": after.frames(), "edits": s.view.audio_editor.edits.len()}))
}

fn step(s: &mut Session, back: bool) -> Result<Value> {
    let editor = &mut s.view.audio_editor;
    let Some(w) = s.editing.work.as_mut().map(Arc::make_mut) else { return Ok(json!({"changed": false})) };
    let Some(step) = (if back { w.undo() } else { w.redo() }) else { return Ok(json!({"changed": false})) };
    // The step keeps the marks of the other side of it.
    let label = step.label.clone();
    std::mem::swap(&mut step.marks.0, &mut editor.markers);
    std::mem::swap(&mut step.marks.1, &mut editor.envelope);
    if step.moved {
        editor.selection = None;
    }
    let frames = w.current().frames();
    editor.cursor = editor.cursor.min(frames);
    mirror(s);
    Ok(json!({"changed": true, "step": label, "frames": frames}))
}

fn revert(s: &mut Session, _: &Value) -> Result<Value> {
    let editor = &mut s.view.audio_editor;
    let dropped = s.editing.work.take().map_or(0, |w| {
        let count = w.steps.len();
        if let Some(markers) = Arc::unwrap_or_clone(w).revert_markers() {
            editor.markers = markers;
        }
        count
    });
    editor.envelope.clear();
    editor.selection = None;
    mirror(s);
    Ok(json!({"dropped": dropped}))
}

/// Writes the editor's edits (under its gain envelope) as the next edit file of its sample and
/// points the channel at it. `None` when there is nothing to apply.
fn commit(s: &mut Session) -> Result<Option<Value>> {
    if !s.editor_pending() {
        return Ok(None);
    }
    commit_in(s, &s.output_dir()?)
}

/// [`commit`], with the edit file in the folder `dir`.
fn commit_in(s: &mut Session, dir: &Path) -> Result<Option<Value>> {
    let editor = &s.view.audio_editor;
    let Some(i) = s.project.channels.iter().position(|c| Some(c.id) == editor.channel) else { return Ok(None) };
    let pad = editor.pad;
    let Some(work) = s.editing.work.as_ref().filter(|w| holds(w, s, i, pad)) else { return Ok(None) };
    if !work.has_edits() && editor.envelope.is_empty() {
        return Ok(None);
    }
    let out = edit::envelope(&*audio(s, i, pad)?, &editor.envelope);
    let regions = work.regions();
    let written = write(s, dir, (i, pad), out, regions.moved, regions.looped)?;
    s.editing.work = None;
    s.view.audio_editor.envelope.clear();
    mirror(s);
    Ok(Some(written))
}

/// Writes `out` in the folder `dir` as the next edit file of pad `pad` of channel `i` and points it
/// there. `moved`: audio moved in time, so the sampler's regions go back to the whole file;
/// `looped`: the loop a loop edit made, in frames of `out`.
fn write(s: &mut Session, dir: &Path, (i, pad): (usize, usize), out: AudioBuffer, moved: bool, looped: Option<(usize, usize)>) -> Result<Value> {
    let (left, channels) = (out.frames(), out.channels.len());
    if left == 0 {
        return Err(Error::BadParam("that would leave no audio at all".into()));
    }
    fits_file(&out, s.editing.most_frames)?;
    let stem = edit_stem(file_at(s, i, pad).unwrap_or("")).to_string();
    let path = Session::keep_wav_in(dir, &out, |n| format!("{stem} edit {n}.wav"))?;
    s.add_sample(&path, out);
    let plugin = &mut s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))?.plugin;
    let base = pad * drum_pads::STRIDE;
    let kit = plugin.set_pad(pad, &path);
    if !kit {
        plugin.sample.clone_from(&path);
    }
    // (An input the new file no longer has, once it is mono, would play silence.)
    let has = |(first, count): (u16, u16)| usize::from(first) + usize::from(count) <= channels;
    plugin.part = plugin.part.map(|part| if has(part) { part } else { (0, channels.min(2) as u16) });
    let fraction = |frame: usize| frame as f32 / left as f32;
    let regions: Vec<(usize, f32)> = match looped {
        // Where the regions were is not where they would be now: back to the whole file.
        _ if moved && kit => vec![(base + drum_pads::START, 0.0), (base + drum_pads::END, 1.0)],
        // (A pad plays its region once: there is no loop to set.)
        _ if kit => Vec::new(),
        Some((from, to)) => {
            let whole = if moved { vec![(sampler::START, 0.0), (sampler::END, 1.0)] } else { Vec::new() };
            whole.into_iter().chain([(sampler::LOOP, 1.0), (sampler::LOOP_START, fraction(from)), (sampler::LOOP_END, fraction(to))]).collect()
        }
        None if moved => vec![(sampler::START, 0.0), (sampler::END, 1.0), (sampler::LOOP_START, 0.0), (sampler::LOOP_END, 1.0)],
        None => Vec::new(),
    };
    for (param, value) in regions {
        plugin.set(param, value);
    }
    Ok(json!({"channel": i, "pad": pad, "path": path, "frames": left}))
}

/// The name an edit of the file `sample` goes by, without its number: an edit of an edit keeps
/// the first name.
fn edit_stem(sample: &str) -> &str {
    let stem = Path::new(sample).file_stem().and_then(|n| n.to_str()).filter(|n| !n.is_empty()).unwrap_or("Sample");
    match stem.rsplit_once(" edit ") {
        Some((base, n)) if !base.is_empty() && n.parse::<u32>().is_ok() => base,
        _ => stem,
    }
}

fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    // Made and written at once: an effect renders here and now.
    let mut p = if p.is_object() { p.clone() } else { json!({}) };
    p["background"] = json!(false);
    let p = &p;
    let (i, pad) = target(s, p)?;
    let dir = s.output_dir()?;
    if shown(s, i, pad) {
        // The editor's own edits, this one last, written together.
        let buf = audio(s, i, pad)?;
        let (from, to) = range(s, p, i, pad, buf.frames());
        op(s, p)?;
        let mut out = commit_in(s, &dir)?.ok_or_else(|| Error::BadParam("there was nothing to apply".into()))?;
        (out["from"], out["to"]) = (json!(from), json!(to));
        return Ok(out);
    }
    // An edit of a sample the editor is not open on: a chain of one, kept apart from the editor's.
    let buf = audio(s, i, pad)?;
    let (from, to) = range(s, p, i, pad, buf.frames());
    let mut work = new_work(s, i, pad)?;
    let (label, made) = match step_of(s, p, (i, pad), &buf)? {
        Ok(step) => step,
        Err(answer) => return Ok(answer),
    };
    work.push(label, made, Marks::default())?;
    let regions = work.regions();
    let mut out = write(s, &dir, (i, pad), (*work.current()).clone(), regions.moved, regions.looped)?;
    (out["from"], out["to"]) = (json!(from), json!(to));
    Ok(out)
}

fn envelope(s: &mut Session, p: &Value) -> Result<Value> {
    let audio = s.editor_audio().ok_or_else(|| Error::BadParam("the audio editor is not open".into()))?;
    let frames = audio.frames();
    let point = |v: &Value| Some((v.get(0)?.as_f64()?.max(0.0) as usize, v.get(1)?.as_f64().filter(|db| db.is_finite())? as f32));
    let mut points: Vec<(usize, f32)> = p.get("points").and_then(Value::as_array).into_iter().flatten().filter_map(point).take(MAX_MARKERS).collect();
    for (at, db) in &mut points {
        (*at, *db) = ((*at).min(frames), db.clamp(-60.0, 12.0));
    }
    points.sort_by_key(|(at, _)| *at);
    s.draw_envelope(points)?;
    s.view.audio_editor.envelope_file = s.editor_file().map(str::to_string);
    Ok(json!({"points": s.view.audio_editor.envelope}))
}

fn marker(s: &mut Session, p: &Value) -> Result<Value> {
    let frames = s.editor_audio().ok_or_else(|| Error::BadParam("the audio editor is not open".into()))?.frames();
    let editor = &mut s.view.audio_editor;
    if flag(p, "clear")? == Some(true) {
        editor.markers.clear();
    } else if let Some(n) = p.get("remove") {
        let n = whole(n).filter(|n| *n < editor.markers.len()).ok_or_else(|| Error::BadParam(format!("there is no marker {n}")))?;
        editor.markers.remove(n);
    } else {
        let at = num(p, "at").map_or(editor.cursor, |v| v.max(0.0) as usize).min(frames);
        if editor.markers.len() >= MAX_MARKERS {
            return Err(Error::BadParam(format!("a sample keeps {MAX_MARKERS} markers at most")));
        }
        if let Err(n) = editor.markers.binary_search(&at) {
            editor.markers.insert(n, at);
        }
    }
    Ok(json!({"markers": editor.markers}))
}

fn markers_to_pads(s: &mut Session, _: &Value) -> Result<Value> {
    let editor = &s.view.audio_editor;
    let i = s.project.channels.iter().position(|c| Some(c.id) == editor.channel).ok_or_else(|| Error::BadParam("the audio editor is not open".into()))?;
    if editor.markers.is_empty() {
        return Err(Error::BadParam("mark the sample first: each stretch between two markers becomes a pad".into()));
    }
    // The pads play the sample as it is heard in the editor: its edits are applied first.
    commit(s)?;
    let pad = s.view.audio_editor.pad;
    let file = file_at(s, i, pad).ok_or_else(|| missing("channel", i))?.to_string();
    let frames = s.sample(&file).map_or(0, |buf| buf.frames()).max(1);
    let mut cuts: Vec<usize> = std::iter::once(0).chain(s.view.audio_editor.markers.iter().copied()).chain([frames]).filter(|at| *at <= frames).collect();
    cuts.dedup();
    let name = format!("{} pads", Path::new(&file).file_stem().and_then(|n| n.to_str()).unwrap_or("Sample"));
    let mut plugin = Plugin::new(PluginKind::DrumPads);
    let mut pads = 0;
    for (pad, span) in cuts.windows(2).take(drum_pads::PADS).enumerate() {
        if let [from, to] = *span {
            plugin.set_pad(pad, &file);
            plugin.set(pad * drum_pads::STRIDE + drum_pads::START, from as f32 / frames as f32);
            plugin.set(pad * drum_pads::STRIDE + drum_pads::END, to as f32 / frames as f32);
            pads += 1;
        }
    }
    crate::commands::room_in_rack(s, 1)?;
    let channel = s.edit().add_channel(Channel { name, plugin, ..Channel::default() }).ok_or_else(crate::commands::rack_full)?;
    s.channel = channel;
    Ok(json!({"channel": channel, "pads": pads}))
}

/// At least the bytes of a float WAV of `frames` frames of `channels` channels with `cues` cue
/// points: its samples and cue points, and room to spare for its headers.
pub(crate) fn float_wav_bytes(frames: usize, channels: usize, cues: usize) -> u64 {
    (frames as u64).saturating_mul(channels as u64).saturating_mul(4).saturating_add((cues as u64).saturating_mul(24)).saturating_add(1024)
}

/// Why a float WAV of `frames` frames of `channels` channels with `cues` cue points could not be
/// loaded again, if it could not.
pub(crate) fn float_wav_unfit(frames: usize, channels: usize, cues: usize) -> Option<String> {
    wav_unfit(frames, float_wav_bytes(frames, channels, cues), loopcraft_audiofile::MAX_FRAMES)
}

/// An error if the edit file of `audio`, 24-bit PCM, could not be loaded again.
pub(crate) fn fits_file(audio: &AudioBuffer, most_frames: usize) -> Result<()> {
    let samples = (audio.frames() as u64).saturating_mul(audio.channels.len() as u64);
    // (With room to spare for its headers.)
    let bytes = samples.saturating_mul(3).saturating_add(1024);
    wav_unfit(audio.frames(), bytes, most_frames).map_or(Ok(()), |why| Err(Error::BadParam(why)))
}

/// Why a WAV of `frames` frames and `bytes` bytes could not be loaded again, if it could not: more
/// frames than the decoder takes, or more bytes than a sample file may have.
fn wav_unfit(frames: usize, bytes: u64, most_frames: usize) -> Option<String> {
    let advice = "make the sample shorter, mono or of a lower rate first";
    if frames > most_frames {
        return Some(format!("the WAV file would hold {frames} frames, more than the {most_frames} a sample can have to load again: {advice}"));
    }
    let mb = |n: u64| n.div_ceil(1 << 20);
    (bytes > crate::MAX_FILE_BYTES)
        .then(|| format!("the WAV file would be {} MB, more than the {} MB a sample can be to load again: {advice}", mb(bytes), mb(crate::MAX_FILE_BYTES)))
}

/// A Slicer on the editor's sample, cut at its markers. The sample as it is heard in the editor
/// (with its edits, under its gain envelope) is written as a new file with the markers in it as
/// cue points, which other audio software reads too, so they stay with it. The edits stay in the
/// editor, and the channel it is open on keeps its file.
fn markers_to_slicer(s: &mut Session, _: &Value) -> Result<Value> {
    let editor = &s.view.audio_editor;
    let closed = || Error::BadParam("the audio editor is not open".into());
    let i = s.project.channels.iter().position(|c| Some(c.id) == editor.channel).ok_or_else(closed)?;
    let heard = s.editor_audio().ok_or_else(closed)?;
    let frames = heard.frames();
    let markers: Vec<usize> = editor.markers.iter().copied().filter(|at| *at > 0 && *at < frames).collect();
    if markers.is_empty() {
        return Err(Error::BadParam("mark the sample first: a slice starts at each marker inside it".into()));
    }
    // A slice for each key the Slicer has: more would leave the last ones unplayed.
    if markers.len() >= loopcraft_audio::SLICE_KEYS {
        let most = loopcraft_audio::SLICE_KEYS - 1;
        return Err(Error::BadParam(format!("a Slicer plays {} slices at most: keep {most} markers inside the sample, not {}", most + 1, markers.len())));
    }
    // A file that cannot be loaded again would leave the saved Slicer silent: nothing is made.
    if let Some(why) = float_wav_unfit(frames, heard.channels.len(), markers.len()) {
        return Err(Error::BadParam(why));
    }
    let audio = edit::envelope(&heard, &editor.envelope);
    let stem = edit_stem(file_at(s, i, editor.pad).unwrap_or("")).to_string();
    crate::commands::room_in_rack(s, 1)?;
    // Float, so what is over full scale in the sample (a float file's peaks) is kept as it is heard.
    let path = s.keep_marked_wav(&audio, &markers, WavFormat::Float32, |n| format!("{stem} slices {n}.wav"))?;
    s.add_marked_sample(&path, audio, markers);
    let mut plugin = Plugin { sample: path.clone(), ..Plugin::new(PluginKind::Slicer) };
    plugin.set(slicer::MODE, 2.0);
    let slices = s.slice_frames(&plugin).len();
    let group = crate::commands::shown_group(s);
    let channel =
        s.edit().add_channel(Channel { name: format!("{stem} slices"), plugin, group, ..Channel::default() }).ok_or_else(crate::commands::rack_full)?;
    s.channel = channel;
    Ok(json!({"channel": channel, "slices": slices, "path": path}))
}

/// The selection (else the whole sample) as the editor plays it, written as a new file and placed
/// as a take (`record.import`): a sampler channel of its own and an audio clip
/// at the song position. The edits stay in the editor, and the channel it is open on keeps its file.
fn to_playlist(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, pad) = target(s, p)?;
    let buf = audio(s, i, pad)?;
    let frames = buf.frames();
    let (from, to) = range(s, p, i, pad, frames);
    if from == to {
        return Err(Error::BadParam("there is no audio in that range".into()));
    }
    if let Some(why) = float_wav_unfit(to - from, buf.channels.len(), 0) {
        return Err(Error::BadParam(why));
    }
    // Refused before anything is written: a full rack leaves no file behind.
    crate::commands::room_in_rack(s, 1)?;
    let stem = edit_stem(file_at(s, i, pad).unwrap_or("")).to_string();
    let heard = heard(s, i, pad, buf);
    let out = if (from, to) == (0, frames) { Arc::unwrap_or_clone(heard) } else { edit::cut(&heard, from, to) };
    let path = s.keep_marked_wav(&out, &[], WavFormat::Float32, |n| format!("{stem} clip {n}.wav"))?;
    let bank = s.bank();
    s.add_sample(&path, out);
    let mut take = json!({"path": path, "tick": tick(p, "tick").unwrap_or_else(|| crate::arrange::playhead(s))});
    if let Some(track) = p.get("track") {
        take["track"] = track.clone();
    }
    // A take turned away (a track locked to patterns) leaves no file behind either.
    let mut placed = crate::bounce::sub(s, "record.import", &take).inspect_err(|_| {
        s.bank = bank;
        let _ = std::fs::remove_file(&path);
    })?;
    (placed["from"], placed["to"], placed["frames"]) = (json!(from), json!(to), json!(to - from));
    Ok(placed)
}

fn measure(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, pad) = target(s, p)?;
    let buf = audio(s, i, pad)?;
    let (from, to) = range(s, p, i, pad, buf.frames());
    let levels = edit::levels(&buf, from, to);
    let finite = |v: f64| v.is_finite().then_some(v);
    Ok(json!({"from": from, "to": to, "peak": levels.peak, "rms": levels.rms, "lufs": finite(levels.lufs)}))
}

fn detect_tempo(s: &mut Session, p: &Value) -> Result<Value> {
    let set = flag(p, "set")?.unwrap_or(false);
    let (i, pad) = target(s, p)?;
    let buf = audio(s, i, pad)?;
    let (from, to) = range(s, p, i, pad, buf.frames());
    let bpm = loopcraft_dsp::tempo(&edit::cut(&buf, from, to)).ok_or_else(|| Error::BadParam("no steady beat was found: it needs a few clear hits".into()))?;
    if shown(s, i, pad) {
        s.view.audio_editor.tempo = Some(bpm);
    }
    if set {
        let plugin = &mut s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))?.plugin;
        if plugin.kind != PluginKind::Sampler {
            return Err(Error::BadParam("only a sampler has a stretch tempo".into()));
        }
        plugin.set(sampler::TEMPO, bpm as f32);
    }
    Ok(json!({"bpm": bpm}))
}

/// The edits a batch makes of each file: those `ops` lists, else those the dialog has ticked.
fn batch_edits(s: &Session, p: &Value) -> Result<Vec<Edit>> {
    let Some(ops) = p.get("ops") else {
        let b = s.view.audio_editor.batch.clone().unwrap_or_default();
        let (trim, mono, rate, peak) = (b.trim.then_some(Edit::TrimSilence(TRIM_DB)), b.mono.then_some(Edit::Mono), b.rate, s.view.audio_editor.normalize_db);
        let normalize = b.normalize.then_some(Edit::Normalize(peak));
        return Ok([trim, mono, (rate > 0).then(|| Edit::Resample(rate.clamp(RATES.0, RATES.1))), normalize].into_iter().flatten().collect());
    };
    let ops = ops.as_array().ok_or_else(|| Error::BadParam("'ops' is a list of edits: [{\"op\": \"normalize\"}, …]".into()))?;
    let edits = ops
        .iter()
        .map(|o| {
            let o = if o.is_string() { json!({"op": o}) } else { o.clone() };
            let name = text(&o, "op").unwrap_or_default();
            // The rate a file has is not known yet: silence goes in at none, and no edit wants a range.
            match parse(name, &o, (0, 0), 0)? {
                Edit::Trim | Edit::Delete | Edit::Silence | Edit::InsertSilence(_) | Edit::CrossfadeLoop(_) | Edit::Repair => {
                    Err(Error::BadParam(format!("'{name}' needs a selection: it makes no sense for a whole folder")))
                }
                e => Ok(e),
            }
        })
        .collect::<Result<Vec<Edit>>>()?;
    if edits.is_empty() {
        return Err(Error::BadParam("no edit was chosen".into()));
    }
    Ok(edits)
}

fn batch(s: &mut Session, p: &Value) -> Result<Value> {
    let dialog = s.view.audio_editor.batch.clone();
    let folder = text(p, "folder").map(str::to_string).or_else(|| dialog.as_ref().map(|b| b.folder.clone())).filter(|f| !f.is_empty());
    let folder = folder.ok_or_else(|| Error::BadParam("'folder' is required".into()))?;
    let out =
        text(p, "out").map(str::to_string).or_else(|| dialog.as_ref().map(|b| b.out.clone())).filter(|o| !o.is_empty()).unwrap_or_else(|| processed(&folder));
    let edits = batch_edits(s, p)?;
    let io = |e: std::io::Error| Error::Io(format!("{folder}: {e}"));
    s.may_read(&folder)?;
    s.may_write(&out)?;
    let same = |a: &str, b: &str| std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(a, b)| a == b);
    if same(&folder, &out) || Path::new(&folder) == Path::new(&out) {
        return Err(Error::BadParam("the files go into another folder: the originals are never written over".into()));
    }
    let audio_file = |path: &PathBuf| crate::library::kind_of(path) == "audio" && s.finds_file(path);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&folder).map_err(io)?.filter_map(|e| e.ok().map(|e| e.path())).filter(audio_file).take(MAX_BATCH).collect();
    files.sort();
    if files.is_empty() {
        return Err(Error::BadParam(format!("{folder} holds no audio files")));
    }
    let label = format!("Process {}", Path::new(&folder).file_name().and_then(|n| n.to_str()).unwrap_or("folder"));
    let count = files.len();
    let grants = s.grants().cloned();
    let out = jobs::run(s, p, label, None, |_| Ok(BatchJob::new(files, PathBuf::from(out), edits, grants)))?;
    s.view.audio_editor.batch = None;
    let mut value = out.value;
    value["count"] = json!(count);
    Ok(value)
}

fn clip_props(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need_index(p, "clip")?;
    let clip = s.project.clips.get(i).ok_or_else(|| missing("clip", i))?;
    if !matches!(clip.source, ClipSource::Audio { .. }) {
        return Err(Error::BadParam(format!("clip {i} is not an audio clip")));
    }
    let (mut audio, mut start, mut len, mut offset) = (clip.audio, clip.start, clip.len, clip.offset);
    set_f32(p, "gain", &mut audio.gain, CLIP_GAIN_DB.0, CLIP_GAIN_DB.1);
    set_f32(p, "transpose", &mut audio.transpose, -CLIP_TRANSPOSE, CLIP_TRANSPOSE);
    set_f32(p, "fine", &mut audio.fine, -CLIP_FINE, CLIP_FINE);
    audio.resample = flag(p, "resample")?.unwrap_or(audio.resample);
    let anchor_end = flag(p, "anchor_end")?.unwrap_or(false);
    // A stretch is asked for as a factor, or as the length the clip is to have (`name`: what the Fit to bars prompt hands over).
    let bars = num(p, "bars").or_else(|| text(p, "name").and_then(|bars| bars.trim().parse().ok())).filter(|bars| *bars > 0.0);
    let fit = tick(p, "len").map(f64::from).or(bars.map(|bars| bars * f64::from(s.project.bars().at(clip.start).len)));
    // At unity, Keep length itself supplies the stretch. Otherwise reset only the factor.
    let reset = flag(p, "reset_stretch")? == Some(true);
    let factor = if reset { Some(1.0) } else { num(p, "stretch") };
    let keep = flag(p, "keep_length")?;
    let keep = if reset { Some(audio.stretch != 1.0 && audio.keep_length) } else { keep };
    let reversed = flag(p, "reversed")?.unwrap_or(audio.reversed);
    if factor.is_some() || fit.is_some() {
        // Measure the source span once per gesture. At a stretch of one, an octave
        // up can run through twice the sample in the same number of ticks.
        let original = crate::commands::drag_start(s, "playlist.clipProps", p).and_then(|start| start.clips.get(i)).unwrap_or(clip);
        let before = original.audio;
        let end = original.end();
        let speed = before.speed();
        let span = f64::from(original.len.max(1)) * speed;
        let mut target = audio;
        target.keep_length = keep.unwrap_or(before.keep_length);
        if let Some(value) = factor {
            // Repeating the current factor in a pitch edit doesn't resize the clip.
            target.stretch = (value as f32).clamp(CLIP_STRETCH.0, CLIP_STRETCH.1);
            if target.stretch == before.stretch && !reset {
                target = before;
            }
        } else if let Some(ticks) = fit.filter(|t| t.is_finite())
            && (ticks != f64::from(original.len) || audio.pitch() != before.pitch() || keep.is_some_and(|k| k != before.keep_length))
        {
            let ticks = if anchor_end { ticks.min(f64::from(end)) } else { ticks };
            target.stretch = ((ticks / span) as f32).clamp(CLIP_STRETCH.0, CLIP_STRETCH.1);
            // At unity, only Keep length can play a repitched copy at the fitted speed.
            if target.stretch == 1.0 && target.pitch() != 1.0 {
                if keep == Some(false) {
                    return Err(Error::BadParam("Fitting this transposed clip needs Keep length".into()));
                }
                target.keep_length = true;
            }
        } else {
            target = before;
        }
        if anchor_end && span / target.speed() > f64::from(end) {
            target.stretch = ((f64::from(end) / span) as f32).clamp(CLIP_STRETCH.0, CLIP_STRETCH.1);
            if target.stretch == 1.0 && target.pitch() != 1.0 {
                if keep == Some(false) {
                    return Err(Error::BadParam("Fitting this transposed clip needs Keep length".into()));
                }
                target.keep_length = true;
            }
        }
        let ratio = speed / target.speed();
        let by = |ticks: Tick| (f64::from(ticks) * ratio).round().min(f64::from(MAX_TICK)) as Tick;
        (len, offset) = (by(original.len).max(1), by(original.offset));
        (audio.fade_in, audio.fade_out) = (by(before.fade_in), by(before.fade_out));
        // (An earlier step of this drag may have turned it around: that is done again below.)
        audio.reversed = before.reversed;
        audio.untrimmed = before.untrimmed.map(|whole| Untrimmed { lead: whole.lead * ratio, len: whole.len * ratio }.clamped());
        audio.fade_out_past = by(before.fade_out_past);
        (audio.stretch, audio.keep_length) = (target.stretch, target.keep_length);
        if anchor_end {
            len = len.min(end);
            start = end - len;
        }
    }
    // A fade out asked for ends at the clip's end, unless it is asked to end past it.
    let ends = tick(p, "fade_out").map(|_| 0);
    audio.fade_out_past = tick(p, "fade_out_past").or(ends).unwrap_or(audio.fade_out_past);
    // Asked where it ends, it may begin before the clip, as a part cut inside its fade keeps it.
    let out = if tick(p, "fade_out_past").is_some() { MAX_TICK } else { len.saturating_add(audio.fade_out_past).min(MAX_TICK) };
    // (A fade that is not asked about stays: the part of a clip cut inside its fade keeps one longer than itself.)
    for (key, fade, most) in [("fade_in", &mut audio.fade_in, len), ("fade_out", &mut audio.fade_out, out)] {
        *fade = tick(p, key).map_or(*fade, |ticks| ticks.min(most));
    }
    for (key, shape) in [("curve_in", &mut audio.curve_in), ("curve_out", &mut audio.curve_out)] {
        *shape = crate::clips::curve(p, key)?.unwrap_or(*shape);
    }
    if reversed != audio.reversed {
        // Played forwards, a trimmed clip starts with what it played last.
        offset = s.own_offset(&Clip { start, len, offset, audio, ..clip.clone() });
        (audio.reversed, audio.untrimmed) = (reversed, None);
    }
    audio.keep_length = keep.unwrap_or(audio.keep_length);
    // Nothing new is no step to undo.
    if (audio, start, len, offset) != (clip.audio, clip.start, clip.len, clip.offset)
        && let Some(clip) = s.edit().clips.get_mut(i)
    {
        (clip.audio, clip.start, clip.len, clip.offset) = (audio, start, len, offset);
    }
    Ok(json!({"clip": i, "audio": audio, "start": start, "len": len}))
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{AudioProps, Channel, Plugin};

    use super::*;

    /// A session "saved" in its own temporary folder, with a sampler channel playing a stereo
    /// sample of a thousand frames that is no file.
    fn session(name: &str) -> (Session, std::path::PathBuf, usize) {
        let dir = std::env::temp_dir().join(format!("loopcraft-audioedit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_string()), ..Session::default() };
        let wave = |phase: f32| (0..1000).map(|i| (i as f32 * 0.05 + phase).sin() * 0.25).collect();
        s.add_sample("vocal.wav", AudioBuffer { sample_rate: 8000, channels: vec![wave(0.0), wave(1.0)] });
        let plugin = Plugin { sample: "vocal.wav".into(), ..Plugin::new(PluginKind::Sampler) };
        let i = s.edit().add_channel(Channel { plugin, ..Channel::default() }).unwrap();
        s.channel = i;
        (s, dir, i)
    }

    fn sample(s: &Session, i: usize) -> &str {
        &s.project.channels[i].plugin.sample
    }

    #[test]
    fn invalid_effect_background_preserves_the_open_editor() {
        let (mut s, _, i) = session("invalid-background");
        s.add_sample("other.wav", AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 1000]] });
        let plugin = Plugin { sample: "other.wav".into(), ..Plugin::new(PluginKind::Sampler) };
        let other = s.edit().add_channel(Channel { plugin, ..Channel::default() }).unwrap();
        s.execute("audio.edit", &json!({"channel": i})).unwrap();
        s.execute("audio.marker", &json!({"at": 300})).unwrap();
        s.execute("audio.select", &json!({"from": 100, "to": 200})).unwrap();
        let before = s.view.audio_editor.clone();
        let result = s.execute("audio.op", &json!({"channel": other, "op": "effect", "kind": "reverb", "background": "yes"}));
        assert!(matches!(result, Err(Error::BadParam(_))));
        assert_eq!(s.view.audio_editor, before);
    }

    /// What was asked about once is told from what came after it.
    #[test]
    fn pending_edits_differ_after_each_change_of_them() {
        let (mut s, _, i) = session("pending");
        s.execute("audio.edit", &json!({"channel": i})).unwrap();
        assert_eq!(s.editor_edits(), None);
        let changes = [
            ("audio.op", json!({"op": "reverse"})),
            ("audio.op", json!({"op": "reverse"})),
            ("audio.envelope", json!({"points": [[0, -6.0]]})),
            ("audio.envelope", json!({"points": [[0, -3.0]]})),
            ("audio.undo", json!({})),
        ];
        let mut seen = vec![None];
        for (command, params) in changes {
            s.execute(command, &params).unwrap();
            let edits = s.editor_edits();
            assert!(!seen.contains(&edits), "{command} {params}");
            // A copy is no edit.
            s.execute("audio.op", &json!({"op": "copy", "from": 0, "to": 100})).unwrap();
            assert_eq!(s.editor_edits(), edits, "{command} {params}");
            seen.push(edits);
        }
        s.execute("audio.revert", &json!({})).unwrap();
        assert!(s.editor_edits().is_none() && !s.dirty, "the project was not changed");
    }

    /// The gain envelope alone, dropped and drawn alike on another sample, is another edit.
    #[test]
    fn the_same_envelope_on_another_sample_is_another_edit() {
        let (mut s, _, i) = session("pending-envelope");
        let other = s.execute("channel.clone", &json!({"channel": i})).map(|_| i + 1).unwrap();
        let [first, second] = [i, other].map(|channel| {
            s.execute("audio.revert", &json!({})).unwrap();
            s.execute("audio.edit", &json!({"channel": channel})).unwrap();
            s.execute("audio.envelope", &json!({"points": [[0, -6.0]]})).unwrap();
            s.editor_edits()
        });
        assert!(first.is_some() && second.is_some() && first != second);
    }

    /// Applied, it would play now and be silent once the project is opened again.
    #[test]
    fn an_edit_that_could_not_be_loaded_again_is_refused_when_it_is_made() {
        let (mut s, dir, i) = session("too-long");
        s.execute("audio.edit", &json!({"channel": i})).unwrap();
        // The sample has 1,000 frames at 8 kHz.
        s.editing.most_frames = 1500;
        let resample = json!({"op": "resample", "rate": 16000});
        for command in ["audio.op", "audio.apply"] {
            assert!(matches!(s.execute(command, &resample), Err(Error::BadParam(why)) if why.contains("2000 frames")), "{command}");
        }
        assert!(!s.editor_pending() && !dir.join("recordings").exists());
        s.execute("audio.op", &json!({"op": "reverse"})).unwrap();
        s.editing.most_frames = 500;
        assert!(matches!(s.execute("audio.envelope", &json!({"points": [[0, -6.0]]})), Err(Error::BadParam(_))));
        // One that is there all the same stays in the editor.
        assert!(s.execute("audio.commit", &json!({})).is_err() && s.keep_editor_edits().is_err());
        assert!(s.editor_pending() && sample(&s, i) == "vocal.wav" && !dir.join("recordings").exists());
    }

    /// The channel would be left playing a file that is not there, or an empty one.
    #[test]
    fn an_edit_whose_wav_cannot_be_encoded_stays_in_the_editor() {
        let (mut s, dir, i) = session("unencodable");
        // (No WAV has a sample rate of 0.)
        s.add_sample("vocal.wav", AudioBuffer { sample_rate: 0, channels: vec![vec![0.25; 1000]] });
        s.execute("audio.edit", &json!({"channel": i})).unwrap();
        s.execute("audio.op", &json!({"op": "reverse"})).unwrap();
        let unmade = |result: Result<()>| matches!(result, Err(Error::Io(why)) if why.contains("WAV file could not be made"));
        assert!(unmade(s.execute("audio.commit", &json!({})).map(|_| ())) && unmade(s.keep_editor_edits()));
        assert!(s.editor_pending() && sample(&s, i) == "vocal.wav" && s.history().0.is_empty());
        assert_eq!(std::fs::read_dir(dir.join("recordings")).map_or(0, Iterator::count), 0, "no file is left behind");
    }

    /// The gain envelope goes with the sample it was drawn over, as the edits do: never onto another.
    #[test]
    fn an_envelope_is_not_applied_to_a_sample_loaded_after_it_was_drawn() {
        let (mut s, dir, i) = session("envelope-sample");
        let other = dir.join("other.wav");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&other, loopcraft_audiofile::encode_wav(&AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 1000]] }, WavFormat::Pcm24)).unwrap();
        s.execute("audio.edit", &json!({"channel": i})).unwrap();
        let envelope = json!({"points": [[0, -6.0]]});
        for loaded in ["channel.sample", "edit.undo"] {
            s.execute("audio.envelope", &envelope).unwrap();
            assert!(s.editor_pending());
            s.execute(loaded, &json!({"channel": i, "path": other})).unwrap();
            let playing = sample(&s, i).to_string();
            assert!(!s.editor_pending() && s.view.audio_editor.envelope.is_empty(), "{loaded}");
            s.keep_editor_edits().unwrap();
            assert_eq!(s.execute("audio.commit", &json!({})).unwrap()["path"], json!(null));
            assert_eq!(sample(&s, i), playing, "{loaded}");
        }
        // Drawn again, it goes onto the sample that is there now.
        s.execute("audio.envelope", &envelope).unwrap();
        assert!(s.execute("audio.commit", &json!({})).unwrap()["path"].is_string() && s.view.audio_editor.envelope.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take that plays one input of its file plays on when an edit leaves the file fewer channels.
    #[test]
    fn a_take_of_one_input_is_heard_once_its_file_is_mono() {
        for by_exit in [false, true] {
            let (mut s, dir, _) = session(&format!("part-mono-{by_exit}"));
            let i = s.execute("record.import", &json!({"path": "vocal.wav", "channel": 1, "channels": 1})).unwrap()["channel"].as_u64().unwrap() as usize;
            assert_eq!(s.project.channels[i].plugin.part, Some((1, 1)));
            s.execute("audio.edit", &json!({"channel": i})).unwrap();
            for (op, part) in [("reverse", (1, 1)), ("mono", (0, 1))] {
                s.execute("audio.op", &json!({"op": op})).unwrap();
                if by_exit {
                    s.keep_editor_edits().unwrap();
                    std::fs::remove_file(sample(&s, i)).unwrap();
                } else {
                    s.execute("audio.commit", &json!({})).unwrap();
                }
                assert_eq!(s.project.channels[i].plugin.part, Some(part), "{op}");
                let sound = loopcraft_audio::render_offline(s.project.clone(), s.bank(), 8000, loopcraft_audio::PlayMode::Song, 0.0).channels;
                assert!(sound.iter().all(|side| side.iter().any(|x| x.abs() > 0.05)), "{op}: both sides are heard");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn an_edit_writes_a_new_file_and_repoints_the_channel_in_one_undo_step() {
        let (mut s, dir, i) = session("apply");
        let original = s.sample("vocal.wav").unwrap().clone();
        let out = s.execute("audio.apply", &json!({"op": "reverse", "from": 100, "to": 300})).unwrap();
        let first = dir.join("recordings").join("vocal edit 1.wav");
        assert_eq!((out["path"].as_str(), out["frames"].as_u64(), sample(&s, i)), (first.to_str(), Some(1000), first.to_str().unwrap()));
        assert_eq!(s.history().0, ["Edit audio"]);
        // The file holds what plays, and what plays is the edit.
        let disk = loopcraft_audiofile::decode(std::fs::read(&first).unwrap(), Some("wav")).unwrap();
        let playing = s.sample(sample(&s, i)).unwrap().clone();
        assert_eq!((disk.frames(), disk.channels.len(), disk.sample_rate), (1000, 2, 8000));
        assert!(disk.channels.iter().flatten().zip(playing.channels.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-6));
        assert_eq!((playing.channels[0][100], playing.channels[0][99]), (original.channels[0][299], original.channels[0][99]));

        // An edit of the edit is the next number of the same name; nothing is written over.
        let second = s.execute("audio.apply", &json!({"op": "gain", "db": -6})).unwrap()["path"].as_str().unwrap().to_string();
        assert_eq!(second, dir.join("recordings").join("vocal edit 2.wav").to_str().unwrap());
        assert_eq!(std::fs::read(&first).unwrap().len(), std::fs::read(&second).unwrap().len());

        // Undo points the channel back, edit by edit, and leaves the files; redo needs no decoding.
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(sample(&s, i), first.to_str().unwrap());
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((sample(&s, i), s.sample("vocal.wav").unwrap()), ("vocal.wav", &original));
        assert!(first.exists() && Path::new(&second).exists() && s.history().0.is_empty());
        s.execute("edit.redo", &json!({})).unwrap();
        assert!(s.sample(sample(&s, i)).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn edits_that_move_audio_reset_the_sampler_regions_and_the_loop_edit_sets_the_loop() {
        let (mut s, dir, i) = session("regions");
        for (param, value) in [("start", 0.2), ("end", 0.9), ("loop_start", 0.3), ("loop_end", 0.8), ("loop", 2.0)] {
            s.execute("channel.param", &json!({"channel": i, "param": param, "value": value})).unwrap();
        }
        let regions = |s: &Session| sampler::regions(&s.project.channels[i].plugin);
        // Edits in place leave the regions where they are.
        s.execute("audio.apply", &json!({"op": "silence", "from": 0, "to": 50})).unwrap();
        assert_eq!(regions(&s), ((0.2, 0.9), (0.3, 0.8)));

        let out = s.execute("audio.apply", &json!({"op": "trim", "from": 200, "to": 700})).unwrap();
        assert_eq!((out["frames"].as_u64(), s.sample(sample(&s, i)).unwrap().frames()), (Some(500), 500));
        assert_eq!(regions(&s), ((0.0, 1.0), (0.0, 1.0)), "back to the whole file");
        s.execute("audio.apply", &json!({"op": "delete", "from": 0, "to": 100})).unwrap();
        assert_eq!(s.sample(sample(&s, i)).unwrap().frames(), 400);

        // The loop edit: the sampler loops forwards from past the crossfade to the range's end.
        s.execute("audio.apply", &json!({"op": "crossfadeLoop", "from": 100, "to": 300, "fade": 40})).unwrap();
        let plugin = &s.project.channels[i].plugin;
        assert_eq!((plugin.get(sampler::LOOP), regions(&s).1), (1.0, (0.35, 0.75)));
        let mono = s.execute("audio.apply", &json!({"op": "mono"})).unwrap();
        assert_eq!((mono["frames"].as_u64(), s.sample(sample(&s, i)).unwrap().channels.len()), (Some(400), 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_edit_that_cannot_be_made_changes_nothing_and_writes_nothing() {
        let (mut s, dir, i) = session("errors");
        let before = s.project.clone();
        for bad in [
            json!({}),
            json!({"op": "polish"}),
            json!({"op": "gain"}),
            json!({"op": "fadeIn", "curve": "wobbly"}),
            json!({"op": "silence", "from": 40, "to": 40}),
            json!({"op": "delete"}),
            json!({"op": "trim", "channel": 0}),
            json!({"op": "trim", "channel": 99}),
        ] {
            assert!(s.execute("audio.apply", &bad).is_err(), "{bad}");
        }
        assert!(Arc::ptr_eq(&before, &s.project) && !s.can_undo() && !dir.exists());
        // A channel whose sample is not loaded has nothing to edit or to open.
        s.edit().channels[i].plugin.sample = "gone.wav".into();
        assert!(s.execute("audio.apply", &json!({"op": "reverse"})).is_err() && s.execute("audio.edit", &json!({})).is_err());
        assert_eq!(s.view.audio_editor, State::default());
    }

    #[test]
    fn the_editor_opens_on_a_sampler_and_its_selection_is_what_edits_and_auditions_take() {
        let (mut s, dir, i) = session("editor");
        let id = s.project.channels[i].id;
        s.channel = 0;
        assert!(s.execute("audio.edit", &json!({})).is_err(), "the selected channel is no sampler");
        assert_eq!(s.execute("audio.edit", &json!({"channel": i})).unwrap()["channel"], i);
        assert_eq!(s.inspect()["view"]["audio_editor"]["channel"], id);

        assert_eq!(s.execute("audio.select", &json!({"from": 600, "to": 200})).unwrap()["selection"], json!([200, 600]));
        assert_eq!(s.execute("audio.select", &json!({"to": 5000})).unwrap()["selection"], json!([200, 1000]));
        assert_eq!(s.execute("audio.preview", &json!({})).unwrap(), json!({"playing": true, "from": 200, "to": 1000}));
        assert_eq!((s.view.audio_editor.preview_from, s.with_renderer(|r| r.preview_pos())), (200, Some(0.0)));
        assert_eq!(s.execute("audio.preview", &json!({"stop": true})).unwrap()["playing"], false);
        assert_eq!(s.with_renderer(|r| r.preview_pos()), None);

        // With the editor open, its channel and its selection are what an edit means.
        let out = s.execute("audio.apply", &json!({"op": "trim"})).unwrap();
        assert_eq!((out["channel"].as_u64(), out["frames"].as_u64(), s.view.audio_editor.selection), (Some(i as u64), Some(800), None));
        assert_eq!(s.execute("audio.select", &json!({})).unwrap()["selection"], Value::Null);
        // Opening it on the channel it is on keeps the view; closing stops the audition.
        s.view.audio_editor.zoom = 4.0;
        s.execute("audio.edit", &json!({"channel": i})).unwrap();
        assert_eq!(s.view.audio_editor.zoom, 4.0);
        s.execute("audio.preview", &json!({"from": 10})).unwrap();
        assert_eq!(s.execute("audio.edit", &json!({"open": false})).unwrap()["open"], false);
        assert_eq!((s.view.audio_editor.channel, s.with_renderer(|r| r.preview_pos())), (None, None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_clip_is_stretched_by_a_factor_or_to_a_length_and_repitched() {
        let (mut s, _, i) = session("stretch");
        s.execute("playlist.addClip", &json!({"audio": i, "track": 0, "start": 96, "len": 100})).unwrap();
        s.execute("playlist.setClip", &json!({"clip": 0, "offset": 10})).unwrap();
        let mut set = |p: Value| {
            let mut params = json!({"clip": 0});
            params.as_object_mut().unwrap().extend(p.as_object().unwrap().clone());
            let out = s.execute("playlist.clipProps", &params).unwrap();
            let clip = &s.project.clips[0];
            assert_eq!(out["len"], clip.len);
            (clip.start, clip.len, clip.offset, clip.audio)
        };
        // Twice as long: it plays what it played, so where it starts in the sample and its fades go along.
        let (start, len, offset, audio) = set(json!({"stretch": 2, "fade_in": 20}));
        assert_eq!((start, len, offset, audio.stretch, audio.fade_in), (96, 200, 20, 2.0, 20));
        let (_, len, offset, audio) = set(json!({"len": 50}));
        assert_eq!((len, offset, audio.stretch, audio.fade_in), (50, 5, 0.5, 5));
        // To a number of bars, as a number or as the prompt hands it over; no further than the range.
        assert_eq!(set(json!({"bars": 0.25})).1, 96);
        let (_, len, _, audio) = set(json!({"name": " 2 "}));
        assert_eq!((len, audio.stretch), (400, 4.0), "four times is the most");
        let (_, len, offset, audio) = set(json!({"stretch": 1, "transpose": 99, "fine": -7, "curve_in": "equalPower", "curve_out": "sCurve"}));
        // At almost four times the speed, the same 100 source ticks now take 25.
        assert_eq!((len, offset, audio.stretch, audio.transpose, audio.fine), (25, 3, 1.0, 24.0, -7.0));
        assert_eq!((audio.curve_in, audio.curve_out), (loopcraft_project::FadeCurve::EqualPower, loopcraft_project::FadeCurve::SCurve));
        // Left-edge stretch (`anchor_end`) keeps the end fixed while moving start, and `resample` toggles cleanly.
        let end = start + len;
        let (anchored_start, anchored_len, _, audio) = set(json!({"len": 60, "anchor_end": true, "resample": true}));
        assert_eq!((anchored_start + anchored_len, anchored_len, audio.resample), (end, 60, true));
        let (reset_start, reset_len, _, audio) = set(json!({"stretch": 1, "anchor_end": true, "resample": false}));
        assert_eq!((reset_start + reset_len, audio.resample), (end, false));
        assert_eq!(s.inspect()["project"]["clips"][0]["curve_out"], "sCurve");
        assert!(s.execute("playlist.clipProps", &json!({"clip": 0, "curve_in": "bent"})).is_err());
        // Left-edge stretch clamps at tick 0 and scales stretch, offset, and fades to the clamped length.
        s.execute("playlist.clipProps", &json!({"clip": 0, "transpose": 0, "fine": 0, "stretch": 1, "fade_in": 10})).unwrap();
        s.execute("playlist.setClip", &json!({"clip": 0, "start": 20, "len": 100, "offset": 10})).unwrap();
        let out = s.execute("playlist.clipProps", &json!({"clip": 0, "len": 150, "anchor_end": true})).unwrap();
        let clip = &s.project.clips[0];
        assert_eq!((clip.start, clip.len, clip.offset, clip.audio.fade_in), (0, 120, 12, 12));
        assert_eq!((&out["start"], &out["len"]), (&json!(0), &json!(120)));
        assert!((clip.audio.stretch - 1.2).abs() < 1e-4, "stretch should match clamped length: {}", clip.audio.stretch);
        // Anchored explicit stretch factor clamps against `end / span` when already stretched.
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 2})).unwrap();
        s.execute("playlist.setClip", &json!({"clip": 0, "start": 20, "len": 100, "offset": 10})).unwrap();
        let out = s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 3, "anchor_end": true})).unwrap();
        let clip = &s.project.clips[0];
        assert_eq!((clip.start, clip.end(), clip.len, clip.offset), (0, 120, 120, 12));
        assert_eq!((&out["start"], &out["len"]), (&json!(0), &json!(120)));
        assert!((clip.audio.stretch - 2.4).abs() < 1e-4, "expected stretch 2.4, got {}", clip.audio.stretch);
        // Anchored unity stretch on a transposed clip with Keep length off preserves both source boundaries.
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1.25, "transpose": -12, "keep_length": false})).unwrap();
        s.execute("playlist.setClip", &json!({"clip": 0, "start": 20, "len": 100, "offset": 10})).unwrap();
        let out = s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1, "anchor_end": true})).unwrap();
        let clip = &s.project.clips[0];
        assert_eq!((clip.start, clip.end(), clip.len, clip.offset), (0, 120, 120, 12));
        assert_eq!((&out["start"], &out["len"]), (&json!(0), &json!(120)));
        assert!((clip.audio.stretch - 1.5).abs() < 1e-4, "expected stretch 1.5, got {}", clip.audio.stretch);
        assert!((f64::from(clip.len) * clip.audio.speed() - 80.0).abs() < 1e-4);
        assert!((f64::from(clip.offset) * clip.audio.speed() - 8.0).abs() < 1e-4);
        // Anchored unity stretch on an upward-transposed clip fits without clamping when unity speed matches.
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 0.5, "transpose": 12, "keep_length": false})).unwrap();
        s.execute("playlist.setClip", &json!({"clip": 0, "start": 20, "len": 100, "offset": 10})).unwrap();
        let out = s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1, "anchor_end": true})).unwrap();
        let clip = &s.project.clips[0];
        assert_eq!((clip.start, clip.end(), clip.len, clip.offset), (20, 120, 100, 10));
        assert_eq!((&out["start"], &out["len"]), (&json!(20), &json!(100)));
        assert!((clip.audio.stretch - 1.0).abs() < 1e-4, "expected stretch 1.0, got {}", clip.audio.stretch);
    }

    #[test]
    fn fitting_a_transposed_clip_keeps_the_same_part_of_the_sample() {
        let (mut s, _, i) = session("fit-transposed");
        // At 60 BPM the octave-up clip plays a second of tone and a second
        // of silence in one beat. Fitting it to two beats must keep both halves.
        let wave = (0..16_000).map(|n| if n < 8000 { (n as f32 * 0.2).sin() * 0.5 } else { 0.0 }).collect();
        s.add_sample("vocal.wav", AudioBuffer { sample_rate: 8000, channels: vec![wave] });
        s.execute("transport.tempo", &json!({"bpm": 60})).unwrap();
        s.execute("playlist.addClip", &json!({"audio": i, "track": 0, "start": 0, "len": 96})).unwrap();
        s.execute("playlist.clipProps", &json!({"clip": 0, "transpose": 12})).unwrap();
        let before = s.project.clone();
        let check = |s: &Session, frames: usize| {
            let out = loopcraft_audio::render_offline(s.project.clone(), s.bank(), 8000, loopcraft_audio::PlayMode::Song, 0.0);
            let wave = &out.channels[0][..frames];
            let peak = |x: &[f32]| x.iter().map(|v| v.abs()).fold(0.0, f32::max);
            assert!(peak(&wave[frames / 8..frames * 3 / 8]) > 0.05);
            assert!(peak(&wave[frames * 5 / 8..frames * 7 / 8]) < 0.01);
        };
        check(&s, 8000);
        for fit in [json!({"clip": 0, "len": 192}), json!({"clip": 0, "bars": 0.5})] {
            s.execute("playlist.clipProps", &fit).unwrap();
            let clip = &s.project.clips[0];
            assert_eq!((clip.len, clip.audio.stretch, clip.audio.transpose), (192, 1.0, 12.0));
            assert!(clip.audio.keep_length);
            check(&s, 16_000);
            let fitted = s.project.clone();
            assert!(s.execute("playlist.clipProps", &json!({"clip": 0, "len": 192, "keep_length": false})).is_err());
            assert_eq!(s.project, fitted);
            s.execute("playlist.clipProps", &json!({"clip": 0, "reset_stretch": true})).unwrap();
            assert_eq!(s.project, before);
            check(&s, 8000);
            s.execute("edit.undo", &json!({})).unwrap();
            assert!(s.project.clips[0].audio.stretched());
            s.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(s.project, before);
        }
        let conflict = json!({"clip": 0, "len": 192, "keep_length": false});
        assert!(s.execute("playlist.clipProps", &conflict).is_err());
        assert_eq!(s.project, before);
        s.execute("playlist.clipProps", &json!({"clip": 0, "keep_length": true})).unwrap();
        s.execute("playlist.clipProps", &json!({"clip": 0, "len": 96, "transpose": 0, "keep_length": false})).unwrap();
        assert_eq!(s.project.clips[0].len, 96);
        assert!(s.execute("playlist.clipProps", &json!({"clip": 0, "len": 96, "transpose": 12, "keep_length": false})).is_err());
    }

    #[test]
    fn a_drag_that_stretches_and_turns_a_clip_around_ends_as_one_edit_does() {
        for (from, to) in [(true, false), (false, true), (true, true)] {
            let (mut s, _, i) = session("stretch-turn");
            s.add_sample("vocal.wav", AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 32_000]] });
            s.execute("playlist.addClip", &json!({"audio": i, "track": 0, "start": 96, "len": 48})).unwrap();
            let clip = s.edit().clips.last_mut().unwrap();
            (clip.offset, clip.audio.reversed) = (4, from);
            clip.audio.untrimmed = from.then_some(Untrimmed { lead: 10.0, len: 96.0 });
            let before = s.project.clone();
            s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 3, "reversed": to})).unwrap();
            let once = s.project.clips[0].clone();
            assert_eq!(once.audio.untrimmed.is_some(), from && to, "{from} to {to}");
            assert_eq!(once.offset > 12, from && !to, "{from} to {to}: {once:?}");
            let drags = [
                [json!({"stretch": 2, "reversed": to}), json!({"stretch": 3, "reversed": to})],
                [json!({"reversed": to}), json!({"stretch": 3})],
                [json!({"stretch": 2, "reversed": !to}), json!({"stretch": 3, "reversed": to})],
            ];
            for (n, steps) in drags.into_iter().enumerate() {
                s.project = before.clone();
                for mut step in steps {
                    (step["clip"], step["drag"]) = (json!(0), json!(format!("edge {n}")));
                    s.execute("playlist.clipProps", &step).unwrap();
                }
                assert_eq!(s.project.clips[0], once, "{from} to {to}, drag {n}");
            }
        }
    }

    #[test]
    fn transposed_stretch_and_reset_scale_the_offset_and_fades_from_the_original_speed() {
        let (mut s, _, i) = session("stretch-reset");
        s.execute("playlist.addClip", &json!({"audio": i, "track": 0, "start": 0, "len": 96})).unwrap();
        s.execute("playlist.setClip", &json!({"clip": 0, "offset": 5})).unwrap();
        s.execute("playlist.clipProps", &json!({"clip": 0, "transpose": 12, "fade_in": 3, "fade_out": 7})).unwrap();
        let original = s.project.clone();
        let history = s.history();
        let span = |s: &Session| {
            let c = &s.project.clips[0];
            (c.len, c.offset, c.audio.fade_in, c.audio.fade_out)
        };
        for len in [53, 192, 144] {
            s.execute("playlist.clipProps", &json!({"clip": 0, "len": len, "drag": "edge"})).unwrap();
        }
        assert_eq!(span(&s), (144, 8, 5, 11));
        s.execute("playlist.clipProps", &json!({"clip": 0, "len": 96, "drag": "edge"})).unwrap();
        assert_eq!(s.project, original);
        assert_eq!(s.history(), history);
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 2})).unwrap();
        assert_eq!(span(&s), (384, 20, 12, 28));
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1})).unwrap();
        assert_eq!(s.project, original);
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1, "keep_length": true})).unwrap();
        assert!(s.project.clips[0].audio.keep_length);
        assert_eq!(span(&s), (96, 5, 3, 7));
        // The pitch dialog applies both values in one edit. Use the final playback speed.
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 2, "transpose": 12})).unwrap();
        assert_eq!(span(&s), (192, 10, 6, 14));
        s.execute("playlist.clipProps", &json!({"clip": 0, "reset_stretch": true})).unwrap();
        assert!(s.project.clips[0].audio.keep_length);
        assert_eq!(span(&s), (96, 5, 3, 7));
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 2, "keep_length": false})).unwrap();
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1, "transpose": 0})).unwrap();
        assert_eq!(span(&s), (96, 5, 3, 7));
        // Down an octave, the clip starts out reading only half a beat.
        s.execute("playlist.clipProps", &json!({"clip": 0, "transpose": -12, "stretch": 1})).unwrap();
        assert_eq!(span(&s), (96, 5, 3, 7));
        s.execute("playlist.clipProps", &json!({"clip": 0, "name": " 1 "})).unwrap();
        assert_eq!(span(&s), (192, 10, 6, 14), "clamped to four times the original half beat");
        s.execute("playlist.clipProps", &json!({"clip": 0, "stretch": 1, "keep_length": true})).unwrap();
        let held = span(&s);
        for change in [json!({"clip": 0, "keep_length": false}), json!({"clip": 0, "transpose": -12, "fine": 0, "stretch": 1, "keep_length": false})] {
            s.execute("playlist.clipProps", &change).unwrap();
            assert_eq!(span(&s), held);
            assert!(!s.project.clips[0].audio.keep_length);
            s.execute("edit.undo", &json!({})).unwrap();
        }
    }

    #[test]
    fn a_clip_raised_an_octave_keeps_its_length_after_reopening() {
        let dir = std::env::temp_dir().join(format!("loopcraft-keep-length-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sample = dir.join("tone.wav");
        let tone =
            AudioBuffer { sample_rate: 8000, channels: vec![(0..8000).map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / 8000.0).sin() * 0.5).collect()] };
        std::fs::write(&sample, loopcraft_audiofile::encode_wav(&tone, loopcraft_audiofile::WavFormat::Float32)).unwrap();
        let mut s = Session::default();
        s.execute("transport.tempo", &json!({"bpm": 60})).unwrap();
        let channel = s.execute("file.importSample", &json!({"path": sample})).unwrap()["channel"].clone();
        for start in [0, 384] {
            s.execute("playlist.addClip", &json!({"audio": channel, "track": 0, "start": start, "len": 384})).unwrap();
        }
        let out = s.execute("playlist.clipProps", &json!({"clip": 0, "transpose": 12, "keep_length": true})).unwrap();
        assert_eq!((&out["audio"]["keep_length"], &out["len"]), (&json!(true), &json!(384)));
        // The command lists the switch, and a script that sets it is not warned about it.
        let commands = s.control("engine.commands", &json!({})).unwrap().unwrap();
        let listed = commands.as_array().unwrap().iter().find(|c| c["id"] == "playlist.clipProps").unwrap()["params"].clone();
        assert!(listed.as_str().unwrap().contains("keep_length?"), "{listed}");
        let check = s.execute("script.check", &json!({"text": "playlist.clipProps {\"clip\": 0, \"keep_length\": true}"})).unwrap();
        assert_eq!(check["warnings"], json!([]), "{check}");

        // Saved and opened in a new session, the raised placement lasts its second at 440 Hz; its sibling is still 220 Hz.
        let path = dir.join("keep.loopproj");
        s.execute("file.save", &json!({"path": path})).unwrap();
        let mut reopened = Session::default();
        assert_eq!(reopened.execute("file.open", &json!({"path": path})).unwrap()["warnings"], json!([]));
        assert!(reopened.project.clips[0].audio.keep_length && !reopened.project.clips[1].audio.keep_length);
        let out =
            loopcraft_audio::render_offline(reopened.project.clone(), reopened.bank(), 8000, loopcraft_audio::PlayMode::Song, 0.0).channels.swap_remove(0);
        let heard = |part: &[f32]| {
            let end = part.iter().rposition(|x| x.abs() > 0.05).map_or(0, |i| i + 1);
            let middle = &part[end / 4..end * 3 / 4];
            (end as f32 / 8000.0, middle.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count() as f32 / 2.0 / (middle.len() as f32 / 8000.0))
        };
        let ((secs, hz), (sib_secs, sib_hz)) = (heard(&out[..32000]), heard(&out[32000..]));
        assert!((secs - 1.0).abs() < 0.05 && (hz / 440.0 - 1.0).abs() < 0.03, "raised: {secs} s at {hz} Hz");
        assert!((sib_secs - 1.0).abs() < 0.05 && (sib_hz / 220.0 - 1.0).abs() < 0.03, "sibling: {sib_secs} s at {sib_hz} Hz");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clip_properties_are_set_held_to_their_ranges_and_undone() {
        let (mut s, _, i) = session("clips");
        s.execute("playlist.addClip", &json!({"audio": i, "track": 0, "start": 0, "len": 384})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 1, "start": 0})).unwrap();
        let steps = s.history().0.len();

        let out = s.execute("playlist.clipProps", &json!({"clip": 0, "gain": -6, "fade_in": 48, "fade_out": 9999, "reversed": true})).unwrap();
        let set = AudioProps { gain: -6.0, fade_in: 48, fade_out: 384, reversed: true, ..AudioProps::default() };
        assert_eq!((s.project.clips[0].audio, &out["audio"]), (set, &json!(set)));
        assert_eq!(s.inspect()["project"]["clips"][0]["fade_in"], 48, "the properties are the clip's own fields");
        // What is left out stays; a gain out of range is held to it; the same again is no undo step.
        s.execute("playlist.clipProps", &json!({"clip": 0, "gain": 500})).unwrap();
        assert_eq!(s.project.clips[0].audio, AudioProps { gain: CLIP_GAIN_DB.1, ..set });
        s.execute("playlist.clipProps", &json!({"clip": 0, "reversed": true})).unwrap();
        assert_eq!(s.history().0.len(), steps + 2);
        // A negative or fractional index names no clip, not the first or a nearby one.
        let before = s.project.clips.clone();
        for bad in [json!({}), json!({"clip": 1, "gain": 1}), json!({"clip": 9, "gain": 1}), json!({"clip": -1, "gain": 1}), json!({"clip": 0.5, "gain": 1})] {
            assert!(s.execute("playlist.clipProps", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.project.clips, before);

        // Each half of a sliced clip keeps the fade at its own outer end, and its share of one the
        // cut is inside. Played backwards, the short sample is silent long before the cut: the first
        // half keeps the whole fade, which reaches silence past its end where the clip's did.
        s.execute("playlist.sliceClip", &json!({"clip": 0, "tick": 96})).unwrap();
        let halves = [s.project.clips[0].audio, s.project.clips[2].audio];
        assert_eq!(halves.map(|a| (a.fade_in, a.fade_out, a.fade_out_past, a.reversed)), [(48, 384, 288, true), (0, 384, 0, true)]);
        for _ in 0..3 {
            s.execute("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(s.project.clips[0].audio, AudioProps::default());
        // A project from before clips had properties loads with none.
        let old: loopcraft_project::Clip = serde_json::from_str(r#"{"track": 0, "start": 0, "len": 96, "source": {"type": "audio", "channel": 1}}"#).unwrap();
        assert_eq!(old.audio, AudioProps::default());
    }
}
