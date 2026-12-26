//! The sampler's shaping of a note: its envelope's hold and straight lines, its filter, LFO and
//! pitch envelope, where a note starts, the crossfade of its loop, how it reads between frames
//! and what it makes of velocity. One thing asserted of each; that a sampler which asks for none
//! of it sounds as it did; that with all of it on a warm renderer allocates nothing; and that no
//! setting makes it put out anything but finite, bounded sound.

use std::f32::consts::TAU;

use loopcraft_project::{Channel, Plugin, PluginKind, sampler as sm};

use super::bench::{looping, solo};
use super::tests::biggest_step;
use super::voice::Voice;
use super::*;

const SR: u32 = 16000;

/// A second of sines of `hz` (whole numbers: it loops without a seam), each at `level`.
fn tones(hz: &[f32], level: f32) -> Vec<f32> {
    (0..SR as usize).map(|i| hz.iter().map(|hz| (i as f32 * hz * TAU / SR as f32).sin() * level).sum()).collect()
}

fn ramp(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| i as f32 / frames as f32).collect()
}

/// A note of a sampler playing `sample`.
struct Shot {
    set: Vec<(usize, f32)>,
    sample: Vec<f32>,
    key: u8,
    vel: f32,
    /// Frames it is held for.
    gate: f64,
    seed: Option<u32>,
}

impl Shot {
    /// A held note on the root key at full velocity, the sampler following its length.
    fn held(sample: Vec<f32>, set: &[(usize, f32)]) -> Shot {
        Shot { set: [&[(sm::ONE_SHOT, 0.0)], set].concat(), sample, key: 60, vel: 1.0, gate: f64::INFINITY, seed: None }
    }

    /// A one-shot on the root key at full velocity.
    fn once(sample: Vec<f32>, set: &[(usize, f32)]) -> Shot {
        Shot { set: set.to_vec(), gate: 100.0, ..Shot::held(sample, &[]) }
    }

    /// The same, around a loop of the whole sample.
    fn looped(sample: Vec<f32>, set: &[(usize, f32)]) -> Shot {
        Shot::held(sample, &[&[(sm::LOOP, 1.0)], set].concat())
    }

    fn channel(&self) -> Channel {
        let mut plugin = Plugin { sample: "s".into(), ..Plugin::new(PluginKind::Sampler) };
        for &(index, value) in &self.set {
            assert!(plugin.set(index, value));
        }
        Channel { plugin, ..Channel::default() }
    }

    fn voice(&self) -> Voice {
        let mut bank = SampleBank::new();
        bank.insert("s".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![self.sample.clone()] }));
        let mut voice = Voice::new(0, &self.channel(), &bank, None, SR as f32, self.key, self.vel, 0.0, 0, self.gate, 0.0).unwrap();
        if let Some(seed) = self.seed {
            voice.seed(seed);
        }
        voice
    }

    /// At most `max` frames of it, both sides.
    fn stereo(&self, max: usize) -> Vec<(f32, f32)> {
        let mut voice = self.voice();
        std::iter::from_fn(|| voice.next()).take(max).collect()
    }

    /// At most `max` frames of its left side.
    fn play(&self, max: usize) -> Vec<f32> {
        self.stereo(max).into_iter().map(|(l, _)| l).collect()
    }
}

/// How much of `hz` there is in `x`, as the amplitude of a sine (`x` a whole number of cycles long).
fn level(x: &[f32], hz: f32) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, s) in x.iter().enumerate() {
        let turn = f64::from(i as f32 * hz / SR as f32) * std::f64::consts::TAU;
        re += f64::from(*s) * turn.cos();
        im += f64::from(*s) * turn.sin();
    }
    (2.0 * (re * re + im * im).sqrt() / x.len() as f64) as f32
}

/// The pitch of a tone in Hz, by how often it crosses zero.
fn pitch(x: &[f32]) -> f32 {
    let crossings = x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    crossings as f32 / 2.0 * SR as f32 / x.len() as f32
}

fn near(a: f32, b: f32, by: f32) -> bool {
    (a - b).abs() <= by
}

/// A cutoff in Hz as the knob has it.
fn cutoff(hz: f32) -> f32 {
    (hz / 20.0).ln() / 1000f32.ln()
}

#[test]
fn the_envelope_holds_and_its_straight_lines_arrive_on_time() {
    let secs = |s: f32| (s * SR as f32) as usize;
    let times = [(sm::ATTACK, 0.1), (sm::HOLD, 0.2), (sm::DECAY, 0.3), (sm::SUSTAIN, 0.5), (sm::RELEASE, 0.25)];
    let note = |curve: f32| Shot { gate: f64::from(SR), ..Shot::looped(vec![1.0; 1600], &[&times[..], &[(sm::CURVE, curve)]].concat()) }.play(usize::MAX);
    let line = note(1.0);
    for (at, want) in [(0.05, 0.5), (0.1, 1.0), (0.2, 1.0), (0.3, 1.0), (0.45, 0.75), (0.6, 0.5), (0.9, 0.5), (1.125, 0.25), (1.2, 0.1)] {
        assert!(near(line[secs(at)], want, 0.01), "linear at {at} s: {}", line[secs(at)]);
    }
    assert!(line.len().abs_diff(secs(1.25)) < 8, "the release takes its time and no longer: {} frames", line.len());
    // Exponential: the same attack and hold, then the curve the plain envelope has (a hundredth is left after the time set).
    let curve = note(0.0);
    assert!(near(curve[secs(0.05)], 0.5, 0.01) && near(curve[secs(0.2)], 1.0, 1e-6) && near(curve[secs(0.3) - 2], 1.0, 1e-6));
    assert!(curve[secs(0.45)] < 0.56 && curve[secs(0.45)] > 0.5 && near(curve[secs(0.6)], 0.5, 0.01), "{}", curve[secs(0.45)]);
    assert!(curve[secs(1.125)] < 0.05 && curve.len() > secs(1.25), "it falls fast and dies away slowly: {}", curve[secs(1.125)]);
    // The delay is the note's: nothing of the sample plays before it.
    assert_eq!(Shot::held(vec![1.0; 800], &[(sm::ENV_DELAY, 0.1)]).voice().delay, secs(0.1));
    // A one-shot plays to its end whatever the envelope says, as it always did.
    let shot = Shot { gate: 100.0, set: [&times[..], &[(sm::CURVE, 1.0)]].concat(), ..Shot::held(vec![1.0; 800], &[]) }.play(usize::MAX);
    assert_eq!((shot.len(), shot[0], shot[799]), (800, 1.0, 1.0));
}

