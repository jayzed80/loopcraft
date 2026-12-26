//! The offline render as something that can be put down and picked up again: [`Offline`] makes the
//! same blocks in the same order as one uninterrupted render, so a render done a slice at a time
//! (on a worker, or between the frames of an interface that has no threads) is the same to the bit.

use std::sync::Arc;

use loopcraft_dsp::AudioBuffer;
use loopcraft_project::{EffectSlot, Project, Tick};

use crate::fx::{FxChain, latency};
use crate::hosted::Place;
use crate::more::Song;
use crate::{Hosts, Impulses, MAX_RENDER_FRAMES, PlayMode, Renderer, SampleBank, Unloaded};

const BLOCK: usize = 1024;

/// A tail block quieter than this throughout ends the tail: 100 dB under full scale.
const QUIET: f32 = 1e-5;

/// An effect chain run over a buffer offline, as the mixer runs the effects of an insert (the
/// same `FxChain`): what the audio editor applies to a selection. Like [`Offline`], it can be
/// put down and picked up again, a block at a time.
pub struct FxRender {
    slots: Vec<EffectSlot>,
    chain: FxChain,
    impulses: Impulses,
    hosts: Hosts,
    input: AudioBuffer,
    /// The sound so far, per side.
    out: [Vec<f32>; 2],
    /// Frames fed so far, input and tail.
    fed: usize,
    /// Frames still to cut from the start: what the chain is late by.
    late: usize,
    /// The frames to feed in all: the input, what the chain is late by and the longest tail.
    total: usize,
    tempo: f32,
    done: bool,
}

impl FxRender {
    /// `slots` over `input` (stereo, a mono input on both sides), the song standing still at
    /// `tempo` (what tempo-synced effects go by), then up to `tail_secs` of what rings on after it.
    /// `bank` holds the files the effects play (a convolution reverb's impulse response).
    pub fn new(slots: Vec<EffectSlot>, input: AudioBuffer, tail_secs: f32, tempo: f32, bank: &SampleBank) -> Self {
        let sr = input.sample_rate.max(1) as f32;
        let mut project = Project::default();
        if let Some(insert) = project.mixer.first_mut() {
            insert.effects = slots.clone();
        }
        let hosts = Hosts::build(&project, sr, &Hosts::default());
        let late: usize = slots.iter().map(|slot| latency(slot, sr, &hosts)).sum();
        let tail = (tail_secs.clamp(0.0, 60.0) * sr) as usize;
        FxRender {
            chain: FxChain::new(&slots, sr),
            impulses: Impulses::build(&project, bank, sr, &Impulses::default()),
            hosts,
            total: input.frames().saturating_add(late).saturating_add(tail).min(MAX_RENDER_FRAMES),
            slots,
            input,
            out: [Vec::new(), Vec::new()],
            fed: 0,
            late,
            tempo: if tempo.is_finite() { tempo.clamp(10.0, 999.0) } else { 120.0 },
            done: false,
        }
    }

    /// The frames it renders at most, and those rendered so far: how far along it is.
    pub fn total(&self) -> usize {
        self.total
    }

    pub fn rendered(&self) -> usize {
        self.fed
    }

    /// Renders on for some `frames` (whole blocks). Whether there is more to render.
    pub fn step(&mut self, frames: usize) -> bool {
        let until = self.fed.saturating_add(frames);
        let sr = self.input.sample_rate.max(1) as f32;
        let key = [vec![0.0; BLOCK], vec![0.0; BLOCK]];
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        while !self.done && self.fed < until {
            let n = BLOCK.min(self.total - self.fed);
            let side = |c: usize, i: usize| self.input.channels.get(c.min(self.input.channels.len().saturating_sub(1))).and_then(|c| c.get(i)).copied();
            for (i, (l, r)) in l.iter_mut().zip(r.iter_mut()).take(n).enumerate() {
                (*l, *r) = (side(0, self.fed + i).unwrap_or(0.0), side(1, self.fed + i).unwrap_or(0.0));
            }
            let (l, r) = (&mut l[..n], &mut r[..n]);
            // The song's clock stands still, but nothing is stopped: a Lo-Fi's tape runs ([`Song::stopped`]).
            self.chain.process_at(&self.slots, l, r, &key, &self.impulses, &self.hosts, &crate::hosted::Sent::NONE, &[], sr, self.tempo, Song::default());
            let cut = self.late.min(n);
            self.late -= cut;
            for (side, block) in self.out.iter_mut().zip([&*l, &*r]) {
                side.extend(block.iter().skip(cut).map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }));
            }
            self.fed += n;
            let ringing = self.fed <= self.input.frames() || l.iter().chain(r.iter()).any(|s| s.abs() > QUIET);
            self.done = self.fed >= self.total || n == 0 || !ringing;
        }
        !self.done
    }

    /// The sound: as many channels as the input had (a mono input comes back as the mean of the
    /// two sides), as long as it was and what rang on after it.
    pub fn finish(self) -> AudioBuffer {
        let [mut l, mut r] = self.out;
        // The tail goes as far as something is heard in it.
        let heard = l.iter().zip(&r).rposition(|(a, b)| a.abs().max(b.abs()) > QUIET).map_or(0, |last| last + 1);
        let len = heard.max(self.input.frames()).min(l.len());
        l.truncate(len);
        r.truncate(len);
        let channels = match self.input.channels.len() {
            0 => Vec::new(),
            1 => vec![l.iter().zip(&r).map(|(a, b)| (a + b) / 2.0).collect()],
            _ => vec![l, r],
        };
        AudioBuffer { sample_rate: self.input.sample_rate, channels }
    }

    /// The render from here to its end.
    pub fn run(mut self) -> AudioBuffer {
        while self.step(usize::MAX) {}
        self.finish()
    }
}

