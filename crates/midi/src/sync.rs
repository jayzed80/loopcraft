//! MIDI sync, from the MIDI 1.0 System Real Time and System Common message tables and the MIDI
//! Time Code specification: the clock (24 to the quarter note), start, continue, stop, Song
//! Position Pointer and time code. [`Follower`] works out the tempo of a clock another device
//! sends; [`Master`] works out what to send for a transport that plays, stops and moves.
//!
//! Neither keeps time itself: each is told the time on whatever clock its host has, so they run
//! the same on a timing thread, in a test and in a browser.

use std::collections::VecDeque;

// Wire encoding is shared; transport scheduling remains application policy.
use craft_midi::sync::quarter_frames;
pub use craft_midi::sync::{
    CLOCK, CLOCKS_PER_QUARTER, CONTINUE, MAX_POSITION, QUARTER_FRAME, Rate, SONG_POSITION, START, STOP, SyncMessage, full_frame, song_position,
};

/// The tempo of a clock another device sends, from when each clock arrived.
#[derive(Clone, Debug, Default)]
pub struct Follower {
    /// When the last clocks arrived, in microseconds, oldest first.
    stamps: VecDeque<u64>,
    /// Clocks since the tempo was last worked out.
    since: u32,
    /// The tempo last answered.
    heard: Option<f64>,
}

/// Clocks the tempo is averaged over: four quarter notes, so a millisecond of jitter in when a
/// clock arrives moves it by less than a tenth of a beat a minute.
const WINDOW: usize = 4 * CLOCKS_PER_QUARTER as usize;
/// A clock this long after the one before starts the count again (a clock at the slowest tempo
/// comes every 250 ms).
const GONE: u64 = 500_000;
/// The least change of tempo answered: less is the jitter of when clocks arrive.
const STEADY: f64 = 0.1;

impl Follower {
    /// A clock that arrived at `micros`. Once a quarter note answers the tempo, in beats a minute
    /// rounded to hundredths, when it moved by more than `STEADY` since it was last answered.
    pub fn clock(&mut self, micros: u64) -> Option<f64> {
        if self.stamps.back().is_some_and(|&last| micros < last || micros - last > GONE) {
            (self.stamps, self.since) = (VecDeque::new(), 0);
        }
        if self.stamps.len() > WINDOW {
            self.stamps.pop_front();
        }
        self.stamps.push_back(micros);
        self.since += 1;
        if self.since < CLOCKS_PER_QUARTER || self.stamps.len() < CLOCKS_PER_QUARTER as usize {
            return None;
        }
        self.since = 0;
        // The time between clocks as the least-squares slope of when they came: the jitter of
        // the first and last does not weigh more than the rest.
        let first = *self.stamps.front()?;
        let n = self.stamps.len() as f64;
        let (mid, mean) = ((n - 1.0) / 2.0, self.stamps.iter().map(|&t| (t - first) as f64).sum::<f64>() / n);
        let (mut across, mut spread) = (0.0, 0.0);
        for (i, &t) in self.stamps.iter().enumerate() {
            let di = i as f64 - mid;
            across += di * ((t - first) as f64 - mean);
            spread += di * di;
        }
        let per_clock = across / spread;
        let bpm = (60e6 / (per_clock * f64::from(CLOCKS_PER_QUARTER)) * 100.0).round() / 100.0;
        if !bpm.is_finite() || self.heard.is_some_and(|heard| (heard - bpm).abs() < STEADY) {
            return None;
        }
        self.heard = Some(bpm);
        self.heard
    }
}

/// What the sync sends and the transport it follows, as the host sees it now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cue {
    /// Send the clock, with start, continue, stop and the song position.
    pub clock: bool,
    /// Send time code, at this rate.
    pub timecode: Option<Rate>,
    /// The song moves.
    pub rolling: bool,
    /// Where it is, in ticks (the [`Master`]'s to the quarter note).
    pub tick: f64,
    pub bpm: f64,
    /// Where the transport turns back: on reaching the end it goes on from the start.
    pub wrap: Option<(f64, f64)>,
}

