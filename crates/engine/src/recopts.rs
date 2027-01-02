//! Recording options and the recording in progress: the Options-menu switches (count-in, start on
//! input, blend, loop record, step edit, auto and smooth scrolling), the pass over a pattern that
//! played notes are recorded in, step recording, and the score log of what was played lately.
//!
//! A frontend arms Record (`transport.record`), sends every key of the typing keyboard and of its
//! MIDI inputs through `record.key`, and while a pattern plays with Record armed reports the pass
//! with `record.pass`: where it starts, each note, where it wraps and where it ends. The count-in
//! and the wait for input are the renderer's ([`LeadIn`]), so they are exact to the sample.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub use loopcraft_audio::LeadIn;
use loopcraft_audio::{Renderer, ticks_to_secs};
use loopcraft_project::{ClipSource, MAX_TICK, Note, Project, ROOT_KEY, STEP, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, free_track, index, maybe_num, no_history, notes_mut, num, pattern_mut, tick};
use crate::pianoroll::{InputKeys, InputSource};
use crate::recording::core;
use crate::steps::is_step;
use crate::{Error, Result, Session};

const ON: &str = "on? (toggles when omitted)";

pub const COMMANDS: &[Command] = &[
    cmd(
        "options.precount",
        "Recording precount",
        "Options/Recording precount",
        "",
        "on? (toggles when omitted), bars? (1–4: how many bars are counted in; turns it on unless on is false)",
        precount,
    ),
    cmd("options.startOnInput", "Start on input", "Options/Start on input", "", ON, |s, p| option(s, p, |o| &mut o.start_on_input)),
    cmd("options.blendNotes", "Blend recorded notes", "Options/Blend recorded notes", "", ON, |s, p| option(s, p, |o| &mut o.blend_notes)),
    cmd(
        "options.stepEdit",
        "Step edit",
        "Options/Step edit",
        "Ctrl+E",
        "on? (toggles when omitted), at? (moves the step cursor to this tick instead)",
        step_edit,
    ),
    cmd("options.loopRecord", "Loop record", "Options/Loop record", "", ON, |s, p| option(s, p, |o| &mut o.loop_record)),
    cmd("options.recordSteps", "Record as steps", "Options/Record as steps", "", ON, |s, p| option(s, p, |o| &mut o.record_steps)),
    cmd("options.punch", "Punch in and out", "Options/Punch in and out", "", ON, |s, p| option(s, p, |o| &mut o.punch)),
    cmd("options.rememberStart", "Remember start position", "Options/Remember start position", "", ON, |s, p| option(s, p, |o| &mut o.remember_start)),
    cmd("options.autoScroll", "Auto scrolling", "Options/Auto scrolling", "", ON, |s, p| option(s, p, |o| &mut o.auto_scroll)),
    cmd("options.smoothScroll", "Smooth scrolling", "Options/Smooth scrolling", "", ON, |s, p| option(s, p, |o| &mut o.smooth_scroll)),
    cmd("options.recordAutomation", "Record automation", "Options/Record automation", "", ON, |s, p| option(s, p, |o| &mut o.record_automation)),
    cmd("options.playOnRecord", "Record starts playback", "Options/Record starts playback", "", ON, |s, p| option(s, p, |o| &mut o.play_on_record)),
    cmd("options.disarmOnStop", "Stop disarms Record", "Options/Stop disarms Record", "", ON, |s, p| option(s, p, |o| &mut o.disarm_on_stop)),
    cmd("transport.record", "Record", "", "Shift+R", "on? (toggles when omitted), play? (false: arming never starts the song)", arm),
    no_history(cmd("transport.cancelRecording", "Cancel recording", "Tools/Macros/Cancel recording", "", "", cancel)),
    cmd("tools.recordAudio", "One-click audio recording", "Tools/One-click audio recording", "", "", one_click),
    cmd(
        "tools.dumpScoreLog",
        "Dump score log to selected pattern",
        "Tools/Dump score log to selected pattern",
        "",
        "pattern?, grid? (ticks to quantise to; as played when omitted or 1), minutes? (2, 5, 10, 20 or 30: only what was played that long before now; all the log holds when omitted), seconds? (the clock now; the last note logged when omitted)",
        dump,
    ),
    no_history(cmd("tools.clearScoreLog", "Clear log", "Tools/Clear log", "", "", |s, _| {
        (s.live.log, s.live.lost) = (VecDeque::new(), None);
        Ok(Value::Null)
    })),
    cmd(
        "record.key",
        "Play a note",
        "",
        "",
        "key? (60), on? (true; false lets it go), channel?, vel? (0–1), seconds? (the clock, for the score log), grid? (step-edit note length in ticks), source? (midi|typing), port?, midiChannel? (0–15)",
        key,
    ),
    cmd("record.rest", "Step edit: rest", "", "Period", "grid? (ticks; a step when omitted)", |s, p| {
        if s.live.armed && s.record.step_edit {
            s.live.advance(step_grid(p));
        }
        Ok(json!({"step": s.live.step}))
    }),
    cmd(
        "record.pass",
        "Record notes",
        "",
        "",
        "channel?, any of: from (the pass starts at this tick) + song? (the ticks are the song's), key + start + len? + vel? + live? (a note played in it; live: its key sounds it, so a step Record as steps makes of it does not start again as it is reached) + struck? (where the playhead was as it sounded, when not at start), to (it has got to this tick: with from, it wrapped or, with seek, was repositioned)",
        pass,
    ),
];

/// The recording switches of the Options menu. Remembered with the preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordOptions {
    /// Record and Play count [`RecordOptions::precount_bars`] bars of clicks before the song moves.
    pub precount: bool,
    /// How many bars the count-in lasts (1 to [`MAX_PRECOUNT_BARS`]).
    pub precount_bars: u32,
    /// Record and Play wait for the first note or sound (and then count nothing).
    pub start_on_input: bool,
    /// Recorded notes join what the pattern holds; off, a pass replaces what it passes over.
    pub blend_notes: bool,
    /// Recording goes on when the pattern wraps; off, it ends there.
    pub loop_record: bool,
    /// A note recorded into the playing pattern is written as a step of the channel rack: on the
    /// step nearest where its key went down, a step long however long it was held.
    pub record_steps: bool,
    /// With Record armed and the song stopped, played notes are written at the step cursor.
    pub step_edit: bool,
    /// The playlist and the piano roll follow the playhead.
    pub auto_scroll: bool,
    /// Following scrolls on every frame, the playhead held mid-window; off, a page at a time.
    pub smooth_scroll: bool,
    /// With Record armed and the song playing, a parameter that is moved writes its automation clip
    /// (see [`crate::autoedit`]).
    pub record_automation: bool,
    /// An audio take keeps only what falls inside the time selection, else the loop region.
    pub punch: bool,
    /// Stop goes back to the song position last set (a click on the ruler), not to the start, so
    /// every take starts there.
    pub remember_start: bool,
    /// Arming Record with the song stopped also starts it.
    pub play_on_record: bool,
    /// Stop lets go of Record.
    pub disarm_on_stop: bool,
}

impl Default for RecordOptions {
    fn default() -> Self {
        RecordOptions {
            precount: false,
            precount_bars: 1,
            start_on_input: false,
            blend_notes: true,
            loop_record: true,
            record_steps: false,
            step_edit: false,
            auto_scroll: true,
            smooth_scroll: false,
            record_automation: false,
            punch: false,
            remember_start: false,
            play_on_record: false,
            disarm_on_stop: false,
        }
    }
}

/// The destination row and the MIDI input whose pitches sound independently there.
type InputGroup = (u32, Option<(Arc<str>, u8)>);

#[derive(Default)]
struct HeldInput {
    keys: InputKeys,
    strikes: BTreeMap<u8, u64>,
}

/// What is being played and recorded right now. Not saved.
#[derive(Default)]
pub struct Live {
    /// Record is armed.
    pub armed: bool,
    /// The step cursor: the tick step edit writes the next played note at.
    pub step: Tick,
    /// A recording was cancelled: a frontend capturing audio lets its take go and resets this.
    pub cancelled: bool,
    /// The song position the last `transport.seek` set: where Stop goes back to while
    /// [`RecordOptions::remember_start`] is on.
    pub start: f64,
    /// The keys that are down.
    held: u32,
    input_keys: BTreeMap<InputGroup, HeldInput>,
    last_strike: u64,
    sounding_channels: BTreeMap<u32, Arc<u32>>,
    /// The grid of the chord written at the step cursor: the cursor moves on when its keys are up.
    stepped: Option<Tick>,
    pass: Option<Pass>,
    /// The pass of automation recording in progress.
    pub(crate) automation: crate::autoedit::Take,
    /// The score log, oldest first.
    log: VecDeque<Played>,
    /// When the newest note the full log let go of was played, while that is inside the widest window.
    lost: Option<f64>,
}

/// One trip of a recording take through the pattern.
struct Pass {
    /// Where it began.
    from: Tick,
    /// The pattern selected at the start of the take.
    pattern: Option<usize>,
    /// The channel armed at the start of a pass over a pattern, used until the take receives input.
    channel: Option<u32>,
    played: BTreeSet<u32>,
    /// Number of notes already present on each channel when this lap began.
    old: BTreeMap<u32, usize>,
    /// Steps Record as steps wrote for the next lap, last on each channel: new notes of that lap, not old ones.
    ahead: BTreeMap<u32, usize>,
    /// The project before the take's first change: what cancelling goes back to.
    before: Option<Arc<Project>>,
    /// Playlist positions and pattern offsets used by a take over the song.
    song: Option<SongTake>,
    /// The undo key of the take's events (`record.pass` with its `drag`).
    key: Option<String>,
}

fn note_counts(project: &Project, pattern: usize) -> BTreeMap<u32, usize> {
    project.patterns.get(pattern).into_iter().flat_map(|p| p.notes.iter().map(|(&id, notes)| (id, notes.len()))).collect()
}

/// Recording segments in song order. Each ends where the next begins.
struct SongTake {
    targets: Vec<Target>,
}

impl SongTake {
    fn new(project: &Project, pattern: usize, from: Tick) -> Self {
        let source = ClipSource::Pattern { index: pattern };
        let clip = project.clips.iter().find(|c| c.source == source && (c.start..c.end()).contains(&from));
        let main = clip.map_or(Target { start: from, offset: 0 }, |c| Target { start: c.start, offset: c.offset });
        let mut take = Self { targets: vec![main] };
        let end = main.offset.saturating_add(clip.map_or(1, |c| c.len));
        let mut prefixes: Vec<_> = project.clips.iter().filter(|c| c.source == source && c.end() <= main.start && c.offset >= end).collect();
        prefixes.sort_by_key(|c| c.offset);
        for clip in prefixes {
            if clip.end() <= take.targets[0].start {
                take.prepend(project, pattern, Target { start: clip.start, offset: clip.offset });
            }
        }
        take
    }

    fn unused(project: &Project, pattern: usize) -> Tick {
        let source = ClipSource::Pattern { index: pattern };
        project
            .all_clips()
            .filter(|c| c.source == source)
            .map(|c| c.offset.saturating_add(c.len))
            .max()
            .unwrap_or(0)
            .max(project.pattern_len(pattern))
            .max(project.patterns.get(pattern).map_or(0, |p| p.end()))
    }