enum Phase {
    /// Whole blocks until the song has stopped itself, what the mix is late by and the tail
    /// ([`crate::render_offline`]).
    Whole {
        held: usize,
        tail: usize,
    },
    /// The span, in blocks that end on its end ([`crate::render_span`]).
    Body,
    /// What the mix is late by, then the tail, of a span.
    Held(usize),
    Tail(usize),
    Done,
}

/// An offline render in progress.
pub struct Offline {
    r: Renderer,
    out: AudioBuffer,
    /// Frames still to cut from the start: the mix is late by what its effects look ahead, so the
    /// song begins where it does without them, and that much more is rendered once it has ended.
    late: usize,
    /// How many frames are the span itself.
    body: usize,
    /// The longest tail, in frames.
    tail: usize,
    phase: Phase,
}

impl Offline {
    fn new(project: Arc<Project>, bank: Arc<SampleBank>, sample_rate: u32, mode: PlayMode, max_tail_secs: f32) -> Self {
        let mut r = Renderer::new(project, bank, sample_rate as f32);
        r.mode = mode;
        r.looping = false;
        r.unloaded = Some(Unloaded::default());
        let tail = (max_tail_secs.max(0.0) * sample_rate as f32) as usize;
        Offline { late: r.latency(), r, out: AudioBuffer { sample_rate, channels: vec![Vec::new(), Vec::new()] }, body: 0, tail, phase: Phase::Body }
    }

    /// A pattern or the whole song once, plus the effect tail (until silence, at most `max_tail_secs`).
    pub fn whole(project: Arc<Project>, bank: Arc<SampleBank>, sample_rate: u32, mode: PlayMode, max_tail_secs: f32) -> Self {
        let mut o = Self::new(project, bank, sample_rate, mode, max_tail_secs);
        o.r.play();
        o.phase = Phase::Whole { held: o.late, tail: o.tail };
        o
    }

    /// `span` of the song or, with `None`, the pattern or whole song of `mode` once, then the tail.
    pub fn span(project: Arc<Project>, bank: Arc<SampleBank>, sample_rate: u32, mode: PlayMode, span: Option<(Tick, Tick)>, max_tail_secs: f32) -> Self {
        let mut o = Self::new(project, bank, sample_rate, mode, max_tail_secs);
        // The span is the loop region, so notes past its end never start; blocks end on it, so it never wraps.
        o.r.looping = span.is_some();
        o.r.markers = span.is_none();
        o.r.set_loop(span);
        o.r.seek(span.map_or(0.0, |(start, _)| f64::from(start)));
        o.r.play();
        o
    }

    /// Renders the selected mixer's post-fader output over the same range as [`Self::span`].
    pub fn span_output(
        project: Arc<Project>,
        bank: Arc<SampleBank>,
        sample_rate: u32,
        mode: PlayMode,
        span: Option<(Tick, Tick)>,
        max_tail_secs: f32,
        insert: usize,
    ) -> Self {
        let mut o = Self::span(project, bank, sample_rate, mode, span, max_tail_secs);
        o.r.output_insert = Some(insert);
        o.late = o.r.latency();
        o
    }

