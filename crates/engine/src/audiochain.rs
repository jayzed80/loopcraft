//! What the audio editor keeps while a sample is open: the chain of edits made since it was
//! opened (or last applied), its own undo and redo, the editor's clipboard, and the jobs that take
//! long (an effect over a selection, a folder of files).
//!
//! The chain is a list of operations, each with the audio it leaves behind: undo steps back to
//! the audio of the step before, redo steps on, and nothing is written to disk until the edits are
//! applied ([`crate::audioedit`]). Memory is bounded two ways: the chain keeps at most
//! [`MAX_STEPS`] steps (the oldest folds into the audio the chain starts from), and the audio
//! each step left is kept only while all of it together stays under [`BUDGET`] samples, the
//! newest first. A step whose audio was let go is made again from the nearest kept one before it
//! when an undo needs it: every operation is a pure function of the audio before it, and what
//! cannot be made again (a paste, an effect's render, a stroke of the pencil) carries its own audio.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_mcp::roots::{Access, Roots};
use loopcraft_audio::FxRender;
use loopcraft_audiofile::{WavFormat, encode_wav};
use loopcraft_dsp::AudioBuffer;
use loopcraft_dsp::edit::{self, Edit};
use serde_json::{Value, json};

use crate::audioedit::fits_file;
use crate::jobs::{Job, Output, Progress, Stage};
use crate::{Error, Result};

/// The most steps the chain keeps.
pub const MAX_STEPS: usize = 100;
/// The samples (frames times channels, over all steps) the chain keeps the audio of: 128 MB.
pub const BUDGET: usize = 1 << 25;

/// What one step of the chain does.
#[derive(Clone)]
pub(crate) enum Op {
    /// An edit of `loopcraft_dsp::edit` over the frames `from..to`.
    Edit(Edit, usize, usize),
    /// `audio` in place of the frames `from..to` or, `mix`ed, added in from `from`.
    Paste { from: usize, to: usize, audio: Arc<AudioBuffer>, mix: bool },
}

impl Op {
    pub fn run(&self, buf: &AudioBuffer) -> AudioBuffer {
        match self {
            Op::Edit(e, from, to) => edit::apply(buf, *e, *from, *to),
            Op::Paste { from, to, audio, mix: false } => edit::splice(buf, *from, *to, audio),
            Op::Paste { from, audio, .. } => edit::mix(buf, *from, audio),
        }
    }

    /// Where frame `at` of `before` is once the step has made `after` frames of it: what keeps the
    /// editor's markers and gain envelope on the sound they were put on.
    pub fn moves(&self, at: usize, before: &AudioBuffer, after: usize) -> usize {
        let frames = before.frames();
        let (from, to) = match self {
            Op::Edit(Edit::Trim, from, _) => return at.saturating_sub(*from).min(after),
            Op::Edit(Edit::TrimSilence(db), ..) => return at.saturating_sub(edit::audible(before, *db).0).min(after),
            Op::Edit(Edit::Resample(_), ..) => return (at as f64 * after as f64 / frames.max(1) as f64) as usize,
            Op::Paste { mix: true, .. } => return at.min(after),
            Op::Edit(_, from, to) | Op::Paste { from, to, .. } => (*from, *to),
        };
        // A range replaced by `len` frames: what is before it stays, what is after it moves by the
        // difference, and what is in it is spread over the new length.
        let (from, to) = (from.min(frames), to.min(frames).max(from.min(frames)));
        let len = (after + (to - from)).saturating_sub(frames);
        let moved = if at < from {
            at
        } else if at >= to {
            at - (to - from) + len
        } else {
            from + ((at - from) as f64 * len as f64 / (to - from) as f64) as usize
        };
        moved.min(after)
    }
}

/// The editor's markers and gain envelope (frames and decibels), as they were before a step.
pub(crate) type Marks = (Vec<usize>, Vec<(usize, f32)>);

#[derive(Clone)]
pub(crate) struct Step {
    pub label: String,
    pub op: Op,
    /// Whether it moved audio in time: the sampler's regions no longer mean what they did.
    pub moved: bool,
    /// The markers and envelope before it (after it, while it is undone).
    pub marks: Marks,
    /// The audio it left, while the budget keeps it.
    after: Option<Arc<AudioBuffer>>,
}

