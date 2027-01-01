//! Performance mode: the playlist played live. Each playlist track is a lane of clips to launch,
//! and the song's clips are its slots, in columns by where they start, so a column is a scene
//! ([`Grid`]). What plays, what waits and when a lane switches is the renderer's
//! ([`loopcraft_audio::perform`]); what is chosen here (performance mode on or off, the launch
//! quantisation, each clip's launch mode, the take being recorded, the MIDI channel whose notes
//! launch the pads) is the session's and is not saved with the project.
//!
//! Entering performance mode puts the transport on the first bar line after the song: the
//! performance runs on from there, and a take (`perform.record`, "capture the jam") is written
//! into the playlist where it was played, every pass of a launched clip a clip of its own, as one
//! undo step when the take ends.

use std::collections::BTreeMap;

use loopcraft_audio::PlayMode;
use loopcraft_audio::perform::{Lane, MAX_PASSES, MAX_QUEUED, Pass, Queued};
pub use loopcraft_project::perform::{LaunchMode, Quantize};
use loopcraft_project::{AudioProps, Clip, ClipSource, MAX_TICK, Project, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, missing, whole};
use crate::{Error, Result, Session};

const ON: &str = "on? (toggles when omitted)";

pub const COMMANDS: &[Command] = &[
    cmd("perform.toggle", "Performance mode", "Tools/Performance mode", "", ON, |s, p| {
        let on = flag(p, "on")?.unwrap_or(!s.perform.on);
        toggle(s, on)
    }),
    cmd("perform.launch", "Launch clip", "", "", "clip | track, slot (a column of the grid), release? (its pad was let go: a gate clip stops)", launch),
    cmd("perform.stop", "Stop track", "", "", "track? (every track when omitted)", stop),
    cmd("perform.scene", "Launch scene", "", "", "slot (a column of the grid)", scene),
    cmd("perform.quantize", "Launch quantisation", "", "", "value (none|beat|bar|2bars|4bars)", quantize),
    cmd("perform.queue", "Queue launches", "", "", ON, |s, p| {
        s.perform.queue = flag(p, "on")?.unwrap_or(!s.perform.queue);
        Ok(json!({"on": s.perform.queue}))
    }),
    cmd("perform.mode", "Clip launch mode", "", "", "clip, mode (trigger|gate|retrigger|loop)", mode),
    cmd("perform.record", "Record the performance", "", "", ON, record),
    cmd("perform.midi", "MIDI channel of the pads", "", "", "channel (1–16; 0 for none)", midi),
    cmd("tools.performanceMode", "Prepare for performance mode", "Tools/Macros/Prepare for performance mode", "", "", prepare),
];

/// The lowest note that launches a pad from a MIDI controller; each track takes the next eight.
pub const MIDI_FIRST: u8 = 36;
pub const MIDI_ROW: usize = 8;
/// The most clips one take writes.
const MAX_TAKE: usize = 4096;

/// What the session keeps of performance mode; `perform` in `engine.inspect`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub on: bool,
    pub quantize: Quantize,
    /// Whether a clip launched on a track that waits for clips queues behind them, to start at
    /// the line after theirs, instead of taking their place. Scenes and stops never queue.
    pub queue: bool,
    /// Each clip's launch mode, by its place in the project's clips: loop for one not listed.
    pub modes: BTreeMap<usize, LaunchMode>,
    /// The song tick the take being recorded began at.
    pub take: Option<f64>,
    /// The song tick the performance began at, and the transport goes back to.
    pub home: Tick,
    /// The MIDI channel (0–15) whose notes launch the pads.
    pub midi: Option<u8>,
    /// What the first switch of arrangement in the script running took of the take: a script that
    /// fails gives it back.
    #[serde(skip)]
    pub(crate) held: Option<Split>,
}

/// What a switch of arrangement took of the take being recorded: the tick it began at, what had
/// been played (written into the arrangement left, in the switch's step), and the lanes it stopped.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Split {
    from: f64,
    passes: Vec<Pass>,
    lanes: Vec<Lane>,
}

impl State {
    pub fn mode(&self, clip: usize) -> LaunchMode {
        self.modes.get(&clip).copied().unwrap_or_default()
    }
}

/// The pads: the playlist tracks that hold clips to launch (rows), the ticks those clips start at
/// (columns, each a scene), and the clip in each place (the first of the playlist's, where two lie
/// there). Automation clips, and the clips a frozen track's audio stands for, are no pads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    pub tracks: Vec<usize>,
    pub columns: Vec<Tick>,
    cells: Vec<Option<usize>>,
}

impl Grid {
    pub fn of(project: &Project) -> Grid {
        let pads: Vec<(usize, &Clip)> =
            project.clips.iter().enumerate().filter(|(_, c)| !matches!(c.source, ClipSource::Automation { .. }) && !c.frozen_original()).collect();
        let sorted = |mut list: Vec<u32>| {
            list.sort_unstable();
            list.dedup();
            list
        };
        let tracks: Vec<usize> = sorted(pads.iter().map(|(_, c)| c.track as u32).collect()).into_iter().map(|t| t as usize).collect();
        let columns = sorted(pads.iter().map(|(_, c)| c.start).collect());
        let mut cells = vec![None; tracks.len() * columns.len()];
        // The last written is the first in the playlist.
        for (i, c) in pads.iter().rev() {
            if let (Ok(row), Ok(column)) = (tracks.binary_search(&c.track), columns.binary_search(&c.start))
                && let Some(cell) = cells.get_mut(row * columns.len() + column)
            {
                *cell = Some(*i);
            }
        }
        Grid { tracks, columns, cells }
    }

