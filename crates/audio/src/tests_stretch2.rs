//! Stretched audio clips under a tempo curve: their beats stay on the grid, and the copy made
//! along the curve is kept until the curve or the clip changes. And the convolution reverb: a new
//! response is gone over to without a step, and the mix leaves the tail to ring out.

use super::tests::biggest_step;
use super::tests_more::rms;
use super::*;
use loopcraft_project::{AudioProps, AutoPoint, AutomationClip, Channel, Clip, EffectSlot, PPQ, Plugin, PluginKind, TEMPO_RANGE, convolution as cv, sampler};

const SR: u32 = 48000;
/// The sample: a click on each of eight beats at 100 BPM, at 24 kHz.
const BEATS: u32 = 8;
const BEAT_FRAMES: usize = 14400;

fn clip(track: usize, start: u32, len: u32, source: ClipSource) -> Clip {
    Clip { track, start, len, offset: 0, source, muted: false, group: 0, audio: Default::default() }
}

/// A song at 130 BPM with the click sample as an audio clip from its start, stretched to tempo at
/// `quality`, and, given one, a tempo curve along the clip from the first to the second BPM.
fn song(quality: f32, ramp: Option<(f32, f32)>) -> (Project, Arc<SampleBank>) {
    let mut p = Project::default();
    let mut plugin = Plugin { sample: "clicks".into(), ..Plugin::new(PluginKind::Sampler) };
    for (param, value) in [(sampler::STRETCH, 1.0), (sampler::TEMPO, 100.0), (sampler::QUALITY, quality)] {
        assert!(plugin.set(param, value));
    }
    let ch = p.add_channel(Channel { plugin, volume: 1.0, ..Channel::default() }).unwrap();
    p.clips.push(clip(0, 0, BEATS * PPQ, ClipSource::Audio { channel: p.channels[ch].id }));
    if let Some((from, to)) = ramp {
        let value = |bpm: f32| (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
        let points = vec![AutoPoint::at(0, value(from)), AutoPoint::at(BEATS * PPQ, value(to))];
        p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
        p.clips.push(clip(1, 0, BEATS * PPQ, ClipSource::Automation { index: 0 }));
    }
    let mut clicks = vec![0.0f32; BEATS as usize * BEAT_FRAMES];
    for beat in 0..BEATS as usize {
        for (i, s) in clicks.iter_mut().skip(beat * BEAT_FRAMES).take(48).enumerate() {
            *s = if i % 2 == 0 { 0.8 } else { -0.8 };
        }
    }
    let mut bank = SampleBank::new();
    bank.insert("clicks".into(), Arc::new(AudioBuffer { sample_rate: 24000, channels: vec![clicks] }));
    (p, Arc::new(bank))
}

/// Where the clicks of a render start, in seconds: the first loud frame after 50 ms of quiet.
fn clicks(out: &AudioBuffer) -> Vec<f64> {
    let (mut found, mut quiet) = (Vec::new(), usize::MAX);
    for (i, s) in out.channels[0].iter().enumerate() {
        if s.abs() > 0.1 {
            if quiet > out.sample_rate as usize / 20 {
                found.push(i as f64 / f64::from(out.sample_rate));
            }
            quiet = 0;
        } else {
            quiet = quiet.saturating_add(1);
        }
    }
    found
}

/// The copy the song's audio clip plays under its tempo curve, if it has one.
fn copy(stretched: &Stretched, p: &Project, bank: &SampleBank) -> Option<Arc<AudioBuffer>> {
    let clip = p.clips.first()?;
    let ClipSource::Audio { channel } = clip.source else { return None };
    let source = bank.get(&p.channels.iter().find(|ch| ch.id == channel)?.plugin.sample)?;
    stretched.clip(channel, source, clip, 0.0).map(|(audio, _)| audio.clone())
}

/// The song played once through `r`, as an offline render plays it.
fn played(mut r: Renderer) -> AudioBuffer {
    (r.mode, r.looping) = (PlayMode::Song, false);
    r.play();
    let (mut out, mut block) = (AudioBuffer { sample_rate: SR, channels: vec![Vec::new()] }, [0.0f32; 2048]);
    while r.playing {
        r.render(&mut block);
        out.channels[0].extend(block.as_chunks::<2>().0.iter().map(|f| f[0]));
    }
    out
}

/// How far the worst of the eight clicks of a render is from its beat of `p`, in seconds.
fn off_the_grid(out: &AudioBuffer, p: &Project) -> f64 {
    let found = clicks(out);
    assert_eq!(found.len(), BEATS as usize, "{found:?}");
    (0..BEATS).zip(&found).map(|(beat, at)| (at - song_secs(p, f64::from(beat * PPQ))).abs()).fold(0.0, f64::max)
}

#[test]
fn a_stretched_clip_under_a_tempo_ramp_lands_every_beat_on_the_grid() {
    // A tonal stretch puts a click anywhere within the reach of its search (half a 20 ms hop), ramp or none.
    for (quality, within) in [(1.0, 0.001), (0.0, 0.02)] {
        let (p, bank) = song(quality, Some((60.0, 120.0)));
        let off = off_the_grid(&render_offline(Arc::new(p.clone()), bank.clone(), SR, PlayMode::Song, 0.0), &p);
        println!("quality {quality}: the worst click is {:.3} ms off its beat", off * 1000.0);
        assert!(off < within, "quality {quality}: {off} s off");

        // With only the stored tempo's copy to play, as it was: the clicks run away from the beats.
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
        r.set_stretched(Arc::new(Stretched::build(&song(quality, None).0, &bank, &Stretched::default())));
        assert!(copy(&r.stretched, &p, &bank).is_none());
        let before = off_the_grid(&played(r), &p);
        println!("quality {quality}: left at the stored tempo it was {:.0} ms off", before * 1000.0);
        assert!(before > 0.5, "{before}");
    }
}

#[test]
fn a_clip_repitched_at_its_length_under_a_tempo_ramp_stays_on_the_grid_apart_from_its_sibling() {
    // The clip an octave down at its own length, and an unchanged sibling just like it on another track.
    let (mut p, bank) = song(1.0, Some((60.0, 120.0)));
    p.clips[0].audio = AudioProps { transpose: -12.0, keep_length: true, ..AudioProps::default() };
    p.clips.push(Clip { track: 2, audio: AudioProps::default(), ..p.clips[0].clone() });
    let made = Stretched::build(&p, &bank, &Stretched::default());
    let channel = p.channels.last().unwrap().id;
    let (low, plain) = (made.clip(channel, &bank["clicks"], &p.clips[0], 0.0).unwrap().0, made.clip(channel, &bank["clicks"], &p.clips[2], 0.0).unwrap().0);
    assert!(made.fits(&p, &bank) && !Arc::ptr_eq(low, plain) && low.sample_rate * 2 == plain.sample_rate, "{} {}", low.sample_rate, plain.sample_rate);
    // Each alone: every click on its beat, the low one at half the frequency of the other's.
    let alone = |muted: usize| {
        let mut q = p.clone();
        q.clips[muted].muted = true;
        let out = render_offline(Arc::new(q.clone()), bank.clone(), SR, PlayMode::Song, 0.0);
        let at = out.channels[0].iter().position(|s| s.abs() > 0.1).unwrap();
        let crossings = out.channels[0][at..at + 40].windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        (off_the_grid(&out, &q), crossings)
    };
    let ((low_off, low_crossings), (plain_off, plain_crossings)) = (alone(2), alone(0));
    assert!(low_off < 0.002 && plain_off < 0.002, "{low_off} {plain_off} s off");
    assert!(low_crossings * 3 < plain_crossings * 2, "{low_crossings} against {plain_crossings} crossings");
}

#[test]
fn a_sibling_stretched_twice_under_a_tempo_ramp_keeps_its_own_copy() {
    // Both an octave down where they lie alike: one at its length, one stretched twice and trimmed to the same length.
    let (mut p, bank) = song(1.0, Some((60.0, 120.0)));
    p.clips[0].audio = AudioProps { transpose: -12.0, keep_length: true, ..AudioProps::default() };
    p.clips.push(Clip { track: 2, audio: AudioProps { transpose: -12.0, stretch: 2.0, ..AudioProps::default() }, ..p.clips[0].clone() });
    let made = Stretched::build(&p, &bank, &Stretched::default());
    let channel = p.channels.last().unwrap().id;
    assert!(made.clip(channel, &bank["clicks"], &p.clips[0], 0.0).is_some() && made.clip(channel, &bank["clicks"], &p.clips[2], 0.0).is_none());
    let alone = |muted: usize| {
        let mut q = p.clone();
        q.clips[muted].muted = true;
        (render_offline(Arc::new(q.clone()), bank.clone(), SR, PlayMode::Song, 0.0), q)
    };
    let (out, q) = alone(2);
    assert!(off_the_grid(&out, &q) < 0.002, "the clip at its length follows the curve");
    // The stretched one plays the stored tempo's beats twice as far apart, whatever the curve does.
    let found = clicks(&alone(0).0);
    let apart = 2.0 * 60.0 / f64::from(sane_tempo(p.tempo));
    assert!(found.len() >= 4 && found.windows(2).all(|w| (w[1] - w[0] - apart).abs() < 0.01), "{found:?}, {apart} s apart");
}

#[test]
fn a_clip_at_a_steady_tempo_plays_the_copy_it_always_did() {
    // No tempo curve, and one that ends where the clip starts: the clip has no copy of its own.
    let (steady, bank) = song(0.0, None);
    let made = Stretched::build(&steady, &bank, &Stretched::default());
    assert!(copy(&made, &steady, &bank).is_none() && made.fits(&steady, &bank));
    let out = render_offline(Arc::new(steady.clone()), bank.clone(), SR, PlayMode::Song, 0.0);
    println!("steady, tonal: the worst click is {:.3} ms off its beat", off_the_grid(&out, &steady) * 1000.0);
    assert!(off_the_grid(&out, &steady) < 0.02);

    let (mut apart, _) = song(0.0, Some((60.0, 120.0)));
    apart.clips[0].start = BEATS * PPQ;
    let made = Stretched::build(&apart, &bank, &Stretched::default());
    assert!(copy(&made, &apart, &bank).is_none() && made.fits(&apart, &bank) && made.fits(&steady, &bank));
    // So what it plays after the ramp is the steady song, sample for sample.
    let late = render_offline(Arc::new(apart.clone()), bank, SR, PlayMode::Song, 0.0);
    let first = |x: &AudioBuffer| x.channels[0].iter().position(|s| s.abs() > 0.1).unwrap();
    let (from, was) = (first(&late), first(&out));
    assert!(late.channels[0][from..from + 3 * SR as usize] == out.channels[0][was..was + 3 * SR as usize]);
}

#[test]
fn a_clip_started_before_the_copy_of_a_sample_read_again_is_made_plays_the_new_audio() {
    let (p, bank) = song(1.0, Some((60.0, 120.0)));
    let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
    assert!(copy(&r.stretched, &p, &bank).is_some());
    // The file is read again (silence under the same name) and the clip starts before its copy along the curve is made.
    let mut replaced = (*bank).clone();
    replaced.insert("clicks".into(), Arc::new(AudioBuffer { sample_rate: 24000, channels: vec![vec![0.0; BEATS as usize * BEAT_FRAMES]] }));
    let replaced = Arc::new(replaced);
    drop(r.set_bank(replaced.clone()));
    assert!(copy(&r.stretched, &p, &replaced).is_none());
    r.mode = PlayMode::Song;
    r.play();
    let (mut block, mut loudest) = ([0.0f32; 512], 0.0f32);
    for _ in 0..40 {
        r.render(&mut block);
        loudest = block.iter().fold(loudest, |m, s| m.max(s.abs()));
    }
    assert!(loudest < 1e-3, "the old clicks play: {loudest}");
    // Once made, the copy is of the new audio.
    let made = Stretched::build(&p, &replaced, &r.stretched());
    assert!(copy(&made, &p, &replaced).is_some_and(|audio| audio.channels.iter().flatten().all(|s| *s == 0.0)));
}

#[test]
fn the_copy_along_a_curve_is_made_once_and_again_when_the_curve_or_the_clip_moves() {
    let (mut p, bank) = song(1.0, Some((60.0, 120.0)));
    let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
    let first = copy(&r.stretched, &p, &bank).unwrap();
    // As long as the ramp from 60 to 120 BPM takes: 8 beats over ln 2 beats a second.
    let secs = first.frames() as f64 / f64::from(first.sample_rate);
    assert!((secs - 8.0 * std::f64::consts::LN_2).abs() < 0.01 && (secs - song_secs(&p, 768.0)).abs() < 0.001, "{secs}");
    // Blocks go by, and a rebuild for the same project: the same audio, nothing stretched again.
    r.mode = PlayMode::Song;
    r.play();
    let mut block = [0.0f32; 512];
    for _ in 0..40 {
        r.render(&mut block);
    }
    assert!(Arc::ptr_eq(&first, &copy(&r.stretched, &p, &bank).unwrap()) && r.stretched().fits(&p, &bank) && r.load.allocations == 0);
    r.set_stretched(Arc::new(Stretched::build(&p, &bank, &r.stretched())));
    assert!(Arc::ptr_eq(&first, &copy(&r.stretched, &p, &bank).unwrap()));

    // The curve changes: the renderer plays the old copy until it is handed the new one.
    p.automation[0].points[1].value += 0.05;
    r.set_project(Arc::new(p.clone()));
    assert!(Arc::ptr_eq(&first, &copy(&r.stretched, &p, &bank).unwrap()) && !r.stretched().fits(&p, &bank));
    r.set_stretched(Arc::new(Stretched::build(&p, &bank, &r.stretched())));
    let second = copy(&r.stretched, &p, &bank).unwrap();
    assert!(!Arc::ptr_eq(&first, &second) && second.frames() < first.frames() && r.stretched().fits(&p, &bank));

    // The clip moves along the curve, or is trimmed: another copy. The pitch goes into it too.
    p.clips[0].start = PPQ;
    let moved = Stretched::build(&p, &bank, &r.stretched());
    assert!(!r.stretched().fits(&p, &bank) && !Arc::ptr_eq(&second, &copy(&moved, &p, &bank).unwrap()));
    p.clips[0].offset = PPQ;
    assert!(!moved.fits(&p, &bank));
    p.channels.last_mut().unwrap().plugin.set(sampler::PITCH, 12.0);
    let high = copy(&Stretched::build(&p, &bank, &moved), &p, &bank).unwrap();
    assert_eq!(high.sample_rate, 48000, "an octave up is read twice as fast");

    // What cannot follow a curve keeps the stored tempo's copy; hostile clips are survived.
    for (param, value) in [(sampler::LOOP, 1.0), (sampler::REVERSE, 1.0), (sampler::TEMPO, 0.0), (sampler::STRETCH, 0.0)] {
        let mut q = p.clone();
        q.channels.last_mut().unwrap().plugin.set(param, value);
        assert!(copy(&Stretched::build(&q, &bank, &Stretched::default()), &q, &bank).is_none(), "{param}");
    }
    for (start, len, offset) in [(0, 0, 0), (0, u32::MAX, 0), (u32::MAX, u32::MAX, u32::MAX), (700, 5, u32::MAX)] {
        let mut q = p.clone();
        (q.clips[0].start, q.clips[0].len, q.clips[0].offset) = (start, len, offset);
        let made = Stretched::build(&q, &bank, &Stretched::default());
        assert!(made.fits(&q, &bank) && copy(&made, &q, &bank).is_none_or(|audio| audio.frames() <= 16 * 8 * BEAT_FRAMES));
    }
}

// ---- the convolution reverb's responses and mix ----

const RATE: f32 = 44100.0;
/// How long the reverb takes to go from one response to another, in frames.
const FADE: usize = 2205;

/// A project whose first insert holds a convolution reverb, fully wet unless `set` says otherwise.
fn reverberant(set: &[(usize, f32)]) -> Project {
    let mut plugin = Plugin::new(PluginKind::Convolution);
    for &(param, value) in [(cv::MIX, 1.0)].iter().chain(set) {
        assert!(plugin.set(param, value));
    }
    let mut p = Project::default();
    p.mixer[1].effects = vec![EffectSlot { plugin, ..EffectSlot::default() }];
    p
}

/// A second of a low tone and half a second of nothing through the reverb of `before`, and from
/// frame `swap` on through that of `after`, in blocks of 500: the left side.
fn reverberated(before: (&Project, &Impulses), after: (&Project, &Impulses), swap: usize) -> Vec<f32> {
    let tone = |i: usize| if i < 44100 { 0.5 * (std::f32::consts::TAU * 110.0 * i as f32 / RATE).sin() } else { 0.0 };
    let (mut l, mut r): (Vec<f32>, Vec<f32>) = ((0..66000).map(tone).collect(), (0..66000).map(tone).collect());
    let mut chain = fx::FxChain::default();
    for (block, (l, r)) in l.chunks_mut(500).zip(r.chunks_mut(500)).enumerate() {
        let (project, impulses) = if block * 500 < swap { before } else { after };
        chain.process(&project.mixer[1].effects, l, r, &Default::default(), impulses, RATE, 120.0);
    }
    l
}

#[test]
fn a_convolution_reverb_goes_over_to_another_response_without_a_step() {
    let (hall, plate) = (reverberant(&[(cv::IMPULSE, 1.0), (cv::DECAY, 2.0)]), reverberant(&[(cv::IMPULSE, 2.0), (cv::DECAY, 0.6), (cv::SIZE, 0.9)]));
    let first = Impulses::build(&hall, &SampleBank::new(), RATE, &Impulses::default());
    let second = Impulses::build(&plate, &SampleBank::new(), RATE, &first);
    let none = SampleBank::new();
    assert!(second.fits(&plate, &none) && !second.fits(&hall, &none));
    let (old, new) = (reverberated((&hall, &first), (&hall, &first), 0), reverberated((&plate, &second), (&plate, &second), 0));
    // Under the tone, and in its tail at the block where the two responses are furthest apart.
    let apart = |swap: &usize| (new[*swap] - old[*swap - 1]).abs();
    let in_the_tail = (45000..55000).step_by(500).max_by(|a, b| apart(a).total_cmp(&apart(b))).unwrap();
    for swap in [30000, in_the_tail] {
        let out = reverberated((&hall, &first), (&plate, &second), swap);
        // Both responses play while the one fades into the other, each as if it had played all along.
        let want = |n: usize| old[n] + (new[n] - old[n]) * ((n as f32 - swap as f32) / FADE as f32).clamp(0.0, 1.0);
        let wrong = (0..out.len()).map(|n| (out[n] - want(n)).abs()).fold(0.0, f32::max);
        assert!(out[..swap] == old[..swap] && out[swap + FADE + 500..] == new[swap + FADE + 500..] && wrong < 1e-4, "at {swap}: {wrong}");
        // No step from one sample to the next is larger than the two responses make by themselves
        // there, where switching at once would have jumped by a good part of the signal's level.
        let around = swap - 500..swap + FADE + 500;
        let level = out[around.clone()].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let (step, own) = (biggest_step(&out[around.clone()]), biggest_step(&old[around.clone()]).max(biggest_step(&new[around])));
        let switched = apart(&swap);
        println!("swap at {swap}: biggest step {step} at a level of {level} (the responses' own {own}); switched at once {switched}");
        assert!(step <= own * 1.05 && step < level * 0.1 && switched > 3.0 * step, "at {swap}: {step}, {own}, {level}, {switched}");
    }
    // A third response asked for while a fade is under way waits its turn, and nothing breaks.
    let short = reverberant(&[(cv::DECAY, 0.3)]);
    let third = Impulses::build(&short, &SampleBank::new(), RATE, &second);
    let mut chain = fx::FxChain::default();
    let (mut l, mut r) = (vec![0.25f32; 9000], vec![0.25f32; 9000]);
    for (block, (l, r)) in l.chunks_mut(300).zip(r.chunks_mut(300)).enumerate() {
        let (project, impulses) = [(&hall, &first), (&plate, &second), (&short, &third)][block % 3];
        chain.process(&project.mixer[1].effects, l, r, &Default::default(), impulses, RATE, 120.0);
    }
    assert!(l.iter().chain(&r).all(|s| s.is_finite() && s.abs() < 4.0) && biggest_step(&l[600..]) < 0.25, "{}", biggest_step(&l[600..]));
}

#[test]
fn the_tail_of_a_convolution_reverb_rings_out_when_only_its_mix_is_turned_down() {
    let (wet, dry) = (reverberant(&[(cv::IMPULSE, 1.0), (cv::DECAY, 2.0)]), reverberant(&[(cv::IMPULSE, 1.0), (cv::DECAY, 2.0), (cv::MIX, 0.0)]));
    let impulses = Impulses::build(&wet, &SampleBank::new(), RATE, &Impulses::default());
    assert!(impulses.fits(&dry, &SampleBank::new()), "the mix asks for no other response");
    let rings = reverberated((&wet, &impulses), (&wet, &impulses), 0);
    // The mix goes to nothing a little after the tone has ended: what is in the reverb still comes out.
    let out = reverberated((&wet, &impulses), (&dry, &impulses), 46000);
    assert!(out == rings && rms(&out[46000..56000]) > 0.01, "{}", rms(&out[46000..56000]));
    // And nothing new goes in: with the mix down from the start it is the dry signal alone.
    let none = reverberated((&dry, &impulses), (&dry, &impulses), 0);
    assert!(rms(&none[..44100]) > 0.3 && none[44100..].iter().all(|s| *s == 0.0));
}

/// Prints what the pitch shifter and the stretches cost:
/// `cargo test --release -p loopcraft-audio sound_cost -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn sound_cost() {
    use std::time::Instant;
    let input: Vec<f32> = (0..10 * 44100).map(|i| 0.4 * (i as f32 * 0.05).sin() + 0.2 * (i as f32 * 0.31).sin()).collect();
    for (semitones, window) in [(0.0, 50.0), (12.0, 50.0), (-12.0, 20.0), (7.0, 100.0)] {
        let mut plugin = Plugin::new(PluginKind::PitchShifter);
        plugin.set(loopcraft_project::pitch_shifter::SEMITONES, semitones);
        plugin.set(loopcraft_project::pitch_shifter::WINDOW, window);
        let slot = [EffectSlot { plugin, ..EffectSlot::default() }];
        let (mut l, mut r, mut chain, mut worst) = (input.clone(), input.clone(), fx::FxChain::default(), 0.0f64);
        let start = Instant::now();
        for (l, r) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
            let block = Instant::now();
            chain.process(&slot, l, r, &Default::default(), &Impulses::default(), RATE, 120.0);
            worst = worst.max(block.elapsed().as_secs_f64());
        }
        let share = start.elapsed().as_secs_f64() * 10.0;
        println!("pitch shifter {semitones:+} at {window} ms: {share:.2}% of real time, the slowest 64-frame block {:.0} us", worst * 1e6);
    }
    let sound = AudioBuffer { sample_rate: 44100, channels: vec![input.clone(), input] };
    for quality in [loopcraft_dsp::Quality::Tonal, loopcraft_dsp::Quality::Rhythmic] {
        let start = Instant::now();
        let out = loopcraft_dsp::stretch(&sound, 1.5, quality);
        println!("{quality:?} stretch of 10 s of stereo by 1.5: {:.0} ms for {} frames", start.elapsed().as_secs_f64() * 1000.0, out.frames());
    }
    let (p, bank) = song(1.0, Some((60.0, 120.0)));
    let start = Instant::now();
    let made = Stretched::build(&p, &bank, &Stretched::default());
    let (build, start) = (start.elapsed(), Instant::now());
    assert!(made.fits(&p, &bank));
    println!("a 4.8 s clip along a ramp: made in {:.1} ms, checked in {:.3} ms", build.as_secs_f64() * 1000.0, start.elapsed().as_secs_f64() * 1000.0);
    // The reverb while it goes from one response to another, over and over, against one that stays.
    let (hall, plate) = (reverberant(&[(cv::DECAY, 4.0)]), reverberant(&[(cv::DECAY, 3.9)]));
    let first = Impulses::build(&hall, &SampleBank::new(), RATE, &Impulses::default());
    let second = Impulses::build(&plate, &SampleBank::new(), RATE, &first);
    for fading in [false, true] {
        let (mut l, mut r, mut chain, mut worst) = (sound.channels[0].clone(), sound.channels[0].clone(), fx::FxChain::default(), 0.0f64);
        let start = Instant::now();
        for (block, (l, r)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
            let (project, impulses) = if fading && block / 40 % 2 == 1 { (&plate, &second) } else { (&hall, &first) };
            let one = Instant::now();
            chain.process(&project.mixer[1].effects, l, r, &Default::default(), impulses, RATE, 120.0);
            worst = worst.max(one.elapsed().as_secs_f64());
        }
        let share = start.elapsed().as_secs_f64() * 10.0;
        println!("4 s reverb, fading all the time {fading}: {share:.2}% of real time, the slowest 64-frame block {:.0} us", worst * 1e6);
    }
}