/// What applying the edits does to the sampler's regions. Moving the
/// audio invalidates an earlier loop, but a later crossfade sets a new one.
#[derive(Clone, Copy, Default)]
pub(crate) struct Regions {
    pub moved: bool,
    pub looped: Option<(usize, usize)>,
}

impl Regions {
    fn after(mut self, step: &Step) -> Self {
        if step.moved {
            self.moved = true;
            self.looped = None;
        } else if let Op::Edit(Edit::CrossfadeLoop(want), from, to) = step.op {
            self.looped = Some((from + edit::loop_fade(from, to, want), to));
        }
        self
    }
}

/// Once the oldest edit falls out of undo, Revert still needs the original
/// markers and Apply still needs the changes to the sampler's regions.
#[derive(Clone)]
struct Folded {
    markers: Vec<usize>,
    regions: Regions,
}

/// The edits made to one open sample.
#[derive(Clone)]
pub(crate) struct Work {
    /// The channel (by id), the pad and the file the edits are of.
    pub channel: u32,
    pub pad: usize,
    pub file: String,
    /// The audio the chain starts from: the file's, or what the oldest steps folded into.
    base: Arc<AudioBuffer>,
    folded: Option<Folded>,
    pub steps: Vec<Step>,
    /// The steps undone, the next to redo last.
    pub redo: Vec<Step>,
    /// Bumped on every change: a render that started on other audio cannot be placed in this one.
    pub version: u64,
    budget: usize,
    /// [`Editing::most_frames`].
    pub(crate) most_frames: usize,
}

fn size(audio: &AudioBuffer) -> usize {
    audio.frames().saturating_mul(audio.channels.len())
}

/// A version no chain has had: no two chains share one.
fn next_version() -> u64 {
    static VERSIONS: AtomicU64 = AtomicU64::new(1);
    VERSIONS.fetch_add(1, Ordering::Relaxed)
}

impl Work {
    pub fn new(channel: u32, pad: usize, file: String, base: Arc<AudioBuffer>, budget: usize) -> Self {
        Work {
            channel,
            pad,
            file,
            base,
            folded: None,
            steps: Vec::new(),
            redo: Vec::new(),
            version: next_version(),
            budget,
            most_frames: loopcraft_audiofile::MAX_FRAMES,
        }
    }

    /// Revert returns to the opened sample, even when undo can no longer reach it.
    pub fn revert_markers(self) -> Option<Vec<usize>> {
        self.folded.map(|first| first.markers).or_else(|| self.steps.into_iter().next().map(|step| step.marks.0))
    }

    /// Undo can empty the steps without getting back to the opened file.
    pub fn has_edits(&self) -> bool {
        self.folded.is_some() || !self.steps.is_empty()
    }

    pub fn regions(&self) -> Regions {
        let base = self.folded.as_ref().map_or_else(Regions::default, |f| f.regions);
        self.steps.iter().fold(base, Regions::after)
    }

    /// The audio as the edits have left it.
    pub fn current(&self) -> Arc<AudioBuffer> {
        self.after(self.steps.len())
    }

    /// The audio after the first `n` steps: from the nearest audio kept, made again from there.
    fn after(&self, n: usize) -> Arc<AudioBuffer> {
        let kept = (1..=n.min(self.steps.len())).rev().find_map(|k| Some((k, self.steps.get(k - 1)?.after.clone()?)));
        let (k, mut audio) = kept.unwrap_or((0, self.base.clone()));
        for step in self.steps.get(k..n).unwrap_or(&[]) {
            audio = Arc::new(step.op.run(&audio));
        }
        audio
    }

    /// Runs `op` on the audio as it is and keeps it as the next step (the steps undone are gone).
    /// Returns the new audio and whether it moved audio in time; an error, and nothing changed,
    /// when it would leave no audio at all, or more than a file is loaded with again.
    pub fn push(&mut self, label: String, op: Op, marks: Marks) -> Result<(Arc<AudioBuffer>, bool)> {
        let before = self.current();
        let after = op.run(&before);
        if after.frames() == 0 {
            return Err(Error::BadParam("that would leave no audio at all".into()));
        }
        fits_file(&after, self.most_frames)?;
        let moved = after.frames() != before.frames() || matches!(op, Op::Edit(e, ..) if e.changes_length());
        let after = Arc::new(after);
        self.steps.push(Step { label, op, moved, marks, after: Some(after.clone()) });
        self.redo.clear();
        while self.steps.len() > MAX_STEPS {
            let first = self.steps.remove(0);
            if let Some(folded) = &mut self.folded {
                folded.regions = folded.regions.after(&first);
            } else {
                self.folded = Some(Folded { regions: Regions::default().after(&first), markers: first.marks.0 });
            }
            self.base = first.after.unwrap_or_else(|| Arc::new(first.op.run(&self.base)));
        }
        self.settle();
        Ok((after, moved))
    }