    /// The clip in row `row`, column `column`.
    pub fn cell(&self, row: usize, column: usize) -> Option<usize> {
        self.cells.get(row.checked_mul(self.columns.len())?.checked_add(column).filter(|_| column < self.columns.len())?).copied().flatten()
    }

    /// The clip of playlist track `track` in column `column`.
    pub fn slot(&self, track: usize, column: usize) -> Option<usize> {
        self.cell(self.tracks.binary_search(&track).ok()?, column)
    }

    /// The pad a MIDI note launches: from [`MIDI_FIRST`] on, a row of [`MIDI_ROW`] per track,
    /// the first columns of each. (Track and column, for `perform.launch`.)
    pub fn pad(&self, key: u8) -> Option<(usize, usize)> {
        let at = usize::from(key.checked_sub(MIDI_FIRST)?);
        let (track, column) = (*self.tracks.get(at / MIDI_ROW)?, at % MIDI_ROW);
        self.slot(track, column).map(|_| (track, column))
    }
}

/// Fails unless performance mode is on.
fn performing(s: &Session) -> Result<()> {
    if s.perform.on { Ok(()) } else { Err(Error::BadParam("performance mode is off: perform.toggle turns it on".into())) }
}

/// A whole number the command must have.
fn needed(p: &Value, key: &str) -> Result<usize> {
    p.get(key).and_then(whole).ok_or_else(|| Error::BadParam(format!("'{key}' (a whole number) is required")))
}

/// A word of `T` (`value`, `mode`): what serde reads it as.
pub(crate) fn word<T: serde::de::DeserializeOwned>(p: &Value, key: &str, words: &str) -> Result<T> {
    serde_json::from_value(p.get(key).cloned().unwrap_or_default()).map_err(|_| Error::BadParam(format!("'{key}' is one of {words}")))
}

fn toggle(s: &mut Session, on: bool) -> Result<Value> {
    if on != s.perform.on {
        if on {
            let home = s.project.bars().ceil(s.project.song_len());
            (s.song_mode, s.perform.on, s.perform.home) = (true, true, home);
            s.with_renderer(|r| {
                r.mode = PlayMode::Song;
                r.perform(true, f64::from(home));
                r.seek(f64::from(home));
            });
        } else {
            // A take being recorded ends with the performance.
            let written = end_take(s);
            s.perform.on = false;
            s.with_renderer(|r| {
                r.perform(false, 0.0);
                r.stop();
            });
            return Ok(json!({"on": false, "written": written}));
        }
    }
    Ok(json!({"on": s.perform.on, "home": s.perform.home}))
}

/// The clip a command names: `clip`, or `track` and `slot`.
fn clip_of(s: &Session, p: &Value) -> Result<(usize, usize)> {
    let clip = match p.get("clip") {
        Some(_) => needed(p, "clip")?,
        None => {
            let (track, slot) = (needed(p, "track")?, needed(p, "slot")?);
            Grid::of(&s.project).slot(track, slot).ok_or_else(|| Error::NotFound(format!("no clip on track {track} in slot {slot}")))?
        }
    };
    let track = s.project.clips.get(clip).filter(|c| !matches!(c.source, ClipSource::Automation { .. })).ok_or_else(|| missing("clip", clip))?.track;
    Ok((clip, track))
}

/// Launches the clips (track, clip) together, or with `queue` each behind what its track waits
/// for, and starts the transport when it stands. Answers the line they start at.
fn go(s: &mut Session, clips: &[(usize, usize)], queue: bool) -> Result<Option<f64>> {
    s.song_mode = true;
    let launches: Vec<(usize, usize, LaunchMode)> = clips.iter().map(|&(track, clip)| (track, clip, s.perform.mode(clip))).collect();
    let quantize = s.perform.quantize;
    s.with_renderer(|r| {
        r.mode = PlayMode::Song;
        let mut at = None;
        for &(track, clip, mode) in &launches {
            let line = if queue { r.enqueue(track, clip, mode, quantize) } else { r.launch(track, Some(clip), mode, quantize) };
            if queue && line.is_none() && r.lanes().get(track).is_some_and(|lane| lane.waits().count() >= MAX_QUEUED) {
                return Err(Error::BadParam(format!("track {track} already waits for {MAX_QUEUED} launches")));
            }
            at = line.or(at);
        }
        if !r.playing {
            r.play();
        }
        // The launch is the input a song that waits for input waits for.
        r.go();
        Ok(at)
    })
}

fn launch(s: &mut Session, p: &Value) -> Result<Value> {
    performing(s)?;
    let (clip, track) = clip_of(s, p)?;
    if flag(p, "release")? == Some(true) {
        let gate = s.perform.mode(clip) == LaunchMode::Gate;
        if gate {
            s.with_renderer(|r| r.release(track, clip));
        }
        return Ok(json!({"clip": clip, "stopped": gate}));
    }
    let queue = s.perform.queue;
    let at = go(s, &[(track, clip)], queue)?.ok_or_else(|| missing("track", track))?;
    Ok(json!({"clip": clip, "track": track, "at": at}))
}