    /// Renders `frames` more frames (a block at most); whether they were silent.
    fn more(&mut self, frames: usize) -> bool {
        let mut block = [0.0f32; BLOCK * 2];
        let block = &mut block[..frames.min(BLOCK) * 2];
        self.r.render(block);
        let cut = self.late.min(block.len() / 2);
        self.late -= cut;
        for f in block.as_chunks::<2>().0.iter().skip(cut) {
            for (c, s) in self.out.channels.iter_mut().zip(f) {
                c.push(*s);
            }
        }
        block.iter().all(|s| s.abs() < 1e-4)
    }

    /// The next block, or the step from one phase to the next.
    fn block(&mut self) {
        self.phase = match self.phase {
            // An empty song has no end: render nothing rather than forever.
            Phase::Whole { .. } if self.r.end_tick().is_none() || self.out.frames() >= MAX_RENDER_FRAMES => Phase::Done,
            Phase::Whole { held, tail } => {
                let quiet = self.more(BLOCK);
                match (self.r.playing, held) {
                    (true, _) => Phase::Whole { held, tail },
                    (false, 1..) => Phase::Whole { held: held.saturating_sub(BLOCK), tail },
                    (false, 0) if tail == 0 || (quiet && !self.r.sounds_within(tail)) => Phase::Done,
                    (false, 0) => Phase::Whole { held, tail: tail.saturating_sub(BLOCK) },
                }
            }
            Phase::Body => {
                // Less a hair, so the rounding of the playhead never adds a frame.
                let left = match self.r.wrap() {
                    (_, Some(end)) if self.body < MAX_RENDER_FRAMES => ((end - self.r.pos) / self.r.ticks_per_sample(self.r.block_tempo()) - 1e-6).ceil(),
                    _ => 0.0,
                };
                // (A stop marker may have ended it first.)
                if left < 1.0 || !self.r.playing {
                    // Run to its end, it keeps the tempo it last played at through its tail
                    // ([`Renderer::ended_tempo`]), not the one past where its last block stopped.
                    if self.r.playing && self.body > 0 {
                        self.r.ended_tempo = Some(self.r.block_tempo);
                    }
                    self.r.playing = false;
                    // Nothing played (an empty song): nothing rings out either.
                    if self.body == 0 {
                        self.tail = 0;
                    }
                    Phase::Held(if self.body == 0 { 0 } else { self.r.latency() })
                } else {
                    let frames = self.r.turn((left as usize).min(BLOCK));
                    self.more(frames);
                    self.body += frames;
                    Phase::Body
                }
            }
            Phase::Held(0) => Phase::Tail(self.tail),
            Phase::Held(held) => {
                let frames = held.min(BLOCK);
                self.more(frames);
                Phase::Held(held - frames)
            }
            Phase::Tail(0) | Phase::Done => Phase::Done,
            Phase::Tail(tail) => {
                let frames = tail.min(BLOCK);
                let quiet = self.more(frames);
                // An insert may receive an echo from upstream after several quiet blocks.
                // Render through its bounded tail and trim only the silence after the last output.
                if self.r.output_insert.is_none() && quiet && !self.r.sounds_within(tail - frames) { Phase::Done } else { Phase::Tail(tail - frames) }
            }
        };
    }

    /// Renders on for some `frames` (whole blocks: it stops at the first block boundary at or past
    /// them). Whether there is more to render.
    pub fn step(&mut self, frames: usize) -> bool {
        let until = self.rendered().saturating_add(frames);
        while !matches!(self.phase, Phase::Done) && self.rendered() < until {
            self.block();
        }
        !matches!(self.phase, Phase::Done)
    }

    /// Keeps where song playback reaches each playlist marker ([`Self::cues`]). Before the first step.
    pub fn keep_cues(&mut self) {
        self.r.cues = Some(Vec::new());
    }

    /// The frames of the audio at which song playback reached a playlist marker, in order and each
    /// once, as far as it has rendered: the frame it plays the marker's tick on, which is where a
    /// skip or jump lands, on the tempo it plays at. Empty unless kept ([`Self::keep_cues`]).
    /// (What the mix is late by is cut from the audio's start, so its frames are the renderer's.)
    pub fn cues(&self) -> Vec<usize> {
        let mut frames: Vec<usize> = self.r.cues.iter().flatten().map(|f| f.round().max(0.0) as usize).collect();
        frames.sort_unstable();
        frames.dedup();
        frames
    }

    /// The installed plugins that did not load where this render would have heard them so far:
    /// each place once, in the order first missed, with why it did not load ([`Hosts::failure`]).
    /// An instrument is missed where it held notes, an effect where it was switched on, as
    /// automation had it, on a mixer track whose sound reaches the output.
    pub fn unloaded(&self) -> impl Iterator<Item = (Place, &str)> {
        let places = self.r.unloaded.iter().flat_map(|unloaded| &unloaded.places);
        places.filter_map(|(place, uid)| Some((*place, self.r.hosts.failure(*uid)?)))
    }

