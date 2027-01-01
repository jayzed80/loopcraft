//! Performance mode: the playlist played live. Each playlist track is a lane that plays one of its
//! clips at a time, as it is launched. A launched clip goes round from its own start, its passes
//! laid end to end from the line of the song it was launched at, so whatever plays keeps time with
//! everything else: the transport is the clock, and while performing it runs on past the song's
//! end instead of going round (`Renderer::wrap`).
//!
//! A launch, a stop or a scene waits for the line its quantisation names ([`Quantize::next`]).
//! The lanes are plain values sized with the project when it is staged and written in place by
//! [`Renderer::launch`], so a block reads them and allocates nothing. A lane switches at its line
//! to the frame: the block is cut there (`Renderer::advance`), what the clip before had started
//! is let go there, and the next clip's first notes start there.

use loopcraft_project::perform::{LaunchMode, Quantize};

use crate::{PlayMode, Renderer};

/// The most passes a take writes down between two reads ([`Renderer::take`]); the passes after
/// those are not written down.
/// shortcut: a fixed list, so that the audio thread never grows it; read it more often (or make it
/// a ring the interface drains) if takes of more than a thousand launches are ever made.
pub const MAX_PASSES: usize = 1024;

/// What a lane plays: a clip, launched at song tick `origin`, going round as `mode` says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Play {
    pub clip: usize,
    pub origin: f64,
    pub mode: LaunchMode,
}

/// What a lane waits for: a clip to play, or (`None`) to stop, at song tick `at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Queued {
    pub clip: Option<usize>,
    pub mode: LaunchMode,
    pub at: f64,
}

/// The most launches a lane waits for at once ([`Renderer::enqueue`]); those past them are not taken.
/// shortcut: a fixed list, so that a lane stays a plain value; make it longer if a performer ever queues more.
pub const MAX_QUEUED: usize = 8;

/// A playlist track as it is performed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lane {
    pub playing: Option<Play>,
    /// What the lane waits for next.
    pub queued: Option<Queued>,
    /// What it waits for after that, in the order it was launched, each at a later line.
    pub later: [Option<Queued>; MAX_QUEUED - 1],
}

impl Lane {
    /// Everything the lane waits for, in the order it comes.
    pub fn waits(&self) -> impl Iterator<Item = Queued> {
        self.queued.into_iter().chain(self.later.iter().flatten().copied())
    }

    /// Waits for `waits`, in their order, instead of what it waited for; those past [`MAX_QUEUED`] are dropped.
    pub(crate) fn wait_for(&mut self, mut waits: impl Iterator<Item = Queued>) {
        self.queued = waits.next();
        self.later = std::array::from_fn(|_| waits.next());
    }
}

/// A clip as it was performed on its track: launched at song tick `origin`, played until `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pass {
    pub track: usize,
    pub clip: usize,
    pub origin: f64,
    pub to: f64,
}

pub(crate) struct Perform {
    pub on: bool,
    /// Where the transport goes back to when it is stopped while performing.
    pub home: f64,
    /// One per playlist track.
    pub lanes: Vec<Lane>,
    /// Whether passes are written down as they end.
    pub recording: bool,
    pub passes: Vec<Pass>,
}

impl Default for Perform {
    fn default() -> Self {
        Perform { on: false, home: 0.0, lanes: Vec::new(), recording: false, passes: Vec::with_capacity(MAX_PASSES) }
    }
}

impl Renderer {
    /// Whether the song plays as it is performed: performance mode is on and the song plays.
    pub(crate) fn performing(&self) -> bool {
        self.perform.on && self.mode == PlayMode::Song
    }

    /// Turns performance mode on or off; `home` is the song tick the transport goes back to when
    /// it is stopped. Turned off, every lane stops where the song is.
    pub fn perform(&mut self, on: bool, home: f64) {
        if self.perform.on && !on {
            self.stop_lanes(self.pos);
        }
        self.perform.on = on;
        self.perform.home = if home.is_finite() { home.max(0.0) } else { 0.0 };
    }

    /// The lanes as they are now, one per playlist track.
    pub fn lanes(&self) -> &[Lane] {
        &self.perform.lanes
    }

