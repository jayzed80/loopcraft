//! Plugin delay compensation: an effect that looks ahead delays what passes through it
//! ([`crate::fx::latency`]), and a mixer track by the sum over its enabled effects. Where tracks
//! meet (in the master, in the track a send goes to, on a sidechain bus) the shorter ways there
//! are held back until the longest has arrived, so that what was played together sounds together.
//!
//! Each track has the delay of what reaches its input: the longest way there over the sends, a
//! sidechain send included, so that a key lines up with what it ducks. From that follow the
//! delays to make up: of the notes played straight into a track, of every send, and of every
//! route to the master. They are worked out and their memory made when a project is staged
//! ([`Plan::of`], [`Pdc::new`], off the audio thread), and kept for as long as the delays stay the
//! same. An offline render cuts the selected output's delay ([`Pdc::output`]) from its start.
//! The metronome and preview wait for the master's delay.
//!
//! shortcut: the delays are those of the stored project. An automation clip or a Peak Controller
//! that switches a looking-ahead effect, or turns its look-ahead, moves that track against the
//! others for as long as it does; a send whose level is at zero stands still and comes back with
//! what it held. Stage a new plan from the automated copy if either is ever heard.
//! shortcut: a key is lined up with what enters the track it keys. An effect that looks ahead in
//! front of the keyed one on that same track makes the key early by its delay; give the chain a
//! delay for its key when a looking-ahead effect is ever meant to sit before a compressor.

use loopcraft_project::Project;

use crate::Hosts;
use crate::fx::latency;

/// The longest delay made up for on one way through the mixer, in seconds, and the most frames
/// all the delays together may hold: beyond these (no project a person makes) nothing is made up for.
const MAX_SECS: f32 = 1.0;
const MAX_HELD: usize = 1 << 24;

/// A stereo delay of a fixed length; of none, when it holds nothing.
#[derive(Default)]
pub(crate) struct Hold {
    sides: [Vec<f32>; 2],
    at: usize,
}

impl Hold {
    fn new(frames: usize) -> Self {
        Hold { sides: [vec![0.0; frames], vec![0.0; frames]], at: 0 }
    }

    /// The hold itself when it delays anything.
    pub fn on(&mut self) -> Option<&mut Hold> {
        Some(self).filter(|hold| !hold.sides[0].is_empty())
    }

    /// Walks the ring along a block: `each` is handed what was held for a frame, to take and to replace.
    fn pass<S>(&mut self, block: impl Iterator<Item = (S, S)>, mut each: impl FnMut(&mut f32, S)) {
        let (len, start) = (self.sides[0].len(), self.at);
        let [left, right] = &mut self.sides;
        for (n, (l, r)) in block.enumerate() {
            let at = (start + n) % len.max(1);
            if let (Some(a), Some(b)) = (left.get_mut(at), right.get_mut(at)) {
                each(a, l);
                each(b, r);
            }
            self.at = (at + 1) % len.max(1);
        }
    }

    /// Delays `buf` where it lies.
    pub fn delay(&mut self, [l, r]: &mut [Vec<f32>; 2]) {
        self.pass(l.iter_mut().zip(r.iter_mut()), std::mem::swap);
    }

    /// Adds `src` as it was the hold's length ago into `dst`, at `gain`.
    pub fn add(&mut self, [dl, dr]: &mut [Vec<f32>; 2], [sl, sr]: &[Vec<f32>; 2], gain: f32) {
        self.pass(dl.iter_mut().zip(sl).zip(dr.iter_mut().zip(sr)), |held, (d, s)| *d += std::mem::replace(held, *s) * gain);
    }
}

/// The delays to make up in a project at a sample rate, in frames. Empty for a project in which
/// nothing delays (every project before effects looked ahead): then a block does what it always did.
#[derive(Default, PartialEq)]
pub(crate) struct Plan {
    /// Per mixer track: what is played straight into it.
    direct: Vec<usize>,
    /// Per mixer track: its route to the master.
    master: Vec<usize>,
    /// Per mixer track and send, as the project lists them.
    sends: Vec<Vec<usize>>,
    /// The delay at each post-fader output, including the master at zero.
    output: Vec<usize>,
}

impl Plan {
    /// The plan of `project` at `sr`, its installed effects those of `hosts`.
    pub fn of(project: &Project, sr: f32, hosts: &Hosts) -> Plan {
        let most = (MAX_SECS * sr) as usize;
        let own: Vec<usize> = project
            .mixer
            .iter()
            .map(|insert| insert.effects.iter().filter(|_| !insert.bypass).map(|slot| latency(slot, sr, hosts)).sum::<usize>().min(most))
            .collect();
        if own.iter().all(|frames| *frames == 0) {
            return Plan::default();
        }
        // Where the sound of track `i` goes: its sends as the renderer takes them, and the master.
        let goes = |i: usize| {
            let insert = project.mixer.get(i).filter(|_| i > 0);
            let sends = insert.into_iter().flat_map(|insert| &insert.sends).map(|send| send.to).filter(move |to| *to != i && *to > 0);
            sends.chain(insert.filter(|insert| insert.to_master).map(|_| 0))
        };
        // The delay of what reaches each track: the longest way there. One pass per track at
        // most settles any mixer without a feedback loop, and ends one with (a hand-edited file).
        let mut arrive = vec![0usize; own.len()];
        let out = |arrive: &[usize], i: usize| (arrive.get(i).copied().unwrap_or(0) + own.get(i).copied().unwrap_or(0)).min(most);
        for _ in 0..own.len() {
            let mut moved = false;
            for i in 1..own.len() {
                let leaves = out(&arrive, i);
                for to in goes(i) {
                    if let Some(at) = arrive.get_mut(to).filter(|at| **at < leaves) {
                        (*at, moved) = (leaves, true);
                    }
                }
            }
            if !moved {
                break;
            }
        }
        let wait = |from: usize, to: usize| arrive.get(to).map_or(0, |at| at.saturating_sub(out(&arrive, from)));
        let sends = |i: usize| project.mixer.get(i).map_or(&[][..], |insert| &insert.sends).iter().map(|send| wait(i, send.to)).collect();
        let plan = Plan {
            master: (0..own.len()).map(|i| if goes(i).any(|to| to == 0) { wait(i, 0) } else { 0 }).collect(),
            sends: (0..own.len()).map(sends).collect(),
            output: (0..own.len()).map(|i| out(&arrive, i)).collect(),
            direct: arrive,
        };
        let held = plan.direct.iter().chain(&plan.master).chain(plan.sends.iter().flatten()).fold(0usize, |sum, frames| sum.saturating_add(*frames));
        if held > MAX_HELD { Plan::default() } else { plan }
    }
}

/// The memory of a [`Plan`]: a [`Hold`] where it has a delay.
#[derive(Default)]
pub(crate) struct Pdc {
    pub direct: Vec<Hold>,
    pub master: Vec<Hold>,
    pub sends: Vec<Vec<Hold>>,
    pub output: Vec<usize>,
}

impl Pdc {
    /// This allocates: it is made when a project is staged, never in a block.
    pub fn new(plan: &Plan) -> Self {
        let holds = |frames: &Vec<usize>| frames.iter().map(|frames| Hold::new(*frames)).collect();
        Pdc { direct: holds(&plan.direct), master: holds(&plan.master), sends: plan.sends.iter().map(holds).collect(), output: plan.output.clone() }
    }

    /// The hold of track `from`'s send number `send`, if it delays.
    pub fn send(&mut self, from: usize, send: usize) -> Option<&mut Hold> {
        self.sends.get_mut(from)?.get_mut(send)?.on()
    }
}
