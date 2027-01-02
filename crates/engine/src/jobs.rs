//! Render jobs: an export or a bounce as work that can be put down and picked up again, so that a
//! long song never holds the interface. A [`RenderJob`] owns what it renders (its own copy of the
//! project, the sample bank, where the files go) and is advanced a slice at a time until it has
//! written them. A command runs its job to the end before it answers, as it always did; with
//! `"background": true` it answers at once with the job's id and the session carries the job on:
//! on a worker thread, or a slice per [`Session::poll_jobs`] where there are no threads (the web).
//! Either way the job makes the same blocks in the same order, so the files are the same to the byte.
//!
//! A file is written under a temporary name beside its place and renamed when the whole job is
//! done: a job that is cancelled or fails leaves nothing behind.

use std::collections::VecDeque;
use std::fmt;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use craft_mcp::roots::Roots;
use loopcraft_audio::hosted::Place;
use loopcraft_audio::{Offline, PlayMode, SampleBank};
use loopcraft_dsp::AudioBuffer;
use loopcraft_project::{ClipSource, Plugin, Project};
use serde::Serialize;
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, no_history};
use crate::package::{Channels, Format, RenderOptions, Split};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    no_history(cmd("job.list", "List render jobs", "", "", "", |s, _| Ok(json!({"jobs": s.jobs(), "finished": &s.jobs.finished})))),
    no_history(cmd("job.cancel", "Cancel render job", "", "", "id? (every job when omitted)", |s, p| {
        let id = p.get("id").filter(|v| !v.is_null()).map(|v| v.as_u64().ok_or_else(|| Error::BadParam(format!("'id' is a job's id, not {v}"))));
        s.cancel_jobs(id.transpose()?)
    })),
];

/// Frames a job renders before it looks up: how often a worker reports and can be cancelled, and
/// what one frame of an interface without threads spends on its jobs (a third of a second of sound).
pub const SLICE: usize = 1 << 14;

/// The most jobs that run at once: each holds a copy of the project and the audio it has rendered.
const MAX_JOBS: usize = 8;

/// The jobs that have ended which `job.list` still tells of.
const KEPT: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Rendering,
    Encoding(Format),
    Writing,
    /// Working through files one by one.
    Processing,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stage::Rendering => f.write_str("Rendering"),
            Stage::Encoding(format) => write!(f, "Encoding {}", json!(format).as_str().unwrap_or_default().to_uppercase()),
            Stage::Writing => f.write_str("Writing"),
            Stage::Processing => f.write_str("Processing"),
        }
    }
}

/// Work that runs as a job: a render of the project ([`RenderJob`]), or something else that takes
/// long (an effect over the audio editor's selection, a folder of files), advanced and told of
/// the same way.
pub trait Job: Send {
    /// Does the next piece of the work, some `frames` of it or one file. `Some` when it is done.
    fn step(&mut self, frames: usize) -> Result<Option<Output>>;

    fn progress(&self) -> Progress;

    /// The job from here to its end.
    fn run(mut self) -> Result<Output>
    where
        Self: Sized,
    {
        loop {
            if let Some(out) = self.step(usize::MAX)? {
                return Ok(out);
            }
        }
    }
}

/// How far a job is: frames rendered of the frames it expects to render, and what it is at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub stage: Stage,
}

impl Progress {
    /// 0 to 1. It never goes back, and is 1 once everything is rendered.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 1.0 } else { (self.done as f64 / self.total as f64).min(1.0) as f32 }
    }
}

/// What a finished job hands back: the result of its command, and for a render that is not
/// written by the job itself (a bounce, which the session places) the audio of each part.
#[derive(Debug, Default)]
pub struct Output {
    pub value: Value,
    pub audio: Vec<AudioBuffer>,
    /// For mixer recordings, [`crate::bytes_print`] of the file written for each of `audio`.
    pub(crate) prints: Vec<Option<(u64, u64)>>,
    pub(crate) recordings: Option<Recordings>,
}

/// Encoded mixer outputs owned by the job until placement succeeds.
#[derive(Debug)]
pub(crate) struct Recordings {
    paths: Vec<(String, String)>,
    folder: Option<String>,
}