#[test]
fn each_filter_takes_out_its_band() {
    // A low, a middle and a high tone, the cutoff on the middle one.
    let (bands, sample) = ([200.0, 800.0, 3200.0], tones(&[200.0, 800.0, 3200.0], 0.2));
    let heard = |mode: f32, resonance: f32| {
        let out = Shot::looped(sample.clone(), &[(sm::FILTER, mode), (sm::CUTOFF, cutoff(800.0)), (sm::RESONANCE, resonance)]).play(2 * SR as usize);
        bands.map(|hz| level(&out[SR as usize..], hz) / 0.2)
    };
    let [low, mid, high] = heard(0.0, 0.0);
    assert!(near(low, 1.0, 0.01) && near(mid, 1.0, 0.01) && near(high, 1.0, 0.01), "off, it is not there");
    let low12 = heard(1.0, 0.0);
    assert!(low12[0] > 0.8 && low12[2] < 0.1, "low-pass: {low12:?}");
    let low24 = heard(2.0, 0.0);
    assert!(low24[0] > 0.7 && low24[2] < low12[2] / 4.0, "the ladder is twice as steep: {low24:?} against {low12:?}");
    let high12 = heard(3.0, 0.0);
    assert!(high12[0] < 0.1 && high12[2] > 0.8, "high-pass: {high12:?}");
    let band = heard(4.0, 0.5);
    assert!(band[0] < 0.4 && near(band[1], 1.0, 0.1) && band[2] < 0.4, "band-pass: {band:?}");
    let notch = heard(5.0, 0.5);
    assert!(notch[0] > 0.8 && notch[1] < 0.1 && notch[2] > 0.8, "notch: {notch:?}");
    // Resonance lifts what is at the cutoff.
    assert!(heard(1.0, 0.8)[1] > 2.0 * low12[1]);
}

#[test]
fn the_cutoff_follows_the_key_the_velocity_its_envelope_and_the_knob() {
    let sample = tones(&[200.0, 800.0, 3200.0], 0.2);
    let low_pass = [(sm::FILTER, 1.0), (sm::CUTOFF, cutoff(800.0))];
    let second = |shot: Shot| shot.play(2 * SR as usize).split_off(SR as usize);
    // An octave up, the middle tone is at 1600 Hz: an octave over the cutoff, unless that came along.
    let up = |track: f32| level(&second(Shot { key: 72, ..Shot::looped(sample.clone(), &[&low_pass[..], &[(sm::KEY_TRACK, track)]].concat()) }), 1600.0);
    let root = level(&second(Shot::looped(sample.clone(), &low_pass)), 800.0);
    assert!(up(1.0) > 1.8 * up(0.0) && near(up(1.0), root, root * 0.25), "tracked {}, not {}, on the root key {root}", up(1.0), up(0.0));
    // A soft note is darker by the octaves set: at half velocity, two of the four.
    let soft = |amount: f32| level(&second(Shot { vel: 0.5, ..Shot::looped(sample.clone(), &[&low_pass[..], &[(sm::VEL_CUTOFF, amount)]].concat()) }), 800.0);
    assert!(near(soft(0.0), root, 1e-6) && soft(1.0) < root / 3.0, "{} against {root}", soft(1.0));
    // The envelope opens a closed filter six octaves and lets it fall shut again.
    let swept = [(sm::FILTER, 1.0), (sm::CUTOFF, cutoff(200.0)), (sm::FILTER_ENV, 6.0), (sm::FILTER_DECAY, 0.5)];
    let out = Shot::looped(sample.clone(), &swept).play(SR as usize);
    let (open, shut) = (level(&out[80..880], 3200.0), level(&out[8000..8800], 3200.0));
    assert!(open > 0.05 && shut < open / 8.0, "the high tone: {open}, then {shut}");
    // And a held note follows the knob: closed under it, the high tone goes.
    let shot = Shot::looped(sample, &[(sm::FILTER, 1.0)]);
    let (mut voice, mut ch) = (shot.voice(), shot.channel());
    let run = |voice: &mut Voice| level(&(0..SR).map(|_| voice.next().unwrap().0).collect::<Vec<_>>()[8000..], 3200.0);
    let before = run(&mut voice);
    ch.plugin.set(sm::CUTOFF, cutoff(400.0));
    voice.follow(&ch);
    assert!(before > 0.15 && run(&mut voice) < before / 10.0);
}