    /// Steps back: the step undone, its audio kept for a redo. `None` with nothing to undo.
    pub fn undo(&mut self) -> Option<&mut Step> {
        let step = self.steps.pop()?;
        self.redo.push(step);
        // The audio as it is now is always kept.
        if self.steps.last().is_some_and(|last| last.after.is_none()) {
            let now = self.after(self.steps.len());
            if let Some(last) = self.steps.last_mut() {
                last.after = Some(now);
            }
        }
        self.settle();
        self.redo.last_mut()
    }

    /// Steps on again: the step redone. `None` with nothing to redo.
    pub fn redo(&mut self) -> Option<&mut Step> {
        let mut step = self.redo.pop()?;
        if step.after.is_none() {
            step.after = Some(Arc::new(step.op.run(&self.current())));
        }
        self.steps.push(step);
        self.settle();
        self.steps.last_mut()
    }

    /// Lets go of kept audio, the oldest first, until what is kept fits the budget. The audio as
    /// it is now stays, whatever its size.
    fn settle(&mut self) {
        self.version = next_version();
        let mut total: usize = self.steps.iter().chain(&self.redo).filter_map(|s| s.after.as_deref()).map(size).sum();
        let last = self.steps.len().saturating_sub(1);
        // The undo steps but the last, oldest first; then the redo steps, the furthest first.
        let (older, redo) = (self.steps.iter_mut().take(last), self.redo.iter_mut());
        for step in older.chain(redo) {
            if total <= self.budget {
                break;
            }
            if let Some(audio) = step.after.take() {
                total = total.saturating_sub(size(&audio));
            }
        }
    }

    /// How many steps keep their audio: what the budget is tested by.
    #[cfg(test)]
    pub fn kept(&self) -> usize {
        self.steps.iter().chain(&self.redo).filter(|s| s.after.is_some()).count()
    }
}

/// The audio editor's working state beside the serde view: the open sample's edits and the clipboard.
pub struct Editing {
    /// (Shared, so that what a command found is kept while it runs, for if it fails.)
    pub(crate) work: Option<Arc<Work>>,
    /// What Cut or Copy took, from whichever sample: Paste puts it into any.
    pub(crate) clipboard: Option<Arc<AudioBuffer>>,
    /// [`BUDGET`], but for tests.
    pub(crate) budget: usize,
    /// The most frames an edited sample may have: what a file is loaded with, but for tests.
    pub(crate) most_frames: usize,
}

/// What tells the edits of the audio editor, not applied yet, from any others.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingEdits {
    /// Of the work they are in: no other has it.
    pub(crate) version: u64,
    pub(crate) envelope: Vec<(usize, f32)>,
}

impl Default for Editing {
    fn default() -> Self {
        Editing { work: None, clipboard: None, budget: BUDGET, most_frames: loopcraft_audiofile::MAX_FRAMES }
    }
}

/// An effect chain over a selection, as a job: hands back the processed audio.
pub(crate) struct EffectJob(pub Option<FxRender>);

impl Job for EffectJob {
    fn step(&mut self, frames: usize) -> Result<Option<Output>> {
        if self.0.as_mut().is_some_and(|render| render.step(frames)) {
            return Ok(None);
        }
        Ok(Some(Output { audio: self.0.take().map(FxRender::finish).into_iter().collect(), ..Output::default() }))
    }

    fn progress(&self) -> Progress {
        let (done, total) = self.0.as_ref().map_or((1, 1), |render| (render.rendered(), render.total()));
        Progress { done, total, stage: Stage::Rendering }
    }
}

/// The most files one batch takes on.
pub const MAX_BATCH: usize = 4096;