impl Recordings {
    /// Reserve each destination before renaming, including when two jobs chose the same name.
    fn publish(&mut self) -> Result<()> {
        for (owned, target) in &mut self.paths {
            let target = std::path::Path::new(target);
            let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("Untitled");
            let mut named = false;
            for n in 1..=10_000 {
                let file = target.with_file_name(if n == 1 { format!("{stem}.wav") } else { format!("{stem} {n}.wav") });
                let path = file.to_string_lossy();
                match std::fs::File::create_new(&file) {
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    result => drop(result.map_err(io(&path))?),
                }
                if let Err(e) = std::fs::rename(&*owned, &file) {
                    let _ = std::fs::remove_file(&file);
                    return Err(io(&path)(e));
                }
                *owned = path.into_owned();
                named = true;
                break;
            }
            if !named {
                return Err(Error::Io(format!("{}: no free file name", target.display())));
            }
        }
        Ok(())
    }

    pub fn files(&self) -> impl Iterator<Item = &String> {
        self.paths.iter().map(|(path, _)| path)
    }

    pub fn keep(mut self) {
        self.paths.clear();
        self.folder = None;
    }
}

impl Drop for Recordings {
    fn drop(&mut self) {
        for (path, _) in &self.paths {
            let _ = std::fs::remove_file(path);
        }
        if let Some(folder) = &self.folder {
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// One file and the channel, insert output or playlist lane it renders.
#[derive(Default)]
pub(crate) struct Part {
    pub file: String,
    pub solo: Option<Vec<usize>>,
    pub lane: Option<usize>,
    pub insert: Option<usize>,
}

/// What a job renders, of which project.
pub(crate) struct Source {
    pub project: Project,
    pub bank: Arc<SampleBank>,
    pub sample_rate: u32,
    pub mode: PlayMode,
    /// `None` renders the whole as [`loopcraft_audio::render_offline`] does, `Some` a span as
    /// [`loopcraft_audio::render_span`] does.
    pub span: Option<Option<(u32, u32)>>,
    /// The longest tail, in seconds.
    pub tail: f32,
    /// How long the range is, in seconds, before any tail: what progress is measured against.
    pub seconds: f64,
}

struct RecordingOptions {
    place: bool,
    /// Frames available for the active render after accounting for buffers kept for placement.
    remaining_frames: usize,
}

/// An export or a bounce in progress. Dropped before it has finished, it removes what it wrote.
pub struct RenderJob {
    source: Source,
    /// How each part is shaped and written; `None` hands the audio itself back.
    write: Option<RenderOptions>,
    parts: VecDeque<Part>,
    /// The folder the parts of a split export go into.
    folder: Option<String>,
    /// The frames of the part rendered last at which song playback reached a playlist marker: the
    /// cue points of its WAV file ([`RenderOptions::markers`]).
    cues: Vec<usize>,
    made_folder: bool,
    /// Mixer recordings stage every file, retaining audio only for requested placement.
    recording_options: Option<RecordingOptions>,
    /// (parts in all, parts rendered, frames a part is expected to have)
    count: (usize, usize, usize),
    rendering: Option<(Offline, String)>,
    /// A part that is rendered and shaped, to be encoded and written next.
    rendered: Option<(AudioBuffer, String)>,
    /// Written under the first name, to be given the second.
    temps: Vec<(String, String)>,
    stage: Stage,
    files: Vec<String>,
    /// The installed plugins that did not load where a part would have heard them, each place
    /// once, with why: what the result warns of.
    unloaded: Vec<(Place, String)>,
    out: Output,
}

fn io(path: &str) -> impl Fn(std::io::Error) -> Error + '_ {
    move |e| Error::Io(format!("{path}: {e}"))
}

/// Makes the file that `file` is written to before it gets its name, `<file>.<n>.tmp`. It is always a
/// new one: what is there already, whoever made it and whenever, is left alone and the next `n` taken.
fn staging_file(file: &str) -> std::io::Result<(std::fs::File, String)> {
    // A name of its own: two jobs may be writing to one place.
    static TEMPS: AtomicU64 = AtomicU64::new(0);
    let mut tries = 0;
    loop {
        let temp = format!("{file}.{}.tmp", TEMPS.fetch_add(1, Ordering::Relaxed));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 10_000 => tries += 1,
            made => return made.map(|made| (made, temp)),
        }
    }
}

/// Writes `bytes` beside `file` and renames them over that name, as a job does: a link there is
/// replaced, not written through.
pub(crate) fn replace_name(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let (mut staged, temp) = staging_file(&file.to_string_lossy())?;
    let written = staged.write_all(bytes);
    drop(staged);
    let renamed = written.and_then(|()| std::fs::rename(&temp, file));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

impl RenderJob {
    /// A job that writes each of `parts` as `write` says (into `folder`, when they are the files of a split export).
    pub(crate) fn export(s: &Session, source: Source, write: RenderOptions, parts: Vec<Part>, folder: Option<String>) -> Result<Self> {
        Self::new(s, source, Some(write), parts, folder)
    }

    /// A job that hands back the audio as rendered.
    pub(crate) fn audio(s: &Session, source: Source) -> Result<Self> {
        Self::new(s, source, None, vec![Part::default()], None)
    }

    pub(crate) fn recordings(s: &Session, source: Source, options: RenderOptions, parts: Vec<Part>, folder: String, place: bool) -> Result<Self> {
        let mut job = Self::export(s, source, options, parts, Some(folder))?;
        job.recording_options = Some(RecordingOptions { place, remaining_frames: s.render_limit });
        Ok(job)
    }

    /// A render loads a copy of its own of each installed plugin: an error where a command may not.
    fn new(s: &Session, source: Source, write: Option<RenderOptions>, parts: Vec<Part>, folder: Option<String>) -> Result<Self> {
        s.may_load(source.project.plugins())?;
        let expected = ((source.seconds.max(0.0) + f64::from(source.tail.max(0.0))) * f64::from(source.sample_rate)) as usize + 1;
        Ok(RenderJob {
            count: (parts.len(), 0, expected),
            source,
            write,
            parts: parts.into(),
            folder,
            cues: Vec::new(),
            made_folder: false,
            recording_options: None,
            rendering: None,
            rendered: None,
            temps: Vec::new(),
            stage: Stage::Rendering,
            files: Vec::new(),
            unloaded: Vec::new(),
            out: Output::default(),
        })
    }

    pub fn progress(&self) -> Progress {
        let (parts, rendered, expected) = self.count;
        let current = self.rendering.as_ref().map_or(0, |(render, _)| render.rendered().min(expected));
        Progress { done: rendered * expected + current, total: parts * expected, stage: self.stage }
    }

    fn start(&self, part: &Part) -> Offline {
        let Source { project, bank, sample_rate, mode, span, tail, .. } = &self.source;
        let mut project = project.clone();
        // Mute and solo so that only the stem's channels sound: effects and levels are as heard.
        if let Some(sounding) = &part.solo {
            // The channels the stem's channels play through their layers (none the user muted, as in
            // playback) sound too, but only for them: their own notes and clips are in their own files.
            let mut layered = Vec::new();
            let mut pending = sounding.clone();
            while let Some(i) = pending.pop() {
                for id in project.channels.get(i).map_or(&[][..], |c| &c.settings.layer[..]) {
                    if let Some(child) = project.channels.iter().position(|c| c.id == *id && !c.muted)
                        && !sounding.contains(&child)
                        && !layered.contains(&child)
                    {
                        layered.push(child);
                        pending.push(child);
                    }
                }
            }
            for (i, channel) in project.channels.iter_mut().enumerate() {
                (channel.muted, channel.solo) = (!sounding.contains(&i) && !layered.contains(&i), false);
            }
            let ids: Vec<u32> = layered.iter().filter_map(|i| project.channels.get(*i)).map(|c| c.id).collect();
            // Muted, not removed: a pattern's length counts its muted notes, so the stem is as long as the mix.
            for (_, notes) in project.patterns.iter_mut().flat_map(|p| &mut p.notes).filter(|(id, _)| ids.contains(id)) {
                notes.iter_mut().for_each(|n| n.muted = true);
            }
            for clip in project.clips.iter_mut().filter(|c| matches!(c.source, ClipSource::Audio { channel } if ids.contains(&channel))) {
                clip.muted = true;
            }
        }
        // Only the lane's clips sound; automation clips on every lane go on moving what they move.
        if let Some(lane) = part.lane {
            for clip in project.clips.iter_mut().filter(|c| c.track != lane && !matches!(c.source, ClipSource::Automation { .. })) {
                clip.muted = true;
            }
        }
        if part.insert.unwrap_or(0) == 0
            && self.write.is_some_and(|o| !o.master_fx)
            && let Some(master) = project.mixer.first_mut()
        {
            master.effects.clear();
        }
        let (project, bank) = (Arc::new(project), bank.clone());
        let mut render = match (*span, part.insert) {
            (Some(span), Some(insert)) => Offline::span_output(project, bank, *sample_rate, *mode, span, *tail, insert),
            (Some(span), None) => Offline::span(project, bank, *sample_rate, *mode, span, *tail),
            (None, _) => Offline::whole(project, bank, *sample_rate, *mode, *tail),
        };
        if *mode == PlayMode::Song && self.write.is_some_and(|o| o.markers && o.format == Format::Wav) {
            render.keep_cues();
        }
        render
    }

    /// The folder of a split export is there from the first file on, and when nothing sounded too.
    fn make_folder(&mut self) -> Result<()> {
        if let Some(folder) = self.folder.as_deref().filter(|folder| !std::path::Path::new(folder).is_dir()) {
            std::fs::create_dir_all(folder).map_err(io(folder))?;
            self.made_folder = true;
        }
        Ok(())
    }

    /// Does the next piece of the work: at most some `frames` of rendering, or the encoding of one
    /// file, or the last step that gives the files their names. `Some` when the job is done.
    pub fn step(&mut self, frames: usize) -> Result<Option<Output>> {
        if let Some(((audio, file), o)) = self.rendered.take().zip(self.write) {
            self.make_folder()?;
            let bytes = if let Some(options) = &self.recording_options {
                let bytes = loopcraft_audiofile::try_encode_wav(&audio, loopcraft_audiofile::WavFormat::Pcm24).map_err(|e| Error::Io(e.to_string()))?;
                if options.place {
                    self.out.audio.push(audio);
                    self.out.prints.push(crate::bytes_print(&bytes));
                }
                bytes
            } else {
                o.encode(audio, &self.cues)?
            };
            let (mut staged, temp) = staging_file(&file).map_err(io(&file))?;
            self.temps.push((temp, file.clone()));
            staged.write_all(&bytes).map_err(io(&file))?;
            drop(staged);
            self.files.push(file);
            return Ok(None);
        }
        let Some((render, _)) = &mut self.rendering else {
            match self.parts.pop_front() {
                Some(part) => (self.stage, self.rendering) = (Stage::Rendering, Some((self.start(&part), part.file))),
                None if self.stage != Stage::Writing && !self.temps.is_empty() => self.stage = Stage::Writing,
                None => return self.finish().map(Some),
            }
            return Ok(None);
        };
        let frames = self.recording_options.as_ref().map_or(frames, |o| frames.min(o.remaining_frames.saturating_sub(render.rendered()).saturating_add(1)));
        let more = render.step(frames);
        if let Some(options) = &mut self.recording_options {
            if render.rendered() > options.remaining_frames {
                return Err(Error::BadParam("mixer tracks exceed the render frame limit: render a shorter song or fewer tracks".into()));
            }
            if !more && options.place {
                options.remaining_frames -= render.rendered();
            }
        }
        if more {
            return Ok(None);
        }
        let Some((render, file)) = self.rendering.take() else { return Ok(None) };
        self.count.1 += 1;
        let cues = render.cues();
        for (place, why) in render.unloaded() {
            if !self.unloaded.iter().any(|(was, _)| *was == place) {
                self.unloaded.push((place, why.to_string()));
            }
        }
        let (audio, body) = render.finish();
        let Some(o) = self.write else {
            self.out.audio.push(audio);
            return Ok(None);
        };
        // A stem is heard when its stereo render is: the one side a file keeps may be silent.
        let heard = audio.peak();
        let audio = o.shape(audio, body);
        // A marker where the file has ended (the end of a range cut there) has no place in it.
        self.cues = cues.into_iter().filter(|frame| *frame < audio.frames()).collect();
        let (frames, peak) = (audio.frames(), audio.peak());
        let quiet = |peak: f32| peak == 0.0 || (o.split != Split::Lanes && peak < 1e-5);
        if self.recording_options.is_some() && quiet(peak) {
            return Err(Error::BadParam(format!("mixer track output '{file}' is silent in the song: there is nothing to render")));
        }
        if o.split == Split::Single {
            self.out.value = json!({"path": file, "frames": frames, "seconds": frames as f64 / f64::from(o.sample_rate), "peak": peak});
        } else if quiet(peak) && (o.channels == Channels::Stereo || quiet(heard)) {
            // What is silent in the mix gets no file.
            return Ok(None);
        }
        (self.stage, self.rendered) = (Stage::Encoding(o.format), Some((audio, file)));
        Ok(None)
    }

    fn finish(&mut self) -> Result<Output> {
        if self.recording_options.is_some() {
            let mut recordings = Recordings { paths: std::mem::take(&mut self.temps), folder: self.folder.take().filter(|_| self.made_folder) };
            recordings.publish()?;
            self.out.recordings = Some(recordings);
        } else {
            self.make_folder()?;
            // A folder in place of a stem doesn't stop us staging beside it. Check the whole
            // set before replacing an earlier stem. Like rename, look at the name itself.
            if self.temps.len() > 1 {
                for (_, file) in &self.temps {
                    match std::fs::symlink_metadata(file) {
                        Ok(meta) if meta.is_dir() => return Err(Error::Io(format!("{file}: a folder is in the way of this stem"))),
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(file)(e)),
                        _ => {}
                    }
                }
            }
            // Nothing is renamed that would leave a half-made set behind on a cancel: this is the last step.
            while let Some((temp, file)) = self.temps.first() {
                std::fs::rename(temp, file).map_err(io(file))?;
                self.temps.remove(0);
            }
            self.made_folder = false;
            if self.folder.is_some() {
                self.out.value = json!({"files": self.files});
            }
        }
        if self.write.is_some() {
            self.unloaded.sort_by_key(|(place, _)| *place);
            self.out.value["warnings"] = json!(unloaded(&self.source.project, &self.unloaded));
        }
        Ok(std::mem::take(&mut self.out))
    }
}

/// What each installed plugin a render missed costs it, in words, by its place in `project` and
/// why it did not load: an instrument leaves its channel silent, an effect passes the sound
/// through. The renderer says which it missed ([`Offline::unloaded`]): only what it would have
/// heard, so a channel with no notes in the range, a track that does not reach the output and an
/// effect switched off (by automation too) are not mentioned.
fn unloaded(project: &Project, missed: &[(Place, String)]) -> Vec<String> {
    let name = |plugin: &Plugin| plugin.hosted.as_deref().map(|h| format!("{} ({})", h.name, h.format.label()));
    let said = |(place, why): &(Place, String)| match *place {
        Place::Channel(ch) => {
            let channel = project.channels.get(ch)?;
            Some(format!("channel \"{}\": {} is not loaded, so the channel is silent in this render ({why})", channel.name, name(&channel.plugin)?))
        }
        Place::Effect { insert, slot } => {
            let track = project.mixer.get(insert)?;
            let plugin = &track.effects.get(slot)?.plugin;
            let track = match (track.name.is_empty(), insert) {
                (false, _) => track.name.clone(),
                (true, 0) => "Master".into(),
                (true, _) => format!("Insert {insert}"),
            };
            // The slot tells two copies of one plugin on a track apart.
            Some(format!("mixer track \"{track}\", slot {}: {} is not loaded, so the sound passes through it unchanged ({why})", slot + 1, name(plugin)?))
        }
    };
    missed.iter().filter_map(said).collect()
}

impl Job for RenderJob {
    fn step(&mut self, frames: usize) -> Result<Option<Output>> {
        RenderJob::step(self, frames)
    }