#[test]
fn the_lfo_moves_level_pan_and_pitch_at_its_rate_and_depth() {
    let ones = || vec![1.0; 1600];
    let swing = |set: &[(usize, f32)]| Shot::looped(ones(), set).play(SR as usize);
    // (Past the half millisecond a held note takes to start.)
    let range = |x: &[f32]| x.iter().skip(16).fold((f32::MAX, f32::MIN), |(lo, hi), s| (lo.min(*s), hi.max(*s)));
    // The level: down by the depth and back, as often a second as the rate says.
    let full = swing(&[(sm::LFO_VOLUME, 1.0)]);
    let (lo, hi) = range(&full);
    assert!(near(lo, 0.0, 0.01) && near(hi, 1.0, 0.01) && near(level(&full, 4.0), 0.5, 0.02), "{lo}..{hi}, {} at 4 Hz", level(&full, 4.0));
    let fast = swing(&[(sm::LFO_VOLUME, 0.5), (sm::LFO_RATE, 8.0)]);
    assert!(near(range(&fast).0, 0.5, 0.01) && near(level(&fast, 8.0), 0.25, 0.02) && level(&fast, 4.0) < 0.01);
    assert!(biggest_step(&full[16..]) < 0.002, "the level is led from step to step");
    // Every shape stays within the depth; the square one is at one end or the other.
    for shape in 1..=4 {
        let (lo, hi) = range(&swing(&[(sm::LFO_VOLUME, 0.6), (sm::LFO_SHAPE, shape as f32), (sm::LFO_RATE, 16.0)]));
        assert!(lo > 0.39 && hi < 1.001 && hi - lo > 0.25, "shape {shape}: {lo}..{hi}");
    }
    // Delayed, it leaves the start of the note alone; faded in, it grows.
    let late = swing(&[(sm::LFO_VOLUME, 1.0), (sm::LFO_RATE, 16.0), (sm::LFO_DELAY, 0.25), (sm::LFO_FADE, 0.5)]);
    assert!(range(&late[..4000]).0 > 0.999 && range(&late[4000..8000]).0 > 0.4 && range(&late[12000..]).0 < 0.02);
    // The pan: the square one puts the note on one side, then the other.
    let sides = Shot::looped(ones(), &[(sm::LFO_PAN, 1.0), (sm::LFO_SHAPE, 3.0)]).stereo(SR as usize);
    assert!(near(sides[1000].0, 0.0, 1e-3) && near(sides[1000].1, 1.0, 1e-3) && near(sides[3000].0, 1.0, 1e-3) && near(sides[3000].1, 0.0, 1e-3));
    // The pitch: an octave either way of 1 kHz, four times a second.
    let tone = Shot::looped(tones(&[1000.0], 0.5), &[(sm::LFO_PITCH, 12.0)]).play(SR as usize);
    let heard: Vec<f32> = tone.chunks(250).map(pitch).collect();
    let (lo, hi) = range(&heard);
    assert!(lo < 560.0 && lo > 440.0 && hi > 1800.0 && hi < 2100.0, "{lo}..{hi} Hz");
    assert_eq!(heard.windows(2).filter(|w| w[0] >= 1000.0 && w[1] < 1000.0).count(), 4, "it comes down through 1 kHz four times");
    // Synced, the tempo sets the rate: a cycle a beat is 2 Hz at 120.
    let shot = Shot::looped(ones(), &[(sm::LFO_VOLUME, 1.0), (sm::LFO_SYNC, 5.0)]);
    let mut voice = shot.voice();
    voice.clock(0.0, 0.0, 120.0);
    let synced: Vec<f32> = (0..SR).map(|_| voice.next().unwrap().0).collect();
    assert!(near(level(&synced, 2.0), 0.5, 0.02));
}

#[test]
fn an_lfo_that_runs_with_the_song_is_where_the_song_is() {
    let tps = 120.0 * f64::from(PPQ) / (60.0 * f64::from(SR));
    let start = |run: f32, beats: f64| {
        let mut voice = Shot::looped(vec![1.0; 1600], &[(sm::LFO_VOLUME, 1.0), (sm::LFO_SYNC, 5.0), (sm::LFO_RUN, run)]).voice();
        voice.clock(beats * f64::from(PPQ), tps, 120.0);
        (0..SR / 2).map(|_| voice.next().unwrap().0).collect::<Vec<f32>>()
    };
    // Per note, a note starts its cycle wherever the song is.
    assert_eq!(start(0.0, 0.0), start(0.0, 0.5));
    // With the song, a note on the beat starts at the cycle's start and one half a beat on at its
    // middle: where the first then is.
    let (on, off) = (start(1.0, 0.0), start(1.0, 0.5));
    assert_eq!(on, start(0.0, 0.0));
    assert!(near(on[2000], 1.0, 0.01) && near(off[2000], 0.0, 0.01), "{} and {}", on[2000], off[2000]);
    assert!(on[4000..].iter().zip(&off).skip(16).all(|(a, b)| near(*a, *b, 0.01)), "half a beat in, the first is where the second starts");
    // So a song sounds the same whatever the size of the blocks it is rendered in.
    let mut plugin = Plugin { sample: "tone".into(), ..Plugin::new(PluginKind::Sampler) };
    for (index, value) in [(sm::ONE_SHOT, 0.0), (sm::LOOP, 1.0), (sm::LFO_VOLUME, 1.0), (sm::LFO_PITCH, 2.0), (sm::LFO_RATE, 3.0), (sm::LFO_RUN, 1.0)] {
        plugin.set(index, value);
    }
    let (project, bank) = (solo(plugin), super::bench::bank());
    let render = |block: usize| {
        let (mut r, mut buf) = (looping(&project, &bank, SR), vec![0.0f32; block * 2]);
        (0..2 * SR as usize / block).flat_map(move |_| {
            r.render(&mut buf);
            buf.clone()
        })
    };
    let (small, large): (Vec<f32>, Vec<f32>) = (render(64).collect(), render(1024).collect());
    let apart = small.iter().zip(&large).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(small.iter().any(|s| s.abs() > 0.05) && apart < 1e-3, "{apart} apart");
}

#[test]
fn the_pitch_falls_into_place_by_the_amount_and_in_the_time_set() {
    let tone = || tones(&[500.0], 0.5);
    let out = Shot::looped(tone(), &[(sm::PITCH_ENV, 12.0), (sm::PITCH_DECAY, 0.5)]).play(SR as usize);
    let heard = |from: usize| pitch(&out[from..from + 640]);
    // An octave up as it starts, half an octave up half way, and its own pitch from the time set on.
    assert!(near(heard(0), 980.0, 50.0) && near(heard(3680), 707.0, 30.0) && near(heard(8000), 500.0, 15.0) && near(heard(12000), 500.0, 15.0));
    let down = Shot::looped(tone(), &[(sm::PITCH_ENV, -12.0), (sm::PITCH_DECAY, 0.5)]).play(640);
    assert!(near(pitch(&down), 255.0, 25.0), "from below: {}", pitch(&down));
    // A soft note is lower by the semitones set: at half velocity, half of them.
    let soft = Shot { vel: 0.5, ..Shot::looped(tone(), &[(sm::VEL_PITCH, 12.0)]) }.play(SR as usize);
    let full = Shot::looped(tone(), &[(sm::VEL_PITCH, 12.0)]).play(SR as usize);
    assert!(near(pitch(&soft), 353.6, 2.0) && near(pitch(&full), 500.0, 1.0), "{} and {}", pitch(&soft), pitch(&full));
}