/// Time code on its way: the next quarter frame, and the time its eight pieces carry.
#[derive(Clone, Copy, Debug)]
struct Quarter {
    /// Seconds after the run's `at` the next piece is due.
    due: f64,
    piece: u8,
    messages: [[u8; 2]; 8],
    rate: Rate,
}

/// The song as it moves: from `tick` at `at`, `rate` ticks a second.
#[derive(Clone, Copy, Debug)]
struct Run {
    at: f64,
    tick: f64,
    rate: f64,
    wrap: Option<(f64, f64)>,
    /// Ticks played after `at` at which the next clock is due, while the clock goes out.
    clock: Option<f64>,
    quarter: Option<Quarter>,
    /// How far ahead of the run the transport is seen, smoothed: what the host reads of the
    /// transport jitters by its audio blocks.
    drift: f64,
}

impl Run {
    /// Where the song is at `now`.
    fn pos(&self, now: f64) -> f64 {
        wrapped(self.tick + (now - self.at) * self.rate, self.wrap)
    }

    /// Goes on from `now`, `shift` ticks further on, at another rate: what is on its way keeps
    /// its place, so no clock is sent twice or left out.
    fn relay(&mut self, now: f64, shift: f64, rate: f64, wrap: Option<(f64, f64)>) {
        let played = (now - self.at) * self.rate;
        if let Some(clock) = self.clock.as_mut() {
            *clock -= played + shift;
        }
        if let Some(quarter) = self.quarter.as_mut() {
            quarter.due -= now - self.at;
        }
        (self.tick, self.at, self.rate, self.wrap, self.drift) = (self.pos(now) + shift, now, rate, wrap, 0.0);
    }

    /// When the next clock or quarter frame is due, and whether it is the clock.
    fn next(&self) -> Option<(f64, bool)> {
        let clock = self.clock.map(|ticks| (self.at + ticks / self.rate, true));
        let quarter = self.quarter.map(|q| (self.at + q.due, false));
        match (clock, quarter) {
            (Some(clock), Some(quarter)) => Some(if quarter.0 < clock.0 { quarter } else { clock }),
            (clock, quarter) => clock.or(quarter),
        }
    }
}

/// `tick` once the transport has turned back at the end of `wrap`.
fn wrapped(tick: f64, wrap: Option<(f64, f64)>) -> f64 {
    match wrap {
        Some((start, end)) if end > start && tick >= end => start + (tick - start) % (end - start),
        _ => tick,
    }
}

/// How far `a` is ahead of `b`, the short way round the loop: near the loop point one of them
/// may have turned back and the other not yet.
fn gap(a: f64, b: f64, wrap: Option<(f64, f64)>) -> f64 {
    let d = a - b;
    let round = wrap.map_or(0.0, |(start, end)| (end - start).max(0.0));
    [d, d - round, d + round].into_iter().min_by(|x, y| x.abs().total_cmp(&y.abs())).unwrap_or(d)
}

/// What goes out for a transport: told where it is now and then ([`Master::cue`]), it sends
/// start, continue, stop and the song position as it plays, stops and moves, and between cues
/// times the clock and the quarter frames from the tempo ([`Master::due`]).
#[derive(Clone, Debug)]
pub struct Master {
    /// Ticks to the quarter note.
    ppq: f64,
    last: Option<Cue>,
    run: Option<Run>,
    /// Stopped: where the devices that follow were last told, or counted to, the song is.
    parked: Option<f64>,
}

impl Master {
    pub fn new(ppq: u32) -> Master {
        Master { ppq: f64::from(ppq.max(1)), last: None, run: None, parked: None }
    }