    /// Frames made so far: what tells how far along the render is.
    pub fn rendered(&self) -> usize {
        self.out.frames()
    }

    /// The audio, and how many of its frames are the span itself (all of them, where the render
    /// was of the whole).
    pub fn finish(mut self) -> (AudioBuffer, usize) {
        if self.r.output_insert.is_some() {
            let tail = self.out.channels.iter().filter_map(|c| c.get(self.body..)?.iter().rposition(|s| *s != 0.0)).max();
            let frames = self.body + tail.map_or(0, |last| last + 1);
            for channel in &mut self.out.channels {
                channel.truncate(frames);
            }
        }
        (self.out, self.body)
    }

    /// The render from here to its end.
    pub fn run(mut self) -> (AudioBuffer, usize) {
        while self.step(usize::MAX) {}
        self.finish()
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{Plugin, PluginKind, lofi, maximizer};

    use super::*;

    fn click(frames: usize, at: usize, channels: usize) -> AudioBuffer {
        let mut x = vec![0.0f32; frames];
        x[at] = 0.8;
        AudioBuffer { sample_rate: 8000, channels: vec![x; channels] }
    }

    fn slot(kind: PluginKind) -> EffectSlot {
        EffectSlot { plugin: Plugin::new(kind), ..EffectSlot::default() }
    }

    #[test]
    fn an_effect_runs_over_a_buffer_with_its_tail_and_on_time() {
        // A reverb rings on past the end, for as long as it is let, and stops when it has died away.
        let input = click(4000, 100, 2);
        let bank = SampleBank::new();
        let cut = FxRender::new(vec![slot(PluginKind::Reverb)], input.clone(), 0.0, 120.0, &bank).run();
        let rung = FxRender::new(vec![slot(PluginKind::Reverb)], input.clone(), 2.0, 120.0, &bank).run();
        assert_eq!((cut.frames(), cut.channels.len()), (4000, 2));
        assert!(rung.frames() > 4000 && rung.frames() <= 4000 + 16000, "{}", rung.frames());
        assert!(rung.channels.iter().flatten().any(|s| *s != 0.0) && rung.channels[0][..4000] == cut.channels[0][..]);
        // A look-ahead limiter is late by its look-ahead: that is cut off, so the click stays where it was.
        let mut limiter = slot(PluginKind::Maximizer);
        limiter.plugin.set(maximizer::LOOKAHEAD, 5.0);
        let render = FxRender::new(vec![limiter], click(4000, 1000, 1), 0.0, 120.0, &bank);
        assert_eq!(render.total(), 4000 + 40);
        let out = render.run();
        let loudest = out.channels[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert_eq!((out.channels.len(), out.frames(), loudest), (1, 4000, 1000));
    }

    #[test]
    fn a_lofi_applied_to_a_selection_hisses_and_crackles() {
        // The song stands still, but the tape a selection is rendered through runs: its noise is there.
        let mut lofi = slot(PluginKind::LoFi);
        lofi.plugin.set(lofi::HISS, 1.0);
        lofi.plugin.set(lofi::CRACKLE, 1.0);
        let silence = AudioBuffer { sample_rate: 8000, channels: vec![vec![0.0; 8000]; 2] };
        let out = FxRender::new(vec![lofi], silence, 0.0, 120.0, &SampleBank::new()).run();
        let rms = (out.channels[0].iter().map(|s| s * s).sum::<f32>() / out.channels[0].len() as f32).sqrt();
        assert!(out.frames() == 8000 && rms > 0.005, "{rms}");
    }

    #[test]
    fn nothing_to_run_and_no_input_are_survived() {
        let input = click(3000, 7, 2);
        let bank = SampleBank::new();
        assert_eq!(FxRender::new(Vec::new(), input.clone(), 1.0, 120.0, &bank).run(), input, "no effects: the sound as it was, nothing after it");
        assert_eq!(FxRender::new(vec![slot(PluginKind::Delay)], AudioBuffer::default(), 5.0, 120.0, &bank).run().frames(), 0);
        let mut steps = FxRender::new(vec![slot(PluginKind::Chorus)], input, 0.0, f32::NAN, &bank);
        let mut n = 0;
        while steps.step(100) {
            n += 1;
        }
        assert!(n >= 2 && steps.rendered() == 3000);
    }
}