    fn prepend(&mut self, project: &Project, pattern: usize, prefix: Target) {
        let Some(&last) = self.targets.last() else { return };
        let reserved = prefix.offset.saturating_add(self.targets[0].start - prefix.start);
        // An unwritten continuation can move in source time. An existing clip keeps
        // its mapping up to the new prefix's source offset and continues beyond it.
        let start = if self.targets.len() > 1 && (last.offset >= prefix.offset || last.clip(project, pattern).is_none()) {
            self.targets.pop();
            last.start
        } else {
            last.start.saturating_add(prefix.offset - last.offset)
        };
        let existing = project.clips.iter().find(|c| c.source == ClipSource::Pattern { index: pattern } && c.start == start && c.offset >= reserved);
        let offset = existing.map_or_else(|| Self::unused(project, pattern).max(reserved), |c| c.offset);
        self.targets.insert(0, prefix);
        self.targets.push(Target { start, offset });
    }

    /// Clip and exclusive song end for each portion of the take, in playback order.
    fn pieces(&self) -> impl Iterator<Item = (Target, Tick)> {
        self.targets.iter().copied().zip(self.targets.iter().skip(1).map(|t| t.start).chain([MAX_TICK]))
    }

    fn target(&self, start: Tick) -> (Target, Tick) {
        self.pieces().find(|(_, end)| start < *end || *end == MAX_TICK).unwrap_or((self.targets[0], MAX_TICK))
    }
}

#[derive(Clone, Copy)]
struct Target {
    start: Tick,
    offset: Tick,
}

impl Target {
    fn at(self, song: Tick) -> Tick {
        song.saturating_add(self.offset).saturating_sub(self.start).min(MAX_TICK)
    }

    fn clip(self, project: &Project, pattern: usize) -> Option<usize> {
        project.clips.iter().position(|c| c.source == ClipSource::Pattern { index: pattern } && c.start == self.start && c.offset == self.offset)
    }

    fn place(self, s: &mut Session, pattern: usize, start: Tick, len: Tick, end: Tick) -> Result<()> {
        let extent = s.project.pattern_len(pattern).max(start.saturating_add(len));
        let len = extent.saturating_sub(self.offset).min(end.saturating_sub(self.start)).max(1);
        if let Some(i) = self.clip(&s.project, pattern) {
            let clip = &mut s.edit().clips[i];
            clip.len = clip.len.max(len);
        } else {
            core(s, "playlist.addClip", &json!({"track": free_track(&s.project), "start": self.start, "pattern": pattern, "len": len}))?;
            if let Some(clip) = s.edit().clips.last_mut() {
                clip.offset = self.offset;
            }
        }
        Ok(())
    }
}

/// A note in the score log.
struct Played {
    strike: u64,
    /// The id of the channel it was played on.
    channel: u32,
    key: u8,
    vel: Option<f32>,
    /// When it went down, on the frontend's clock, and for how many seconds (`None` while held).
    at: f64,
    secs: Option<f64>,
}

/// The windows, in minutes, the score log can be dumped from.
pub const WINDOWS: [u32; 5] = [2, 5, 10, 20, 30];
/// The score log remembers this many seconds (the widest window)…
const LOG_SECS: f64 = 30.0 * 60.0;
/// …and at most this many notes: over 145 a second for the whole window.
const LOG_NOTES: usize = 1 << 18;

/// Identifies the same sounding channel across rack moves until that channel is removed.
#[derive(Clone, Debug)]
pub struct HeldChannel(std::sync::Weak<u32>);

impl HeldChannel {
    pub fn id(&self) -> Option<u32> {
        self.0.upgrade().map(|id| *id)
    }

    pub fn index(&self, project: &Project) -> Option<usize> {
        let id = self.id()?;
        project.channels.iter().position(|channel| channel.id == id)
    }
}

/// The same sounding channel, even once it is removed.
impl PartialEq for HeldChannel {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl Live {
    /// The undo key of the take of notes in progress, if it has one: what else it records joins its step.
    pub(crate) fn take_key(&self) -> Option<&str> {
        self.pass.as_ref().and_then(|pass| pass.key.as_deref())
    }

    /// The take in progress has a step that begins at `before` (what it recorded first may have been
    /// automation): cancelling it goes back there.
    pub(crate) fn take_began(&mut self, before: &Arc<Project>) {
        if let Some(pass) = &mut self.pass {
            pass.before.get_or_insert_with(|| before.clone());
        }
    }

    /// The step that began at `was` begins at `now`: a take in progress it is of goes back there.
    pub(crate) fn take_begins_at(&mut self, was: &Arc<Project>, now: &Arc<Project>) {
        if let Some(before) = self.pass.as_mut().and_then(|pass| pass.before.as_mut()).filter(|before| Arc::ptr_eq(before, was)) {
            *before = now.clone();
        }
    }

    /// A nonzero ID to distinguish live notes sharing a channel and pitch.
    pub fn next_strike(&mut self) -> u64 {
        self.last_strike = self.last_strike.wrapping_add(1).max(1);
        self.last_strike
    }

    pub fn hold_channel(&mut self, id: u32) -> HeldChannel {
        HeldChannel(Arc::downgrade(self.sounding_channels.entry(id).or_insert_with(|| Arc::new(id))))
    }

    pub(crate) fn retain_channels(&mut self, ids: &[u32]) {
        let mut released = 0;
        self.input_keys.retain(|(id, _), input| {
            if ids.contains(id) {
                true
            } else {
                released += input.keys.sounding_count();
                false
            }
        });
        for _ in 0..released {
            self.release_key();
        }
        self.sounding_channels.retain(|id, _| ids.contains(id));
        if let Some(pass) = &mut self.pass {
            pass.channel = pass.channel.filter(|id| ids.contains(id));
            pass.played.retain(|id| ids.contains(id));
            pass.old.retain(|id, _| ids.contains(id));
        }
    }

    pub fn release_key(&mut self) {
        self.held = self.held.saturating_sub(1);
        if let Some(grid) = self.stepped.take_if(|_| self.held == 0) {
            self.advance(grid);
        }
    }

    /// Whether a note take is still open (cancelling discards it immediately).
    pub fn recording_pass(&self) -> bool {
        self.pass.as_ref().is_some_and(|pass| pass.pattern.is_some())
    }

    /// The pattern the open take records into, which stays put when another is selected.
    pub fn recording_pattern(&self) -> Option<usize> {
        self.pass.as_ref().and_then(|pass| pass.pattern)
    }

    pub(crate) fn follow_patterns(&mut self, now: &impl Fn(usize) -> Option<usize>) {
        if let Some(pass) = &mut self.pass {
            pass.pattern = pass.pattern.and_then(now);
            if pass.pattern.is_none() {
                self.armed = false;
                pass.before = None;
            }
        }
    }

    fn advance(&mut self, grid: Tick) {
        self.step = self.step.saturating_add(grid).min(MAX_TICK);
    }

    fn log(&mut self, note: Played, on: bool) {
        if on {
            let now = note.at;
            self.log.push_back(note);
            if self.log.len() > LOG_NOTES {
                self.lost = self.log.pop_front().map(|old| old.at);
            }
            while self.log.front().is_some_and(|old| now - old.at > LOG_SECS) {
                self.log.pop_front();
            }
            self.lost = self.lost.filter(|lost| now - lost <= LOG_SECS);
        } else if let Some(down) =
            self.log.iter_mut().rev().find(|n| n.channel == note.channel && n.key == note.key && n.strike == note.strike && n.secs.is_none())
        {
            down.secs = Some((note.at - down.at).max(0.0));
        }
    }
}

/// Arms or disarms Record. Arming it with the song stopped starts the song when Record starts
/// playback, unless `play` is false (a record marker arms Record and must not restart a stopped song).
fn arm(s: &mut Session, p: &Value) -> Result<Value> {
    let was = s.live.armed;
    let play = flag(p, "play")?.unwrap_or(true) && s.record.play_on_record;
    s.live.armed = flag(p, "on")?.unwrap_or(!was);
    if s.live.armed && !was && play && !s.with_renderer(|r| r.playing) {
        // The renderer hears that Record is armed before it starts, so a count-in or a wait happens.
        s.sync();
        core(s, "transport.play", &json!({}))?;
    }
    Ok(json!({"on": s.live.armed}))
}

fn option(s: &mut Session, p: &Value, pick: fn(&mut RecordOptions) -> &mut bool) -> Result<Value> {
    let on = pick(&mut s.record);
    *on = flag(p, "on")?.unwrap_or(!*on);
    Ok(json!({"on": *on}))
}

/// The longest count-in, in bars.
pub const MAX_PRECOUNT_BARS: u32 = 4;

/// The count-in switch, and how many bars it counts: choosing a number of bars turns it on.
fn precount(s: &mut Session, p: &Value) -> Result<Value> {
    match p.get("bars") {
        None => drop(option(s, p, |o| &mut o.precount)?),
        Some(bars) => {
            let bars = bars.as_u64().filter(|bars| (1..=u64::from(MAX_PRECOUNT_BARS)).contains(bars));
            let bars = bars.ok_or_else(|| Error::BadParam(format!("bars is a whole number from 1 to {MAX_PRECOUNT_BARS}")))?;
            (s.record.precount_bars, s.record.precount) = (bars as u32, flag(p, "on")?.unwrap_or(true));
        }
    }
    Ok(json!({"on": s.record.precount, "bars": s.record.precount_bars}))
}

/// The length of a step-edit step: the frontend's snap grid, or a step when snap is off.
fn step_grid(p: &Value) -> Tick {
    tick(p, "grid").filter(|grid| *grid > 1).unwrap_or(STEP)
}

fn step_edit(s: &mut Session, p: &Value) -> Result<Value> {
    match tick(p, "at") {
        Some(at) => s.live.step = at,
        None => drop(option(s, p, |o| &mut o.step_edit)?),
    }
    (s.live.held, s.live.stepped) = (0, None);
    Ok(json!({"on": s.record.step_edit, "step": s.live.step}))
}

/// A key of the typing keyboard or of a MIDI keyboard going down or coming up: it sounds, the
/// score log remembers it, it starts a song that waits for input, and with Record armed (step
/// edit, the song stopped) it is written at the step cursor. Keys held together share a step.
/// A MIDI key with no `channel` plays the rows assigned to its port and MIDI channel, if any.
fn key(s: &mut Session, p: &Value) -> Result<Value> {
    let on = flag(p, "on")?.unwrap_or(true);
    let channel = index(p, "channel", s.channel)?;
    let key = num(p, "key").unwrap_or(f64::from(ROOT_KEY)).clamp(0.0, 127.0) as u8;
    let Some(source) = InputSource::from_params(p)? else { return sound(s, channel, key, on, p) };
    // A rack move, a different selection or assignment cannot redirect a key already held.
    let mut groups: Vec<InputGroup> =
        s.live.input_keys.iter().filter(|(_, input)| input.keys.sounding(&source, key).is_some()).map(|(group, _)| group.clone()).collect();
    if groups.is_empty() {
        let mut rows = Vec::new();
        let mut input = None;
        if let InputSource::Midi(port, midi) = &source {
            if p["channel"].is_null() {
                rows = s.project.input_channels(port, *midi);
            }
            if !rows.is_empty() || !s.view.piano.snap_midi {
                input = Some((port.clone(), *midi));
            }
        }
        if rows.is_empty() {
            rows.push(channel);
        }
        for row in rows {
            let id = s.project.channels.get(row).ok_or_else(|| Error::NotFound(format!("channel {row}")))?.id;
            groups.push((id, input.clone()));
        }
    }
    for group in groups {
        let Some(channel) = s.project.channels.iter().position(|ch| ch.id == group.0) else { continue };
        let strike = on.then(|| s.live.next_strike());
        let input = s.live.input_keys.entry(group.clone()).or_default();
        let note = input.keys.event(&s.view.piano, source.clone(), key, on);
        let event = note.and_then(|note| {
            if let Some(strike) = strike {
                input.strikes.insert(note, strike);
                Some((note, strike))
            } else {
                input.strikes.remove(&note).map(|strike| (note, strike))
            }
        });
        if input.keys.is_empty() {
            s.live.input_keys.remove(&group);
        }
        let Some((note, strike)) = event else { continue };
        let mut mapped = p.clone();
        mapped["strike"] = json!(strike);
        mapped["key"] = json!(note);
        mapped["channel"] = json!(channel);
        sound(s, channel, note, on, &mapped)?;
    }
    Ok(json!({"step": s.live.step}))
}

/// Key `key` of row `channel` going down or up, as [`key`] has it.
fn sound(s: &mut Session, channel: usize, key: u8, on: bool, p: &Value) -> Result<Value> {
    core(s, if on { "channel.noteOn" } else { "channel.noteOff" }, p)?;
    if let (Some(id), Some(at)) = (s.project.channels.get(channel).map(|c| c.id), num(p, "seconds").filter(|at| at.is_finite())) {
        s.live.log(
            Played {
                strike: p["strike"].as_u64().unwrap_or_default(),
                channel: id,
                key,
                vel: num(p, "vel").map(|v| (v as f32).clamp(0.0, 1.0)),
                at,
                secs: None,
            },
            on,
        );
    }
    if !on {
        s.live.release_key();
    } else {
        s.live.held = s.live.held.saturating_add(1);
        // A key down is input to the take, whenever (or whether) its note is written: the armed
        // channel no longer stands in for a silent pass.
        if let (Some(pass), Some(ch)) = (&mut s.live.pass, s.project.channels.get(channel)) {
            pass.channel = None;
            pass.played.insert(ch.id);
        }
        let playing = s.with_renderer(|r| {
            r.go();
            r.playing
        });
        if s.live.armed && s.record.step_edit && !playing {
            let grid = step_grid(p);
            core(s, "note.add", &json!({"channel": channel, "start": s.live.step, "key": key, "len": grid, "vel": p.get("vel")}))?;
            s.live.stepped = Some(grid);
        }
    }
    Ok(json!({"step": s.live.step}))
}

/// The addressed channel's notes in the selected pattern, to read; none when there is no such channel.
fn notes_of<'a>(s: &'a Session, p: &Value) -> &'a [Note] {
    let pattern = index(p, "pattern", s.pattern).ok().and_then(|i| s.project.patterns.get(i));
    let channel = index(p, "channel", s.channel).ok().and_then(|i| s.project.channels.get(i));
    channel.and_then(|ch| pattern?.notes.get(&ch.id)).map_or(&[], Vec::as_slice)
}

