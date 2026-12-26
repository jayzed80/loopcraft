//! Audio recording: a captured take becomes a WAV file, a sampler channel and a playlist clip.
//!
//! Round-trip latency. The host reads the playhead when its input stream is running, so a take
//! begins where the song was when capture began. What the performer hears is behind the playhead
//! by the output's latency and the master's plugin delay, and what they play arrives later again
//! by the input's: a take played to the song is late by the sum. [`Session::commit_take`] is handed
//! that sum in frames ([`Take::compensation`]: the hosts' reported latencies, the renderer's
//! `latency()`, and the user's recording offset on top) and cuts it from the head of the take.
//! The clip stays where capture began, so a take that began at the start of the song is trimmed
//! like any other and never has to start before it; cutting whole frames is exact to the sample,
//! where moving the clip would be exact to the tick.
//!
//! What is not compensated: latency the devices do not report (converters, a driver that
//! misreports: the recording offset is for that, and Settings ▸ Audio ▸ Measure round trip finds
//! it); the part of a buffer by which the playhead and the first captured frame are read early or
//! late, which differs from take to take by up to a buffer each way; and a take that Start on
//! input began, whose first sound is put where the song starts as it is.
//!
//! Punch and laps. With a punch region only what falls inside it is kept, placed at its start.
//! A take captured while the song went round a loop is cut where the loop wrapped (by the loop's
//! length in frames, so to the sample): one take per pass, on the same track, in one clip group,
//! all muted but the last.
//!
//! Rate. A take from an input at another rate than the output is resampled to the output's when
//! it is kept (`loopcraft_dsp::resample`: a windowed sinc), so every file of a project plays
//! without being interpolated on the way. An output that came back at a higher rate during a long
//! take may ask for more frames than a file is read back with: the take is kept at half that rate,
//! or half again ([`kept_rate`]).
//!
//! Outages. While the output is gone the song stands still and the input runs on: what it captured
//! meanwhile is left out as the take is read back ([`TakeFile::leave_out`]), so what follows is
//! where it was played; and where the song played before the input was back, silence stands for what
//! is missing. Kept for want of disk, the unfinished file is as it was captured.
//!
//! Disk. A take is written to a file in the recordings folder as it is captured ([`TakeFile`],
//! `Unfinished take <n>.wav`, 32-bit float, every channel of the device), so a long one costs no
//! memory while it runs; it is read back once when it is kept, cut and corrected as above, written
//! as its own file, and the unfinished one goes. A cancelled take leaves no file; one that could
//! not be kept for want of disk stays where it is, said so. A take is at most
//! [`longest_take_secs`] long: what LoopCraft reads back of a file at the output's rate.

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use loopcraft_audio::song_secs;
use loopcraft_audiofile::{WavFormat, encode_wav, mark_wav, try_encode_wav};
use loopcraft_dsp::AudioBuffer;
use loopcraft_project::{ClipSource, Project, Tick, sampler};
use serde_json::{Value, json};

use crate::commands::{CORE, Command, cmd, flag, free_track, index, missing, no_history, num, path_of, tick};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd("options.recordAudio", "Record audio input", "Options/Record audio input", "", "on? (toggles when omitted)", |s, p| {
        s.record_audio = flag(p, "on")?.unwrap_or(!s.record_audio);
        Ok(json!({"on": s.record_audio}))
    }),
    cmd(
        "record.import",
        "Place an audio file as a take",
        "",
        "",
        "path, tick? (0), track? (the first unlocked track that plays (neither it nor its track group muted; a soloed track plays even when its group is muted) with no clips, else the first unlocked one that plays, else the first unlocked one with no clips, else the first unlocked one), muted?, group? (the clip's group), insert? (the mixer track its channel plays into; the one the track is linked to when omitted, its own when null)",
        record_import,
    ),
    no_history(cmd("options.monitorInput", "Monitor input", "Options/Monitor input", "", "on? (toggles when omitted)", |s, p| {
        s.monitor_input = flag(p, "on")?.unwrap_or(!s.monitor_input);
        Ok(json!({"on": s.monitor_input}))
    })),
    no_history(cmd(
        "playlist.armTrack",
        "Arm track for recording",
        "",
        "",
        "track, on? (toggles when omitted; one track at a time: audio takes go to it)",
        arm_track,
    )),
    cmd(
        "playlist.useTake",
        "Use this take",
        "",
        "",
        "clip (it plays; the other takes of its group are muted), step? (1: the take after the one that plays instead, -1: the one before)",
        |s, p| pick_take(s, p, false),
    ),
    cmd("playlist.deleteOtherTakes", "Delete other takes", "", "", "clip (it stays, alone and playing; the other takes of its group go)", |s, p| {
        pick_take(s, p, true)
    }),
];

/// Files of one name kept in one recordings folder.
const MAX_TAKES: u32 = 9999;
/// The bytes before a WAV file's samples, as [`TakeFile`] writes it.
const WAV_HEAD: u64 = 44;
/// The most passes of a loop kept as takes: the last ones.
const MAX_PASSES: usize = 32;
/// A last pass shorter than this (seconds) is the moment between the wrap and Stop, not a take.
const MIN_PASS_SECS: f64 = 0.25;
/// The most silence put before a take whose compensation is negative, in seconds.
const MAX_PAD_SECS: u32 = 1;

/// How a captured take is kept ([`Session::commit_take`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Take {
    /// Frames, at the take's own rate, by which the take is late against the song: cut from its
    /// head. Negative, that much silence is put before it instead.
    pub compensation: i64,
    /// Punch: only what falls between these ticks is kept.
    pub punch: Option<(Tick, Tick)>,
    /// The loop the song went round while the take was captured.
    pub lap: Option<(Tick, Tick)>,
    /// Every pass of that loop becomes a take (loop recording); off, only the first is kept.
    pub stack: bool,
    /// The rate the take is kept at (the output's); 0 keeps its own.
    pub rate: u32,
}

/// The longest take, in seconds, at the output's `rate`: as long as a file LoopCraft reads back
/// whole is once it has been brought to that rate.
pub fn longest_take_secs(rate: f32) -> f64 {
    loopcraft_audiofile::MAX_FRAMES as f64 / f64::from(rate.max(1.0))
}

/// The rate `frames` at `from` Hz are kept at when `wanted` is asked for (0: their own): halved
/// until LoopCraft reads the file back ([`loopcraft_audiofile::MAX_FRAMES`]).
fn kept_rate(frames: usize, from: u32, wanted: u32) -> u32 {
    let mut rate = if wanted == 0 { from } else { wanted };
    let at = |rate: u32| (frames as u64).saturating_mul(u64::from(rate)) / u64::from(from.max(1));
    while rate > 1 && at(rate) > loopcraft_audiofile::MAX_FRAMES as u64 {
        rate /= 2;
    }
    rate
}

/// A take on its way to disk as it is captured: a WAV file of 32-bit float frames, every channel
/// of the device, made when the input begins to run ([`TakeFile::begin`]). The host writes what
/// it captures ([`TakeFile::write`]) wherever it collects it (a thread of its own, away from the
/// audio callback); the app reads the take back when it is kept ([`TakeFile::read`]). Dropped, the
/// file goes with it, unless it was kept ([`TakeFile::keep`]).
#[derive(Debug)]
pub struct TakeFile {
    path: PathBuf,
    out: Option<std::io::BufWriter<std::fs::File>>,
    channels: u16,
    rate: u32,
    /// Samples written so far, and the most it takes (a whole number of frames).
    samples: u64,
    limit: u64,
    /// The longest take, in seconds at the output's rate.
    longest: f64,
    /// What went wrong writing it, or that it reached its longest: what came before is kept.
    trouble: Option<String>,
    kept: bool,
    /// Frames [`TakeFile::read`] leaves out, in order, and the frames of silence put in their place.
    left_out: Vec<(std::ops::Range<u64>, u64)>,
}