fn stop(s: &mut Session, p: &Value) -> Result<Value> {
    performing(s)?;
    let tracks = match p.get("track") {
        Some(_) => vec![needed(p, "track")?],
        None => (0..s.project.tracks.len()).collect(),
    };
    let quantize = s.perform.quantize;
    let at = s.with_renderer(|r| tracks.iter().fold(None, |at, &track| r.launch(track, None, LaunchMode::Loop, quantize).or(at)));
    Ok(json!({"at": at}))
}

fn scene(s: &mut Session, p: &Value) -> Result<Value> {
    performing(s)?;
    let (slot, grid) = (needed(p, "slot")?, Grid::of(&s.project));
    let clips: Vec<(usize, usize)> = grid.tracks.iter().filter_map(|&track| Some((track, grid.slot(track, slot)?))).collect();
    if clips.is_empty() {
        return Err(missing("slot", slot));
    }
    let at = go(s, &clips, false)?;
    Ok(json!({"clips": clips.iter().map(|c| c.1).collect::<Vec<_>>(), "at": at}))
}

fn quantize(s: &mut Session, p: &Value) -> Result<Value> {
    s.perform.quantize = word(p, "value", "none, beat, bar, 2bars and 4bars")?;
    Ok(json!({"value": s.perform.quantize}))
}

fn mode(s: &mut Session, p: &Value) -> Result<Value> {
    let (clip, mode) = (needed(p, "clip")?, word::<LaunchMode>(p, "mode", "trigger, gate, retrigger and loop")?);
    s.project.clips.get(clip).ok_or_else(|| missing("clip", clip))?;
    s.perform.modes.insert(clip, mode);
    Ok(json!({"clip": clip, "mode": mode}))
}

fn record(s: &mut Session, p: &Value) -> Result<Value> {
    if !flag(p, "on")?.unwrap_or(s.perform.take.is_none()) {
        return Ok(json!({"on": false, "written": end_take(s)}));
    }
    if s.perform.take.is_none() {
        let fresh = Vec::with_capacity(MAX_PASSES);
        let (_before, at) = s.with_renderer(|r| (r.take(true, fresh), r.pos_ticks()));
        s.perform.take = Some(at);
    }
    Ok(json!({"on": true}))
}

fn midi(s: &mut Session, p: &Value) -> Result<Value> {
    let channel = needed(p, "channel")?;
    if channel > 16 {
        return Err(Error::BadParam("'channel' is 1–16, or 0 for none".into()));
    }
    s.perform.midi = channel.checked_sub(1).and_then(|c| u8::try_from(c).ok());
    Ok(json!({"channel": channel}))
}

/// Prepares the playlist for performing: every clip loops when launched, every clip starts on
/// the bar line nearest to it, and performance mode is on.
fn prepare(s: &mut Session, _: &Value) -> Result<Value> {
    s.perform.modes.clear();
    let bars = s.project.bars();
    // The bar line nearest a clip at the very end of time may lie past it: the clip stays at the end.
    let snap = |start: Tick| bars.round(start).min(MAX_TICK);
    let snapped = s.project.clips.iter().filter(|c| snap(c.start) != c.start).count();
    if snapped > 0 {
        for clip in &mut s.edit().clips {
            clip.start = snap(clip.start);
        }
    }
    let mut out = toggle(s, true)?;
    out["snapped"] = json!(snapped);
    Ok(out)
}

/// Runs before every command: one that puts another arrangement in the playlist writes what the
/// take being recorded played so far into the arrangement it was played in, in the command's own
/// step. (A launched clip names its clip by its place in the playlist, which is another
/// arrangement's after the switch.) The clips that play, and those launched to, stop where the
/// take is split, at once with it: nothing of the arrangement left plays past what was written of
/// it, nor goes on in the next without a launch there. Recording stays off until the command has
/// put the next arrangement in the renderer: see [`resumed`] and [`restored`].
pub(crate) fn leaving(s: &mut Session, id: &str, p: &Value) -> Option<Split> {
    if s.perform.take.is_none() || !crate::arrangements::switches(s, id, p) {
        return None;
    }
    let (from, passes, lanes) = drained(s, true)?;
    let clips = written(&s.project, passes.iter().copied(), from);
    if !clips.is_empty() {
        s.edit().clips.extend(clips);
    }
    Some(Split { from, passes, lanes })
}

/// The switch `split` came from is done and the renderer plays the arrangement shown now: the take
/// goes on there from where the song is, as the renderer hands over. Within a script, the first
/// split is kept until the script is over, for [`restored`] if it fails.
pub(crate) fn resumed(s: &mut Session, split: Option<Split>) {
    let Some(split) = split else { return };
    let fresh = Vec::with_capacity(MAX_PASSES);
    let at = s.with_renderer(|r| {
        let _none = r.take(true, fresh);
        r.pos_ticks()
    });
    s.perform.take = Some(at);
    if s.scripts.running() && s.perform.held.is_none() {
        s.perform.held = Some(split);
    }
}

/// The switch `split` came from was rolled back with what it wrote: the take is recorded again as
/// it was before it, with what had been played, and the lanes play and wait for what they did
/// then (what was launched since is called off). A lane that plays again what it played goes on
/// writing its pass itself.
pub(crate) fn restored(s: &mut Session, split: Option<Split>) {
    let Some(Split { from, mut passes, lanes }) = split else { return };
    s.with_renderer(|r| {
        // What was recorded since the switch was played in what is rolled back.
        let _since = r.take(false, Vec::new());
        r.relaunch(&lanes);
        let lanes = r.lanes();
        passes.retain(|pass| !lanes.get(pass.track).and_then(|lane| lane.playing).is_some_and(|play| play.clip == pass.clip && play.origin == pass.origin));
        let mut fresh = Vec::with_capacity(MAX_PASSES.max(passes.len()));
        fresh.extend(passes);
        r.take(true, fresh)
    });
    s.perform.take = Some(from);
}