#[test]
fn what_a_note_draws_at_random_is_its_own_and_the_same_every_time() {
    let seeded = |set: &[(usize, f32)], sample: Vec<f32>, seed: Option<u32>| Shot { seed, ..Shot::once(sample, set) }.play(SR as usize / 2);
    // Where it starts: up to the share of the region set into it.
    let starts = |seed: Option<u32>| seeded(&[(sm::RANDOM_START, 0.5)], ramp(SR as usize), seed);
    let (a, b) = (starts(Some(7)), starts(Some(8)));
    assert_eq!(a, starts(Some(7)));
    assert_eq!(starts(None), starts(None));
    assert!(a[0] != b[0] && [&a, &b, &starts(None)].iter().all(|x| (0.0..0.5).contains(&x[0])), "{} and {}", a[0], b[0]);
    let drawn: Vec<f32> = (0..64).map(|seed| starts(Some(seed))[0]).collect();
    assert!(drawn.iter().any(|at| *at < 0.1) && drawn.iter().any(|at| *at > 0.4), "they are spread over it");
    // How far off its pitch it is: within the cents set, either way.
    let tuned = |seed: u32| pitch(&seeded(&[(sm::DETUNE, 100.0)], tones(&[1000.0], 0.5), Some(seed)));
    let pitches: Vec<f32> = (0..32).map(tuned).collect();
    assert_eq!(tuned(3), tuned(3));
    assert!(pitches.iter().all(|hz| (943.0..=1060.0).contains(hz)), "{pitches:?}");
    assert!(pitches.iter().any(|hz| *hz < 980.0) && pitches.iter().any(|hz| *hz > 1020.0), "{pitches:?}");
    // Nothing set, a seed changes nothing.
    assert_eq!(seeded(&[], ramp(800), Some(7)), seeded(&[], ramp(800), None));
    // In a song the seed is where the note is written: two notes of a pattern differ, every pass of it is the same.
    let mut plugin = Plugin { sample: "tone".into(), ..Plugin::new(PluginKind::Sampler) };
    plugin.set(sm::DETUNE, 100.0);
    plugin.set(sm::RANDOM_START, 0.5);
    let (project, bank) = (solo(plugin), super::bench::bank());
    let pass = || {
        let (mut r, mut buf) = (looping(&project, &bank, SR), vec![0.0f32; 2 * SR as usize]);
        r.render(&mut buf);
        buf
    };
    let (once, again) = (pass(), pass());
    let beat = SR as usize;
    assert!(once == again && once[..beat] != once[beat..2 * beat], "the first beat's chord is not the second's");
}

#[test]
fn a_velocity_starts_a_note_further_in_and_counts_for_as_much_of_its_level_as_set() {
    let soft = |set: &[(usize, f32)], sample: Vec<f32>| {
        let shot = Shot { vel: 0.5, ..Shot::once(sample, set) };
        // The mixer takes the velocity: what is heard is the voice's sound by it.
        shot.play(1)[0] * shot.voice().vel
    };
    assert_eq!(soft(&[], vec![1.0; 800]), 0.5);
    assert!(near(soft(&[(sm::VEL_VOLUME, 0.0)], vec![1.0; 800]), 1.0, 1e-6) && near(soft(&[(sm::VEL_VOLUME, 0.5)], vec![1.0; 800]), 0.75, 1e-6));
    // Half the region at no velocity: a quarter at half.
    assert!(near(soft(&[(sm::VEL_START, 0.5), (sm::VEL_VOLUME, 0.0)], ramp(800)), 0.25, 1e-3));
    assert_eq!(Shot::once(ramp(800), &[(sm::VEL_START, 0.5)]).play(1), [0.0], "at full velocity it starts where it starts");
}

#[test]
fn a_loop_crosses_over_without_a_step_and_a_ping_pong_loop_runs_back_and_forth() {
    let (frames, cross) = (1600, 400);
    let held = |set: &[(usize, f32)]| Shot::looped(ramp(frames), set).play(8000);
    let (hard, crossed) = (held(&[]), held(&[(sm::CROSSFADE, 25.0)]));

    // The ramp jumps from its top to its bottom: crossed over, it comes down as gently as it goes up.
    assert!(biggest_step(&crossed) < 0.5 * biggest_step(&hard) && biggest_step(&crossed) < 0.006, "{} against {}", biggest_step(&crossed), biggest_step(&hard));
    // The loop is shorter by what crossed over, and the same every time round.
    let round = frames - cross;
    assert!((frames..8000 - round).all(|i| near(crossed[i], crossed[i + round], 1e-4)));
    assert_eq!(crossed[..round], hard[..round], "up to the crossfade nothing has changed");
    // At equal power: half way, each side is at the root of a half.
    let level = Shot::looped(vec![1.0; frames], &[(sm::CROSSFADE, 25.0)]).play(4000);
    let top = level.iter().fold(0.0f32, |top, s| top.max(*s));
    assert!(near(top, std::f32::consts::SQRT_2, 1e-3) && near(level[frames - cross / 2], top, 1e-3) && level[100] == 1.0);
    // It is never more than half the loop.
    assert!(held(&[(sm::CROSSFADE, 500.0)]).iter().all(|s| s.is_finite() && s.abs() < 1.5));
    // Backwards, the same from the other end.
    let back = held(&[(sm::CROSSFADE, 25.0), (sm::REVERSE, 1.0)]);
    assert!(biggest_step(&back[16..]) < 0.006 && (frames..8000 - round).all(|i| near(back[i], back[i + round], 1e-4)));
    // Ping-pong: up the ramp, down it and up again, with nothing to cross over.
    let bounce = held(&[(sm::LOOP, 2.0), (sm::CROSSFADE, 25.0)]);
    assert!((1..frames).all(|i| near(bounce[frames - i], bounce[frames + i - 1], 1e-3)) && near(bounce[2 * frames + 200], bounce[200], 2e-3));
    assert!(biggest_step(&bounce) < 0.002);
}