    fn progress(&self) -> Progress {
        RenderJob::progress(self)
    }
}

impl Drop for RenderJob {
    fn drop(&mut self) {
        for (temp, _) in &self.temps {
            let _ = std::fs::remove_file(temp);
        }
        // (Only an empty folder goes.)
        if let Some(folder) = self.folder.as_ref().filter(|_| self.made_folder) {
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// What a job and the session share: how far it is and what came of it, and the word to stop.
#[derive(Default)]
struct Shared {
    state: Mutex<(Progress, Option<Result<Output>>)>,
    cancel: AtomicBool,
}

/// One slice of `job`, told to `shared`. Whether there is more to do.
fn advance(job: &mut dyn Job, shared: &Shared) -> bool {
    let step = job.step(SLICE);
    let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
    state.0 = job.progress();
    state.1 = step.transpose();
    state.1.is_none()
}

struct Running {
    id: u64,
    label: String,
    /// The command that places what the job rendered, and its parameters.
    then: Option<(&'static str, Value)>,
    /// The read and write roots the job was started under: they hold for that command too.
    grants: Option<Roots>,
    shared: Arc<Shared>,
    /// The job itself, where no thread has it.
    local: Option<Box<dyn Job>>,
    thread: Option<JoinHandle<()>>,
}

/// A job as `inspect` and `job.list` show it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct JobInfo {
    pub id: u64,
    pub label: String,
    /// 0 to 1.
    pub progress: f32,
    pub stage: String,
    pub cancellable: bool,
}

/// A job that has ended: what its command answers, or why it failed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finished {
    pub id: u64,
    pub label: String,
    pub result: std::result::Result<Value, String>,
}

/// The session's background jobs.
#[derive(Default)]
pub struct Jobs {
    last_id: u64,
    running: Vec<Running>,
    /// The last jobs that ended, oldest first.
    pub finished: Vec<Finished>,
    /// How many have ended in all: a host that tells of each keeps count against it.
    pub ended: u64,
    /// The audio of the job whose command is being run to place it.
    ready: Option<(u64, Output)>,
    /// Jobs are advanced by [`Session::poll_jobs`] alone, a slice a call, also where there are
    /// threads: what a test or a scripted run wants, where a frame is the only clock.
    pub sliced: bool,
    /// Workers told to stop that may still be at it.
    stopping: Vec<JoinHandle<()>>,
}

impl Jobs {
    /// Whether a job is running.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }
}

impl Drop for Jobs {
    /// A session that ends takes its jobs with it, and waits for them to have tidied up.
    fn drop(&mut self) {
        for job in &self.running {
            job.shared.cancel.store(true, Ordering::Relaxed);
        }
        for thread in self.running.drain(..).filter_map(|job| job.thread).chain(self.stopping.drain(..)) {
            let _ = thread.join();
        }
    }
}

/// Runs a rendering command's job: to its end, or with `"background": true` in `p` only started
/// (the output's value is then `{"job": id, "label": …}`, and there is no audio yet). `then` names
/// the command itself when it has the session place the audio: it is run again with the job's id
/// as `"job"` once the audio is there, and this call hands it over.
pub(crate) fn run<J: Job + 'static>(
    s: &mut Session,
    p: &Value,
    label: String,
    then: Option<&'static str>,
    job: impl FnOnce(&Session) -> Result<J>,
) -> Result<Output> {
    if let Some(id) = p.get("job").and_then(Value::as_u64) {
        return s
            .jobs
            .ready
            .take_if(|(ready, _)| *ready == id)
            .map(|(_, out)| out)
            .ok_or_else(|| Error::BadParam(format!("job {id} has no audio waiting to be placed")));
    }
    let background = flag(p, "background")? == Some(true);
    if background && s.jobs.running.len() >= MAX_JOBS {
        return Err(Error::BadParam(format!("{MAX_JOBS} renders are running already: wait for one to end, or cancel one (job.cancel)")));
    }
    let job = job(s)?;
    if !background {
        return job.run();
    }
    s.jobs.last_id += 1;
    let id = s.jobs.last_id;
    let shared = Arc::new(Shared { state: Mutex::new((job.progress(), None)), cancel: AtomicBool::new(false) });
    // The job waits where both can reach it: the worker takes it, or the session does when there is none.
    let slot: Arc<Mutex<Option<Box<dyn Job>>>> = Arc::new(Mutex::new(Some(Box::new(job))));
    let take = |slot: &Mutex<Option<Box<dyn Job>>>| slot.lock().unwrap_or_else(PoisonError::into_inner).take();
    let (theirs, told) = (slot.clone(), shared.clone());
    let work = move || {
        let mut job = take(&theirs);
        while let Some(job) = job.as_mut().filter(|_| !told.cancel.load(Ordering::Relaxed)) {
            if !advance(job.as_mut(), &told) {
                break;
            }
        }
    };
    let thread = if s.jobs.sliced { None } else { std::thread::Builder::new().name("render".into()).spawn(work).ok() };
    let local = if thread.is_none() { take(&slot) } else { None };
    let mut params = p.clone();
    params["job"] = json!(id);
    let (then, grants) = (then.map(|command| (command, params)), s.grants().cloned());
    s.jobs.running.push(Running { id, label: label.clone(), then, grants, shared, local, thread });
    Ok(Output { value: json!({"job": id, "label": label}), ..Output::default() })
}

impl Session {
    /// The jobs that are running.
    pub fn jobs(&self) -> Vec<JobInfo> {
        let info = |job: &Running| {
            let progress = job.shared.state.lock().unwrap_or_else(PoisonError::into_inner).0;
            JobInfo { id: job.id, label: job.label.clone(), progress: progress.fraction(), stage: progress.stage.to_string(), cancellable: true }
        };
        self.jobs.running.iter().map(info).collect()
    }