    /// The transport as it is at `now` (seconds). What its change from the last cue calls for
    /// goes to `out` at once: a stop, start or continue with the song position, a full frame.
    /// A jump of more than a beat from where the song should be is a locate.
    pub fn cue(&mut self, cue: Cue, now: f64, out: &mut impl FnMut(&[u8])) {
        let bpm = if cue.bpm.is_finite() { cue.bpm.max(1.0) } else { 120.0 };
        let cue = Cue { tick: if cue.tick.is_finite() { cue.tick.max(0.0) } else { 0.0 }, bpm, ..cue };
        let rate = bpm / 60.0 * self.ppq;
        let was = self.last.replace(cue).filter(|last| last.rolling);
        let expected = self.run.as_ref().map(|run| run.pos(now));
        let jumped = cue.rolling && was.is_some() && expected.is_some_and(|at| gap(cue.tick, at, cue.wrap).abs() > self.ppq);
        let clock = cue.rolling && cue.clock;
        if was.is_some_and(|last| last.clock) && (!clock || jumped) {
            out(&[STOP]);
        }
        if !cue.rolling {
            if was.is_some() {
                self.parked = expected;
            }
            // Less than half a clock off is where they counted to.
            if self.parked.is_none_or(|at| (at - cue.tick).abs() > self.ppq / f64::from(CLOCKS_PER_QUARTER) / 2.0) {
                if cue.clock {
                    out(&song_position(sixteenth(cue.tick, self.ppq).0));
                }
                if let Some(timecode) = cue.timecode {
                    out(&full_frame(cue.tick / rate, timecode));
                }
                self.parked = Some(cue.tick);
            }
            self.run = None;
            return;
        }
        let fresh = was.is_none() || jumped || self.run.is_none();
        if fresh {
            // Starting, the song was seen a little after it set off: from where it stood, if
            // that is near. What it played since goes out at once.
            let origin = self.parked.filter(|at| (0.0..=self.ppq).contains(&(cue.tick - at))).unwrap_or(cue.tick);
            self.run = Some(Run { at: now - (cue.tick - origin) / rate, tick: origin, rate, wrap: cue.wrap, clock: None, quarter: None, drift: 0.0 });
        }
        self.parked = None;
        let ppq = self.ppq;
        let Some(run) = self.run.as_mut() else { return };
        if !fresh {
            let seen = gap(cue.tick, run.pos(now), cue.wrap);
            run.drift += (seen - run.drift) * 0.1;
            // Half a clock off is when it shows.
            if rate != run.rate || cue.wrap != run.wrap || run.drift.abs() > ppq / f64::from(CLOCKS_PER_QUARTER) / 2.0 {
                run.relay(now, run.drift, rate, cue.wrap);
            }
        }
        // What starts now starts from here: for a fresh run where it set off, else where it is.
        let (played, here) = if fresh { (0.0, run.tick) } else { ((now - run.at) * run.rate, run.pos(now)) };
        if !clock {
            run.clock = None;
        } else if run.clock.is_none() {
            // The devices that follow set off on the first clock after a start or continue: it
            // falls on the next sixteenth, the song position they are told.
            let (position, ticks) = sixteenth(here, ppq);
            if position == 0 {
                out(&[START]);
            } else {
                out(&song_position(position));
                out(&[CONTINUE]);
            }
            run.clock = Some(played + ticks - here);
        }
        match cue.timecode {
            None => run.quarter = None,
            Some(rate) if run.quarter.is_none_or(|q| q.rate != rate) => {
                out(&full_frame(here / run.rate, rate));
                run.quarter = Some(Quarter { due: played / run.rate, piece: 0, messages: [[0; 2]; 8], rate });
            }
            Some(_) => {}
        }
    }

    /// The clocks and quarter frames due by `now`, in order.
    pub fn due(&mut self, now: f64, out: &mut impl FnMut(&[u8])) {
        let per_clock = self.ppq / f64::from(CLOCKS_PER_QUARTER);
        let Some(run) = self.run.as_mut() else { return };
        // Bounded, for a host that slept: it goes on with the rest next time.
        for _ in 0..1024 {
            let Some((at, clock)) = run.next().filter(|next| next.0 <= now) else { return };
            if clock {
                out(&[CLOCK]);
                run.clock = run.clock.map(|ticks| ticks + per_clock);
            } else {
                let secs = run.pos(at) / run.rate;
                let Some(q) = run.quarter.as_mut() else { return };
                if q.piece == 0 {
                    q.messages = quarter_frames(secs, q.rate);
                }
                if let Some(message) = q.messages.get(usize::from(q.piece)) {
                    out(message);
                }
                q.piece = (q.piece + 1) % 8;
                q.due += 1.0 / (4.0 * f64::from(q.rate.fps()));
            }
        }
    }