    /// Queues `clip` (one of the project's clips, on track `track`), or with `None` a stop, on
    /// lane `track` for the first line `quantize` names from where the song is now, and answers
    /// that line. It takes the place of everything the lane waited for, and a stop calls it all
    /// off. A clip launched while it plays and no clip waits, in a mode that does not start it
    /// over, plays on, and a stop the lane waited for is called off. `None` when there is no such
    /// lane, or the clip is not on its track.
    pub fn launch(&mut self, track: usize, clip: Option<usize>, mode: LaunchMode, quantize: Quantize) -> Option<f64> {
        if clip.is_some_and(|clip| self.project.clips.get(clip).is_none_or(|c| c.track != track)) {
            return None;
        }
        let at = quantize.next(&self.bars, self.pos);
        let lane = self.perform.lanes.get_mut(track)?;
        let plays_on = lane.playing.is_some_and(|play| Some(play.clip) == clip && !mode.restarts());
        // A lane with nothing playing has nothing to stop: a stop only calls off what it waited for.
        lane.wait_for((!plays_on && (clip.is_some() || lane.playing.is_some())).then_some(Queued { clip, mode, at }).into_iter());
        Some(at)
    }

    /// Launches `clip` as [`Renderer::launch`] does, but in queue mode: when lane `track` already
    /// waits for clips, quantised, it queues behind them for the line after the last one's, so
    /// launches play in the order they were made, line after line. `None` as for `launch`, and
    /// when the lane already waits for [`MAX_QUEUED`] launches.
    pub fn enqueue(&mut self, track: usize, clip: usize, mode: LaunchMode, quantize: Quantize) -> Option<f64> {
        let old = *self.perform.lanes.get(track)?;
        let Some(last) = old.waits().last().filter(|last| last.clip.is_some() && quantize != Quantize::None) else {
            return self.launch(track, Some(clip), mode, quantize);
        };
        if old.waits().count() >= MAX_QUEUED || self.project.clips.get(clip).is_none_or(|c| c.track != track) {
            return None;
        }
        let at = quantize.next(&self.bars, last.at + 1.0);
        self.perform.lanes.get_mut(track)?.wait_for(old.waits().chain([Queued { clip: Some(clip), mode, at }]));
        Some(at)
    }

    /// The pad of a gate clip is let go: the clip stops at once, if lane `track` plays it or waits
    /// for it. The other clips the lane waits for still start at their lines.
    pub fn release(&mut self, track: usize, clip: usize) {
        let Some(lane) = self.perform.lanes.get_mut(track) else { return };
        let old = *lane;
        lane.wait_for(old.waits().filter(|queued| queued.clip != Some(clip)));
        if lane.playing.is_some_and(|play| play.clip == clip) {
            // Ended here rather than queued as a stop, which would take the waiting clip's place:
            // cut at the next block's first frame, as a stop on the line would be.
            self.end_lane(track, self.pos, Some(0));
        }
    }

    /// Starts (`recording`) or ends writing passes down, and hands back those written so far:
    /// `fresh`, made by the caller with room for [`MAX_PASSES`], takes their place.
    pub fn take(&mut self, recording: bool, fresh: Vec<Pass>) -> Vec<Pass> {
        self.perform.recording = recording;
        std::mem::replace(&mut self.perform.passes, fresh)
    }

    /// Every lane stops where the song is now, and what each waited for is called off. What the
    /// lanes started is let go at the next block's first frame, as a released gate pad is: no
    /// note, echo or arpeggio step of theirs starts after.
    pub fn stop_lanes_now(&mut self) {
        self.stop_lanes_cut(self.pos, Some(0));
    }

    /// The lanes are `lanes` again, as [`Renderer::lanes`] gave them: what they play now stops at
    /// once ([`Renderer::stop_lanes_now`]), and a clip that is no longer one of its track's plays
    /// nothing and is not waited for.
    pub fn relaunch(&mut self, lanes: &[Lane]) {
        self.stop_lanes_now();
        let project = self.project.clone();
        let on = |track: usize, clip: usize| project.clips.get(clip).is_some_and(|c| c.track == track);
        for (track, (lane, was)) in self.perform.lanes.iter_mut().zip(lanes).enumerate() {
            lane.playing = was.playing.filter(|play| on(track, play.clip));
            lane.wait_for(was.waits().filter(|queued| queued.clip.is_none_or(|clip| on(track, clip))));
        }
    }

    /// Every lane stops at song tick `at`, and what each waited for is called off.
    pub(crate) fn stop_lanes(&mut self, at: f64) {
        self.stop_lanes_cut(at, None);
    }