#[test]
fn cubic_interpolation_leaves_less_that_was_not_in_the_sample() {
    // A high tone two octaves down: 750 Hz, and under linear interpolation its images around 4 and 8 kHz.
    let spurious = |how: f32| {
        let shot = Shot { key: 36, ..Shot::held(tones(&[3000.0], 0.5), &[(sm::INTERPOLATION, how)]) };
        let out = shot.play(2 * SR as usize);
        let heard = &out[8000..24000];
        let (all, tone) = (heard.iter().map(|s| s * s).sum::<f32>() / heard.len() as f32, level(heard, 750.0));
        (tone, all - tone * tone / 2.0)
    };
    let ((linear_tone, linear), (cubic_tone, cubic)) = (spurious(0.0), spurious(1.0));
    assert!(linear > 1e-4 && cubic < linear / 4.0, "{cubic} against {linear}");
    assert!(cubic_tone > linear_tone && near(cubic_tone, 0.5, 0.03), "and more of the tone itself: {cubic_tone} against {linear_tone}");
}

/// A sampler with everything it has turned on.
fn everything() -> Plugin {
    let mut plugin = Plugin { sample: "tone".into(), ..Plugin::new(PluginKind::Sampler) };
    let set = [
        (sm::ONE_SHOT, 0.0),
        (sm::LOOP, 1.0),
        (sm::RELEASE, 0.2),
        (sm::ENV_DELAY, 0.01),
        (sm::HOLD, 0.05),
        (sm::CURVE, 1.0),
        (sm::FILTER, 2.0),
        (sm::CUTOFF, 0.6),
        (sm::RESONANCE, 0.7),
        (sm::KEY_TRACK, 0.5),
        (sm::VEL_CUTOFF, 0.5),
        (sm::FILTER_ENV, 3.0),
        (sm::LFO_SHAPE, 4.0),
        (sm::LFO_RATE, 6.0),
        (sm::LFO_DELAY, 0.02),
        (sm::LFO_FADE, 0.1),
        (sm::LFO_PITCH, 1.0),
        (sm::LFO_CUTOFF, 2.0),
        (sm::LFO_VOLUME, 0.5),
        (sm::LFO_PAN, 0.5),
        (sm::LFO_RUN, 1.0),
        (sm::PITCH_ENV, 12.0),
        (sm::DETUNE, 20.0),
        (sm::VEL_PITCH, 2.0),
        (sm::VEL_START, 0.2),
        (sm::RANDOM_START, 0.2),
        (sm::CROSSFADE, 20.0),
        (sm::VEL_VOLUME, 0.5),
        (sm::INTERPOLATION, 1.0),
    ];
    for (index, value) in set {
        assert!(plugin.set(index, value));
    }
    plugin
}

#[test]
fn a_sampler_that_asks_for_nothing_new_is_the_sampler_it_was() {
    let bits = |x: Vec<(f32, f32)>| x.into_iter().flat_map(|(l, r)| [l.to_bits(), r.to_bits()]).collect::<Vec<_>>();
    // A file from before holds the parameters there were then: it plays as one that names the rest as they come.
    for old in [vec![(sm::ONE_SHOT, 0.0), (sm::LOOP, 1.0), (sm::DECLICK, 5.0)], vec![(sm::REVERSE, 1.0), (sm::TUNE, 30.0)], vec![(sm::LOOP, 2.0)]] {
        let shot = Shot { gate: 3000.0, vel: 0.7, seed: Some(9), ..Shot::held(tones(&[440.0], 0.4), &old) };
        let (mut then, mut named) = (shot.channel(), shot.channel());
        then.plugin.params.truncate(sm::CLASSIC);
        for (index, d) in PluginKind::Sampler.params().iter().enumerate().skip(sm::CLASSIC) {
            assert!(named.plugin.set(index, d.default));
        }
        let play = |ch: &Channel| {
            let mut bank = SampleBank::new();
            bank.insert("s".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![shot.sample.clone()] }));
            let mut voice = Voice::new(0, ch, &bank, None, SR as f32, 67, 0.7, 0.0, 0, 3000.0, 0.0).unwrap();
            voice.seed(9);
            bits(std::iter::from_fn(|| voice.next()).take(SR as usize).collect())
        };
        assert!(play(&then) == play(&named) && play(&then).len() > 3000, "{old:?}");
    }
    // What plays it is what did: the fingerprints of `tests_exact` and `tests_realtime` are of
    // this sampler with its first parameters turned, and hold. Here, that every new parameter
    // comes at the setting that leaves the voice without anything to shape it with.
    assert!(super::sculpt::Sculpt::of(&Plugin::new(PluginKind::Sampler), 60.0, 0.5, false, 44100.0).is_none());
    assert_eq!(PluginKind::Sampler.params().len(), sm::INTERPOLATION + 1);
}

#[test]
fn with_everything_on_a_warm_renderer_allocates_nothing() {
    let (project, bank) = (solo(everything()), super::bench::bank());
    for block in [64, 1024] {
        let (mut r, mut buf) = (looping(&project, &bank, 44100), vec![0.0f32; block * 2]);
        let mut play = |r: &mut Renderer, secs: usize| (0..secs * 44100 / block).map(|_| r.render(&mut buf)).count();
        // Round the bar a few times: as many notes have sounded together as ever will.
        play(&mut r, 8);
        let warm = (r.load.allocations, r.held());
        assert!(warm.0 > 0, "the first notes' shaping was made, and counted");
        play(&mut r, 8);
        assert_eq!((r.load.allocations, r.held()), warm, "{block} frames a block");
        assert!(r.voice_count() > 0);
    }
}