fn pass(s: &mut Session, p: &Value) -> Result<Value> {
    // Lent out while the project is edited; kept whether or not that works.
    let mut open = s.live.pass.take();
    let out = record(s, p, &mut open);
    s.live.pass = open;
    out
}

/// One event of a recording pass. A frontend marks every `record.pass` of a take with the same
/// `drag`, so the take is one undo step. A take over the song (`song` with its `from`) reports
/// song ticks: it records into the pattern where the clip of it at the take's start plays it from,
/// and that clip grows to what the pattern holds. With no such clip, one is placed there.
fn record(s: &mut Session, p: &Value, open: &mut Option<Pass>) -> Result<Value> {
    let (seek, song, live) = (flag(p, "seek")?.unwrap_or(false), flag(p, "song")?.unwrap_or(false), flag(p, "live")?.unwrap_or(false));
    let (from, to, before) = (tick(p, "from"), tick(p, "to"), s.project.clone());
    if from.is_some() && to.is_none() && open.as_ref().is_some_and(|pass| pass.pattern.is_none()) {
        *open = None;
    }
    let mut event = Value::Object(p.as_object().cloned().unwrap_or_default());
    let pattern = match open {
        Some(pass) => match pass.pattern {
            Some(pattern) => pattern,
            None => {
                // Drain late key releases from the deleted pattern until this take closes.
                if to.is_some() && from.is_none() {
                    *open = None;
                }
                return Ok(json!({"recording": false}));
            }
        },
        None => index(p, "pattern", s.pattern)?,
    };
    event["pattern"] = json!(pattern);
    if let (Some(to), Some(pass)) = (to, open.as_mut()) {
        if !s.record.blend_notes {
            let mut ranges = Vec::new();
            if let Some(song) = &pass.song {
                for (target, end) in song.pieces() {
                    if let Some(i) = target.clip(&before, pattern) {
                        ranges.push(target.at(pass.from.max(target.start))..target.at(to.min(end).min(before.clips[i].end())));
                    }
                }
            } else {
                ranges.push(pass.from..to);
            }
            let channels = pass.played.iter().chain(pass.channel.as_ref());
            let replaced = |n: &Note| ranges.iter().any(|r| r.contains(&n.start));
            for id in channels {
                let Some(notes) = before.patterns.get(pattern).and_then(|p| p.notes.get(id)) else { continue };
                let old = pass.old.get(id).copied().unwrap_or(0).min(notes.len());
                if notes[..old].iter().any(replaced)
                    && let Some(notes) = s.edit().patterns[pattern].notes.get_mut(id)
                {
                    notes.extract_if(..old, |n| replaced(n)).for_each(drop);
                }
            }
        }
        if let Some(from) = from.filter(|_| s.record.loop_record || seek) {
            pass.from = from;
            pass.old = note_counts(&s.project, pattern);
            for (id, ahead) in std::mem::take(&mut pass.ahead) {
                pass.old.entry(id).and_modify(|old| *old = old.saturating_sub(ahead));
            }
            if let Some(song) = &mut pass.song
                && from < song.targets[0].start
            {
                // Reserve enough source time for the whole remainder of the loop and any existing clip.
                let reserved = song.pieces().map(|(target, end)| target.at(if end == MAX_TICK { to.max(target.start) } else { end }));
                let offset = reserved.max().unwrap_or(0).max(SongTake::unused(&before, pattern));
                song.prepend(&before, pattern, Target { start: from, offset });
            }
        } else {
            s.live.armed &= from.is_none();
            *open = None;
        }
    } else if open.is_none()
        && let Some(from) = from.filter(|_| s.live.armed)
    {
        s.last_drag = None;
        let song = song.then(|| SongTake::new(&before, pattern, from));
        // A take over the song replaces notes only on the channels played: one that plays none
        // (recording audio or automation alone) leaves them as they are.
        let channel = s.project.channels.get(index(p, "channel", s.channel)?).map(|ch| ch.id).filter(|_| song.is_none());
        *open = Some(Pass {
            from,
            pattern: Some(pattern),
            channel,
            played: BTreeSet::new(),
            old: note_counts(&before, pattern),
            ahead: BTreeMap::new(),
            before: None,
            song,
            key: p.get("drag").and_then(Value::as_str).map(|d| format!("record.pass:{d}")),
        });
    }
    if p.get("key").is_some() {
        let song = open.as_ref().and_then(|pass| pass.song.as_ref());
        let target = song.zip(tick(p, "start")).map(|(song, start)| {
            let (target, limit) = song.target(start);
            event["start"] = json!(target.at(start.max(target.start)));
            (target, limit)
        });
        // Where in the pattern the key was struck (for a step queued for a song loop's next lap, where
        // the playhead was as it was written), and over the song, what of the pattern the clip recorded
        // through plays: only what playback reaches, from the loop's start to its end or the End marker.
        let struck =
            num(p, "struck").or(num(p, "start")).map(|at| target.map_or(at, |(t, _)| at.max(f64::from(t.start)) - f64::from(t.start) + f64::from(t.offset)));
        let mut next_lap = false;
        let (lap, until) = s.with_renderer(|r| r.song_recording_boundary()).unwrap_or((None, MAX_TICK));
        let played = target.map(|(target, end)| (target.at(lap.unwrap_or(0).max(target.start)), target.at(end.min(until))));
        if s.record.record_steps {
            (event, next_lap) = as_step(s, &event, open.as_mut(), played)?;
        }
        core(s, "note.add", &event)?;
        if let (Some((target, limit)), Some(note)) = (target, notes_of(s, &event).last()) {
            target.place(s, pattern, note.start, note.len, limit)?;
        }
        if let Some(pass) = open
            && let Some(ch) = s.project.channels.get(index(p, "channel", s.channel)?)
        {
            pass.channel = None;
            pass.played.insert(ch.id);
        }
        // The key struck sounds the step already: the playhead reaching it does not start it again.
        if s.record.record_steps
            && live
            && let (Some(ch), Some(n), Some(struck)) = (s.project.channels.get(index(p, "channel", s.channel)?), notes_of(s, &event).last(), struck)
        {
            let (id, start, key) = (ch.id, n.start, n.key);
            s.with_renderer(|r| r.struck_live(pattern, id, start, key, struck, next_lap));
        }
    }
    if let Some(pass) = open.as_mut().filter(|_| !Arc::ptr_eq(&before, &s.project)) {
        pass.before.get_or_insert(before);
    }
    Ok(json!({"recording": open.is_some()}))
}

/// A played note as Record as steps writes it: moved to the step nearest where it began and a
/// step long, in place of the step that cell had, so the rack shows one trigger there with the
/// played key and velocity. Over the song it stays within `played`, what of the pattern the clip
/// it records through plays (from its first step there; at its start when no step falls inside);
/// over the pattern, past its end it is the first step, of the next lap (the `true` returned).
fn as_step(s: &mut Session, event: &Value, pass: Option<&mut Pass>, played: Option<(Tick, Tick)>) -> Result<(Value, bool)> {
    let mut note = event.clone();
    let Some(start) = tick(event, "start") else { return Ok((note, false)) };
    let nearest = start.saturating_add(STEP / 2) / STEP * STEP;
    let (at, next_lap) = match played {
        Some((from, to)) => (nearest.max(from.next_multiple_of(STEP)).min(to.saturating_sub(1) / STEP * STEP).max(from), false),
        None if nearest < s.project.pattern_len(index(event, "pattern", s.pattern)?) => (nearest, false),
        None => (0, true),
    };
    let id = s.project.channels.get(index(event, "channel", s.channel)?).map(|c| c.id);
    let cell = |n: &Note| is_step(n) && n.start / STEP == at / STEP;
    let notes = notes_mut(s, event)?;
    // The notes there when the lap began, which Blend off replaces, are counted without the step replaced here,
    // and the steps written for the next lap (the last ones) likewise, with this one if it is for the next lap.
    if let Some((pass, id)) = pass.zip(id) {
        if let Some(old) = pass.old.get_mut(&id) {
            *old -= notes.iter().take(*old).filter(|n| cell(n)).count();
        }
        let ahead = pass.ahead.entry(id).or_default();
        *ahead -= notes.iter().rev().take(*ahead).filter(|n| cell(n)).count();
        *ahead += usize::from(next_lap);
    }
    notes.retain(|n| !cell(n));
    (note["start"], note["len"]) = (json!(at), json!(STEP));
    Ok((note, next_lap))
}