    fn stop_lanes_cut(&mut self, at: f64, cut: Option<usize>) {
        for track in 0..self.perform.lanes.len() {
            self.end_lane(track, at, cut);
            if let Some(lane) = self.perform.lanes.get_mut(track) {
                lane.wait_for(std::iter::empty());
            }
        }
        // A slide from a pad must not bend a song voice after leaving performance mode.
        self.handoffs.retain(|h| h.slide_lane == 0);
    }

    /// Ends what lane `track` plays at song tick `to`: the pass is written down while a take is
    /// recorded, and with `cut`, the block frame of `to`, what it started is let go there (a clip
    /// that played out by itself leaves its last notes to ring as long as they are).
    fn end_lane(&mut self, track: usize, to: f64, cut: Option<usize>) {
        let play = self.perform.lanes.get_mut(track).and_then(|lane| lane.playing.take());
        let passes = &mut self.perform.passes;
        if let Some(play) = play
            && self.perform.recording
            && passes.len() < passes.capacity()
        {
            passes.push(Pass { track, clip: play.clip, origin: play.origin, to });
        }
        let Some(frame) = cut else { return };
        let lane = track + 1;
        // A one-shot may have finished before the queued switch. Cancel its
        // pending starts too, but let notes already ringing play out as before.
        let active = play.is_some();
        self.retain_voices(|v| v.lane != lane || v.delay < frame || (!active && v.started_before()));
        for v in self.voices.iter_mut().filter(|v| v.lane == lane) {
            if active {
                v.gate = v.gate.min(frame.saturating_sub(v.delay) as f64);
            }
            v.lane = 0;
        }
        // And so for the hosted instruments that play its notes, and the Envelope Controllers that hear them.
        let cut = frame as f64;
        self.midi_out.end_lane(lane, cut, active);
        self.pending.retain_mut(|p| {
            if p.lane != lane {
                return true;
            }
            if active {
                p.gate = p.gate.min((cut - p.on).max(0.0));
            }
            p.lane = 0;
            p.started || p.on < cut
        });
        self.gates.retain_mut(|g| {
            if g.lane != lane {
                return true;
            }
            if active {
                g.off = g.off.min(cut);
            }
            g.lane = 0;
            g.on < cut
        });
        // What its notes became that waits for its frame ([`crate::Waiting`]: echoes, arpeggio
        // steps) and comes at or after the cut never starts either.
        let at = self.elapsed + frame as u64;
        self.waiting.retain(|w| w.lane != lane || w.frame < at);
        // The voice a slide bends may be another lane's. Cancel by the slide's own lane.
        self.handoffs.retain(|h| h.slide_lane != lane || h.at < at);
    }

    /// Brings the lanes to song tick `at`, block frame `frame`: a clip that plays once and has
    /// played out ends, and what waited for a line at or before `at` happens there. Answers the
    /// next line a lane waits for, where the block is to be cut.
    pub(crate) fn switch(&mut self, at: f64, frame: usize) -> Option<f64> {
        let project = self.project.clone();
        let mut next: Option<f64> = None;
        for track in 0..self.perform.lanes.len() {
            let Some(lane) = self.perform.lanes.get(track).copied() else { continue };
            if let Some(play) = lane.playing.filter(|play| !play.mode.loops()) {
                let end = play.origin + project.clips.get(play.clip).map_or(0.0, |clip| f64::from(clip.len.max(1)));
                // A stop or switch right on the line still has to cut this pass's pending
                // starts. Only an unopposed natural end lets them ring out.
                if end <= at && lane.queued.is_none_or(|q| q.at > end) {
                    self.end_lane(track, end, None);
                }
            }
            // What is due happens in its order, the last of it left playing, so the line answered is a later one.
            while let Some(lane) = self.perform.lanes.get_mut(track) {
                let Some(queued) = lane.queued else { break };
                if queued.at > at {
                    next = Some(next.map_or(queued.at, |next| next.min(queued.at)));
                    break;
                }
                let old = *lane;
                lane.wait_for(old.waits().skip(1));
                if lane.playing.is_some_and(|play| Some(play.clip) == queued.clip && !queued.mode.restarts()) {
                    continue;
                }
                self.end_lane(track, queued.at, Some(frame));
                if let Some(lane) = self.perform.lanes.get_mut(track) {
                    lane.playing = queued.clip.map(|clip| Play { clip, origin: queued.at, mode: queued.mode });
                }
            }
        }
        next
    }
}