/// The 44 bytes that head a WAV file of 32-bit float samples, `bytes` of them.
fn float_wav_head(channels: u16, rate: u32, bytes: u32) -> Vec<u8> {
    let block = u32::from(channels).saturating_mul(4);
    let mut head = Vec::with_capacity(WAV_HEAD as usize);
    head.extend_from_slice(b"RIFF");
    head.extend_from_slice(&bytes.saturating_add(36).to_le_bytes());
    head.extend_from_slice(b"WAVEfmt ");
    head.extend_from_slice(&16u32.to_le_bytes());
    // 3: IEEE float.
    head.extend_from_slice(&3u16.to_le_bytes());
    head.extend_from_slice(&channels.to_le_bytes());
    head.extend_from_slice(&rate.to_le_bytes());
    head.extend_from_slice(&rate.saturating_mul(block).to_le_bytes());
    head.extend_from_slice(&(block as u16).to_le_bytes());
    head.extend_from_slice(&32u16.to_le_bytes());
    head.extend_from_slice(b"data");
    head.extend_from_slice(&bytes.to_le_bytes());
    head
}

impl TakeFile {
    /// A take to be written to `path` once its input runs; the longest it is kept is `longest`
    /// seconds at the output's rate.
    pub fn new(path: PathBuf, longest: f64) -> TakeFile {
        TakeFile { path, out: None, channels: 0, rate: 0, samples: 0, limit: 0, longest, trouble: None, kept: false, left_out: Vec::new() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The input runs, with `channels` channels at `rate`: the file is made, its folder too.
    pub fn begin(&mut self, channels: u16, rate: u32) {
        (self.channels, self.rate) = (channels.max(1), rate);
        // A file a WAV header can measure, whose frames read back whole at the output's rate.
        let frames = (self.longest * f64::from(rate)) as u64;
        let samples = frames.saturating_mul(u64::from(self.channels)).min((u64::from(u32::MAX) - WAV_HEAD) / 4);
        self.limit = samples - samples % u64::from(self.channels);
        let made = self.path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::File::create(&self.path)).and_then(|file| {
            let mut out = std::io::BufWriter::with_capacity(1 << 18, file);
            // (Sizes not known yet: the most there are, as a recorder that stops short leaves them.)
            out.write_all(&float_wav_head(self.channels, rate, u32::MAX - WAV_HEAD as u32))?;
            Ok(out)
        });
        match made {
            Ok(out) => self.out = Some(out),
            Err(e) => self.fail(&e),
        }
    }

    /// A write failed (a full disk): what reached the disk is the take, in whole frames, and the
    /// file's header says so. What was still waiting to be written is lost.
    fn fail(&mut self, e: &std::io::Error) {
        if let Some(out) = self.out.take() {
            let (mut file, _waiting) = out.into_parts();
            let length = file.metadata().map_or(0, |m| m.len());
            let channels = u64::from(self.channels.max(1));
            let kept = (length.saturating_sub(WAV_HEAD) / 4).min(self.samples);
            self.samples = kept - kept % channels;
            if length >= WAV_HEAD {
                let bytes = u32::try_from(self.samples * 4).unwrap_or(u32::MAX - WAV_HEAD as u32);
                // (Best done: a file that cannot be finished still reads back to `samples`.)
                let _ = file
                    .set_len(WAV_HEAD + self.samples * 4)
                    .and_then(|()| file.rewind())
                    .and_then(|()| file.write_all(&float_wav_head(self.channels, self.rate, bytes)))
                    .and_then(|()| file.flush());
            }
        }
        self.trouble.get_or_insert_with(|| format!("{}: {e}. What was recorded before that is kept", self.path.display()));
    }

    /// What the input captured next, its channels interleaved. Past the longest a take is, or
    /// after a write fails (a full disk), nothing more is written and [`TakeFile::trouble`] says why.
    pub fn write(&mut self, interleaved: &[f32]) {
        let Some(out) = self.out.as_mut() else { return };
        let room = usize::try_from(self.limit.saturating_sub(self.samples)).unwrap_or(usize::MAX);
        let wanted = interleaved.len().min(room);
        let written = interleaved.iter().take(wanted).try_for_each(|s| out.write_all(&s.to_le_bytes()));
        if let Err(e) = written {
            return self.fail(&e);
        }
        self.samples += wanted as u64;
        if wanted < interleaved.len() {
            self.out = None;
            self.trouble.get_or_insert_with(|| {
                format!("the take reached {} minutes, the longest LoopCraft keeps: what came after was not recorded", (self.longest / 60.0) as u64)
            });
        }
    }

    /// The song stood still while `frames` were captured (the output was gone): the take is read
    /// back without them, so what comes after is where it was played. In their place come `silence`
    /// frames of silence, for what the song played while the input captured nothing. Told in order.
    pub fn leave_out(&mut self, frames: std::ops::Range<u64>, silence: u64) {
        self.left_out.push((frames, silence));
    }

    /// The longest the take is kept, in seconds.
    pub fn longest(&self) -> f64 {
        self.longest
    }

    /// Why the take is shorter than it was played, if it is.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    /// The frames written.
    pub fn frames(&self) -> u64 {
        self.samples / u64::from(self.channels.max(1))
    }

    /// The take as it was captured: the file is finished (its header says how long it is) and read.
    pub fn read(&mut self) -> Result<AudioBuffer> {
        let at = self.path.clone();
        let io = |e: std::io::Error| Error::Io(format!("{}: {e}", at.display()));
        if let Some(out) = self.out.take() {
            let bytes = u32::try_from(self.samples.saturating_mul(4)).unwrap_or(u32::MAX - WAV_HEAD as u32);
            let mut file = out.into_inner().map_err(|e| io(e.into_error()))?;
            file.rewind().and_then(|()| file.write_all(&float_wav_head(self.channels, self.rate, bytes))).and_then(|()| file.flush()).map_err(io)?;
        }
        let channels = usize::from(self.channels.max(1));
        let frames = usize::try_from(self.frames()).map_err(|_| Error::Io("the take is too long to read".into()))?;
        let mut audio = AudioBuffer { sample_rate: self.rate, channels: (0..channels).map(|_| Vec::with_capacity(frames)).collect() };
        if frames == 0 {
            return Ok(audio);
        }
        let mut file = std::io::BufReader::with_capacity(1 << 18, std::fs::File::open(&self.path).map_err(io)?);
        file.seek(std::io::SeekFrom::Start(WAV_HEAD)).map_err(io)?;
        let (mut left, mut chunk, mut n) = (frames.saturating_mul(channels).saturating_mul(4), vec![0u8; 1 << 16], 0usize);
        while left > 0 {
            let Some(part) = chunk.get_mut(..left.min(1 << 16)) else { break };
            file.read_exact(part).map_err(io)?;
            for bytes in part.as_chunks::<4>().0 {
                let sample = f32::from_le_bytes(*bytes);
                if let Some(channel) = audio.channels.get_mut(n % channels) {
                    channel.push(sample);
                }
                n += 1;
            }
            left -= part.len();
        }
        // (From the last on: the places of those before stay what they were.)
        // (No more silence than the longest take: an input gone for hours does not fill the memory.)
        let mut room = self.limit / u64::from(self.channels.max(1));
        for (gap, silence) in self.left_out.iter().rev() {
            let silence = (*silence).min(room);
            room -= silence;
            for channel in &mut audio.channels {
                let at = |frame: u64| usize::try_from(frame).unwrap_or(usize::MAX).min(channel.len());
                let (from, to) = (at(gap.start), at(gap.end));
                channel.splice(from..to.max(from), std::iter::repeat_n(0.0, usize::try_from(silence).unwrap_or(0)));
            }
        }
        Ok(audio)
    }

    /// Leaves the file on disk; its path.
    pub fn keep(mut self) -> String {
        self.kept = true;
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TakeFile {
    /// A take that was let go (cancelled, or kept as a file of its own) leaves nothing behind.
    fn drop(&mut self) {
        self.out = None;
        if !self.kept && self.rate != 0 {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// One pass of a take: where it goes, and which of the take's frames it is.
struct Pass {
    start: Tick,
    frames: std::ops::Range<usize>,
}

/// The passes `frames` of audio at `rate`, captured from `start` on, are kept as.
fn passes(project: &Project, frames: usize, rate: u32, start: Tick, take: &Take) -> Vec<Pass> {
    let secs = |from: Tick, to: Tick| (song_secs(project, f64::from(to)) - song_secs(project, f64::from(from))).max(0.0);
    let count = |from: Tick, to: Tick| (secs(from, to) * f64::from(rate)).round() as usize;
    let mut passes = Vec::new();
    match take.lap.filter(|(from, to)| from < to && start < *to) {
        Some((from, to)) => {
            // Where each pass ends is counted from the start of the take, so the cuts do not drift.
            let (way_in, lap, mut first) = (secs(start, to), secs(from, to), 0usize);
            while first < frames {
                let wraps = passes.len();
                // (A loop too short to hold a frame still moves on.)
                let last = (((way_in + wraps as f64 * lap) * f64::from(rate)).round() as usize).max(first.saturating_add(1)).min(frames);
                passes.push(Pass { start: if wraps == 0 { start } else { from }, frames: first..last });
                first = last;
                if !take.stack {
                    break;
                }
            }
            if passes.len() > 1 && passes.last().is_some_and(|pass| (pass.frames.len() as f64) < MIN_PASS_SECS * f64::from(rate)) {
                passes.pop();
            }
            passes.drain(..passes.len().saturating_sub(MAX_PASSES));
        }
        None => passes.push(Pass { start, frames: 0..frames }),
    }
    if let Some((from, to)) = take.punch.filter(|(from, to)| from < to) {
        for pass in &mut passes {
            let head = if pass.start < from { count(pass.start, from) } else { 0 };
            pass.start = pass.start.max(from);
            pass.frames.start = pass.frames.start.saturating_add(head).min(pass.frames.end);
            let room = if pass.start < to { count(pass.start, to) } else { 0 };
            pass.frames.end = pass.frames.end.min(pass.frames.start.saturating_add(room));
        }
    }
    passes.retain(|pass| !pass.frames.is_empty());
    passes
}

/// The one mixer track everything on playlist track `track` plays into (its audio clips'
/// channels and the channels its pattern clips have notes for), when it is one.
fn lone_insert(project: &Project, track: usize) -> Option<usize> {
    let insert = |id: &u32| project.channels.iter().find(|ch| ch.id == *id).map(|ch| ch.insert);
    let of = |source: &ClipSource| -> Vec<usize> {
        match source {
            ClipSource::Audio { channel } => insert(channel).into_iter().collect(),
            ClipSource::Pattern { index } => {
                let notes = project.patterns.get(*index).into_iter().flat_map(|pattern| pattern.notes.iter());
                notes.filter(|(_, notes)| !notes.is_empty()).filter_map(|(id, _)| insert(id)).collect()
            }
            ClipSource::Automation { .. } => Vec::new(),
        }
    };
    let mut inserts: Vec<usize> = project.clips.iter().filter(|clip| clip.track == track).flat_map(|clip| of(&clip.source)).collect();
    inserts.sort_unstable();
    inserts.dedup();
    match inserts[..] {
        [one] => Some(one),
        _ => None,
    }
}

fn arm_track(s: &mut Session, p: &Value) -> Result<Value> {
    let track = index(p, "track", s.view.arrange.armed.unwrap_or(0))?;
    let found = s.project.tracks.get(track).ok_or_else(|| missing("track", track))?;
    let on = flag(p, "on")?.unwrap_or(s.view.arrange.armed != Some(track));
    if on && found.locked {
        return Err(Error::BadParam(format!("track {track} is locked to its content: unlock it to record onto it")));
    }
    if on || s.view.arrange.armed == Some(track) {
        s.view.arrange.armed = on.then_some(track);
    }
    Ok(json!({"armed": s.view.arrange.armed}))
}

/// Makes one take of a group the one that plays: `clip` itself, or with `step` the take after
/// (1) or before (-1) the one that plays now. It takes the last of the group's places, so the
/// playlist draws it over the others; `alone`, the others go and it is a clip like any other.
fn pick_take(s: &mut Session, p: &Value, alone: bool) -> Result<Value> {
    let chosen = index(p, "clip", usize::MAX)?;
    let group = s.project.clips.get(chosen).ok_or_else(|| missing("clip", chosen))?.group;
    if group == 0 {
        return Err(Error::BadParam(format!("clip {chosen} is not one of several takes")));
    }
    let places: Vec<usize> = s.project.clips.iter().enumerate().filter(|(_, clip)| clip.group == group).map(|(i, _)| i).collect();
    let mut takes: Vec<_> = places.iter().filter_map(|i| s.project.clips.get(*i).cloned()).collect();
    match num(p, "step") {
        Some(step) if step > 0.0 => takes.rotate_left(1),
        Some(step) if step < 0.0 => takes.rotate_right(1),
        _ => {
            let at = places.iter().position(|i| *i == chosen).unwrap_or(0);
            takes[at..].rotate_left(1);
        }
    }
    let (last, clips) = (takes.len().saturating_sub(1), &mut s.edit().clips);
    for (n, (place, mut take)) in places.iter().zip(takes).enumerate() {
        take.muted = n != last;
        if let Some(clip) = clips.get_mut(*place) {
            *clip = take;
        }
    }
    let playing = places.last().copied().unwrap_or(chosen);
    if !alone {
        return Ok(json!({"clip": playing}));
    }
    if let Some(clip) = clips.get_mut(playing) {
        clip.group = 0;
    }
    clips.retain(|clip| clip.group != group);
    Ok(json!({"clip": playing + 1 - places.len()}))
}

/// Runs a core command as part of this one, inside its undo step.
pub(crate) fn core(s: &mut Session, id: &str, p: &Value) -> Result<Value> {
    let command = CORE.iter().find(|c| c.id == id).ok_or_else(|| Error::UnknownCommand(id.to_string()))?;
    (command.run)(s, p)
}

/// A sampler channel playing the file from start to end (one-shot off: the clip's length rules)
/// and an audio clip of it in the playlist. The file is used where it is.
fn record_import(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    let muted = flag(p, "muted")?.unwrap_or(false);
    let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("Take");
    let added = core(s, "channel.add", &json!({"kind": "sampler", "sample": path, "name": name}))?;
    if s.sample(path).is_none() {
        let why = added["warnings"].as_array().and_then(|w| w.iter().filter_map(Value::as_str).find(|w| w.starts_with(path)));
        return Err(Error::Io(why.map_or_else(|| format!("{path}: not a readable audio file"), str::to_string)));
    }
    let channel = s.channel;
    // With every track in use the take shares the first one that is not locked.
    let track = index(p, "track", free_track(&s.project))?;
    // Left out, the insert is the one the track is linked to; null, the channel keeps its own.
    let insert = match p.get("insert") {
        None => s.project.tracks.get(track).and_then(|found| found.insert),
        Some(Value::Null) => None,
        Some(_) => Some(index(p, "insert", 0)?),
    };
    let insert = insert.filter(|insert| *insert < s.project.mixer.len());
    if let Some(ch) = s.edit().channels.get_mut(channel) {
        ch.plugin.set(sampler::ONE_SHOT, 0.0);
        ch.insert = insert.unwrap_or(ch.insert);
    }
    let clip = core(s, "playlist.addClip", &json!({"audio": channel, "track": track, "start": tick(p, "tick").unwrap_or(0)}))?;
    if let Some(added) = s.edit().clips.last_mut() {
        added.muted = muted;
        added.group = p.get("group").and_then(Value::as_u64).and_then(|group| u32::try_from(group).ok()).unwrap_or(0);
    }
    Ok(json!({"channel": channel, "clip": clip["clip"], "track": track, "path": path}))
}

impl Session {
    /// Where takes are written: `recordings` beside the project file, or in the user data folder
    /// while the project has never been saved.
    fn recordings_dir(&self) -> Result<PathBuf> {
        let base = match &self.path {
            Some(path) => Path::new(path).parent().map(Path::to_path_buf),
            None => crate::autosave::data_dir(),
        };
        base.map(|dir| dir.join("recordings")).ok_or_else(|| Error::Io("no folder to keep recordings in: save the project first".into()))
    }

    /// Keeps a recorded take that capture began at `start_tick`: cuts the latency it is handed
    /// from its head ([`Take::compensation`], recorded in the result), cuts it into its passes
    /// (see the module), and for each writes a WAV file (in the format of the `record_bits`
    /// preference, `Take <n>.wav`, or named after the armed track), then adds its channel and its
    /// playlist clip: on the armed track, else the one `free_track` picks. All of it is one undo
    /// step. Undo leaves the files on disk.
    pub fn commit_take(&mut self, mut audio: AudioBuffer, start_tick: u32, take: &Take) -> Result<Value> {
        if audio.frames() == 0 || audio.sample_rate == 0 {
            return Err(Error::BadParam("the take is empty: nothing was recorded".into()));
        }
        let late = usize::try_from(take.compensation).unwrap_or(0);
        let pad = usize::try_from(take.compensation.saturating_neg()).unwrap_or(0).min(audio.sample_rate.saturating_mul(MAX_PAD_SECS) as usize);
        if late >= audio.frames() {
            return Err(Error::BadParam("the take is shorter than the latency it was recorded with: nothing was kept".into()));
        }
        let format = WavFormat::from_bits(u64::from(crate::prefs::stored().record_bits)).unwrap_or(WavFormat::Pcm24);
        let full_scale = if format == WavFormat::Float32 { f32::MAX } else { 1.0 };
        for channel in &mut audio.channels {
            channel.drain(..late.min(channel.len()));
            channel.splice(0..0, std::iter::repeat_n(0.0, pad));
            // What plays now is what the file will play: PCM clips at full scale (float keeps
            // what is above it), and a broken driver's NaN is silence.
            for s in channel.iter_mut() {
                *s = if s.is_finite() { s.clamp(-full_scale, full_scale) } else { 0.0 };
            }
        }
        let passes = passes(&self.project, audio.frames(), audio.sample_rate, start_tick, take);
        if passes.is_empty() {
            return Err(Error::BadParam("nothing was recorded inside the punch region".into()));
        }
        // An armed track that has since been locked or deleted does not cost the take.
        let armed = self.view.arrange.armed.filter(|track| self.project.tracks.get(*track).is_some_and(|found| !found.locked));
        let name = armed.map(|track| match self.project.tracks.get(track).map(|found| found.name.trim()).filter(|name| !name.is_empty()) {
            Some(name) => crate::bounce::safe_name(name),
            None => format!("Track {}", track + 1),
        });
        let track = armed.unwrap_or_else(|| free_track(&self.project));
        let insert = armed.and_then(|track| lone_insert(&self.project, track));
        let group = if passes.len() > 1 { crate::workspace::free_group(&self.project.clips.iter().map(|c| c.group).collect()) } else { 0 };
        let (last, mut out, mut clips, mut step) = (passes.len() - 1, Value::Null, Vec::new(), String::new());
        for (n, pass) in passes.into_iter().enumerate() {
            // A take of one whole pass (the usual) is kept as it is, not copied: a long one is large.
            let piece = if pass.frames == (0..audio.frames()) {
                std::mem::take(&mut audio.channels)
            } else {
                audio.channels.iter().map(|channel| channel.get(pass.frames.clone()).unwrap_or_default().to_vec()).collect()
            };
            let piece = AudioBuffer { sample_rate: audio.sample_rate, channels: piece };
            let rate = kept_rate(piece.frames(), piece.sample_rate, take.rate);
            let kept = if rate == piece.sample_rate { piece } else { loopcraft_dsp::resample(&piece, rate) };
            let path =
                self.keep_bytes(&encode_wav(&kept, format), |n| name.as_ref().map_or_else(|| format!("Take {n}.wav"), |name| format!("{name} take {n}.wav")))?;
            // Saves decoding it again, and replaces audio the bank may still hold under a reused name.
            self.add_sample(&path, kept);
            if step.is_empty() {
                step.clone_from(&path);
            }
            // The passes of one take share its undo step.
            let placed = json!({"path": path, "tick": pass.start, "track": track, "muted": n != last, "group": group, "insert": insert, "drag": step});
            out = self.execute("record.import", &placed)?;
            clips.push(out["clip"].clone());
        }
        out["compensation"] = json!(take.compensation);
        out["takes"] = json!(clips);
        Ok(out)
    }

    /// Writes `audio` as a new 24-bit WAV in the recordings folder and returns its path. The file
    /// is the first of `name(1)`, `name(2)`… that is not there yet: never over an earlier one.
    pub(crate) fn keep_wav(&self, audio: &AudioBuffer, name: impl Fn(u32) -> String) -> Result<String> {
        self.keep_bytes(&encode_wav(audio, WavFormat::Pcm24), name)
    }

    /// [`Session::keep_wav`] in `format`, with a cue point at each of `markers` (frames) in the
    /// file. Audio the encoder makes nothing of is an error, and no file.
    pub(crate) fn keep_marked_wav(&self, audio: &AudioBuffer, markers: &[usize], format: WavFormat, name: impl Fn(u32) -> String) -> Result<String> {
        let unmade = |e: loopcraft_audiofile::Error| Error::Io(format!("the WAV file could not be made: {e}"));
        let wav = mark_wav(try_encode_wav(audio, format).map_err(unmade)?, markers).map_err(unmade)?;
        self.keep_bytes(&wav, name)
    }

    /// Writes `bytes` as a new file in the recordings folder, as [`Session::keep_wav`] does.
    fn keep_bytes(&self, bytes: &[u8], name: impl Fn(u32) -> String) -> Result<String> {
        let dir = self.recordings_dir()?;
        let io = |at: &Path, e: std::io::Error| Error::Io(format!("{}: {e}", at.display()));
        std::fs::create_dir_all(&dir).map_err(|e| io(&dir, e))?;
        let file = Self::free_file(&dir, name)?;
        let path = file.to_str().ok_or_else(|| Error::Io(format!("{}: the path is not valid Unicode", file.display())))?.to_string();
        if let Err(e) = std::fs::write(&file, bytes) {
            // A full disk leaves no half-written file behind.
            let _ = std::fs::remove_file(&file);
            return Err(io(&file, e));
        }
        Ok(path)
    }

    /// The first of `name(1)`, `name(2)`… in `dir` that is not there yet.
    fn free_file(dir: &Path, name: impl Fn(u32) -> String) -> Result<PathBuf> {
        (1..=MAX_TAKES).map(|n| dir.join(name(n))).find(|f| !f.exists()).ok_or_else(|| Error::Io(format!("{}: no free file name", dir.display())))
    }

    /// A take to capture into ([`TakeFile`]): an unfinished one in the recordings folder, made
    /// when the input runs.
    pub fn take_file(&self) -> Result<TakeFile> {
        let longest = longest_take_secs(self.with_renderer(|r| r.sample_rate()));
        Ok(TakeFile::new(Self::free_file(&self.recordings_dir()?, |n| format!("Unfinished take {n}.wav"))?, longest))
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{ClipSource, PluginKind};

    use super::*;

    /// A session whose project is "saved" in its own temporary folder.
    fn session(name: &str) -> (Session, PathBuf) {
        let dir = std::env::temp_dir().join(format!("loopcraft-recording-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_string()), ..Session::default() }, dir)
    }

    fn sine(frames: usize) -> AudioBuffer {
        let wave = |phase: f32| (0..frames).map(|i| (i as f32 * 0.05 + phase).sin() * 0.5).collect();
        AudioBuffer { sample_rate: 48000, channels: vec![wave(0.0), wave(1.0)] }
    }

    #[test]
    fn a_take_file_is_written_as_it_comes_read_back_whole_and_goes_when_let_go() {
        let (s, dir) = session("takefile");
        let mut file = s.take_file().unwrap();
        let path = file.path().to_path_buf();
        assert!(path.ends_with("Unfinished take 1.wav") && !path.exists(), "nothing on disk before the input runs");
        file.begin(2, 48000);
        let played: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        for block in played.chunks(300) {
            file.write(block);
        }
        let audio = file.read().unwrap();
        assert_eq!((audio.sample_rate, audio.frames(), file.trouble()), (48000, 1000, None));
        assert!(audio.channels[0].iter().zip(played.iter().step_by(2)).all(|(a, b)| a == b) && audio.channels[1][999] == played[1999]);
        // Any reader reads it as the WAV it is.
        let decoded = loopcraft_audiofile::decode(std::fs::read(&path).unwrap(), Some("wav")).unwrap();
        assert_eq!(decoded.channels, audio.channels);
        drop(file);
        assert!(!path.exists(), "let go, it leaves nothing behind");

        // At its longest it stops, keeps what came before and says so; kept, it stays.
        let mut full = TakeFile::new(dir.join("full.wav"), 0.01);
        full.begin(1, 1000);
        full.write(&[0.25; 30]);
        assert!(full.frames() == 10 && full.trouble().unwrap().contains("longest"));
        assert_eq!(full.read().unwrap().channels, [vec![0.25; 10]]);
        // What was captured while the song stood still is not read back, nor past the end.
        let mut cut = TakeFile::new(dir.join("cut.wav"), 1.0);
        cut.begin(2, 48000);
        cut.write(&(0..20).map(|n| (n / 2) as f32).collect::<Vec<_>>());
        [2..4, 7..8, 9..99].into_iter().for_each(|gap| cut.leave_out(gap, 0));
        assert_eq!(cut.read().unwrap().channels, vec![vec![0.0, 1.0, 4.0, 5.0, 6.0, 8.0]; 2]);
        // Where the song played with no input there is silence, no more of it than the longest take.
        let mut late = TakeFile::new(dir.join("late.wav"), 0.01);
        late.begin(2, 1000);
        late.write(&[1.0, 1.0, 2.0, 2.0, 3.0, 3.0]);
        [(0..0, 2), (1..2, 1), (3..3, 1)].into_iter().for_each(|(gap, silence)| late.leave_out(gap, silence));
        assert_eq!(late.read().unwrap().channels, vec![vec![0.0, 0.0, 1.0, 0.0, 3.0, 0.0]; 2]);
        late.leave_out(3..3, u64::MAX);
        assert_eq!(late.read().unwrap().frames(), 12);
        let kept = full.keep();
        assert!(Path::new(&kept).exists());
        // A file that cannot be made (its folder is a file): no crash, nothing written, and why.
        let mut nowhere = TakeFile::new(PathBuf::from(&kept).join("take.wav"), 60.0);
        nowhere.begin(1, 1000);
        nowhere.write(&[0.5; 10]);
        assert!(nowhere.frames() == 0 && nowhere.trouble().is_some() && nowhere.read().unwrap().frames() == 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_punch_keeps_what_an_input_back_after_the_output_captured_in_it() {
        let (mut s, dir) = session("late-input");
        // At 120 BPM a beat is half a second. The song plays for one, the input is there from the second.
        let mut file = s.take_file().unwrap();
        file.begin(1, 48000);
        file.write(&(0..24000).map(|n| if n == 12000 { 0.9 } else { 0.0 }).collect::<Vec<_>>());
        file.leave_out(0..0, 24000);
        let audio = file.read().unwrap();
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        s.commit_take(audio, 0, &Take { punch: Some((96, 192)), ..Take::default() }).unwrap();
        assert_eq!(s.project.clips.last().unwrap().start, 96);
        let kept = s.sample(&s.project.channels.last().unwrap().plugin.sample).unwrap();
        assert_eq!((kept.frames(), kept.channels[0].iter().position(|s| *s > 0.5)), (24000, Some(12000)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_take_is_never_kept_longer_than_a_file_is_read_back() {
        let minutes = |minutes: usize, rate: u32| minutes * 60 * rate as usize;
        assert_eq!(kept_rate(minutes(1, 44100), 44100, 96000), 96000, "what fits is kept at the output's rate");
        assert_eq!(kept_rate(minutes(1, 44100), 44100, 0), 44100);
        // The output went from 48 kHz to a higher rate during the take, its input at any rate.
        for (from, wanted) in [(48000, 96000), (44100, 96000), (96000, 96000), (48000, 192000), (192000, 192000)] {
            let frames = (longest_take_secs(48000.0) * f64::from(from)) as usize;
            let rate = kept_rate(frames, from, wanted);
            let kept = frames as u64 * u64::from(rate) / u64::from(from);
            assert!(rate >= 48000 && kept <= loopcraft_audiofile::MAX_FRAMES as u64, "{from} Hz for {wanted}: {rate}");
        }
    }

    #[test]
    fn a_take_becomes_a_file_a_channel_and_a_clip_in_one_undo_step() {
        let (mut s, dir) = session("take");
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        let (channels, clips) = (s.project.channels.len(), s.project.clips.len());
        let mut audio = sine(48000);
        audio.channels[0][10] = f32::NAN;
        audio.channels[1][10] = 2.0;

        let out = s.commit_take(audio.clone(), 384, &Take::default()).unwrap();
        let ch = s.project.channels.last().unwrap();
        assert_eq!((s.project.channels.len(), ch.name.as_str(), ch.plugin.kind), (channels + 1, "Take 1", PluginKind::Sampler));
        assert_eq!(ch.plugin.get(sampler::ONE_SHOT), 0.0);
        assert_eq!(out["path"], ch.plugin.sample.as_str());
        let clip = s.project.clips.last().unwrap();
        let second = (1.0 / loopcraft_audio::ticks_to_secs(&s.project, 1)).ceil() as u32;
        assert_eq!((clip.track, clip.start, clip.len), (1, 384, second), "on the first track with no clips, one second long");
        assert_eq!(clip.source, ClipSource::Audio { channel: ch.id });

        // The file holds the take, with the unplayable samples made safe.
        let file = dir.join("recordings").join("Take 1.wav");
        assert_eq!(file.to_str().unwrap(), ch.plugin.sample);
        let disk = loopcraft_audiofile::decode(std::fs::read(&file).unwrap(), Some("wav")).unwrap();
        assert_eq!((disk.sample_rate, disk.channels.len(), disk.frames()), (48000, 2, 48000));
        audio.channels[0][10] = 0.0;
        audio.channels[1][10] = 1.0;
        for (a, b) in disk.channels.iter().flatten().zip(audio.channels.iter().flatten()) {
            assert!((a - b).abs() < 1e-6, "{a} != {b}");
        }
        assert_eq!(s.sample(&ch.plugin.sample).unwrap().channels, audio.channels);

        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((s.project.channels.len(), s.project.clips.len()), (channels, clips), "one undo removes the channel and the clip");
        assert!(file.exists(), "undo keeps the recording");
        assert_eq!(s.commit_take(sine(100), 0, &Take::default()).unwrap()["path"], dir.join("recordings").join("Take 2.wav").to_str().unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_take_is_written_in_the_chosen_format_and_float_keeps_its_peaks() {
        let (mut s, dir) = session("bits");
        // The format (1 PCM, 3 float) and the bits of a WAV file's `fmt ` chunk; an extensible
        // one (0xFFFE) names its format at the head of its sub-format.
        let header = |out: &Value| {
            let wav = std::fs::read(out["path"].as_str().unwrap()).unwrap();
            let at = wav.windows(4).position(|id| id == b"fmt ").unwrap() + 8;
            let word = |at: usize| u16::from_le_bytes([wav[at], wav[at + 1]]);
            let (tag, bits) = (if word(at) == 0xFFFE { word(at + 24) } else { word(at) }, word(at + 14));
            (tag, bits, wav)
        };
        let loud = || {
            let mut audio = sine(4800);
            audio.channels[0][100] = 1.5;
            audio.channels[1][100] = f32::NAN;
            audio
        };
        let (tag, bits, _) = header(&s.commit_take(loud(), 0, &Take::default()).unwrap());
        assert_eq!((tag, bits), (1, 24), "24-bit PCM, as before");

        s.execute("options.set", &json!({"record_bits": 32})).unwrap();
        let (tag, bits, wav) = header(&s.commit_take(loud(), 0, &Take::default()).unwrap());
        assert_eq!((tag, bits), (3, 32));
        let disk = loopcraft_audiofile::decode(wav, Some("wav")).unwrap();
        assert!((disk.peak() - 1.5).abs() < 1e-6 && disk.channels[1][100] == 0.0, "the peak above full scale is kept; NaN is silence");

        s.execute("options.set", &json!({"record_bits": 16})).unwrap();
        let (tag, bits, wav) = header(&s.commit_take(loud(), 0, &Take::default()).unwrap());
        assert_eq!((tag, bits), (1, 16));
        assert!(loopcraft_audiofile::decode(wav, Some("wav")).unwrap().peak() <= 1.0, "PCM clips at full scale");

        // Any other depth is refused and changes nothing.
        assert!(s.execute("options.set", &json!({"record_bits": 20})).is_err());
        assert_eq!(s.prefs().record_bits, 16);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_empty_take_is_an_error_and_changes_nothing() {
        let (mut s, dir) = session("empty");
        let before = s.project.clone();
        for empty in
            [AudioBuffer::default(), AudioBuffer { sample_rate: 48000, channels: vec![Vec::new()] }, AudioBuffer { sample_rate: 0, channels: vec![vec![0.1]] }]
        {
            assert!(s.commit_take(empty, 0, &Take::default()).is_err());
        }
        assert!(std::sync::Arc::ptr_eq(&before, &s.project) && !s.can_undo() && !dir.exists());
    }

    #[test]
    fn a_file_is_placed_as_a_take_and_the_option_toggles() {
        let (mut s, dir) = session("import");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("vocal.wav");
        std::fs::write(&file, encode_wav(&sine(4800), WavFormat::Pcm24)).unwrap();
        let (path, channels) = (file.to_str().unwrap(), s.project.channels.len());

        let out = s.execute("record.import", &json!({"path": path, "tick": 96, "track": 3})).unwrap();
        let (ch, clip) = (s.project.channels.last().unwrap(), s.project.clips.last().unwrap());
        assert_eq!((ch.name.as_str(), ch.plugin.sample.as_str(), clip.track, clip.start), ("vocal", path, 3, 96));
        assert_eq!(out["channel"], channels);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.project.channels.len() == channels && s.project.clips.is_empty());
        // A take that is given no track passes over a locked one, and one named is turned away.
        s.execute("playlist.track", &json!({"track": 0, "locked": true})).unwrap();
        assert_eq!(s.execute("record.import", &json!({"path": path})).unwrap()["track"], 1);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.execute("record.import", &json!({"path": path, "track": 0})).unwrap_err().to_string().contains("locked to its content"));
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.project.channels.len() == channels && s.project.clips.is_empty() && !s.project.tracks[0].locked);

        std::fs::write(dir.join("noise.wav"), b"not audio").unwrap();
        for bad in [json!({}), json!({"path": dir.join("missing.wav")}), json!({"path": dir.join("noise.wav")}), json!({"path": path, "track": 9999})] {
            assert!(s.execute("record.import", &bad).is_err(), "{bad}");
            assert_eq!(s.project.channels.len(), channels, "a failed import leaves the project alone");
        }

        assert!(!s.record_audio);
        assert_eq!(s.execute("options.recordAudio", &json!({})).unwrap()["on"], true);
        assert_eq!(s.inspect()["options"]["record_audio"], true);
        assert_eq!(s.execute("options.recordAudio", &json!({"on": false})).unwrap()["on"], false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unarmed_take_keeps_its_route_on_a_linked_free_track() {
        let (mut s, dir) = session("linked-free");
        let track = free_track(&s.project);
        s.execute("mixer.set", &json!({"insert": 3, "muted": true})).unwrap();
        s.execute("playlist.track", &json!({"track": track, "insert": 3})).unwrap();
        let take = s.commit_take(sine(4800), 0, &Take::default()).unwrap();
        assert_eq!(take["track"], track);
        assert_eq!(s.project.channels[take["channel"].as_u64().unwrap() as usize].insert, 0);
        let drop = s.execute("record.import", &json!({"path": take["path"], "track": track})).unwrap();
        assert_eq!(s.project.channels[drop["channel"].as_u64().unwrap() as usize].insert, 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn audio_placed_on_a_linked_track_plays_into_its_mixer_track() {
        let (mut s, dir) = session("linked");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |name: &str, frames: usize| {
            let file = dir.join(name);
            std::fs::write(&file, encode_wav(&sine(frames), WavFormat::Pcm24)).unwrap();
            file.to_str().unwrap().to_string()
        };
        let (kick, vocal) = (wav("kick.wav", 4800), wav("vocal.wav", 9600));
        let insert_of = |s: &Session, out: &Value| s.project.channels[out["channel"].as_u64().unwrap() as usize].insert;
        s.execute("mixer.set", &json!({"insert": 3, "name": "Vox"})).unwrap();
        s.execute("playlist.track", &json!({"track": 2, "insert": 3})).unwrap();
        let first = s.execute("record.import", &json!({"path": kick, "track": 2})).unwrap();
        let second = s.execute("record.import", &json!({"path": vocal, "track": 2, "tick": 384})).unwrap();
        assert_eq!((insert_of(&s, &first), insert_of(&s, &second)), (3, 3));
        // An unlinked track places as it did; a given insert, or null, wins over the link.
        let plain = s.execute("record.import", &json!({"path": kick, "track": 1})).unwrap();
        assert_eq!(insert_of(&s, &plain), 0);
        let given = s.execute("record.import", &json!({"path": kick, "track": 2, "insert": 5})).unwrap();
        let own = s.execute("record.import", &json!({"path": kick, "track": 2, "insert": null})).unwrap();
        assert_eq!((insert_of(&s, &given), insert_of(&s, &own)), (5, 0));

        // The link follows its mixer track when it moves, and is kept with the project.
        s.execute("mixer.moveInsert", &json!({"insert": 3, "to": 6})).unwrap();
        assert_eq!((s.project.tracks[2].insert, insert_of(&s, &first), insert_of(&s, &second)), (Some(6), 6, 6));
        let saved = dir.join("linked.loopproj");
        s.execute("file.save", &json!({"path": saved.to_str().unwrap()})).unwrap();
        let mut s = Session::default();
        s.execute("file.open", &json!({"path": saved.to_str().unwrap()})).unwrap();
        assert_eq!((s.project.tracks[2].insert, s.project.tracks[1].insert), (Some(6), None));
        let third = s.execute("record.import", &json!({"path": vocal, "track": 2})).unwrap();
        assert_eq!((insert_of(&s, &third), s.project.mixer[6].name.as_str()), (6, "Vox"));
        // Unlinked, or with its mixer track deleted, the track places as any other.
        s.execute("playlist.track", &json!({"track": 2, "insert": null})).unwrap();
        assert_eq!(s.project.tracks[2].insert, None);
        s.execute("playlist.track", &json!({"track": 2, "insert": 6})).unwrap();
        s.execute("mixer.removeInsert", &json!({"insert": 6})).unwrap();
        assert_eq!(s.project.tracks[2].insert, None);
        let before = s.project.clone();
        for bad in [json!({"track": 2, "insert": 9999}), json!({"track": 2, "insert": -1}), json!({"track": 2, "insert": "x"})] {
            assert!(s.execute("playlist.track", &bad).is_err(), "{bad}");
        }
        assert_eq!(*s.project, *before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unsaved_project_records_into_the_user_data_folder() {
        assert!(Session::default().recordings_dir().unwrap().ends_with("recordings"));
    }

    /// A session at 120 BPM (250 frames a tick at 48 kHz), and silence with a click at `at`.
    fn timed(name: &str) -> (Session, PathBuf) {
        let (mut s, dir) = session(name);
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        (s, dir)
    }

    fn click(frames: usize, at: usize) -> AudioBuffer {
        let mut channel = vec![0.0; frames];
        channel[at] = 0.9;
        AudioBuffer { sample_rate: 48000, channels: vec![channel] }
    }

    /// The frame the last take's click is at, and the tick its clip starts at.
    fn landed(s: &Session) -> (Option<usize>, u32) {
        let (ch, clip) = (s.project.channels.last().unwrap(), s.project.clips.last().unwrap());
        (s.sample(&ch.plugin.sample).unwrap().channels[0].iter().position(|x| *x != 0.0), clip.start)
    }

    #[test]
    fn a_take_is_moved_earlier_by_its_compensation_to_the_sample() {
        let (mut s, dir) = timed("latency");
        // Capture began at the first beat; the second beat (24000 frames on) was played to what
        // was heard 480 frames late and came in 256 frames later again.
        let (beat, late) = (96 * 250, 480 + 256);
        s.commit_take(click(48000, beat + late), 96, &Take::default()).unwrap();
        assert_eq!(landed(&s), (Some(beat + late), 96), "uncompensated, it is late by exactly the round trip");
        let out = s.commit_take(click(48000, beat + late), 96, &Take { compensation: late as i64, ..Take::default() }).unwrap();
        assert_eq!((landed(&s), &out["compensation"]), ((Some(beat), 96), &json!(late)), "compensated, it is on the beat");
        assert_eq!(s.sample(out["path"].as_str().unwrap()).unwrap().frames(), 48000 - late);
        // A take from the very start of the song is trimmed where it stands, never moved before it.
        s.commit_take(click(48000, beat + late), 0, &Take { compensation: late as i64, ..Take::default() }).unwrap();
        assert_eq!(landed(&s), (Some(beat), 0));
        // An offset the other way puts silence before it (no more than a second, whatever is asked).
        s.commit_take(click(48000, beat), 96, &Take { compensation: -100, ..Take::default() }).unwrap();
        assert_eq!(landed(&s), (Some(beat + 100), 96));
        s.commit_take(click(48000, beat), 96, &Take { compensation: i64::MIN, ..Take::default() }).unwrap();
        assert_eq!(landed(&s), (Some(beat + 48000), 96));
        // A take the latency swallows whole is an error, and nothing is written for it.
        let (channels, files) = (s.project.channels.len(), std::fs::read_dir(dir.join("recordings")).unwrap().count());
        for all in [48000, 48001, i64::MAX] {
            let gone = s.commit_take(click(48000, beat), 96, &Take { compensation: all, ..Take::default() }).unwrap_err();
            assert!(gone.to_string().contains("shorter than the latency"), "{gone}");
        }
        assert_eq!((s.project.channels.len(), std::fs::read_dir(dir.join("recordings")).unwrap().count()), (channels, files));

        // Another rate than the output's: compensated in its own frames, then kept at the output's.
        let mut heard = click(44100, 22050 + 441);
        heard.sample_rate = 44100;
        let out = s.commit_take(heard, 0, &Take { compensation: 441, rate: 48000, ..Take::default() }).unwrap();
        let kept = s.sample(out["path"].as_str().unwrap()).unwrap().clone();
        let loudest = kept.channels[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!((kept.sample_rate, kept.frames(), loudest), (48000, (44100 - 441) * 160 / 147, 24000));
        let disk = loopcraft_audiofile::decode(std::fs::read(out["path"].as_str().unwrap()).unwrap(), Some("wav")).unwrap();
        assert_eq!((disk.sample_rate, disk.frames()), (48000, kept.frames()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A take whose every frame says which frame it is.
    fn counted(frames: usize) -> AudioBuffer {
        AudioBuffer { sample_rate: 48000, channels: vec![(0..frames).map(|n| n as f32 / 1e6).collect()] }
    }

    /// Each clip from `from` on: its start, whether it is muted, its length in frames and the frame of the take it begins with.
    fn takes(s: &Session, from: usize) -> Vec<(u32, bool, usize, usize)> {
        let of = |clip: &loopcraft_project::Clip| {
            let ClipSource::Audio { channel } = clip.source else { panic!("not audio") };
            let kept = s.sample(&s.project.channels.iter().find(|ch| ch.id == channel).unwrap().plugin.sample).unwrap();
            (clip.start, clip.muted, kept.frames(), (kept.channels[0][0] * 1e6).round() as usize)
        };
        s.project.clips[from..].iter().map(of).collect()
    }

    #[test]
    fn a_punched_take_keeps_only_the_region_and_a_looped_one_is_a_take_per_pass() {
        let (mut s, dir) = timed("punch");
        // Three seconds from the start of the song, punched between the second and the third beat.
        let punch = Take { punch: Some((96, 192)), ..Take::default() };
        s.commit_take(counted(144_000), 0, &punch).unwrap();
        assert_eq!(takes(&s, 0), [(96, false, 24000, 24000)]);
        // Begun inside the region, it starts where it began; begun past it, nothing is kept.
        s.commit_take(counted(144_000), 144, &punch).unwrap();
        assert_eq!(takes(&s, 1), [(144, false, 12000, 0)]);
        let none = s.commit_take(counted(144_000), 192, &punch).unwrap_err();
        assert!(none.to_string().contains("punch region") && s.project.clips.len() == 2, "{none}");

        // Round a loop of two beats, begun a beat before it: the way in and the first pass, two
        // whole passes, and a moment after the last wrap that is no take.
        let lap = Take { lap: Some((96, 288)), stack: true, ..Take::default() };
        let (steps, channels) = (s.history().0.len(), s.project.channels.len());
        let out = s.commit_take(counted(72000 + 48000 + 48000 + 1000), 0, &lap).unwrap();
        assert_eq!(takes(&s, 2), [(0, true, 72000, 0), (96, true, 48000, 72000), (96, false, 48000, 120_000)]);
        assert_eq!(out["takes"], json!([2, 3, 4]));
        let group = s.project.clips[2].group;
        assert!(group != 0 && s.project.clips[2..].iter().all(|clip| clip.group == group && clip.track == s.project.clips[2].track));
        assert_eq!(s.history().0.len(), steps + 1, "the passes are one undo step");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((s.project.clips.len(), s.project.channels.len()), (2, channels));
        s.execute("edit.redo", &json!({})).unwrap();

        // Any of them can be the one that plays; the others can go, and it is a clip like any other again.
        assert!(s.execute("playlist.useTake", &json!({"clip": 0})).unwrap_err().to_string().contains("not one of several takes"));
        assert!(s.execute("playlist.useTake", &json!({"clip": 99})).is_err() && s.execute("playlist.useTake", &json!({})).is_err());
        // (The one that plays takes the last place: the playlist draws it over the others.)
        assert_eq!(s.execute("playlist.useTake", &json!({"clip": 3})).unwrap()["clip"], 4);
        assert_eq!(takes(&s, 2), [(0, true, 72000, 0), (96, true, 48000, 120_000), (96, false, 48000, 72000)]);
        // The take after the one that plays, round to the first, and back to the one before.
        s.execute("playlist.useTake", &json!({"clip": 2, "step": 1})).unwrap();
        assert_eq!(takes(&s, 2), [(96, true, 48000, 120_000), (96, true, 48000, 72000), (0, false, 72000, 0)]);
        s.execute("playlist.useTake", &json!({"clip": 2, "step": -1})).unwrap();
        assert_eq!(takes(&s, 2).last(), Some(&(96, false, 48000, 72000)));
        assert_eq!(s.execute("playlist.deleteOtherTakes", &json!({"clip": 4})).unwrap()["clip"], 2);
        assert_eq!(takes(&s, 2), [(96, false, 48000, 72000)]);
        assert_eq!(s.project.clips[2].group, 0);

        // Loop recording off keeps the first pass alone; punched to the loop, that is the loop.
        s.commit_take(counted(200_000), 0, &Take { stack: false, ..lap }).unwrap();
        assert_eq!(takes(&s, 3), [(0, false, 72000, 0)]);
        s.commit_take(counted(200_000), 0, &Take { punch: lap.lap, ..lap }).unwrap();
        assert_eq!(takes(&s, 4), [(96, true, 48000, 24000), (96, true, 48000, 72000), (96, true, 48000, 120_000), (96, false, 32000, 168_000)]);
        // A loop the take began past, or one of no length, is no loop to the take; a very long
        // take over a very short loop keeps its last passes and ends.
        s.commit_take(counted(1000), 300, &lap).unwrap();
        s.commit_take(counted(1000), 0, &Take { lap: Some((96, 96)), ..lap }).unwrap();
        assert_eq!(takes(&s, 8), [(300, false, 1000, 0), (0, false, 1000, 0)]);
        s.commit_take(counted(48000 * 60), 0, &Take { lap: Some((0, 1)), ..lap }).unwrap();
        assert_eq!(s.project.clips.len(), 10 + MAX_PASSES);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_take_goes_to_the_armed_track_under_its_name_and_into_its_mixer_track() {
        let (mut s, dir) = timed("armed");
        let arm = |s: &mut Session, p: Value| s.execute("playlist.armTrack", &p);
        let steps = s.history().0.len();
        assert_eq!(arm(&mut s, json!({"track": 2})).unwrap()["armed"], 2);
        assert_eq!(s.inspect()["options"]["record_track"], 2);
        assert_eq!(s.history().0.len(), steps, "arming is no change to the project");
        // An unnamed track gives the take the name it shows.
        let out = s.commit_take(sine(4800), 96, &Take::default()).unwrap();
        assert_eq!((out["track"].as_u64(), s.project.channels.last().unwrap().name.as_str()), (Some(2), "Track 3 take 1"));
        // Named, and with what it holds playing into mixer track 3, the next take follows both.
        s.execute("playlist.track", &json!({"track": 2, "name": " Lead/Vox ", "insert": 5})).unwrap();
        let first = s.project.channels.len() - 1;
        s.execute("channel.set", &json!({"channel": first, "insert": 3})).unwrap();
        s.commit_take(sine(4800), 480, &Take::default()).unwrap();
        let (ch, clip) = (s.project.channels.last().unwrap(), s.project.clips.last().unwrap());
        assert_eq!((ch.name.as_str(), ch.insert, clip.track, clip.start), ("Lead_Vox take 1", 3, 2, 480));
        assert!(dir.join("recordings").join("Lead_Vox take 1.wav").exists());
        // Two mixer tracks under one playlist track: neither is the track's, and the take keeps its own.
        s.execute("channel.set", &json!({"channel": first, "insert": 7})).unwrap();
        s.commit_take(sine(4800), 960, &Take::default()).unwrap();
        assert!(![3, 7].contains(&s.project.channels.last().unwrap().insert));

        // One track at a time; the light goes off the way it went on; a locked track cannot be armed.
        assert_eq!(arm(&mut s, json!({"track": 4})).unwrap()["armed"], 4);
        assert_eq!(arm(&mut s, json!({"track": 2, "on": false})).unwrap()["armed"], 4, "another track's light is not this one's");
        assert_eq!(arm(&mut s, json!({})).unwrap()["armed"], Value::Null);
        s.execute("playlist.track", &json!({"track": 5, "locked": true})).unwrap();
        assert!(arm(&mut s, json!({"track": 5})).unwrap_err().to_string().contains("locked") && arm(&mut s, json!({"track": 9999})).is_err());
        // Locked after it was armed, the track is passed over: the take is kept all the same.
        arm(&mut s, json!({"track": 4})).unwrap();
        s.execute("playlist.track", &json!({"track": 4, "locked": true})).unwrap();
        let out = s.commit_take(sine(4800), 0, &Take::default()).unwrap();
        assert!(out["track"] != 4 && s.project.channels.last().unwrap().name.starts_with("Take "));

        // Monitoring is a switch of the session, off until asked for, and the renderer follows it.
        assert!(!s.monitor_input && s.checked("options.monitorInput") == Some(false) && s.checked("options.punch") == Some(false));
        assert_eq!(s.execute("options.monitorInput", &json!({})).unwrap()["on"], true);
        assert_eq!(s.execute("options.punch", &json!({})).unwrap()["on"], true);
        assert!(s.inspect()["options"]["monitor_input"] == true && s.inspect()["options"]["punch"] == true);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Records a take in a child process that may write no more than `blocks` of 512 bytes to a
    /// file, which stands in for a disk that fills up; what the child said.
    #[cfg(unix)]
    fn take_cut_short(channels: u16, blocks: u32) -> String {
        let exe = std::env::current_exe().unwrap();
        let script = r#"trap '' XFSZ; ulimit -f "$1"; exec "$0" --exact recording::tests::take_on_a_full_disk --ignored --nocapture"#;
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .arg(&exe)
            .arg(blocks.to_string())
            .env("LOOPCRAFT_TAKE_CHANNELS", channels.to_string())
            .env("LOOPCRAFT_TAKE_ROOM", (u64::from(blocks) * 512).to_string())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        text
    }

    /// The disk fills part-way through a take: what reached it before is kept and reads back, in
    /// whole frames, and the file left on disk is a WAV whose header says how long it is.
    #[cfg(unix)]
    #[test]
    fn a_take_cut_short_by_a_full_disk_keeps_what_was_recorded() {
        // (A mebibyte less the header is an odd number of samples: the stereo take ends mid-frame.)
        take_cut_short(1, 2048);
        take_cut_short(2, 2048);
    }

    /// The disk was full before the take's first frame reached it: an empty take, not an error.
    #[cfg(unix)]
    #[test]
    fn a_take_on_a_disk_already_full_reads_back_empty() {
        take_cut_short(2, 0);
    }

    #[test]
    #[ignore = "run by take_cut_short under a file size limit"]
    fn take_on_a_full_disk() {
        let var = |name: &str| std::env::var(name).unwrap().parse::<u64>().unwrap();
        let (channels, room) = (var("LOOPCRAFT_TAKE_CHANNELS") as usize, var("LOOPCRAFT_TAKE_ROOM"));
        let dir = std::env::temp_dir().join(format!("loopcraft-recording-fulldisk-{}", std::process::id()));
        let path = dir.join("take.wav");
        let mut take = TakeFile::new(path.clone(), 600.0);
        take.begin(channels as u16, 48_000);
        // Twenty seconds of a quiet tone, in blocks as an input delivers them.
        let signal: Vec<f32> = (0..48_000 * 20 * channels).map(|i| (i as f32 * 0.05).sin() * 0.25).collect();
        for block in signal.chunks(4800) {
            take.write(block);
        }
        let trouble = take.trouble().map(str::to_string);
        let read = take.read();
        let bytes = std::fs::read(&path).unwrap();
        let frames = take.frames() as usize;
        drop(take);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(trouble.is_some_and(|t| t.contains("What was recorded before that is kept")), "the full disk is reported");
        let audio = read.unwrap_or_else(|e| panic!("the take is lost ({frames} frames): {e}"));
        let whole = (room.saturating_sub(WAV_HEAD) / 4) as usize / channels;
        assert_eq!(frames, whole, "every whole frame that reached the disk is kept, and no more");
        assert!(audio.channels.iter().all(|c| c.len() == frames));
        for (i, s) in signal.iter().take(frames * channels).enumerate() {
            assert_eq!(audio.channels[i % channels][i / channels], *s);
        }
        if frames > 0 {
            let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            assert_eq!(bytes.len(), WAV_HEAD as usize + frames * channels * 4, "no part of a frame is left in the file");
            assert_eq!((word(4), word(40)), (bytes.len() - 8, frames * channels * 4), "the header says how long the take is");
        }
    }
}