/// Stops, and takes back what the take in progress recorded: its notes by undoing its one step
/// (redo has them), its audio by telling the frontend to let the take go.
fn cancel(s: &mut Session, _: &Value) -> Result<Value> {
    // Only a take whose step is still in the history can be undone. The steps are counted first: a
    // step may bring the project back as a copy (with the plugin settings stored since), not as `before`.
    let before = s.live.pass.as_ref().and_then(|pass| pass.before.as_ref());
    let steps = before.and_then(|before| s.undo.iter().rposition(|(old, ..)| Arc::ptr_eq(old, before))).map_or(0, |at| s.undo.len() - at);
    s.may_step(true, steps)?;
    s.with_renderer(Renderer::stop);
    s.live.cancelled = true;
    s.live.pass = None;
    let undone = steps > 0 && (0..steps).all(|_| matches!(s.step_history(true), Ok(true)));
    Ok(json!({"notes": undone}))
}

/// Arms the audio input and Record and plays, in song mode: audio is recorded into the playlist.
fn one_click(s: &mut Session, p: &Value) -> Result<Value> {
    (s.record_audio, s.live.armed) = (true, true);
    if !s.song_mode {
        core(s, "transport.mode", &json!({"mode": "song"}))?;
    }
    // The renderer hears that Record is armed before it starts, so a count-in or a wait happens.
    s.sync();
    core(s, "transport.play", p)
}

/// Writes the score log, or the part of it played in the last `minutes`, into a pattern: the first
/// note at its start, the rest as far behind it as they were played, in ticks at the project tempo.
/// `truncated` in the result: notes played in that time were let go of because the log was full.
fn dump(s: &mut Session, p: &Value) -> Result<Value> {
    // Omitted is the default; a value that is there (null too) must be a good one.
    let given = |key: &str, ok: &dyn Fn(f64) -> bool, want: &str| match maybe_num(p, key)? {
        Some(v) if !ok(v) => Err(Error::BadParam(format!("'{key}' must be {want}, not {v}"))),
        v => Ok(v),
    };
    let minutes = given("minutes", &|m| WINDOWS.iter().any(|w| f64::from(*w) == m), "2, 5, 10, 20 or 30")?;
    let now = given("seconds", &f64::is_finite, "a number")?;
    let (since, until) = match minutes {
        Some(minutes) => {
            let now = now.or(s.live.log.back().map(|n| n.at)).unwrap_or(0.0);
            (now - minutes * 60.0, now)
        }
        None => (f64::NEG_INFINITY, f64::INFINITY),
    };
    let truncated = s.live.lost.is_some_and(|lost| lost >= since);
    let mut remaining = s.live.log.iter().filter(|n| (since..=until).contains(&n.at) && s.project.channels.iter().any(|c| c.id == n.channel)).peekable();
    let Some(first) = remaining.peek().map(|n| n.at) else {
        return Err(Error::BadParam(
            match (minutes, truncated) {
                (Some(_), true) => "the score log was full: the notes played in that time are lost",
                (Some(_), false) => "nothing was played in that time",
                (None, _) => "the score log is empty: play some notes first",
            }
            .into(),
        ));
    };
    let grid = tick(p, "grid").filter(|grid| *grid > 1);
    let ticks = |secs: f64| {
        let ticks = (secs / ticks_to_secs(&s.project, 1)).clamp(0.0, f64::from(MAX_TICK));
        grid.map_or(ticks.round(), |grid| (ticks / f64::from(grid)).round() * f64::from(grid)) as Tick
    };
    let played: Vec<(u32, Note)> = remaining
        .map(|n| {
            // A key that is still down is a step long.
            let len = n.secs.map_or(STEP, |secs| ticks(secs).max(grid.unwrap_or(1)));
            (n.channel, Note { start: ticks(n.at - first), len, key: n.key, vel: n.vel.unwrap_or(Note::default().vel), ..Note::default() })
        })
        .collect();
    let pattern = pattern_mut(s, p)?;
    for (channel, note) in &played {
        pattern.notes.entry(*channel).or_default().push(note.clone());
    }
    Ok(json!({"notes": played.len(), "truncated": truncated}))
}

impl Session {
    /// What Play starts with: the wait for input when it is on, armed or not; else the count-in
    /// with Record armed; else nothing.
    pub(crate) fn lead_in(&self) -> LeadIn {
        match (self.live.armed, self.record.start_on_input, self.record.precount) {
            (_, true, _) => LeadIn::Input,
            (true, false, true) => LeadIn::Count,
            _ => LeadIn::None,
        }
    }

    /// Whether the switch that the command `id` toggles is on; `None` for a command that is not
    /// a switch. Menus mark the ones that are on.
    pub fn checked(&self, id: &str) -> Option<bool> {
        let o = &self.record;
        Some(match id {
            "options.precount" => o.precount,
            "options.startOnInput" => o.start_on_input,
            "options.blendNotes" => o.blend_notes,
            "options.stepEdit" => o.step_edit,
            "options.loopRecord" => o.loop_record,
            "options.recordSteps" => o.record_steps,
            "options.autoScroll" => o.auto_scroll,
            "options.smoothScroll" => o.smooth_scroll,
            "options.recordAutomation" => o.record_automation,
            "options.punch" => o.punch,
            "options.rememberStart" => o.remember_start,
            "options.playOnRecord" => o.play_on_record,
            "options.disarmOnStop" => o.disarm_on_stop,
            "options.monitorInput" => self.monitor_input,
            "options.metronome" => self.metronome,
            "transport.halfSpeed" => self.half_speed,
            "options.typingKeyboard" => self.typing_keyboard,
            "options.playCutNotes" => self.project.play_cut_notes,
            "options.recordAudio" => self.record_audio,
            "perform.toggle" => self.perform.on,
            "script.record" => self.scripts.recording().is_some(),
            "view.layout" => self.view.layout == crate::views::Layout::Tiled,
            _ => return None,
        })
    }

    /// The `options` of [`Session::inspect`]: the switches, and where recording stands.
    pub(crate) fn options(&self) -> Value {
        let mut out = json!(self.record);
        for (name, value) in [
            ("record_audio", json!(self.record_audio)),
            ("monitor_input", json!(self.monitor_input)),
            ("record_track", json!(self.view.arrange.armed)),
            ("armed", json!(self.live.armed)),
            ("step_cursor", json!(self.live.step)),
            ("score_log", json!(self.live.log.len())),
        ] {
            out[name] = value;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    /// A session with Record armed and notes at these (start, key)s on the selected channel.
    fn armed(notes: &[(u32, u8)]) -> Session {
        let mut s = Session::default();
        for (start, key) in notes {
            run(&mut s, "note.add", json!({"start": start, "key": key}));
        }
        run(&mut s, "transport.record", json!({}));
        s
    }

    /// (start, key, len) of the selected channel's notes in the selected pattern, in order.
    fn notes(s: &Session) -> Vec<(u32, u8, u32)> {
        let mut notes: Vec<_> = notes_of(s, &json!({})).iter().map(|n| (n.start, n.key, n.len)).collect();
        notes.sort_unstable();
        notes
    }

    /// One event of a take, marked as a frontend marks it.
    fn take(s: &mut Session, mut event: Value) -> Value {
        event["drag"] = json!("take");
        run(s, "record.pass", event)
    }

    #[test]
    fn the_switches_toggle_show_in_inspect_and_choose_the_lead_in() {
        let mut s = Session::default();
        assert_eq!(s.record, RecordOptions::default());
        for (id, name, default) in [
            ("options.precount", "precount", false),
            ("options.startOnInput", "start_on_input", false),
            ("options.blendNotes", "blend_notes", true),
            ("options.stepEdit", "step_edit", false),
            ("options.loopRecord", "loop_record", true),
            ("options.autoScroll", "auto_scroll", true),
            ("options.smoothScroll", "smooth_scroll", false),
            ("options.rememberStart", "remember_start", false),
            ("options.playOnRecord", "play_on_record", false),
            ("options.disarmOnStop", "disarm_on_stop", false),
        ] {
            assert_eq!((s.checked(id), &s.inspect()["options"][name]), (Some(default), &json!(default)), "{id}");
            assert_eq!(run(&mut s, id, json!({}))["on"], !default);
            assert_eq!((s.checked(id), &s.inspect()["options"][name], &json!(s.prefs())[name]), (Some(!default), &json!(!default), &json!(!default)));
            assert_eq!(run(&mut s, id, json!({"on": default}))["on"], default);
        }
        assert!(s.checked("file.save").is_none() && s.checked("options.metronome") == Some(false) && !s.can_undo() && !s.dirty);

        // Play counts in only with Record armed; the wait wins over the count.
        let lead_in = |s: &Session| s.with_renderer(|r| (r.lead_in, r.leading()));
        run(&mut s, "options.precount", json!({}));
        run(&mut s, "transport.play", json!({}));
        assert_eq!(lead_in(&s), (LeadIn::None, LeadIn::None));
        run(&mut s, "transport.stop", json!({}));
        assert_eq!(run(&mut s, "transport.record", json!({}))["on"], true);
        assert_eq!(s.inspect()["options"]["armed"], true);
        run(&mut s, "transport.play", json!({}));
        assert_eq!(lead_in(&s), (LeadIn::Count, LeadIn::Count));
        run(&mut s, "record.key", json!({"key": 60}));
        assert_eq!(lead_in(&s).1, LeadIn::Count, "a note does not cut the count short");
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "options.startOnInput", json!({}));
        run(&mut s, "transport.play", json!({}));
        assert_eq!(lead_in(&s), (LeadIn::Input, LeadIn::Input));
        run(&mut s, "record.key", json!({"key": 60}));
        assert_eq!((lead_in(&s).1, s.inspect()["transport"]["playing"].clone()), (LeadIn::None, json!(true)), "the first note starts the song");
        run(&mut s, "transport.stop", json!({}));

        // Unarmed, the wait still holds Play, and the note that ends it is heard but not written.
        run(&mut s, "transport.record", json!({"on": false}));
        run(&mut s, "transport.play", json!({}));
        assert_eq!(lead_in(&s), (LeadIn::Input, LeadIn::Input));
        run(&mut s, "record.key", json!({"key": 60}));
        assert_eq!((lead_in(&s).1, s.inspect()["transport"]["playing"].clone()), (LeadIn::None, json!(true)));
        assert!(notes(&s).is_empty());
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "options.startOnInput", json!({"on": false}));
        assert_eq!(lead_in(&s).0, LeadIn::None, "unarmed, the count-in does not hold Play");
    }

    #[test]
    fn stop_goes_back_to_the_remembered_start_while_the_switch_is_on() {
        let mut s = Session::default();
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        let pos = |s: &Session| s.with_renderer(|r| r.pos_ticks());
        // Plays into the next bar and stops, twice: where each Play starts and where each Stop
        // leaves the playhead.
        let takes = |s: &mut Session| {
            [0; 2].map(|_| {
                run(s, "transport.play", json!({}));
                let start = pos(s);
                s.with_renderer(|r| r.seek(r.pos_ticks() + 384.0));
                run(s, "transport.stop", json!({}));
                (start, pos(s))
            })
        };
        let stops = |takes: [(f64, f64); 2]| takes.map(|(_, stop)| stop);
        let bar = |n: f64| (n - 1.0) * 384.0;
        run(&mut s, "transport.seek", json!({"tick": bar(5.0)}));
        assert_eq!(takes(&mut s), [(bar(5.0), 0.0), (0.0, 0.0)], "off: Stop goes back to the start");

        run(&mut s, "options.rememberStart", json!({"on": true}));
        run(&mut s, "transport.seek", json!({"tick": bar(5.0)}));
        assert_eq!(takes(&mut s), [(bar(5.0), bar(5.0)); 2], "every take starts where the ruler was clicked");
        run(&mut s, "transport.seek", json!({"tick": bar(3.0)}));
        assert_eq!(takes(&mut s), [(bar(3.0), bar(3.0)); 2], "the latest seek wins");
        // A jump to a marker sets it as a click on the marker does.
        run(&mut s, "marker.add", json!({"tick": 1152}));
        run(&mut s, "transport.toMarker", json!({"delta": 1}));
        assert_eq!(takes(&mut s), [(bar(4.0), bar(4.0)); 2]);

        // Switching mode forgets it, and so does turning the switch off.
        run(&mut s, "transport.mode", json!({"mode": "pattern"}));
        assert_eq!(stops(takes(&mut s)), [0.0; 2]);
        run(&mut s, "transport.seek", json!({"tick": 96}));
        run(&mut s, "options.rememberStart", json!({"on": false}));
        assert_eq!(stops(takes(&mut s)), [0.0; 2]);
    }