    /// When the next clock or quarter frame is due; `None` while nothing is timed.
    pub fn next_due(&self) -> Option<f64> {
        self.run.as_ref()?.next().map(|next| next.0)
    }
}

/// The song position at the sixteenth at or after `tick`, and that sixteenth's tick.
fn sixteenth(tick: f64, ppq: f64) -> (u16, f64) {
    let step = ppq / 4.0;
    let sixteenths = (tick.max(0.0) / step).ceil();
    (sixteenths.min(f64::from(MAX_POSITION)) as u16, sixteenths * step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_messages_are_parsed() {
        assert_eq!(SyncMessage::parse(&[0xF8]), Some(SyncMessage::Clock));
        assert_eq!(SyncMessage::parse(&[0xFA]), Some(SyncMessage::Start));
        assert_eq!(SyncMessage::parse(&[0xFB]), Some(SyncMessage::Continue));
        assert_eq!(SyncMessage::parse(&[0xFC]), Some(SyncMessage::Stop));
        assert_eq!(SyncMessage::parse(&[0xF2, 0x10, 0x01]), Some(SyncMessage::Position(144)));
        assert_eq!(SyncMessage::parse(&song_position(MAX_POSITION)), Some(SyncMessage::Position(MAX_POSITION)));
        for ignored in [&[][..], &[0xF2, 0x10], &[0xF2, 0x80, 0], &[0xFE], &[0xF1, 0x23], &[0x90, 60, 100]] {
            assert_eq!(SyncMessage::parse(ignored), None, "{ignored:?}");
        }
        assert_eq!(song_position(144), [0xF2, 0x10, 0x01]);
        assert_eq!(song_position(u16::MAX), [0xF2, 0x7F, 0x7F], "clamped to fourteen bits");
    }

    #[test]
    fn the_follower_works_out_the_tempo_from_when_clocks_arrive() {
        let mut follower = Follower::default();
        // 120 BPM: a clock every 20 833 µs, arriving a millisecond early or late by turns.
        let at = |n: u64| n * 1_000_000 / 48 + if n.is_multiple_of(2) { 1000 } else { 0 };
        let heard: Vec<(u64, f64)> = (0..200).filter_map(|n| follower.clock(at(n)).map(|bpm| (n, bpm))).collect();
        assert_eq!(heard.len(), 1, "a steady clock is answered once: {heard:?}");
        assert_eq!(heard[0].0, 23, "after a quarter note");
        assert!((heard[0].1 - 120.0).abs() < STEADY, "{heard:?}");

        // Faster: answered within a beat, and settled once the window is full of it.
        let mut last = None;
        for n in 0..200 {
            last = follower.clock(10_000_000 + n * 1_000_000 / 56).or(last);
        }
        assert_eq!(last, Some(140.0));

        // A clock that stopped and came back is counted afresh, not averaged with the gap.
        assert_eq!((0..23).filter_map(|n| follower.clock(30_000_000 + n * 1_000_000 / 48)).count(), 0);
        assert_eq!(follower.clock(30_000_000 + 23 * 1_000_000 / 48), Some(120.0));
    }

    #[test]
    fn time_code_is_encoded() {
        // 1 h 2 min 3.5 s at 25 frames a second: frame 12.
        assert_eq!(full_frame(3723.5, Rate::Fps25), [0xF0, 0x7F, 0x7F, 0x01, 0x01, 0x20 | 1, 2, 3, 12, 0xF7]);
        let pieces: Vec<u8> = quarter_frames(3723.5, Rate::Fps25).into_iter().map(|message| message[1]).collect();
        assert_eq!(pieces, [0x0C, 0x10, 0x23, 0x30, 0x42, 0x50, 0x61, 0x72]);
        assert_eq!(quarter_frames(0.0, Rate::Fps30)[7], [QUARTER_FRAME, 0x76], "30 non-drop is rate 3");
        assert_eq!(full_frame(1.0, Rate::Fps24)[5..9], [0, 0, 1, 0], "a frame's own start is in it");
        assert_eq!(full_frame(-1.0, Rate::Fps24)[5..9], [0, 0, 0, 0]);
        assert_eq!(full_frame(f64::NAN, Rate::Fps24)[5..9], [0, 0, 0, 0]);
        assert_eq!(full_frame(25.0 * 3600.0, Rate::Fps24)[5], 1, "the hours wrap at a day");
        assert_eq!((Rate::of(24), Rate::of(30), Rate::of(0)), (Rate::Fps24, Rate::Fps30, Rate::Fps25));
    }

    /// Steps `master` through `secs` seconds a millisecond at a time, as a timing thread would,
    /// with a cue each 1/60 s from a transport at `tick(t)`; what was sent, and when.
    fn drive(master: &mut Master, from: f64, secs: f64, cue: impl Fn(f64) -> Cue) -> Vec<(f64, Vec<u8>)> {
        let mut sent = Vec::new();
        for ms in 0..(secs * 1000.0) as u32 {
            let now = from + f64::from(ms) / 1000.0;
            let mut out = |m: &[u8]| sent.push((now, m.to_vec()));
            if ms % 17 == 0 {
                master.cue(cue(now), now, &mut out);
            }
            master.due(now, &mut out);
        }
        sent
    }

    const PPQ: u32 = 96;

    fn playing(tick: f64) -> Cue {
        Cue { clock: true, timecode: None, rolling: true, tick, bpm: 120.0, wrap: None }
    }

    #[test]
    fn the_clock_goes_out_evenly_from_a_start_and_follows_the_transport() {
        let mut master = Master::new(PPQ);
        let mut sent = Vec::new();
        master.cue(Cue { rolling: false, ..playing(0.0) }, 0.0, &mut |m: &[u8]| sent.push(m.to_vec()));
        assert_eq!(sent, [song_position(0)], "stopped, the position is told once");
        master.cue(Cue { rolling: false, ..playing(0.0) }, 0.01, &mut |m: &[u8]| sent.push(m.to_vec()));
        assert_eq!(sent.len(), 1);

        // Seen a few ticks after it set off: start, and the clocks it played since at once.
        // 120 BPM is 192 ticks a second; read jittery, as audio blocks are.
        let sent = drive(&mut master, 1.0, 2.0, |now| playing((now - 0.99) * 192.0 + if ((now * 60.0) as u32).is_multiple_of(2) { 2.0 } else { 0.0 }));
        assert_eq!(sent[0].1, [START]);
        let clocks: Vec<f64> = sent.iter().filter(|s| s.1 == [CLOCK]).map(|s| s.0).collect();
        assert_eq!(clocks.len(), 97, "from 0.98 s, one every 1/48 s, to 3 s");
        // After the catch-up, a clock every 1/48 s give or take the millisecond it is looked at.
        for pair in clocks.windows(2).skip(2) {
            let gap = pair[1] - pair[0];
            assert!((gap - 1.0 / 48.0).abs() < 0.0015, "{gap}");
        }
    }

    #[test]
    fn stopping_locating_and_tempo_send_what_followers_need() {
        let mut master = Master::new(PPQ);
        let mut sent: Vec<Vec<u8>> = Vec::new();
        let mut cue = |master: &mut Master, cue: Cue, now: f64| {
            let mut out = |m: &[u8]| sent.push(m.to_vec());
            master.cue(cue, now, &mut out);
            master.due(now, &mut out);
            std::mem::take(&mut sent)
        };
        // Play from tick 90: told the sixteenth after it, the clock waits for it.
        cue(&mut master, Cue { rolling: false, ..playing(90.0) }, 0.0);
        assert_eq!(cue(&mut master, playing(90.0), 1.0), [song_position(4).to_vec(), vec![CONTINUE]]);
        assert_eq!(master.next_due(), Some(1.0 + 6.0 / 192.0));
        assert_eq!(cue(&mut master, playing(96.0), 1.0 + 6.0 / 192.0), [vec![CLOCK]]);

        // A seek while playing: stop, the new position, continue.
        let locate = cue(&mut master, playing(960.0), 1.1);
        assert_eq!(locate, [vec![STOP], song_position(40).to_vec(), vec![CONTINUE], vec![CLOCK]]);

        // Tempo: the clock keeps its place and comes faster from there.
        cue(&mut master, Cue { bpm: 240.0, ..playing(960.0 + 0.05 * 192.0) }, 1.15);
        let next = master.next_due().unwrap_or_default();
        assert!(next > 1.15 && next <= 1.15 + 1.0 / 96.0 + 1e-9, "{next}");

        // Stopping: stop. Stop goes back to the start: so does the song position.
        assert_eq!(cue(&mut master, Cue { rolling: false, ..playing(988.8) }, 1.2), [vec![STOP]]);
        assert_eq!(cue(&mut master, Cue { rolling: false, ..playing(0.0) }, 1.3), [song_position(0).to_vec()]);
        assert_eq!(master.next_due(), None);

        // The clock switched off mid-song stops the followers; nothing else is timed.
        cue(&mut master, playing(0.0), 2.0);
        assert_eq!(cue(&mut master, Cue { clock: false, ..playing(192.0) }, 3.0), [vec![STOP]]);
        assert_eq!(master.next_due(), None);
    }

    #[test]
    fn the_clock_runs_on_round_a_loop_without_a_gap_or_a_double() {
        let mut master = Master::new(PPQ);
        // A bar (384 ticks, 2 s) looped; the transport overshoots its end by a block now and then.
        let wrap = Some((0.0, 384.0));
        master.cue(Cue { rolling: false, wrap, ..playing(0.0) }, 0.0, &mut |_: &[u8]| {});
        let sent = drive(&mut master, 0.0, 5.0, |now| {
            let tick = now * 192.0 % 384.0;
            Cue { wrap, ..playing(if tick < 4.0 && now > 1.0 { tick + 384.0 } else { tick }) }
        });
        assert!(!sent.iter().any(|s| s.1 == [STOP] || s.1[0] == SONG_POSITION), "no locate at the loop point");
        assert_eq!(sent.iter().filter(|s| s.1 == [CLOCK]).count(), 240, "one every 1/48 s for 5 s");
    }

    #[test]
    fn time_code_runs_in_quarter_frames_with_a_full_frame_on_locate() {
        let mut master = Master::new(PPQ);
        let tc = |tick: f64, rolling: bool| Cue { clock: false, timecode: Some(Rate::Fps25), rolling, tick, bpm: 120.0, wrap: None };
        let mut sent = Vec::new();
        // Stopped at 2 s: located with a full frame.
        master.cue(tc(384.0, false), 0.0, &mut |m: &[u8]| sent.push(m.to_vec()));
        assert_eq!(sent, [full_frame(2.0, Rate::Fps25).to_vec()]);
        // Playing a second from there: 100 quarter frames, cycling through the pieces, the
        // last full set carrying 2 s and 22 frames (piece 0 is sent at 2.88 s).
        let sent = drive(&mut master, 10.0, 1.0, |now| tc(384.0 + (now - 10.0) * 192.0, true));
        let quarters: Vec<u8> = sent.iter().filter(|s| s.1[0] == QUARTER_FRAME).map(|s| s.1[1]).collect();
        assert_eq!(quarters.len(), 100);
        assert!(quarters.iter().enumerate().all(|(n, q)| q >> 4 == (n % 8) as u8));
        assert_eq!(quarters[88..96], [0x06, 0x11, 0x22, 0x30, 0x40, 0x50, 0x60, 0x72]);
        // A seek while playing: a full frame there, and the pieces start over.
        let mut sent = Vec::new();
        master.cue(tc(1920.0, true), 11.0, &mut |m: &[u8]| sent.push(m.to_vec()));
        master.due(11.0, &mut |m: &[u8]| sent.push(m.to_vec()));
        assert_eq!(sent, [full_frame(10.0, Rate::Fps25).to_vec(), quarter_frames(10.0, Rate::Fps25)[0].to_vec()]);
    }
}