#[test]
fn no_setting_makes_it_anything_but_finite_and_bounded() {
    let params = PluginKind::Sampler.params();
    // Everything on, and each parameter in turn at either end of its range; then all at one end.
    let mut turns: Vec<Plugin> = vec![everything()];
    for (index, d) in params.iter().enumerate() {
        for end in [d.min, d.max] {
            let mut plugin = everything();
            plugin.set(index, end);
            turns.push(plugin);
        }
    }
    for end in [0.0, 1.0] {
        let mut plugin = everything();
        for (index, d) in params.iter().enumerate() {
            plugin.set(index, d.min + (d.max - d.min) * end);
        }
        turns.push(plugin);
    }
    let mut bank = SampleBank::new();
    bank.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![tones(&[220.0, 3100.0], 0.5), tones(&[330.0], 0.9)] }));
    for plugin in turns {
        let ch = Channel { plugin, ..Channel::default() };
        for (key, vel, gate) in [(60, 1.0, 2000.0), (0, 0.0, f64::INFINITY), (127, 1.5, 10.0)] {
            // A sampler whose region is empty has no voice, and that is all right.
            let Some(mut voice) = Voice::new(0, &ch, &bank, None, SR as f32, key, vel, 0.0, 0, gate, 0.0) else { continue };
            voice.clock(1234.5, 0.01, 522.0);
            voice.seed(u32::MAX);
            let peak = std::iter::from_fn(|| voice.next())
                .take(6000)
                .fold(0.0f32, |peak, (l, r)| if l.is_finite() && r.is_finite() { peak.max(l.abs()).max(r.abs()) } else { f32::INFINITY });
            assert!(peak < 24.0, "{:?} on key {key} at {vel}: {peak}", ch.plugin.params);
        }
    }
}

/// What the shaping costs: an eight-note chord of the plain sampler and of one with everything
/// on, in milliseconds of one core per second of audio (see [`super::bench`]).
#[test]
#[ignore = "a benchmark: run it in a release build, see the first lines of bench.rs"]
fn bench_sampler_shaped() {
    let plain = Plugin { sample: "tone".into(), ..Plugin::new(PluginKind::Sampler) };
    for (name, plugin) in [("plain", plain), ("everything on", everything())] {
        let (mut r, mut buf) = (looping(&solo(plugin), &super::bench::bank(), 44100), vec![0.0f32; 512]);
        let (ms, worst, _) = super::bench::cost(44100, 256, (8, 4.0), || r.render(&mut buf));
        println!("{name:<16}{ms:.2} ms a second of audio (worst block {worst:.3} ms)");
    }
}

#[test]
fn a_key_struck_under_a_pitch_curve_starts_at_the_curves_pitch() {
    // A held sine sample, and a pitch curve an octave up (12 of its 48 semitones either way) over the song.
    let struck = |curve: bool| {
        let mut p = Project::default();
        let ch = p.add_channel(Shot::looped(tones(&[440.0], 0.5), &[]).channel()).unwrap();
        let target = Target::ChannelPitch { channel: p.channels[ch].id };
        p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, 0.625)], ..Default::default() }];
        p.clips = vec![Clip {
            track: 0,
            start: 0,
            len: 16 * 384,
            offset: 0,
            source: ClipSource::Automation { index: 0 },
            muted: !curve,
            group: 0,
            audio: Default::default(),
        }];
        let mut bank = SampleBank::new();
        bank.insert("s".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![tones(&[440.0], 0.5)] }));
        let mut r = Renderer::new(Arc::new(p), Arc::new(bank), SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        let mut block = vec![0.0f32; 2 * 512];
        r.render(&mut block);
        r.note_on(ch, 60, 1.0);
        let mut out = vec![0.0f32; 2 * 4000];
        r.render(&mut out);
        pitch(&out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>())
    };
    let (base, bent) = (struck(false), struck(true));
    assert!(base > 300.0 && bent > base * 1.9 && bent < base * 2.1, "{base} {bent}");
}

#[test]
fn a_wheel_written_into_its_pitch_curve_is_heard_once_from_the_first_key() {
    // The pitch curve holds the wheel's bend (an octave up) and the wheel is still up, being written.
    let struck = |bent: bool, read_first: bool| {
        let mut p = Project::default();
        let ch = p.add_channel(Shot::looped(tones(&[440.0], 0.5), &[]).channel()).unwrap();
        p.channels[ch].settings.bend_range = 12.0;
        let target = Target::ChannelPitch { channel: p.channels[ch].id };
        p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, 0.625)], ..Default::default() }];
        let source = ClipSource::Automation { index: 0 };
        p.clips = vec![Clip { track: 0, start: 0, len: 16 * 384, offset: 0, source, muted: !bent, group: 0, audio: Default::default() }];
        let mut bank = SampleBank::new();
        bank.insert("s".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![tones(&[440.0], 0.5)] }));
        let mut r = Renderer::new(Arc::new(p), Arc::new(bank), SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        if bent {
            r.bend(ch, 1.0);
            r.bend_written(ch, true);
        }
        // Struck before a block has read the curve, or after.
        if read_first {
            r.render(&mut vec![0.0f32; 2 * 512]);
        }
        r.note_on(ch, 60, 1.0);
        let mut out = vec![0.0f32; 2 * 4000];
        // (The wheel glides over the first block.)
        out.chunks_mut(2 * 250).for_each(|block| r.render(block));
        pitch(&out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>())
    };
    let base = struck(false, true);
    for read_first in [false, true] {
        let bent = struck(true, read_first);
        assert!(base > 300.0 && bent > base * 1.9 && bent < base * 2.1, "{read_first}: {base} {bent}");
    }
}

/// A tonal sample and a curve of its channel's pitch at `level` over the first bar, in song mode.
fn sample_under_pitch(level: f32) -> (Renderer, usize) {
    let mut p = Project::default();
    let ch = p.add_channel(Shot::looped(tones(&[440.0], 0.5), &[]).channel()).unwrap();
    p.channels[ch].settings.bend_range = 12.0;
    let target = Target::ChannelPitch { channel: p.channels[ch].id };
    p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, level)], ..Default::default() }];
    let source = ClipSource::Automation { index: 0 };
    p.clips = vec![Clip { track: 0, start: 0, len: 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
    let mut bank = SampleBank::new();
    bank.insert("s".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![tones(&[440.0], 0.5)] }));
    let mut r = Renderer::new(Arc::new(p), Arc::new(bank), SR as f32);
    r.mode = PlayMode::Song;
    r.play();
    (r, ch)
}

/// The pitch of what `r` plays over the next 4000 frames.
fn heard_pitch(r: &mut Renderer) -> f32 {
    let mut out = vec![0.0f32; 2 * 4000];
    out.chunks_mut(2 * 250).for_each(|block| r.render(block));
    pitch(&out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>())
}