/// A script that split the take failed, and puts back the project it began with: should it have
/// replaced the project on the way (which ends performance mode), performance mode is `was` again,
/// the state the script found, so that the take given back by [`restored`] can still be ended.
/// Only the split of the take the script found is given back: one of a take the script began is
/// of what it rolls back.
pub(crate) fn rolled_back(s: &mut Session, was: State, split: Option<Split>) {
    let split = split.filter(|split| was.take == Some(split.from));
    if split.is_some() && was.on && !s.perform.on {
        let home = f64::from(was.home);
        s.perform = State { held: s.perform.held.take(), ..was };
        s.song_mode = true;
        s.with_renderer(|r| {
            r.mode = PlayMode::Song;
            r.perform(true, home);
            r.seek(home);
        });
    }
    restored(s, split);
}

/// Stops recording the take, if one is recorded: the tick it began at, what was played since (a
/// lane still playing has played until now), and the lanes as they were. With `stop`, every lane
/// stops there too, in the same hold of the renderer.
fn drained(s: &mut Session, stop: bool) -> Option<(f64, Vec<Pass>, Vec<Lane>)> {
    let from = s.perform.take.take()?;
    let mut lanes: Vec<Lane> = Vec::with_capacity(s.project.tracks.len());
    let (mut passes, now) = s.with_renderer(|r| {
        lanes.extend_from_slice(r.lanes());
        let took = (r.take(false, Vec::new()), r.pos_ticks());
        if stop {
            r.stop_lanes_now();
        }
        took
    });
    passes.extend(lanes.iter().enumerate().filter_map(|(track, lane)| lane.playing.map(|play| Pass { track, clip: play.clip, origin: play.origin, to: now })));
    Some((from, passes, lanes))
}

/// Ends the take being recorded, if one is: what was performed since it began is written into
/// the playlist. Answers how many clips that made.
fn end_take(s: &mut Session) -> usize {
    let Some((from, passes, _)) = drained(s, false) else { return 0 };
    let clips = written(&s.project, passes.into_iter(), from);
    let count = clips.len();
    if count > 0 {
        s.edit().clips.extend(clips);
    }
    count
}

/// The clips of `passes` from song tick `from` on: one for every time round, on the track it
/// was performed on.
fn written(project: &Project, passes: impl Iterator<Item = Pass>, from: f64) -> Vec<Clip> {
    let tick = |t: f64| t.round().clamp(0.0, f64::from(MAX_TICK)) as Tick;
    let mut out = Vec::new();
    for pass in passes {
        let Some(clip) = project.clips.get(pass.clip) else { continue };
        let len = f64::from(clip.len.max(1));
        // A pass that began before the take is written from where the take began.
        let mut start = pass.origin + ((from - pass.origin) / len).floor().max(0.0) * len;
        while start < pass.to && out.len() < MAX_TAKE {
            let (a, b) = (tick(start.max(from)), tick((start + len).min(pass.to)));
            if b > a {
                let (offset, untrimmed) = clip.source_after(a.saturating_sub(tick(start)));
                let audio = AudioProps { untrimmed, ..clip.audio };
                out.push(Clip { track: pass.track, start: a, len: b - a, offset, muted: false, group: 0, audio, ..clip.clone() });
            }
            start += len;
        }
    }
    out
}

/// `perform` in `engine.inspect`: the state, and the lanes that play or wait (`lanes`, one per
/// playlist track, as the renderer has them: `queued` the launch a lane waits for next, `later`
/// those queued after it, in their order).
pub(crate) fn inspect(s: &Session, lanes: &[Lane]) -> Value {
    let busy = lanes.iter().enumerate().filter(|(_, lane)| **lane != Lane::default());
    let lanes: Vec<Value> = busy
        .map(|(track, lane)| {
            let playing = lane.playing.map(|play| json!({"clip": play.clip, "from": play.origin, "mode": play.mode}));
            let wait = |queued: Queued| json!({"clip": queued.clip, "at": queued.at});
            json!({"track": track, "playing": playing, "queued": lane.queued.map(wait), "later": lane.waits().skip(1).map(wait).collect::<Vec<_>>()})
        })
        .collect();
    let mut out = json!(s.perform);
    out["lanes"] = json!(lanes);
    out
}

#[cfg(test)]
mod tests {
    use loopcraft_audio::LeadIn;
    use loopcraft_project::{Note, PPQ};

    use super::*;