/// The same edits to every audio file of a folder, each written as a WAV into another folder, a
/// file a step. Cancelled or failed, it takes back what it wrote.
pub(crate) struct BatchJob {
    pub files: Vec<PathBuf>,
    pub out: PathBuf,
    pub edits: Vec<Edit>,
    /// Those of the command: a file in the folder can be a link to elsewhere.
    grants: Option<Roots>,
    done: usize,
    written: Vec<String>,
    skipped: Vec<Value>,
    made_out: bool,
    finished: bool,
}

impl BatchJob {
    pub fn new(files: Vec<PathBuf>, out: PathBuf, edits: Vec<Edit>, grants: Option<Roots>) -> Self {
        BatchJob { files, out, edits, grants, done: 0, written: Vec::new(), skipped: Vec::new(), made_out: false, finished: false }
    }

    /// One file read, edited and written; why not, when it is not.
    fn process(&self, file: &Path) -> std::result::Result<String, String> {
        let ext = file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        crate::granted(self.grants.as_ref(), file, Access::Read).map_err(|e| e.to_string())?;
        let bytes = crate::read_file(file).map_err(|e| e.to_string())?;
        let mut audio = loopcraft_audiofile::decode(bytes, ext.as_deref()).map_err(|e| e.to_string())?;
        for e in &self.edits {
            audio = edit::apply(&audio, *e, 0, usize::MAX);
        }
        if audio.frames() == 0 {
            return Err("nothing of it would be left".into());
        }
        let stem = file.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("audio");
        let name = |n: usize| self.out.join(if n == 1 { format!("{stem}.wav") } else { format!("{stem} {n}.wav") });
        let path = (1..=999).map(name).find(|path| crate::recording::is_free(path)).ok_or("no free file name in the output folder")?;
        if let Err(e) = std::fs::write(&path, encode_wav(&audio, WavFormat::Pcm24)) {
            // A full disk leaves no half-written file behind.
            let _ = std::fs::remove_file(&path);
            return Err(e.to_string());
        }
        Ok(path.to_string_lossy().into_owned())
    }
}

impl Job for BatchJob {
    fn step(&mut self, _: usize) -> Result<Option<Output>> {
        let Some(file) = self.files.get(self.done).cloned() else {
            self.finished = true;
            let value = json!({"out": self.out, "files": self.written, "skipped": self.skipped});
            return Ok(Some(Output { value, ..Output::default() }));
        };
        if !self.out.is_dir() {
            std::fs::create_dir_all(&self.out).map_err(|e| Error::Io(format!("{}: {e}", self.out.display())))?;
            self.made_out = true;
        }
        self.done += 1;
        match self.process(&file) {
            Ok(path) => self.written.push(path),
            Err(why) => self.skipped.push(json!({"file": file, "why": why})),
        }
        Ok(None)
    }

    fn progress(&self) -> Progress {
        Progress { done: self.done, total: self.files.len(), stage: Stage::Processing }
    }
}

impl Drop for BatchJob {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        for path in &self.written {
            let _ = std::fs::remove_file(path);
        }
        // (Only an empty folder goes.)
        if self.made_out {
            let _ = std::fs::remove_dir(&self.out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(frames: usize) -> Arc<AudioBuffer> {
        Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![(0..frames).map(|i| i as f32 / frames as f32 - 0.5).collect(); 2] })
    }

    #[test]
    fn undo_and_redo_walk_the_chain_and_rebuild_what_the_budget_let_go() {
        // Room for the audio of two steps of a thousand stereo frames, no more.
        let mut w = Work::new(1, 0, "x.wav".into(), ramp(1000), 4000);
        let ops = [Op::Edit(Edit::Reverse, 0, 500), Op::Edit(Edit::Gain(-6.0), 100, 900), Op::Edit(Edit::Delete, 0, 100), Op::Edit(Edit::Silence, 50, 60)];
        let mut states = vec![w.current()];
        for (n, op) in ops.iter().enumerate() {
            let (audio, moved) = w.push(format!("step {n}"), op.clone(), Default::default()).unwrap();
            assert_eq!(moved, n == 2);
            states.push(audio);
        }
        assert_eq!((w.steps.len(), w.kept(), w.current().frames()), (4, 2, 900));
        // Back to the start, step by step, the audio each time what it was: made again where it went.
        for n in (0..4).rev() {
            assert_eq!(w.undo().map(|s| s.label.clone()), Some(format!("step {n}")));
            assert_eq!(*w.current(), *states[n], "after undoing step {n}");
            assert!(w.kept() <= 3);
        }
        assert!(w.undo().is_none());
        for n in 0..4 {
            w.redo().unwrap();
            assert_eq!(*w.current(), *states[n + 1]);
        }
        assert!(w.redo().is_none());
        // Something new after an undo: the redo is gone.
        w.undo();
        w.push("other".into(), Op::Edit(Edit::Reverse, 0, 10), Default::default()).unwrap();
        assert!(w.redo.is_empty() && w.redo().is_none());
        // What would leave nothing changes nothing.
        let steps = w.steps.len();
        assert!(w.push("all".into(), Op::Edit(Edit::Trim, 5, 5), Default::default()).is_err());
        assert_eq!(w.steps.len(), steps);
    }