#[test]
fn a_sample_struck_with_the_wheel_written_keeps_its_pitch_as_the_take_plays_it_back() {
    let (mut base, ch) = sample_under_pitch(0.5);
    base.note_on(ch, 60, 1.0);
    let base = heard_pitch(&mut base);
    // The curve holds the bend the wheel wrote; the key is struck with the wheel up, then the wheel
    // is let go. Played back, the curve gives the note its pitch as it starts, and it keeps it.
    let (mut r, ch) = sample_under_pitch(0.625);
    r.bend(ch, 1.0);
    r.bend_written(ch, true);
    r.note_on(ch, 60, 1.0);
    let bent = heard_pitch(&mut r);
    r.bend(ch, 0.0);
    let let_go = heard_pitch(&mut r);
    assert!(base > 300.0 && bent > base * 1.9 && bent < base * 2.1, "{base} {bent}");
    assert!(let_go > base * 1.9 && let_go < base * 2.1, "{base} {let_go}");
}

#[test]
fn a_key_struck_after_a_seek_starts_at_the_pitch_there() {
    let (mut base, ch) = sample_under_pitch(0.5);
    base.note_on(ch, 60, 1.0);
    let base = heard_pitch(&mut base);
    // A block read the +12 curve of the first bar; the song then jumps past it.
    let (mut r, ch) = sample_under_pitch(0.625);
    r.render(&mut vec![0.0f32; 2 * 512]);
    r.seek(3.0 * 384.0);
    r.note_on(ch, 60, 1.0);
    let after = heard_pitch(&mut r);
    assert!(base > 300.0 && after > base * 0.95 && after < base * 1.05, "{base} {after}");
}

#[test]
fn a_wheel_being_written_is_heard_no_further_than_its_curve_can_hold() {
    const RATE: f32 = 48000.0;
    let pitch = |x: &[f32]| {
        let matched = |lag: usize| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>();
        let lags = 24..800;
        let best = lags.clone().map(matched).fold(0.0f32, f32::max);
        lags.into_iter().find(|&lag| best > 1e-6 && matched(lag) >= 0.95 * best).map_or(0.0, |lag| RATE / lag as f32)
    };
    // The channel 36 semitones up, then the wheel an octave up: 48, the most a pitch curve holds.
    // Then two octaves on a 24-semitone range: 60, which the curve holds as 48.
    let heard = |range: f32, wheel: f32| {
        let mut p = Project::default();
        let ch = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), pitch: 36.0, ..Channel::default() }).unwrap();
        p.channels[ch].settings.bend_range = range;
        let target = Target::ChannelPitch { channel: p.channels[ch].id };
        p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, 1.0)], ..Default::default() }];
        let source = ClipSource::Automation { index: 0 };
        p.clips = vec![Clip { track: 0, start: 0, len: 16 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
        let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE);
        r.mode = PlayMode::Song;
        r.play();
        r.bend(ch, wheel);
        r.bend_written(ch, true);
        r.render(&mut vec![0.0f32; 2 * 500]);
        r.note_on(ch, 24, 1.0);
        let mut out = vec![0.0f32; 2 * 4000];
        out.chunks_mut(2 * 250).for_each(|block| r.render(block));
        pitch(&out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>())
    };
    let (at_most, past) = (heard(12.0, 1.0), heard(24.0, 1.0));
    assert!(at_most > 0.0 && (past - at_most).abs() <= 0.03 * at_most, "{past} Hz past the curve's range, {at_most} Hz at its end");
}

#[test]
fn a_wheel_being_written_is_heard_as_the_curve_under_an_empty_one_holds_it() {
    // An octave up, written into the whole-range curve; `over` it lies a narrow one, with a point or empty.
    let heard = |over: Option<bool>| {
        let (r, ch) = sample_under_pitch(0.625);
        let mut p = Project::clone(&r.project);
        if let Some(empty) = over {
            let points = if empty { vec![] } else { vec![loopcraft_project::AutoPoint::at(0, 1.0)] };
            p.automation.push(loopcraft_project::AutomationClip { points, min: 0.4, max: 0.55, ..p.automation[0].clone() });
            p.clips.push(Clip { track: 1, source: ClipSource::Automation { index: 1 }, ..p.clips[0].clone() });
        }
        let mut r = Renderer::new(Arc::new(p), r.bank.clone(), SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        r.bend(ch, 1.0);
        r.bend_written(ch, true);
        r.note_on(ch, 60, 1.0);
        heard_pitch(&mut r)
    };
    let (alone, under_empty, under_narrow) = (heard(None), heard(Some(true)), heard(Some(false)));
    assert!((under_empty / alone - 1.0).abs() < 0.03, "{under_empty} under an empty curve, {alone} alone");
    assert!(under_narrow < alone * 0.8, "{under_narrow} within the narrow curve that plays, {alone} alone");
}

#[test]
fn a_wheel_being_written_bends_its_held_note_again_once_the_curve_is_undone() {
    const RATE: f32 = 48000.0;
    let pitch = |x: &[f32]| {
        let matched = |lag: usize| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>();
        let lags = 24..800;
        let best = lags.clone().map(matched).fold(0.0f32, f32::max);
        lags.into_iter().find(|&lag| best > 1e-6 && matched(lag) >= 0.95 * best).map_or(0.0, |lag| RATE / lag as f32)
    };
    let mut p = Project::default();
    let ch = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() }).unwrap();
    p.channels[ch].settings.bend_range = 12.0;
    let bare = p.clone();
    // The take wrote the wheel, an octave up, into the channel's pitch curve.
    let target = Target::ChannelPitch { channel: p.channels[ch].id };
    p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, 0.625)], ..Default::default() }];
    let source = ClipSource::Automation { index: 0 };
    p.clips = vec![Clip { track: 0, start: 0, len: 16 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE);
    r.mode = PlayMode::Song;
    r.play();
    r.bend(ch, 1.0);
    r.bend_written(ch, true);
    r.render(&mut vec![0.0f32; 2 * 500]);
    r.note_on(ch, 60, 1.0);
    r.render(&mut vec![0.0f32; 2 * 2000]);
    // Undone, the curve is gone and the wheel is still up: the held note stays an octave up.
    r.set_project(Arc::new(bare));
    let mut out = vec![0.0f32; 2 * 4000];
    out.chunks_mut(2 * 250).for_each(|block| r.render(block));
    let heard = pitch(&out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>());
    let octave = 2.0 * 261.63;
    assert!((heard - octave).abs() < 0.05 * octave, "{heard} Hz, not an octave up");
}