    const BAR: u32 = 4 * PPQ;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id}: {e}"))
    }

    /// A session with two one-bar patterns: A and B on track 0 (bars 1 and 2), A on track 1 (bar 1, a little late).
    fn session() -> Session {
        let mut s = Session::default();
        run(&mut s, "pattern.add", json!({}));
        let kick = s.project.channels[0].id;
        let edit = s.edit();
        for pattern in &mut edit.patterns {
            pattern.notes.insert(kick, vec![Note::default()]);
        }
        for (track, start, pattern) in [(0, 0, 0), (0, BAR, 1), (1, 10, 0)] {
            run(&mut s, "playlist.addClip", json!({"track": track, "start": start, "len": BAR, "pattern": pattern}));
        }
        s
    }

    fn lanes(s: &Session) -> Vec<Lane> {
        s.with_renderer(|r| r.lanes().to_vec())
    }

    /// Plays the session's renderer for `ticks`.
    fn play(s: &Session, ticks: u32) {
        s.with_renderer(|r| {
            let block = 256;
            let frames = (f64::from(ticks) / (f64::from(s.project.tempo) * f64::from(PPQ) / 60.0) * f64::from(r.sample_rate())) as usize;
            let mut buf = vec![0.0; block * 2];
            for _ in 0..frames.div_ceil(block) {
                r.render(&mut buf);
            }
        });
    }

    #[test]
    fn prepare_snaps_the_clips_loops_them_and_enters_performance_mode() {
        let mut s = session();
        run(&mut s, "perform.mode", json!({"clip": 0, "mode": "trigger"}));
        let out = run(&mut s, "tools.performanceMode", json!({}));
        assert_eq!((out["on"].clone(), out["snapped"].clone()), (json!(true), json!(1)));
        assert_eq!(s.project.clips.iter().map(|c| c.start).collect::<Vec<_>>(), [0, BAR, 0], "the late clip went to its bar line");
        assert!(s.perform.on && s.perform.modes.is_empty() && s.perform.mode(0) == LaunchMode::Loop && s.song_mode);
        // The performance starts after the song, and the snap is one step to undo.
        assert_eq!(s.perform.home, 2 * BAR);
        assert_eq!(s.with_renderer(|r| r.pos_ticks()), f64::from(2 * BAR));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.clips[2].start, 10);
        assert!(s.execute("perform.launch", &json!({"clip": 0})).is_ok(), "undo leaves performance mode as it is");
    }

    #[test]
    fn a_clip_at_the_end_of_time_is_not_snapped_past_it() {
        let mut s = session();
        // Bars of 32 whole notes: the bar line nearest the last tick lies past it.
        let p = s.edit();
        (p.beats_per_bar, p.beat_unit) = (32, 1);
        p.clips[2].start = MAX_TICK - 100;
        assert!(s.project.bars().round(MAX_TICK - 100) > MAX_TICK, "the case this is about");
        run(&mut s, "tools.performanceMode", json!({}));
        assert!(s.project.clips.iter().all(|c| c.start <= MAX_TICK));
        let mut copy = (*s.project).clone();
        assert!(copy.sanitise().is_empty(), "a prepared project needs no repair");
    }

    #[test]
    fn launches_stops_and_scenes_wait_for_the_quantisation() {
        let mut s = session();
        assert!(s.execute("perform.launch", &json!({"clip": 0})).is_err(), "not while performance mode is off");
        run(&mut s, "tools.performanceMode", json!({}));
        // A launch does not wait for input: it is the input, also to a Play that already waits.
        run(&mut s, "options.startOnInput", json!({}));
        run(&mut s, "transport.play", json!({}));
        assert_eq!(s.with_renderer(|r| r.leading()), LeadIn::Input);
        let home = f64::from(2 * BAR);
        // The grid: tracks 0 and 1, columns at bars 1 and 2.
        let grid = Grid::of(&s.project);
        assert_eq!((grid.tracks.clone(), grid.columns.clone()), (vec![0, 1], vec![0, BAR]));
        assert_eq!((grid.slot(0, 1), grid.slot(1, 0), grid.slot(1, 1), grid.cell(5, 0)), (Some(1), Some(2), None, None));
        // A scene launches column 0 on both tracks at the next bar line, and starts the transport.
        let out = run(&mut s, "perform.scene", json!({"slot": 0}));
        assert_eq!((out["clips"].clone(), out["at"].clone()), (json!([0, 2]), json!(home)));
        assert!(s.with_renderer(|r| r.playing));
        play(&s, PPQ);
        assert_eq!(lanes(&s)[..2].iter().map(|l| l.playing.map(|p| p.clip)).collect::<Vec<_>>(), [Some(0), Some(2)]);
        // Track 0 switches to slot 1 at the next bar line; two bars is the next even bar line.
        run(&mut s, "perform.quantize", json!({"value": "2bars"}));
        let out = run(&mut s, "perform.launch", json!({"track": 0, "slot": 1}));
        assert_eq!(out["at"], json!(home + 2.0 * f64::from(BAR)));
        assert!(lanes(&s)[0].queued.is_some_and(|q| q.clip == Some(1)));
        run(&mut s, "perform.quantize", json!({"value": "bar"}));
        let out = run(&mut s, "perform.stop", json!({"track": 1}));
        assert_eq!(out["at"], json!(home + f64::from(BAR)));
        play(&s, 2 * BAR);
        let now = lanes(&s);
        assert!(now[0].playing.is_some_and(|p| p.clip == 1 && p.origin == home + 2.0 * f64::from(BAR)) && now[1] == Lane::default());
        // Stop all, at the next bar line.
        run(&mut s, "perform.stop", json!({}));
        assert!(lanes(&s)[0].queued.is_some_and(|q| q.clip.is_none()));
        assert!(s.inspect()["perform"]["lanes"][0]["queued"]["at"].is_number());
        for bad in [json!({"value": "3bars"}), json!({})] {
            assert!(s.execute("perform.quantize", &bad).is_err());
        }
        assert!(s.execute("perform.scene", &json!({"slot": 9})).is_err() && s.execute("perform.launch", &json!({"clip": 99})).is_err());
    }

    #[test]
    fn queued_launches_start_in_order_and_scenes_still_start_together() {
        let mut s = session();
        run(&mut s, "tools.performanceMode", json!({}));
        let home = f64::from(2 * BAR);
        let line = |bars: u32| json!(home + f64::from(bars * BAR));
        // Not queued, a second launch before the line takes the first one's place.
        run(&mut s, "perform.launch", json!({"clip": 0}));
        run(&mut s, "perform.launch", json!({"clip": 1}));
        assert_eq!(lanes(&s)[0].waits().map(|q| q.clip).collect::<Vec<_>>(), [Some(1)]);
        // Queued, launches wait one after another, and `inspect` lists them in their order.
        assert_eq!(run(&mut s, "perform.queue", json!({}))["on"], json!(true));
        for (clip, bars) in [(0, 1), (1, 2)] {
            assert_eq!(run(&mut s, "perform.launch", json!({"clip": clip}))["at"], line(bars));
        }
        let lane = &s.inspect()["perform"]["lanes"][0];
        assert_eq!(
            (lane["queued"].clone(), lane["later"].clone()),
            (json!({"clip": 1, "at": home}), json!([{"clip": 0, "at": line(1)}, {"clip": 1, "at": line(2)}]))
        );
        assert_eq!(s.inspect()["perform"]["queue"], json!(true));
        // A scene starts on every track at one line, the queue of track 0 called off.
        let out = run(&mut s, "perform.scene", json!({"slot": 0}));
        assert_eq!(out["at"], json!(home));
        assert!(lanes(&s)[..2].iter().zip([0, 2]).all(|(l, clip)| l.waits().map(|q| (q.clip, q.at)).eq([(Some(clip), home)])));
        // A full queue says so.
        for _ in 1..MAX_QUEUED {
            run(&mut s, "perform.launch", json!({"clip": 1}));
        }
        let full = s.execute("perform.launch", &json!({"clip": 1})).unwrap_err().to_string();
        assert!(full.contains(&format!("track 0 already waits for {MAX_QUEUED} launches")), "{full}");
        // A stop calls off a track's queue and leaves the other track's.
        run(&mut s, "perform.stop", json!({"track": 0}));
        assert!(lanes(&s)[0].waits().count() == 0 && lanes(&s)[1].queued.is_some_and(|q| q.clip == Some(2)));
    }

    #[test]
    fn launch_attempt_keeps_its_queue_full_error_after_the_line() {
        let mut s = session();
        run(&mut s, "tools.performanceMode", json!({}));
        for _ in 0..MAX_QUEUED {
            go(&mut s, &[(0, 0)], true).unwrap();
        }
        let rejected = go(&mut s, &[(0, 1)], true);
        play(&s, 1);
        assert_eq!(lanes(&s)[0].waits().count(), MAX_QUEUED - 1);
        assert!(matches!(rejected, Err(Error::BadParam(message)) if message == format!("track 0 already waits for {MAX_QUEUED} launches")));
    }

    #[test]
    fn a_gate_clip_stops_as_its_pad_is_let_go() {
        let mut s = session();
        run(&mut s, "perform.toggle", json!({"on": true}));
        run(&mut s, "perform.mode", json!({"clip": 2, "mode": "gate"}));
        run(&mut s, "perform.quantize", json!({"value": "none"}));
        run(&mut s, "perform.launch", json!({"clip": 2}));
        play(&s, 10);
        assert!(lanes(&s)[1].playing.is_some());
        // A loop clip's pad let go leaves it playing; a gate clip's stops it at once.
        run(&mut s, "perform.launch", json!({"clip": 0}));
        assert_eq!(run(&mut s, "perform.launch", json!({"clip": 0, "release": true}))["stopped"], json!(false));
        assert_eq!(run(&mut s, "perform.launch", json!({"clip": 2, "release": true}))["stopped"], json!(true));
        play(&s, 1);
        assert!(lanes(&s)[1].playing.is_none() && lanes(&s)[0].playing.is_some());
        assert!(s.execute("perform.mode", &json!({"clip": 0, "mode": "hold"})).is_err());
    }

    #[test]
    fn letting_go_of_a_gate_pad_keeps_the_clip_launched_after_it() {
        let mut s = session();
        run(&mut s, "perform.toggle", json!({"on": true}));
        run(&mut s, "perform.mode", json!({"clip": 0, "mode": "gate"}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + 10);
        assert!(lanes(&s)[0].playing.is_some_and(|p| p.clip == 0));
        let at = run(&mut s, "perform.launch", json!({"clip": 1}))["at"].as_f64();
        run(&mut s, "perform.launch", json!({"clip": 0, "release": true}));
        // The gate clip stops at once; the clip that waits still starts at its line.
        assert_eq!(lanes(&s)[0].playing, None);
        assert!(lanes(&s)[0].queued.is_some_and(|q| q.clip == Some(1) && Some(q.at) == at));
        play(&s, 2 * BAR);
        assert!(lanes(&s)[0].playing.is_some_and(|p| p.clip == 1 && Some(p.origin) == at));
    }

    #[test]
    fn a_take_is_written_into_the_playlist_where_it_played_as_one_step() {
        let mut s = session();
        run(&mut s, "tools.performanceMode", json!({}));
        let (home, clips, steps) = (2 * BAR, s.project.clips.len(), s.history().0.len());
        run(&mut s, "perform.record", json!({"on": true}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + BAR / 2);
        // Track 0 switches to B at the next bar; track 1 plays A once from there.
        run(&mut s, "perform.launch", json!({"clip": 1}));
        run(&mut s, "perform.mode", json!({"clip": 2, "mode": "trigger"}));
        run(&mut s, "perform.launch", json!({"clip": 2}));
        play(&s, 2 * BAR);
        let out = run(&mut s, "perform.record", json!({"on": false}));
        // A twice (the switch waited for the bar line after), the clip that played once, then B once and a half.
        let took: Vec<(usize, u32, u32, usize)> = s.project.clips[clips..]
            .iter()
            .map(|c| (c.track, c.start - home, c.len, if let ClipSource::Pattern { index } = c.source { index } else { 9 }))
            .collect();
        assert_eq!(out["written"], json!(took.len()));
        assert_eq!(&took[..4], [(0, 0, BAR, 0), (0, BAR, BAR, 0), (1, 2 * BAR, BAR, 0), (0, 2 * BAR, BAR, 1)], "{took:?}");
        assert!(took.len() == 5 && took[4].0 == 0 && took[4].1 == 3 * BAR && took[4].2 > 0 && took[4].2 < BAR, "{took:?}");
        assert_eq!(s.history().0.len(), steps + 1, "one undo step");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.clips.len(), clips);
        // Leaving performance mode stops the lanes and the transport.
        run(&mut s, "perform.toggle", json!({"on": false}));
        assert!(!s.perform.on && lanes(&s).iter().all(|l| *l == Lane::default()) && !s.with_renderer(|r| r.playing));
    }

    #[test]
    fn a_take_is_written_into_the_arrangement_it_was_played_in_when_another_is_shown() {
        let mut s = session();
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"track": 5, "start": 0, "len": BAR, "pattern": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "tools.performanceMode", json!({}));
        let (home, clips) = (2 * BAR, s.project.clips.len());
        run(&mut s, "perform.record", json!({"on": true}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + BAR / 2);
        // Showing B: what was played in A so far is written into A, in the switch's own step.
        run(&mut s, "arrangement.select", json!({"arrangement": 1}));
        assert!(s.perform.take.is_some(), "the take goes on in the arrangement shown now");
        assert_eq!(s.project.clips.len(), 1, "B is as it was");
        play(&s, BAR);
        assert_eq!(run(&mut s, "perform.record", json!({"on": false}))["written"], json!(0), "nothing was played in B");
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        let took: Vec<(usize, u32)> = s.project.clips[clips..].iter().map(|c| (c.track, c.start - home)).collect();
        assert_eq!(took.len(), 2, "A once and a half: {took:?}");
        assert_eq!(took[0], (0, 0));
        assert_eq!(took[1], (0, BAR));
        // Undoing the switch takes back what it wrote with it.
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.arrangement, s.project.clips.len()), (0, clips));
    }

    #[test]
    fn a_switch_of_arrangement_in_a_take_stops_what_plays_and_waits_there() {
        let mut s = session();
        // B has a clip of its own in A's first clip's place on its track.
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "len": BAR, "pattern": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "tools.performanceMode", json!({}));
        let (home, clips) = (2 * BAR, s.project.clips.len());
        run(&mut s, "perform.mode", json!({"clip": 0, "mode": "retrigger"}));
        run(&mut s, "perform.record", json!({"on": true}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + BAR / 2);
        // Launched again, it waits for the next bar line.
        run(&mut s, "perform.launch", json!({"clip": 0}));
        assert!(lanes(&s)[0].playing.is_some() && lanes(&s)[0].queued.is_some());
        run(&mut s, "arrangement.select", json!({"arrangement": 1}));
        // Neither what played in A nor what waited there goes on with B's clip in that place.
        assert!(lanes(&s).iter().all(|l| *l == Lane::default()), "{:?}", lanes(&s));
        play(&s, BAR);
        assert!(lanes(&s).iter().all(|l| *l == Lane::default()));
        assert_eq!(run(&mut s, "perform.record", json!({"on": false}))["written"], json!(0), "nothing was launched in B");
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        let took: Vec<(usize, u32)> = s.project.clips[clips..].iter().map(|c| (c.track, c.start - home)).collect();
        assert_eq!(took, vec![(0, 0), (0, BAR)], "A until the switch");
        // (Played a block at a time: the switch falls on the first block past the half bar.)
        assert!((BAR / 2..BAR / 2 + 8).contains(&s.project.clips[clips + 1].len));
    }

    #[test]
    fn a_script_that_switches_arrangement_replaces_the_project_and_fails_gives_the_take_back() {
        let mut s = session();
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"track": 5, "start": 0, "len": BAR, "pattern": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "tools.performanceMode", json!({}));
        let (home, clips) = (2 * BAR, s.project.clips.len());
        run(&mut s, "perform.record", json!({"on": true}));
        let began = s.perform.take;
        run(&mut s, "perform.mode", json!({"clip": 0, "mode": "trigger"}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + BAR / 2);
        let script = "arrangement.select {\"arrangement\": 1}\nfile.new {}\nperform.launch {\"clip\": 99}";
        assert!(s.execute("script.run", &json!({"text": script})).is_err());
        assert_eq!((s.project.arrangement, s.project.clips.len()), (0, clips));
        assert!(s.perform.on, "performance mode is as the script found it");
        assert_eq!((s.perform.take, s.perform.mode(0)), (began, LaunchMode::Trigger));
        assert_eq!(s.perform.held, None);
        // What was played before the script is written when the take ends.
        assert_eq!(run(&mut s, "perform.record", json!({"on": false}))["written"], json!(1));
        let took: Vec<(usize, u32)> = s.project.clips[clips..].iter().map(|c| (c.track, c.start - home)).collect();
        assert_eq!(took, vec![(0, 0)]);
    }

    #[test]
    fn a_script_that_switches_arrangement_and_fails_gives_the_take_back() {
        let mut s = session();
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"track": 5, "start": 0, "len": BAR, "pattern": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "tools.performanceMode", json!({}));
        let (home, clips) = (2 * BAR, s.project.clips.len());
        run(&mut s, "perform.record", json!({"on": true}));
        let began = s.perform.take;
        run(&mut s, "perform.mode", json!({"clip": 0, "mode": "trigger"}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + BAR / 2);
        let script = "arrangement.select {\"arrangement\": 1}\nperform.launch {\"clip\": 99}";
        assert!(s.execute("script.run", &json!({"text": script})).is_err());
        // All or nothing: A is shown again with the take going on from where it began.
        assert_eq!((s.project.arrangement, s.project.clips.len()), (0, clips));
        assert_eq!(s.perform.take, began);
        assert_eq!(s.perform.held, None);
        // What was played before the script is written when the take ends.
        assert_eq!(run(&mut s, "perform.record", json!({"on": false}))["written"], json!(1));
        let took: Vec<(usize, u32)> = s.project.clips[clips..].iter().map(|c| (c.track, c.start - home)).collect();
        assert_eq!(took, vec![(0, 0)]);
    }

    #[test]
    fn a_script_that_switches_arrangement_and_fails_gives_the_lanes_back() {
        let mut s = session();
        // B has a clip of its own in A's first clip's place on its track.
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "len": BAR, "pattern": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "tools.performanceMode", json!({}));
        let (home, clips) = (2 * BAR, s.project.clips.len());
        run(&mut s, "perform.mode", json!({"clip": 0, "mode": "retrigger"}));
        run(&mut s, "perform.record", json!({"on": true}));
        run(&mut s, "perform.launch", json!({"clip": 0}));
        play(&s, BAR + BAR / 2);
        // A looping clip plays, and it is launched again for the next bar line.
        run(&mut s, "perform.launch", json!({"clip": 0}));
        let before = lanes(&s);
        assert!(before[0].playing.is_some() && before[0].queued.is_some());
        // The script launches B's clip in that place before it fails.
        let script = "arrangement.select {\"arrangement\": 1}\nperform.launch {\"clip\": 0}\nperform.launch {\"clip\": 99}";
        assert!(s.execute("script.run", &json!({"text": script})).is_err());
        assert_eq!(s.project.arrangement, 0);
        assert_eq!(lanes(&s), before, "A plays and waits for what it did");
        play(&s, BAR);
        assert_eq!(run(&mut s, "perform.record", json!({"on": false}))["written"], json!(3));
        let took: Vec<(usize, u32)> = s.project.clips[clips..].iter().map(|c| (c.track, c.start - home)).collect();
        assert_eq!(took, vec![(0, 0), (0, BAR), (0, 2 * BAR)], "round and round, then launched again");
    }

    #[test]
    fn a_failed_script_gives_back_only_a_split_of_the_take_it_found() {
        let mut s = session();
        // B has a clip of its own in A's first clip's place on its track.
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "len": BAR, "pattern": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        run(&mut s, "tools.performanceMode", json!({}));
        run(&mut s, "perform.record", json!({"on": true}));
        run(&mut s, "perform.launch", json!({"clip": 2}));
        play(&s, BAR / 2);
        // The script ends A's take, begins one in B and launches B's clip there, goes back to A
        // and fails.
        let script = "perform.record {\"on\": false}\narrangement.select {\"arrangement\": 1}\nperform.record {\"on\": true}\nperform.launch {\"clip\": 0}\narrangement.select {\"arrangement\": 0}\nperform.launch {\"clip\": 99}";
        assert!(s.execute("script.run", &json!({"text": script})).is_err());
        assert_eq!(s.project.arrangement, 0);
        assert_eq!(s.perform.held, None);
        // What B's take had launched is not launched into A's clip in that place.
        assert!(lanes(&s).iter().all(|l| *l == Lane::default()), "{:?}", lanes(&s));
    }

    #[test]
    fn midi_notes_land_on_the_pads_in_rows_of_eight() {
        let mut s = session();
        run(&mut s, "tools.performanceMode", json!({}));
        let grid = Grid::of(&s.project);
        assert_eq!(
            (grid.pad(36), grid.pad(37), grid.pad(44), grid.pad(45), grid.pad(35), grid.pad(127)),
            (Some((0, 0)), Some((0, 1)), Some((1, 0)), None, None, None)
        );
        run(&mut s, "perform.midi", json!({"channel": 16}));
        assert_eq!(s.perform.midi, Some(15));
        run(&mut s, "perform.midi", json!({"channel": 0}));
        assert!(s.perform.midi.is_none() && s.execute("perform.midi", &json!({"channel": 17})).is_err());
    }
}