    /// Carries the background jobs on: advances those no thread has by a slice, and for each that
    /// has ended places what it rendered and files its result under [`Jobs::finished`]. A host
    /// calls this once a frame; the control protocol calls it before every request.
    pub fn poll_jobs(&mut self) {
        self.advance_jobs(SLICE);
    }

    /// As [`Session::poll_jobs`], with the jobs no thread has advanced by some `frames`.
    pub fn advance_jobs(&mut self, frames: usize) {
        let mut ended = Vec::new();
        for job in &mut self.jobs.running {
            let slices = frames.div_ceil(SLICE).max(1);
            if (0..slices).any(|_| !job.local.as_mut().is_some_and(|local| advance(local.as_mut(), &job.shared))) {
                job.local = None;
            }
            if let Some(result) = job.shared.state.lock().unwrap_or_else(PoisonError::into_inner).1.take() {
                ended.push((job.id, result));
            }
        }
        for (id, result) in ended {
            let Some(at) = self.jobs.running.iter().position(|job| job.id == id) else { continue };
            let job = self.jobs.running.remove(at);
            let result = match (result, job.then) {
                (Ok(out), Some((command, params))) if !out.audio.is_empty() || out.recordings.is_some() => {
                    self.jobs.ready = Some((id, out));
                    let placed = self.held_to(job.grants, |s| s.execute(command, &params));
                    self.jobs.ready = None;
                    placed
                }
                (result, _) => result.map(|out| out.value),
            };
            self.jobs.finished.push(Finished { id, label: job.label, result: result.map_err(|e| e.to_string()) });
            self.jobs.ended += 1;
            let surplus = self.jobs.finished.len().saturating_sub(KEPT);
            self.jobs.finished.drain(..surplus);
        }
    }