    #[test]
    fn the_count_in_counts_the_bars_chosen() {
        let mut s = armed(&[]);
        assert_eq!(run(&mut s, "options.precount", json!({"bars": 2})), json!({"on": true, "bars": 2}), "choosing bars turns it on");
        assert_eq!((s.inspect()["options"]["precount_bars"].clone(), json!(s.prefs())["precount_bars"].clone()), (json!(2), json!(2)));
        run(&mut s, "transport.play", json!({}));
        assert_eq!(s.with_renderer(|r| (r.leading(), r.count_bars)), (LeadIn::Count, 2));
        run(&mut s, "transport.stop", json!({}));
        // Toggling keeps the bars; bars with on false only choose them.
        assert_eq!(run(&mut s, "options.precount", json!({})), json!({"on": false, "bars": 2}));
        assert_eq!(run(&mut s, "options.precount", json!({"bars": 4, "on": false})), json!({"on": false, "bars": 4}));
        for bad in [json!(0), json!(5), json!(1.5), json!("2")] {
            assert!(s.execute("options.precount", &json!({"bars": bad})).is_err(), "{bad}");
        }
        assert_eq!((s.record.precount, s.record.precount_bars), (false, 4));
    }

    #[test]
    fn a_take_blends_into_the_pattern_as_one_undo_step() {
        let mut s = armed(&[(0, 60), (96, 62)]);
        let steps = s.history().0.len();
        assert_eq!(take(&mut s, json!({"from": 0}))["recording"], true);
        take(&mut s, json!({"key": 64, "start": 0, "len": 48, "vel": 0.5}));
        take(&mut s, json!({"to": 384, "from": 0}));
        take(&mut s, json!({"key": 65, "start": 48}));
        assert_eq!(take(&mut s, json!({"to": 100}))["recording"], false);
        assert_eq!(notes(&s), [(0, 60, 24), (0, 64, 48), (48, 65, 24), (96, 62, 24)], "every lap layers onto what was there");
        assert_eq!(s.history().0.len(), steps + 1);
        assert_eq!(s.history().0.last(), Some(&"Record notes"));

        // The next take is its own step, even with nothing in between.
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 67, "start": 24}));
        take(&mut s, json!({"to": 60}));
        assert_eq!(s.history().0.len(), steps + 2);
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(0, 60, 24), (96, 62, 24)]);

        // A note without a pass (a frontend that does not follow one) is simply added; a bad one is an error.
        take(&mut s, json!({"key": 70, "start": 12}));
        assert_eq!(notes(&s).len(), 3);
        assert!(s.execute("record.pass", &json!({"key": 70})).is_err() && s.execute("record.pass", &json!({"key": 70, "start": 0, "channel": 99})).is_err());
        assert_eq!(notes(&s).len(), 3);
    }

    #[test]
    fn with_blend_off_a_pass_replaces_what_it_passes_over_and_loop_record_decides_what_a_wrap_does() {
        let mut s = armed(&[(0, 60), (96, 62), (200, 70)]);
        run(&mut s, "options.blendNotes", json!({"on": false}));
        let steps = s.history().0.len();
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 64, "start": 0}));
        take(&mut s, json!({"to": 100}));
        assert_eq!(notes(&s), [(0, 64, 24), (200, 70, 24)], "the notes behind the playhead went, the one ahead stayed");
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(notes(&s), [(0, 60, 24), (96, 62, 24), (200, 70, 24)]);

        // Each lap replaces the lap before it, and a lap that plays nothing leaves nothing.
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 64, "start": 0}));
        take(&mut s, json!({"to": 384, "from": 0}));
        assert_eq!(notes(&s), [(0, 64, 24)]);
        take(&mut s, json!({"key": 65, "start": 24}));
        take(&mut s, json!({"to": 384, "from": 0}));
        assert_eq!(notes(&s), [(24, 65, 24)]);
        take(&mut s, json!({"to": 384, "from": 0}));
        take(&mut s, json!({"to": 10}));
        assert!(notes(&s).is_empty());
        assert_eq!(s.history().0.len(), steps + 1, "the whole take is one step");
        run(&mut s, "edit.undo", json!({}));

        // Loop record off: the take ends at the first wrap and Record lets go.
        run(&mut s, "options.loopRecord", json!({"on": false}));
        take(&mut s, json!({"from": 192}));
        assert_eq!(take(&mut s, json!({"to": 384, "from": 0}))["recording"], false);
        assert!(!s.live.armed && notes(&s) == [(0, 60, 24), (96, 62, 24)], "only what lay from where it began to the end was replaced");
        assert_eq!(take(&mut s, json!({"from": 0}))["recording"], false, "nothing is recorded with Record off");

        // An empty pass over a project without channels is not an error.
        let mut s = armed(&[]);
        run(&mut s, "options.blendNotes", json!({"on": false}));
        while !s.project.channels.is_empty() {
            run(&mut s, "channel.remove", json!({}));
        }
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"to": 384}));
    }

    #[test]
    fn record_as_steps_writes_a_held_key_as_one_editable_step() {
        let mut s = armed(&[]);
        assert_eq!(run(&mut s, "options.recordSteps", json!({}))["on"], true);
        assert_eq!((s.checked("options.recordSteps"), &s.inspect()["options"]["record_steps"]), (Some(true), &json!(true)));
        // A longer note already starts in the third step's cell: it stays, and is not what the rack edits there.
        run(&mut s, "note.add", json!({"start": 2 * STEP, "len": 4 * STEP, "key": 70, "vel": 0.9}));
        // A key struck just before the third step and held through the sixth.
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 40, "start": 2 * STEP - 3, "len": 6 * STEP - (2 * STEP - 3), "vel": 0.4}));
        // Struck again on that step, it takes the place of the step; just before the pattern ends, it is the first step.
        take(&mut s, json!({"key": 41, "start": 3 * STEP + 11, "len": STEP * 3, "vel": 0.6}));
        take(&mut s, json!({"key": 42, "start": 3 * STEP + 2, "len": STEP * 3, "vel": 0.9}));
        take(&mut s, json!({"key": 43, "start": 384 - 5, "len": 48}));
        take(&mut s, json!({"to": 384}));
        assert_eq!(notes(&s), [(0, 43, STEP), (2 * STEP, 40, STEP), (2 * STEP, 70, 4 * STEP), (3 * STEP, 42, STEP)]);
        let note = notes_of(&s, &json!({})).iter().find(|n| n.key == 40).cloned().unwrap();
        assert_eq!(note.vel, 0.4);

        // A step like any other: the graph editor edits it, and the edit is in the saved file.
        run(&mut s, "step.set", json!({"step": 2, "velocity": 0.25, "pitch": -12}));
        let dir = std::env::temp_dir().join(format!("loopcraft-record-steps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = run(&mut s, "file.save", json!({"path": dir.join("steps").to_str().unwrap()}))["path"].as_str().unwrap().to_string();
        run(&mut s, "file.new", json!({}));
        run(&mut s, "file.open", json!({"path": path}));
        let mut cell: Vec<_> = notes_of(&s, &json!({})).iter().filter(|n| n.start == 2 * STEP).map(|n| (n.key, n.vel, n.len)).collect();
        cell.sort_by_key(|n| n.0);
        assert_eq!(cell, [(ROOT_KEY - 12, 0.25, STEP), (70, 0.9, 4 * STEP)], "only the recorded step changed");
        let _ = std::fs::remove_dir_all(dir);

        // Off, a held key is as long as it was held.
        run(&mut s, "options.recordSteps", json!({"on": false}));
        take(&mut s, json!({"key": 50, "start": 300, "len": 72}));
        assert!(notes(&s).contains(&(300, 50, 72)));
    }

    #[test]
    fn record_as_steps_with_blend_off_and_over_the_song() {
        // Blend off: the step a strike replaced is no longer one of the lap's old notes, so the
        // strike itself is kept when the lap closes.
        let mut s = armed(&[(2 * STEP, 60), (200, 70)]);
        run(&mut s, "options.recordSteps", json!({"on": true}));
        run(&mut s, "options.blendNotes", json!({"on": false}));
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 40, "start": 2 * STEP - 2, "len": 96}));
        take(&mut s, json!({"to": 384}));
        assert_eq!(notes(&s), [(2 * STEP, 40, STEP)]);
        run(&mut s, "edit.undo", json!({}));
        // Struck (twice) just before the pattern ends, the first step is a note of the next lap: a
        // stop early in that lap keeps it, while the lap before replaced what it passed over.
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 42, "start": 380}));
        take(&mut s, json!({"key": 43, "start": 382}));
        take(&mut s, json!({"to": 384, "from": 0}));
        take(&mut s, json!({"to": 6}));
        assert_eq!(notes(&s), [(0, 43, STEP)]);
        run(&mut s, "edit.undo", json!({}));

        // Over the song, the strike is a step where the clip plays the pattern.
        let bar = s.project.bar_ticks();
        take(&mut s, json!({"from": 2 * bar, "song": true}));
        take(&mut s, json!({"key": 41, "start": 2 * bar + 3 * STEP + 10, "len": 96}));
        take(&mut s, json!({"to": 3 * bar}));
        assert!(notes(&s).contains(&(3 * STEP, 41, STEP)), "{:?}", notes(&s));

        // A clip that plays the pattern from its sixth tick: a strike where it begins is the first
        // step it plays, and the step at 0, which it does not play, stays.
        let mut s = armed(&[(0, 60)]);
        run(&mut s, "options.recordSteps", json!({"on": true}));
        run(&mut s, "playlist.addClip", json!({"start": 2 * bar, "len": bar}));
        s.edit().clips[0].offset = 6;
        take(&mut s, json!({"from": 2 * bar, "song": true}));
        take(&mut s, json!({"key": 41, "start": 2 * bar, "len": 96}));
        take(&mut s, json!({"to": 3 * bar}));
        assert_eq!(notes(&s), [(0, 60, STEP), (STEP, 41, STEP)]);
        assert_eq!(playback(&s), [(2 * bar + STEP - 6, 41)], "replayed, the strike sounds");
    }

    #[test]
    fn a_take_over_the_song_places_its_pattern_where_it_began_or_grows_the_clip_there() {
        let mut s = armed(&[]);
        let bar = s.project.bar_ticks();
        let clips = |s: &Session| s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.source.clone())).collect::<Vec<_>>();
        let steps = s.history().0.len();
        take(&mut s, json!({"from": 2 * bar, "song": true}));
        take(&mut s, json!({"key": 64, "start": 2 * bar}));
        take(&mut s, json!({"key": 65, "start": 3 * bar + 96, "len": 48}));
        take(&mut s, json!({"to": 4 * bar}));
        assert_eq!(notes(&s), [(0, 64, STEP), (bar + 96, 65, 48)], "at their places in the pattern");
        assert_eq!(clips(&s), [(0, 2 * bar, 2 * bar, ClipSource::Pattern { index: 0 })], "placed where the take began, as long as what it holds");
        assert_eq!(s.history().0.len(), steps + 1);
        run(&mut s, "edit.undo", json!({}));
        assert!(notes(&s).is_empty() && s.project.clips.is_empty(), "one undo takes the whole take back");

        // An empty clip placed in advance on a chosen track is recorded into and grows: no second clip.
        run(&mut s, "playlist.addClip", json!({"track": 3, "start": 2 * bar}));
        take(&mut s, json!({"from": 2 * bar + 10, "song": true}));
        take(&mut s, json!({"key": 64, "start": 2 * bar + 24}));
        take(&mut s, json!({"key": 65, "start": 3 * bar + 24}));
        take(&mut s, json!({"to": 4 * bar}));
        assert_eq!(notes(&s), [(24, 64, STEP), (bar + 24, 65, STEP)]);
        assert_eq!(clips(&s), [(3, 2 * bar, 2 * bar, ClipSource::Pattern { index: 0 })]);
        run(&mut s, "edit.undo", json!({}));
        assert!(notes(&s).is_empty() && clips(&s) == [(3, 2 * bar, bar, ClipSource::Pattern { index: 0 })]);

        // A take that plays nothing places nothing.
        take(&mut s, json!({"from": 5 * bar, "song": true}));
        take(&mut s, json!({"to": 6 * bar}));
        assert_eq!(s.project.clips.len(), 1);
    }

    #[test]
    fn a_silent_song_pass_only_replaces_notes_under_its_target() {
        let mut s = armed(&[(0, 60), (96, 62), (144, 64)]);
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "options.blendNotes", json!({"on": false}));
        let steps = s.history().0.len();
        take(&mut s, json!({"from": 768, "song": true}));
        take(&mut s, json!({"to": 1152}));
        assert_eq!(s.history().0.len(), steps);
        assert_eq!(notes(&s), [(0, 60, STEP), (96, 62, STEP), (144, 64, STEP)]);
        run(&mut s, "playlist.setClip", json!({"clip": 0, "offset": 96}));
        take(&mut s, json!({"from": 0, "song": true}));
        take(&mut s, json!({"start": 0, "key": 67}));
        take(&mut s, json!({"to": 48}));
        assert_eq!(notes(&s), [(0, 60, STEP), (96, 67, STEP), (144, 64, STEP)]);
    }

    #[test]
    fn changing_the_selected_pattern_keeps_the_take_in_its_original_pattern() {
        let mut s = armed(&[]);
        run(&mut s, "pattern.add", json!({}));
        run(&mut s, "note.add", json!({"key": 65, "start": 0}));
        run(&mut s, "playlist.addClip", json!({"pattern": 1, "start": 768}));
        run(&mut s, "pattern.select", json!({"pattern": 0}));
        run(&mut s, "options.blendNotes", json!({"on": false}));
        let before = s.project.clone();
        take(&mut s, json!({"from": 768, "song": true}));
        take(&mut s, json!({"key": 60, "start": 768}));
        run(&mut s, "pattern.select", json!({"pattern": 1}));
        take(&mut s, json!({"key": 62, "start": 792}));
        take(&mut s, json!({"to": 900}));
        assert_eq!(notes(&s), [(0, 65, STEP)]);
        assert_eq!(s.project.patterns[0].notes[&s.project.channels[0].id].len(), 2);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);
    }

    #[test]
    fn blend_off_replaces_only_channels_played_in_the_take() {
        let mut s = armed(&[(0, 60)]);
        run(&mut s, "note.add", json!({"channel": 1, "key": 64, "start": 0}));
        run(&mut s, "options.blendNotes", json!({"on": false}));
        let original = s.project.clone();
        take(&mut s, json!({"from": 768, "song": true}));
        take(&mut s, json!({"channel": 0, "start": 768, "key": 62}));
        run(&mut s, "channel.select", json!({"channel": 1}));
        take(&mut s, json!({"to": 864}));
        assert_eq!(notes(&s), [(0, 64, STEP)]);
        assert_eq!(notes_of(&s, &json!({"channel": 0})).iter().map(|n| n.key).collect::<Vec<_>>(), [62]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, original);

        take(&mut s, json!({"from": 768, "song": true}));
        for (channel, key) in [(0, 65), (1, 67)] {
            take(&mut s, json!({"channel": channel, "start": 768, "key": key}));
        }
        take(&mut s, json!({"to": 864}));
        for (channel, key) in [(0, 65), (1, 67)] {
            assert_eq!(notes_of(&s, &json!({"channel": channel})).iter().map(|n| n.key).collect::<Vec<_>>(), [key]);
        }
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, original);
    }

    #[test]
    fn removing_the_only_played_channel_preserves_the_armed_channels_notes() {
        let mut s = armed(&[(0, 60)]);
        run(&mut s, "options.blendNotes", json!({"on": false}));
        take(&mut s, json!({"from": 768, "song": true}));
        run(&mut s, "channel.select", json!({"channel": 1}));
        take(&mut s, json!({"start": 768, "key": 64}));
        run(&mut s, "channel.remove", json!({"channel": 1}));
        take(&mut s, json!({"to": 864}));
        assert_eq!(notes_of(&s, &json!({"channel": 0})).iter().map(|n| n.key).collect::<Vec<_>>(), [60]);
    }

    #[test]
    fn a_key_down_on_another_channel_keeps_the_armed_channels_notes() {
        let keys = |s: &Session| notes_of(s, &json!({"channel": 0})).iter().map(|n| n.key).collect::<Vec<_>>();
        for removed in [false, true] {
            let mut s = armed(&[(0, 60)]);
            run(&mut s, "playlist.addClip", json!({"start": 768}));
            run(&mut s, "options.blendNotes", json!({"on": false}));
            take(&mut s, json!({"from": 768, "song": true}));
            run(&mut s, "channel.select", json!({"channel": 1}));
            run(&mut s, "record.key", json!({"key": 64}));
            if removed {
                // Its channel goes while the key is held: no note of it is ever written.
                run(&mut s, "channel.remove", json!({"channel": 1}));
                take(&mut s, json!({"to": 864}));
            } else {
                // Its note is rounded into the next lap: the lap it was played in closes first.
                take(&mut s, json!({"from": 768, "to": 1536}));
                take(&mut s, json!({"channel": 1, "start": 768, "key": 64}));
                take(&mut s, json!({"to": 864}));
            }
            assert_eq!(keys(&s), [60], "removed: {removed}");
        }
    }

    #[test]
    fn moving_and_removing_the_recorded_pattern_follows_its_contents() {
        for command in ["pattern.move", "pattern.moveDown"] {
            let mut s = armed(&[(0, 60)]);
            run(&mut s, "pattern.add", json!({}));
            run(&mut s, "note.add", json!({"start": 0, "key": 70}));
            run(&mut s, "playlist.addClip", json!({"start": 768, "pattern": 1}));
            run(&mut s, "pattern.select", json!({"pattern": 0}));
            run(&mut s, "options.blendNotes", json!({"on": false}));
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 768, "key": 62}));
            run(&mut s, command, json!({"pattern": 0, "to": 1}));
            take(&mut s, json!({"start": 800, "key": 64}));
            take(&mut s, json!({"to": 864}));
            assert_eq!(notes(&s), [(0, 62, STEP), (32, 64, STEP)]);
            assert_eq!(notes_of(&s, &json!({"pattern": 0}))[0].key, 70);

            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 768, "key": 67}));
            run(&mut s, "pattern.remove", json!({"pattern": 1}));
            assert!(!s.live.armed && !s.live.recording_pass());
            take(&mut s, json!({"start": 768, "key": 65}));
            assert_eq!(run(&mut s, "transport.cancelRecording", json!({}))["notes"], false);
            take(&mut s, json!({"to": 900}));
            assert_eq!(notes(&s), [(0, 70, STEP)]);
        }
    }

    #[test]
    fn restoring_history_ends_the_pass_before_its_pattern_index_changes() {
        let mut s = armed(&[]);
        run(&mut s, "pattern.add", json!({}));
        run(&mut s, "note.add", json!({"start": 0, "key": 70}));
        run(&mut s, "playlist.addClip", json!({"start": 768, "pattern": 1}));
        run(&mut s, "pattern.select", json!({"pattern": 0}));
        run(&mut s, "options.blendNotes", json!({"on": false}));
        take(&mut s, json!({"from": 768, "song": true}));
        take(&mut s, json!({"start": 768, "key": 62}));
        let original = s.project.clone();
        run(&mut s, "pattern.move", json!({"pattern": 0, "to": 1}));
        let moved = s.project.clone();
        for (command, snapshot) in [("edit.undo", original), ("edit.redo", moved)] {
            run(&mut s, command, json!({}));
            assert!(!s.live.recording_pass() && !s.live.armed);
            take(&mut s, json!({"start": 792, "key": 64}));
            take(&mut s, json!({"to": 864}));
            assert_eq!(s.project, snapshot);
            run(&mut s, "transport.record", json!({"on": true}));
            take(&mut s, json!({"from": 768, "song": true}));
        }
    }

    fn playback(s: &Session) -> Vec<(Tick, u8)> {
        let notes = notes(s);
        let mut played = Vec::new();
        for c in &s.project.clips {
            for &(at, key, _) in &notes {
                if (c.offset..c.offset + c.len).contains(&at) {
                    played.push((c.start + (at - c.offset), key));
                }
            }
        }
        played.sort_unstable();
        played
    }

    #[test]
    fn extending_a_split_take_keeps_the_prefix_and_continuation_separate() {
        for blend in [false, true] {
            let mut s = armed(&[]);
            run(&mut s, "options.blendNotes", json!({"on": blend}));
            run(&mut s, "transport.loop", json!({"start": 0, "end": 1536}));
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 768, "key": 60}));
            take(&mut s, json!({"from": 0, "to": 1536}));
            take(&mut s, json!({"start": 0, "key": 62}));
            take(&mut s, json!({"to": 96}));
            run(&mut s, "transport.clearLoop", json!({}));
            let first = s.project.clone();
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 1536, "key": 64}));
            take(&mut s, json!({"to": 1600}));
            let mut expected = vec![(0, 62), (1536, 64)];
            if blend {
                expected.insert(1, (768, 60));
            }
            assert_eq!(playback(&s), expected);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project, first);
        }
    }

    #[test]
    fn an_earlier_loop_landing_records_before_the_previous_prefix() {
        for blend in [false, true] {
            let mut s = armed(&[]);
            run(&mut s, "options.blendNotes", json!({"on": blend}));
            run(&mut s, "transport.loop", json!({"start": 384, "end": 1536}));
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 768, "key": 60}));
            take(&mut s, json!({"from": 384, "to": 1536}));
            take(&mut s, json!({"start": 384, "key": 62}));
            take(&mut s, json!({"to": 480}));
            run(&mut s, "transport.loop", json!({"start": 0, "end": 1536}));
            let first = s.project.clone();
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 864, "key": 63}));
            take(&mut s, json!({"from": 0, "to": 1536}));
            take(&mut s, json!({"start": 0, "key": 64}));
            take(&mut s, json!({"to": 96}));
            let mut expected = vec![(0, 64), (384, 62), (864, 63)];
            if blend {
                expected.insert(2, (768, 60));
            }
            assert_eq!(playback(&s), expected);
            let second = s.project.clone();
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"start": 1536, "key": 65}));
            take(&mut s, json!({"to": 1600}));
            assert!(playback(&s).contains(&(0, 64)) && playback(&s).contains(&(1536, 65)));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project, second);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project, first);
        }
    }

    #[test]
    fn blend_decides_whether_an_identical_old_note_survives() {
        for blend in [false, true] {
            let mut s = armed(&[(0, 60)]);
            run(&mut s, "options.blendNotes", json!({"on": blend}));
            take(&mut s, json!({"from": 768, "song": true}));
            take(&mut s, json!({"key": 60, "start": 768}));
            take(&mut s, json!({"to": 800}));
            assert_eq!(notes(&s), vec![(0, 60, STEP); 1 + usize::from(blend)]);
        }
    }

    #[test]
    fn wrapped_song_notes_replay_at_their_song_positions() {
        let mut s = armed(&[]);
        take(&mut s, json!({"from": 768, "song": true}));
        take(&mut s, json!({"key": 60, "start": 768}));
        take(&mut s, json!({"to": 1536, "from": 0}));
        for (key, start) in [(62, 0), (64, 384), (65, 960)] {
            take(&mut s, json!({"key": key, "start": start}));
        }
        take(&mut s, json!({"to": 1152}));
        let first = s.project.clone();
        run(&mut s, "transport.loop", json!({"start": 0, "end": 1536}));
        take(&mut s, json!({"from": 768, "song": true}));
        take(&mut s, json!({"key": 67, "start": 864}));
        take(&mut s, json!({"to": 1536, "from": 0}));
        take(&mut s, json!({"key": 69, "start": 192}));
        take(&mut s, json!({"to": 384}));
        run(&mut s, "transport.clearLoop", json!({}));
        assert_eq!(s.project.clips.len(), 2);
        assert_eq!(playback(&s), [(0, 62), (192, 69), (384, 64), (768, 60), (864, 67), (960, 65)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, first);
        run(&mut s, "edit.undo", json!({}));
        assert!(notes(&s).is_empty() && s.project.clips.is_empty());
    }

    #[test]
    fn cancelling_stops_and_takes_back_the_take() {
        let mut s = armed(&[(0, 60)]);
        run(&mut s, "options.blendNotes", json!({"on": false}));
        run(&mut s, "transport.play", json!({}));
        take(&mut s, json!({"from": 0}));
        take(&mut s, json!({"key": 64, "start": 0}));
        take(&mut s, json!({"to": 384, "from": 0}));
        take(&mut s, json!({"key": 65, "start": 24}));
        assert_eq!(notes(&s), [(0, 64, 24), (24, 65, 24)]);
        assert_eq!(run(&mut s, "transport.cancelRecording", json!({}))["notes"], true);
        assert_eq!(notes(&s), [(0, 60, 24)]);
        assert!(s.live.cancelled && s.live.armed && s.can_redo() && !s.with_renderer(|r| r.playing));
        // The pass is over: what the frontend still reports of it changes nothing.
        take(&mut s, json!({"to": 30}));
        assert_eq!(notes(&s), [(0, 60, 24)]);

        // With nothing recorded there is nothing to take back.
        take(&mut s, json!({"from": 0}));
        assert_eq!(run(&mut s, "transport.cancelRecording", json!({}))["notes"], false);
        assert_eq!(run(&mut s, "transport.cancelRecording", json!({}))["notes"], false);
        assert_eq!(notes(&s), [(0, 60, 24)]);
    }

    #[test]
    fn a_midi_key_plays_the_row_its_keyboard_is_assigned_to() {
        let mut s = armed(&[]);
        run(&mut s, "options.stepEdit", json!({}));
        // Keys (on MIDI channel 2) is bound to the bass, row 1; the piano, row 3, has focus.
        let (bass, piano) = (1, 3);
        run(&mut s, "channel.input", json!({"channel": bass, "port": "Keys", "midiChannel": 2}));
        run(&mut s, "channel.select", json!({"channel": piano}));
        let key = |s: &mut Session, port: &str, on: bool, seconds: f64| {
            run(s, "record.key", json!({"source": "midi", "port": port, "midiChannel": 1, "key": 60, "on": on, "seconds": seconds}));
        };
        key(&mut s, "Keys", true, 0.0);
        key(&mut s, "Pads", true, 0.5);
        // A new assignment does not redirect a key already held.
        run(&mut s, "channel.input", json!({"channel": bass, "port": ""}));
        key(&mut s, "Keys", false, 1.0);
        key(&mut s, "Pads", false, 2.0);
        let id = |row: usize| s.project.channels[row].id;
        let log: Vec<_> = s.live.log.iter().map(|n| (n.channel, n.key, n.secs)).collect();
        assert_eq!(log, [(id(bass), 60, Some(1.0)), (id(piano), 60, Some(1.5))]);
        let starts = |row: usize| notes_of(&s, &json!({"channel": row})).iter().map(|n| (n.start, n.key)).collect::<Vec<_>>();
        assert_eq!((starts(bass), starts(piano)), (vec![(0, 60)], vec![(0, 60)]));
        assert!(s.live.input_keys.is_empty());
    }

    #[test]
    fn overlapping_midi_keys_on_the_focused_bound_row_end_independently() {
        let mut s = Session::default();
        run(&mut s, "channel.input", json!({"channel": 0, "port": "Keys"}));
        for (port, on, seconds) in [("Keys", true, 0.0), ("Pads", true, 0.5), ("Keys", false, 1.0), ("Pads", false, 2.0)] {
            run(&mut s, "record.key", json!({"source": "midi", "port": port, "key": 60, "on": on, "seconds": seconds}));
        }
        let id = s.project.channels[0].id;
        assert_eq!(s.live.log.iter().map(|n| (n.channel, n.key, n.secs)).collect::<Vec<_>>(), [(id, 60, Some(1.0)), (id, 60, Some(1.5))]);
    }

    #[test]
    fn midi_assignment_accepts_missing_and_null_targets_and_an_explicit_override() {
        let mut s = Session::default();
        run(&mut s, "channel.input", json!({"channel": 1, "port": "Keys"}));
        for (target, row) in [(None, 1), (Some(Value::Null), 1), (Some(json!(2)), 2)] {
            let mut p = json!({"source": "midi", "port": "Keys", "seconds": 0});
            if let Some(target) = target {
                p["channel"] = target;
            }
            run(&mut s, "record.key", p.clone());
            p["on"] = json!(false);
            run(&mut s, "record.key", p);
            assert_eq!(s.live.log.back().map(|n| (n.channel, n.secs)), Some((s.project.channels[row].id, Some(0.0))));
        }
    }

    #[test]
    fn input_scale_commands_sound_log_and_release_the_mapped_pitch() {
        let mut s = armed(&[]);
        run(&mut s, "options.stepEdit", json!({}));
        run(&mut s, "piano.scale", json!({"scale": "major", "midi": true}));
        for (on, at) in [(true, 0), (false, 1)] {
            for source in ["midi", "typing"] {
                run(&mut s, "record.key", json!({"source": source, "key": 66, "on": on, "seconds": at}));
            }
            if on {
                run(&mut s, "piano.scale", json!({"root": 2}));
                run(&mut s, "channel.select", json!({"channel": 1}));
            }
        }
        run(&mut s, "channel.select", json!({"channel": 0}));
        assert_eq!(notes(&s), [(0, 65, STEP), (0, 66, STEP)]);
        assert_eq!(s.live.log.iter().map(|n| (n.key, n.secs)).collect::<Vec<_>>(), [(65, Some(1.0)), (66, Some(1.0))]);
        assert_eq!(s.live.step, STEP);
        // F and F-sharp share F in C major until the last key comes up.
        run(&mut s, "piano.scale", json!({"root": 0}));
        for (key, on, step) in [(65, true, STEP), (66, true, STEP), (65, false, STEP), (66, false, 2 * STEP)] {
            assert_eq!(run(&mut s, "record.key", json!({"source": "midi", "key": key, "on": on}))["step"], step);
        }
        run(&mut s, "piano.scale", json!({"midi": false, "typing": true}));
        for on in [true, false] {
            for source in ["midi", "typing"] {
                run(&mut s, "record.key", json!({"source": source, "key": 66, "on": on, "seconds": 2}));
            }
        }
        assert_eq!(s.live.log.iter().rev().take(2).map(|n| n.key).collect::<Vec<_>>(), [65, 66]);
        let before = s.view.piano.clone();
        for bad in [json!({"scale": "unknown"}), json!({"root": 12}), json!({"root": 5, "typing": "yes"})] {
            assert!(s.execute("piano.scale", &bad).is_err());
            assert_eq!(s.view.piano, before);
        }
    }

    #[test]
    fn step_edit_writes_chords_at_the_cursor_and_moves_on() {
        let mut s = armed(&[]);
        let key = |s: &mut Session, key: u8, on: bool| run(s, "record.key", json!({"key": key, "on": on, "vel": 0.5, "grid": 48}))["step"].clone();
        key(&mut s, 60, true);
        key(&mut s, 60, false);
        assert!(notes(&s).is_empty(), "off: keys only sound");
        assert_eq!(run(&mut s, "options.stepEdit", json!({})), json!({"on": true, "step": 0}));

        // Keys held together land on one step; the cursor moves when the last is up.
        key(&mut s, 60, true);
        key(&mut s, 64, true);
        assert_eq!(key(&mut s, 60, false), 0);
        assert_eq!(key(&mut s, 64, false), 48);
        key(&mut s, 67, true);
        key(&mut s, 67, false);
        assert_eq!(notes(&s), [(0, 60, 48), (0, 64, 48), (48, 67, 48)]);
        assert_eq!(notes_of(&s, &json!({}))[0].vel, 0.5);

        // A rest moves on without a note; with snap off a step is a step.
        assert_eq!(run(&mut s, "record.rest", json!({"grid": 48}))["step"], 144);
        assert_eq!(run(&mut s, "record.rest", json!({"grid": 1}))["step"], 144 + STEP);
        assert_eq!(s.inspect()["options"]["step_cursor"], 144 + STEP);
        assert_eq!(run(&mut s, "options.stepEdit", json!({"at": 384})), json!({"on": true, "step": 384}));
        key(&mut s, 72, true);
        key(&mut s, 72, false);
        assert_eq!(notes(&s).last(), Some(&(384, 72, 48)));

        // Not while the song plays, and not with Record off.
        run(&mut s, "transport.play", json!({}));
        key(&mut s, 74, true);
        key(&mut s, 74, false);
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "transport.record", json!({"on": false}));
        key(&mut s, 76, true);
        key(&mut s, 76, false);
        assert_eq!((notes(&s).len(), run(&mut s, "record.rest", json!({}))["step"].clone()), (4, json!(432)));
    }

    #[test]
    fn dumping_starts_at_the_first_note_whose_channel_survives() {
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        for (channel, key, seconds) in [(1, 60, 10.0), (0, 64, 11.0), (0, 67, 11.4)] {
            run(&mut s, "record.key", json!({"channel": channel, "key": key, "seconds": seconds}));
        }
        run(&mut s, "channel.remove", json!({"channel": 1}));
        // At 192 ticks per second the two remaining notes are 77 ticks apart, or 72 snapped.
        for (params, second) in [(json!({}), 77), (json!({"grid": 24}), 72)] {
            assert_eq!(run(&mut s, "tools.dumpScoreLog", params)["notes"], 2);
            assert_eq!(notes(&s), [(0, 64, STEP), (second, 67, STEP)]);
            run(&mut s, "edit.undo", json!({}));
        }
    }

    #[test]
    fn the_score_log_remembers_what_was_played_and_dumps_it_at_the_tempo() {
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        assert!(s.execute("tools.dumpScoreLog", &json!({})).is_err(), "nothing played yet");
        // 192 ticks a second: a half-second note, then one 0.26 s long a second after the first.
        for (key, on, seconds) in [(60, true, 10.0), (60, false, 10.5), (64, true, 11.0), (64, false, 11.26), (67, true, 12.0)] {
            run(&mut s, "record.key", json!({"key": key, "on": on, "seconds": seconds, "vel": 0.25}));
        }
        run(&mut s, "record.key", json!({"key": 70}));
        assert_eq!(s.inspect()["options"]["score_log"], 3, "a key without a clock reading is not logged");
        assert!(notes(&s).is_empty() && s.history().0 == ["Set tempo"], "playing writes nothing");

        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({}))["notes"], 3);
        assert_eq!(notes(&s), [(0, 60, 96), (192, 64, 50), (384, 67, STEP)], "as played; the held key is a step long");
        assert_eq!(notes_of(&s, &json!({}))[0].vel, 0.25);
        run(&mut s, "edit.undo", json!({}));
        assert!(notes(&s).is_empty(), "one undo step");
        run(&mut s, "pattern.add", json!({}));
        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"grid": 24}))["notes"], 3);
        assert_eq!((s.pattern, notes(&s)), (1, vec![(0, 60, 96), (192, 64, 48), (384, 67, STEP)]), "quantised, into the selected pattern");

        // Notes of a channel that is gone are left out; clearing empties the log.
        let channels = s.project.channels.len();
        run(&mut s, "channel.remove", json!({"channel": 0}));
        assert!(s.execute("tools.dumpScoreLog", &json!({})).is_err() && s.project.channels.len() == channels - 1);
        run(&mut s, "tools.clearScoreLog", json!({}));
        assert_eq!(s.inspect()["options"]["score_log"], 0);

        // The log is bounded in notes and in time.
        let id = s.project.channels[0].id;
        for i in 0..LOG_NOTES + 10 {
            s.live.log(Played { strike: 0, channel: id, key: 60, vel: None, at: i as f64 * 0.001, secs: None }, true);
        }
        assert_eq!((s.live.log.len(), s.live.lost), (LOG_NOTES, Some(9.0 * 0.001)), "a full log remembers what it let go of");
        run(&mut s, "record.key", json!({"key": 60, "seconds": LOG_SECS + 1.0005}));
        assert_eq!(s.live.log.len(), LOG_NOTES - 990, "the notes of the first second went: they are older than the window");
        assert_eq!(s.live.lost, None, "what it let go of is older than the window too");
    }

    #[test]
    fn a_recovery_window_dumps_only_what_was_played_in_it_on_the_channels_it_was_played_on() {
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        let bass = run(&mut s, "channel.add", json!({"kind": "pluck", "name": "Bass"}))["channel"].as_u64().unwrap() as usize;
        let piano = run(&mut s, "channel.add", json!({"kind": "pluck", "name": "Piano"}))["channel"].as_u64().unwrap() as usize;
        let ids = (s.project.channels[bass].id, s.project.channels[piano].id);
        run(&mut s, "pattern.add", json!({}));
        // Now is 1000 s on the clock: bass nine minutes ago, piano one minute ago, each held a second.
        let now = 1000.0;
        for (channel, key, at) in [(bass, 40, now - 540.0), (piano, 72, now - 60.0)] {
            run(&mut s, "record.key", json!({"channel": channel, "key": key, "seconds": at}));
            run(&mut s, "record.key", json!({"channel": channel, "key": key, "on": false, "seconds": at + 1.0}));
        }
        let dumped = |s: &Session| {
            let mut notes: Vec<_> =
                s.project.patterns[s.pattern].notes.iter().flat_map(|(ch, notes)| notes.iter().map(|n| (*ch, n.start, n.key, n.len))).collect();
            notes.sort_unstable();
            notes
        };

        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"minutes": 2, "seconds": now}))["notes"], 1);
        assert_eq!(dumped(&s), [(ids.1, 0, 72, 192)], "only the piano, at the pattern's start");
        run(&mut s, "edit.undo", json!({}));
        assert!(dumped(&s).is_empty());
        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"minutes": 10, "seconds": now}))["notes"], 2);
        let both = [(ids.0, 0, 40, 192), (ids.1, 480 * 192, 72, 192)];
        assert_eq!(dumped(&s), both, "both, eight minutes apart");

        // Saved and opened again, both parts keep their timing and their channels.
        let dir = std::env::temp_dir().join(format!("loopcraft-scorelog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        let _ = std::fs::remove_dir_all(&dir);
        opened.pattern = s.pattern;
        assert_eq!(dumped(&opened), both);
        assert_eq!((opened.project.channels[bass].name.as_str(), opened.project.channels[piano].name.as_str()), ("Bass", "Piano"));
        assert_eq!((opened.project.channels[bass].id, opened.project.channels[piano].id), ids);

        // Without a clock reading, now is the last note logged; a window with nothing in it, or that is not offered, is an error.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"minutes": 5}))["notes"], 1);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.execute("tools.dumpScoreLog", &json!({"minutes": 2, "seconds": now + 600.0})).is_err());
        assert!(s.execute("tools.dumpScoreLog", &json!({"minutes": 3, "seconds": now})).is_err());
        // A window or clock of the wrong type is an error, not the whole log.
        let steps = s.history().0.len();
        for bad in [
            json!({"minutes": "2", "seconds": now}),
            json!({"minutes": true}),
            json!({"minutes": 2, "seconds": "1000"}),
            json!({"minutes": null, "seconds": now}),
            json!({"minutes": 10, "seconds": null}),
        ] {
            assert!(matches!(s.execute("tools.dumpScoreLog", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert_eq!(s.history().0.len(), steps, "a refused call leaves no undo step");
        assert!(dumped(&s).is_empty() && s.history().0.last() != Some(&"Dump score log to selected pattern"));
        // What was played after the clock reading is not in the window.
        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"minutes": 10, "seconds": now - 61.0}))["notes"], 1);
        assert_eq!(dumped(&s), [(ids.0, 0, 40, 192)], "the piano came a second after that");
        run(&mut s, "edit.undo", json!({}));

        // Half an hour is remembered: the bass is still there 29 minutes on, and gone after 31.
        run(&mut s, "record.key", json!({"channel": piano, "key": 74, "seconds": now - 540.0 + 29.0 * 60.0}));
        assert_eq!(s.live.log.len(), 3);
        run(&mut s, "record.key", json!({"channel": piano, "key": 76, "seconds": now - 540.0 + 31.0 * 60.0}));
        assert_eq!(s.live.log.len(), 3, "the bass is older than the widest window");
    }

    #[test]
    fn half_an_hour_of_busy_playing_is_recovered_whole() {
        let mut s = Session::default();
        // A four-note chord three times a second for 30 minutes: more than the log once held.
        let (chords, id) = (30 * 60 * 3, s.project.channels[0].id);
        for chord in 0..chords {
            for key in [60, 64, 67, 71] {
                s.live.log(Played { strike: 0, channel: id, key, vel: None, at: f64::from(chord) / 3.0, secs: None }, true);
            }
        }
        let now = f64::from(chords - 1) / 3.0;
        let out = run(&mut s, "tools.dumpScoreLog", json!({"minutes": 30, "seconds": now}));
        assert_eq!(out, json!({"notes": chords * 4, "truncated": false}));
        let starts: Vec<_> = notes(&s).iter().map(|n| n.0).collect();
        let last = ((now / ticks_to_secs(&s.project, 1)).round()) as u32;
        assert_eq!((starts.first(), starts.last()), (Some(&0), Some(&last)), "from both ends of the window");

        // Past what the log can hold, the dump says it lost some.
        run(&mut s, "edit.undo", json!({}));
        s.live.lost = Some(now - 60.0);
        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"minutes": 2, "seconds": now}))["truncated"], true);
        run(&mut s, "edit.undo", json!({}));
        s.live.lost = Some(now - 180.0);
        assert_eq!(run(&mut s, "tools.dumpScoreLog", json!({"minutes": 2, "seconds": now}))["truncated"], false, "it lost nothing that recent");
        run(&mut s, "edit.undo", json!({}));

        // A window whose notes were all let go of says so, not that nothing was played.
        s.live.log.retain(|n| n.at > 600.0);
        s.live.lost = s.live.log.front().map(|n| n.at - 1.0 / 3.0);
        let steps = s.history().0.len();
        match s.execute("tools.dumpScoreLog", &json!({"minutes": 2, "seconds": 300.0})) {
            Err(Error::BadParam(why)) => assert!(why.contains("full"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(s.history().0.len(), steps);
    }

    #[test]
    fn record_can_start_the_song_and_stop_can_disarm_it() {
        let mut s = Session::default();
        let playing = |s: &Session| s.with_renderer(|r| r.playing);
        run(&mut s, "transport.mode", json!({"mode": "pattern"}));
        run(&mut s, "pattern.add", json!({}));
        run(&mut s, "options.playOnRecord", json!({"on": true}));
        run(&mut s, "options.disarmOnStop", json!({"on": true}));
        for (disarms, key) in [(true, 64), (false, 67)] {
            run(&mut s, "options.disarmOnStop", json!({"on": disarms}));
            assert_eq!(run(&mut s, "transport.record", json!({}))["on"], true);
            assert!(playing(&s) && !s.song_mode, "Record started the pattern");
            take(&mut s, json!({"from": 0}));
            take(&mut s, json!({"key": key, "start": 0}));
            run(&mut s, "transport.stop", json!({}));
            take(&mut s, json!({"to": 96}));
            assert_eq!(s.live.armed, !disarms, "disarm on stop: {disarms}");
            run(&mut s, "transport.record", json!({"on": false}));
        }
        assert_eq!((s.pattern, notes(&s)), (1, vec![(0, 64, 24), (0, 67, 24)]), "both phrases are in the selected pattern");

        // Off, Record only arms; on, arming again what is armed starts nothing.
        run(&mut s, "options.playOnRecord", json!({"on": false}));
        run(&mut s, "transport.record", json!({}));
        assert!(!playing(&s) && s.live.armed);
        run(&mut s, "options.playOnRecord", json!({"on": true}));
        run(&mut s, "transport.record", json!({"on": true}));
        assert!(!playing(&s) && s.live.armed);
        // A record marker only arms.
        run(&mut s, "transport.record", json!({"on": false}));
        run(&mut s, "transport.record", json!({"on": true, "play": false}));
        assert!(!playing(&s) && s.live.armed);
    }

    #[test]
    fn one_click_audio_recording_arms_everything_and_plays() {
        let mut s = Session::default();
        run(&mut s, "options.precount", json!({}));
        assert_eq!(run(&mut s, "tools.recordAudio", json!({}))["playing"], true);
        assert!(s.record_audio && s.live.armed && s.song_mode);
        assert_eq!(s.with_renderer(|r| (r.playing, r.leading(), r.mode)), (true, LeadIn::Count, loopcraft_audio::PlayMode::Song));
    }
}