#[test]
fn a_held_note_follows_its_channels_pitch_from_one_end_of_its_range_to_the_other() {
    use super::voice::HeldPitch;
    const RATE: f32 = 48000.0;
    // Struck with the channel 26 semitones down, then taken 26 up: 52 semitones in all.
    let held = |kind: PluginKind, key: u8, from: f32, to: f32| {
        let mut p = Project::default();
        let mut plugin = Plugin { sample: "kit".into(), samples: vec!["kit".into(); 16], ..Plugin::new(kind) };
        if kind == PluginKind::ToneGen {
            plugin.set(loopcraft_project::tone_gen::SIGNAL, 3.0);
        }
        let ch = p.add_channel(Channel { plugin, ..Channel::default() }).unwrap();
        let target = Target::ChannelPitch { channel: p.channels[ch].id };
        p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, from)], ..Default::default() }];
        let source = ClipSource::Automation { index: 0 };
        p.clips = vec![Clip { track: 0, start: 0, len: 16 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
        let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(super::tests::kit()), RATE);
        r.mode = PlayMode::Song;
        r.play();
        r.render(&mut vec![0.0f32; 2 * 500]);
        r.note_on(ch, key, 1.0);
        r.render(&mut vec![0.0f32; 2 * 500]);
        p.automation[0].points = vec![loopcraft_project::AutoPoint::at(0, to)];
        r.set_project(Arc::new(p));
        let mut out = vec![0.0f32; 2 * 4000];
        out.chunks_mut(2 * 250).for_each(|block| r.render(block));
        out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>()
    };
    let pitch = |x: &[f32]| {
        let matched = |lag: usize| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>();
        let lags = 24..800;
        let best = lags.clone().map(matched).fold(0.0f32, f32::max);
        lags.into_iter().find(|&lag| best > 1e-6 && matched(lag) >= 0.95 * best).map_or(0.0, |lag| RATE / lag as f32)
    };
    // (The curve's middle is the channel's own pitch; its ends are 48 semitones either way.)
    let (down, up) = (0.5 - 26.0 / 96.0, 0.5 + 26.0 / 96.0);
    // (The string of the Pluck, read many steps a frame this far above the key it was struck at,
    // has no pitch this measure finds; the test below measures it up to two octaves.)
    let speeds = |kind: &&PluginKind| kind.is_generator() && HeldPitch::of(**kind) == HeldPitch::Speeds && **kind != PluginKind::Pluck;
    for &kind in PluginKind::ALL.iter().filter(speeds) {
        let (struck, moved) = (pitch(&held(kind, 76, 0.5, 0.5)), pitch(&held(kind, 50, down, up)));
        assert!(struck > 0.0 && (moved - struck).abs() <= 0.1 * struck, "{kind:?}: {moved} Hz, not {struck}");
    }
}

#[test]
fn every_built_in_instrument_takes_a_wheel_written_over_a_held_note_as_the_take_plays_it_back() {
    use super::voice::HeldPitch;
    // (Fine enough that a lag of whole frames tells an octave from a seventh.)
    const RATE: f32 = 48000.0;
    // A key held under a pitch curve at its middle; then, as a recording does, the wheel goes up a
    // full octave and the curve takes the bend. Played back, the curve moves the held note alike.
    let held = |kind: PluginKind, key: u8, written: bool| {
        let mut p = Project::default();
        let mut plugin = Plugin { sample: "kit".into(), samples: vec!["kit".into(); 16], ..Plugin::new(kind) };
        // (The test tone's sine: its noise has no pitch to hear.)
        if kind == PluginKind::ToneGen {
            plugin.set(loopcraft_project::tone_gen::SIGNAL, 3.0);
        }
        let ch = p.add_channel(Channel { plugin, ..Channel::default() }).unwrap();
        p.channels[ch].settings.bend_range = 12.0;
        let target = Target::ChannelPitch { channel: p.channels[ch].id };
        p.automation = vec![loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, 0.5)], ..Default::default() }];
        let source = ClipSource::Automation { index: 0 };
        p.clips = vec![Clip { track: 0, start: 0, len: 16 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
        let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(super::tests::kit()), RATE);
        r.mode = PlayMode::Song;
        r.play();
        r.render(&mut vec![0.0f32; 2 * 500]);
        r.note_on(ch, key, 1.0);
        r.render(&mut vec![0.0f32; 2 * 500]);
        if written {
            p.automation[0].points = vec![loopcraft_project::AutoPoint::at(0, 0.625)];
            r.set_project(Arc::new(p));
            r.bend(ch, 1.0);
            r.bend_written(ch, true);
        }
        let mut out = vec![0.0f32; 2 * 4000];
        out.chunks_mut(2 * 250).for_each(|block| r.render(block));
        out.iter().step_by(2).skip(1000).copied().collect::<Vec<_>>()
    };
    // The pitch in Hz of a tone of any colour: its shortest lag that matches it nearly as well as
    // the best one does (up to 2 kHz). 0 for silence.
    let pitch = |x: &[f32]| {
        let matched = |lag: usize| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>();
        let lags = 24..800;
        let best = lags.clone().map(matched).fold(0.0f32, f32::max);
        lags.into_iter().find(|&lag| best > 1e-6 && matched(lag) >= 0.95 * best).map_or(0.0, |lag| RATE / lag as f32)
    };
    for &kind in PluginKind::ALL.iter().filter(|kind| kind.is_generator()) {
        // As high as the key an octave up, struck as it is; or as the key was.
        let (from, up, to) = (pitch(&held(kind, 60, false)), pitch(&held(kind, 72, false)), pitch(&held(kind, 60, true)));
        let like = |a: f32, b: f32| (a - b).abs() <= 0.1 * b;
        match HeldPitch::of(kind) {
            HeldPitch::Reads | HeldPitch::Speeds => assert!(up > from && like(to, up), "{kind:?} should go up with the wheel: {from} {up} {to}"),
            HeldPitch::Keeps => assert!(like(to, from), "{kind:?} should keep its pitch: {from} {to}"),
        }
    }
}