    /// Stops job `id`, or every job: what it has written goes, and the project is left alone.
    pub fn cancel_jobs(&mut self, id: Option<u64>) -> Result<Value> {
        let jobs = &mut self.jobs;
        let (stopped, running): (Vec<_>, Vec<_>) = std::mem::take(&mut jobs.running).into_iter().partition(|job| id.is_none_or(|id| job.id == id));
        jobs.running = running;
        if let (Some(id), true) = (id, stopped.is_empty()) {
            return Err(Error::NotFound(format!("job {id} (it may have finished: see job.list)")));
        }
        let ids: Vec<u64> = stopped.iter().map(|job| job.id).collect();
        for job in stopped {
            // A job the session has is dropped here and now; a worker drops its own on its next slice.
            job.shared.cancel.store(true, Ordering::Relaxed);
            jobs.stopping.retain(|thread| !thread.is_finished());
            jobs.stopping.extend(job.thread);
        }
        Ok(json!({"cancelled": ids}))
    }

    /// Stops the jobs that would change the project when they end: it is about to be another one.
    pub(crate) fn cancel_placing_jobs(&mut self) {
        for id in self.jobs.running.iter().filter(|job| job.then.is_some()).map(|job| job.id).collect::<Vec<_>>() {
            let _ = self.cancel_jobs(Some(id));
        }
    }
}