    #[test]
    fn the_chain_keeps_its_newest_steps_and_folds_the_oldest_away() {
        let mut w = Work::new(1, 0, "x.wav".into(), ramp(100), BUDGET);
        for n in 0..MAX_STEPS + 5 {
            w.push(format!("{n}"), Op::Edit(Edit::Gain(if n % 2 == 0 { 1.0 } else { -1.0 }), 0, 100), Default::default()).unwrap();
        }
        let first = w.steps.first().map(|s| s.label.clone());
        assert_eq!((w.steps.len(), first.as_deref()), (MAX_STEPS, Some("5")));
        while w.undo().is_some() {}
        // Five steps up (+1, -1, +1, -1, +1): one decibel louder than the file.
        let gain = w.current().channels[0][10] / ramp(100).channels[0][10];
        assert!((gain - loopcraft_dsp::db_to_gain(1.0)).abs() < 1e-4, "{gain}");
    }

    #[test]
    fn a_folded_loop_survives_until_a_later_edit_moves_the_audio() {
        let mut w = Work::new(1, 0, "x.wav".into(), ramp(100), BUDGET);
        w.push("loop".into(), Op::Edit(Edit::CrossfadeLoop(10), 20, 80), Default::default()).unwrap();
        for _ in 0..MAX_STEPS {
            w.push("reverse".into(), Op::Edit(Edit::Reverse, 0, 100), Default::default()).unwrap();
        }
        while w.undo().is_some() {}
        assert!(w.has_edits() && !w.regions().moved);
        assert_eq!(w.regions().looped, Some((30, 80)));
        w.push("cut".into(), Op::Edit(Edit::Delete, 0, 10), Default::default()).unwrap();
        assert!(w.regions().moved && w.regions().looped.is_none());
        w.undo().unwrap();
        assert_eq!(w.regions().looped, Some((30, 80)));
    }

    #[test]
    fn markers_follow_the_audio_they_were_put_on() {
        let before = ramp(1000);
        let moves = |op: Op, at: usize| {
            let after = op.run(&before).frames();
            op.moves(at, &before, after)
        };
        assert_eq!([100, 300, 800].map(|at| moves(Op::Edit(Edit::Delete, 200, 400), at)), [100, 200, 600]);
        assert_eq!([100, 300, 800].map(|at| moves(Op::Edit(Edit::Trim, 200, 400), at)), [0, 100, 200]);
        assert_eq!([100, 300, 800].map(|at| moves(Op::Edit(Edit::InsertSilence(50), 200, 200), at)), [100, 350, 850]);
        assert_eq!([100, 300, 800].map(|at| moves(Op::Edit(Edit::Stretch(2.0, loopcraft_dsp::Quality::Tonal), 200, 400), at)), [100, 400, 1000]);
        assert_eq!([100, 300, 999].map(|at| moves(Op::Edit(Edit::Resample(16000), 0, 0), at)), [200, 600, 1998]);
        assert_eq!(moves(Op::Edit(Edit::Reverse, 200, 400), 300), 300);
        let clip = Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![vec![0.1; 10]] });
        assert_eq!(moves(Op::Paste { from: 500, to: 500, audio: clip.clone(), mix: false }, 600), 610);
        assert_eq!(moves(Op::Paste { from: 500, to: 500, audio: clip, mix: true }, 600), 600);
    }
}
