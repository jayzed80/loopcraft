//! Audio clips in the playlist: crossfades and their curves, a clip's own stretch and pitch.

use super::tests_clipprops::song;
use super::*;
use loopcraft_project::{AudioProps, Clip, FadeCurve};

const RATE: usize = 8000;

fn render(project: Arc<Project>, bank: Arc<SampleBank>) -> Vec<f32> {
    render_offline(project, bank, RATE as u32, PlayMode::Song, 0.0).channels.swap_remove(0)
}

/// Noise that is the same on every run, `secs` long.
fn noise(secs: usize) -> Vec<f32> {
    let mut seed = 0x2545_f491u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
    };
    (0..RATE * secs).map(|_| next()).collect()
}

fn tone(hz: f32, secs: f32) -> Vec<f32> {
    (0..(RATE as f32 * secs) as usize).map(|i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 0.5).collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}

fn db(ratio: f32) -> f32 {
    20.0 * ratio.log10()
}

/// The frames a render sounds for, and the pitch of its middle half by its zero crossings.
fn heard(out: &[f32]) -> (f32, f32) {
    let end = out.iter().rposition(|s| s.abs() > 0.05).map_or(0, |i| i + 1);
    let middle = &out[end / 4..end * 3 / 4];
    let crossings = middle.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
    (end as f32 / RATE as f32, crossings as f32 / 2.0 / (middle.len() as f32 / RATE as f32))
}

/// A clip of 32 beats (seconds) of `sample` that fades out over its last 16 into a copy of itself
/// that fades in over them: the copy plays from `offset` beats into the sample.
fn crossed(sample: Vec<f32>, curve: FadeCurve, offset: u32) -> Vec<f32> {
    let (mut project, bank) = song(sample, AudioProps::default());
    let p = Arc::make_mut(&mut project);
    let first = Clip { len: PPQ * 32, audio: AudioProps { fade_out: PPQ * 16, curve_out: curve, ..AudioProps::default() }, ..p.clips[0].clone() };
    let second =
        Clip { start: PPQ * 16, offset: PPQ * offset, audio: AudioProps { fade_in: PPQ * 16, curve_in: curve, ..AudioProps::default() }, ..first.clone() };
    p.clips = vec![first, second];
    render(project, bank)
}

#[test]
fn an_equal_power_crossfade_into_a_copy_is_level_flat_and_a_straight_one_dips() {
    let (alone, over) = (RATE..RATE * 16, RATE * 16..RATE * 32);
    let level = |curve: FadeCurve| {
        let out = crossed(noise(40), curve, 0);
        db(rms(&out[over.clone()]) / rms(&out[alone.clone()]))
    };
    let flat = level(FadeCurve::EqualPower);
    assert!(flat.abs() < 0.1, "equal power holds the level: {flat} dB");
    // Two sounds that have nothing in common lose a third of their power under straight lines.
    let dip = level(FadeCurve::Linear);
    assert!((-2.2..-1.4).contains(&dip), "a straight crossfade dips: {dip} dB");
}

#[test]
fn straight_and_s_curve_crossfades_of_the_same_sound_add_up_to_it() {
    // Both clips play the same of the sample where they cross: what one gives up the other takes.
    // (A slow wave: a clip starts on a whole frame, which may be one off the other's.)
    let wave = tone(5.0, 40.0);
    for curve in [FadeCurve::Linear, FadeCurve::SCurve] {
        let out = crossed(wave.clone(), curve, 16);
        let off = out[RATE * 16..RATE * 32].iter().zip(&wave[RATE * 16..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off < 5e-3, "{curve:?}: {off}");
    }
    // The S-curve is slower than the line at both ends and meets it in the middle.
    let x = [0.0, 0.1, 0.5, 0.9, 1.0];
    assert_eq!(x.map(|x| FadeCurve::Linear.level(x)), x);
    assert!(FadeCurve::SCurve.level(0.1) < 0.1 && FadeCurve::SCurve.level(0.5) == 0.5 && FadeCurve::SCurve.level(0.9) > 0.9);
    assert!((FadeCurve::EqualPower.level(0.5) - 0.5f64.sqrt()).abs() < 1e-12 && FadeCurve::EqualPower.level(1.0) == 1.0);
}

#[test]
fn a_clip_stretched_twice_lasts_twice_as_long_at_its_pitch() {
    let (secs, hz) = heard(&render(song(tone(440.0, 1.0), AudioProps::default()).0, song(tone(440.0, 1.0), AudioProps::default()).1));
    assert!((secs - 1.0).abs() < 0.02 && (hz - 440.0).abs() < 5.0, "as it is: {secs} s at {hz} Hz");
    for (audio, long, pitch) in [
        (AudioProps { stretch: 2.0, ..AudioProps::default() }, 2.0, 440.0),
        (AudioProps { stretch: 0.5, ..AudioProps::default() }, 0.5, 440.0),
        // Repitched alone, the sample runs faster and is over sooner; stretched, the clip keeps its length.
        (AudioProps { transpose: 12.0, ..AudioProps::default() }, 0.5, 880.0),
        (AudioProps { transpose: -12.0, fine: 0.0, ..AudioProps::default() }, 2.0, 220.0),
        (AudioProps { stretch: 2.0, transpose: 12.0, ..AudioProps::default() }, 2.0, 880.0),
        (AudioProps { stretch: 2.0, transpose: 11.0, fine: 100.0, ..AudioProps::default() }, 2.0, 880.0),
        // Keeping its length, a clip at a stretch of one is repitched and lasts as long.
        (AudioProps { transpose: 12.0, keep_length: true, ..AudioProps::default() }, 1.0, 880.0),
        (AudioProps { transpose: -12.0, keep_length: true, ..AudioProps::default() }, 1.0, 220.0),
        // Resample links pitch and speed while keeping independent transpose/fine active and preserving duration.
        (AudioProps { transpose: 12.0, resample: true, ..AudioProps::default() }, 0.5, 880.0),
        (AudioProps { transpose: 12.0, keep_length: true, resample: true, ..AudioProps::default() }, 1.0, 880.0),
        (AudioProps { stretch: 2.0, resample: true, ..AudioProps::default() }, 2.0, 220.0),
        (AudioProps { stretch: 2.0, fine: -50.0, resample: true, ..AudioProps::default() }, 2.0, 220.0 * 2.0f32.powf(-0.5 / 12.0)),
        (AudioProps { stretch: 2.0, fine: 50.0, resample: true, ..AudioProps::default() }, 2.0, 220.0 * 2.0f32.powf(0.5 / 12.0)),
        (AudioProps { stretch: 2.0, transpose: 12.0, resample: true, ..AudioProps::default() }, 2.0, 440.0),
    ] {
        let (project, bank) = song(tone(440.0, 1.0), audio);
        let (secs, hz) = heard(&render(project, bank));
        assert!((secs / long - 1.0).abs() < 0.05 && (hz / pitch - 1.0).abs() < 0.03, "{audio:?}: {secs} s at {hz} Hz");
    }
    // Fine tuning on a resampled stretched clip moves pitch on opposite sides of the zero-Fine render.
    let measure = |fine: f32| {
        let (project, bank) = song(tone(440.0, 1.0), AudioProps { stretch: 2.0, fine, resample: true, ..AudioProps::default() });
        heard(&render(project, bank)).1
    };
    let (down, zero, up) = (measure(-50.0), measure(0.0), measure(50.0));
    assert!(down < zero - 3.0 && up > zero + 3.0, "expected fine to move pitch around {zero} Hz: down={down}, up={up}");
}

#[test]
fn a_reversed_resampled_clip_plays_the_same_span_backwards() {
    // First half-second is 220 Hz, second half-second is 880 Hz.
    let mut wave = tone(220.0, 0.5);
    wave.extend(tone(880.0, 0.5));
    let audio = AudioProps { stretch: 2.0, resample: true, reversed: true, ..AudioProps::default() };
    let (mut project, bank) = song(wave, audio);
    Arc::make_mut(&mut project).clips[0].len = PPQ;
    // Forward stretched 2× consumes source seconds 0–0.5 at 110 Hz; reversed must stay in that same span.
    let (secs, hz) = heard(&render(project.clone(), bank.clone()));
    assert!((secs - 1.0).abs() < 0.05 && (hz / 110.0 - 1.0).abs() < 0.05, "from start: {secs} s at {hz} Hz");
    // Seeking halfway into the clip (0.5 s = PPQ / 2 ticks at 60 BPM) still plays the first half of the sample (~110 Hz), not the 880 Hz tail.
    let seeked = render_span(project, bank, RATE as u32, PlayMode::Song, Some((PPQ / 2, PPQ)), 0.0).0.channels.swap_remove(0);
    let (secs, hz) = heard(&seeked);
    assert!((secs - 0.5).abs() < 0.05 && (hz / 110.0 - 1.0).abs() < 0.05, "after seek: {secs} s at {hz} Hz");
    // A 1.1× reversed resampled clip seeked a quarter of the way in matches the suffix of an uninterrupted render.
    let mut wave = tone(220.0, 0.5);
    wave.extend(tone(660.0, 0.5));
    let audio = AudioProps { stretch: 1.1, resample: true, reversed: true, ..AudioProps::default() };
    let (mut project, bank) = song(wave, audio);
    Arc::make_mut(&mut project).clips[0].len = PPQ;
    let full = render_span(project.clone(), bank.clone(), RATE as u32, PlayMode::Song, Some((0, PPQ)), 0.0).0.channels.swap_remove(0);
    let seeked = render_span(project, bank, RATE as u32, PlayMode::Song, Some((PPQ / 4, PPQ)), 0.0).0.channels.swap_remove(0);
    let suffix = &full[full.len() - seeked.len()..];
    // Skip the first few milliseconds where the voice attack envelope ramps in after a seek.
    let skip = RATE / 100;
    let diff = seeked[skip..].iter().zip(&suffix[skip..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(diff < 1e-3, "1.1× reversed seek diverged from uninterrupted render: max diff {diff}");
}

#[test]
fn a_clip_that_keeps_its_length_is_raised_an_octave_and_its_sibling_is_not() {
    // A second of 220 Hz, placed twice: the first raised an octave at its own length.
    let up = AudioProps { transpose: 12.0, keep_length: true, ..AudioProps::default() };
    let (mut project, bank) = song(tone(220.0, 1.0), up);
    let p = Arc::make_mut(&mut project);
    p.clips.push(Clip { start: PPQ * 4, audio: AudioProps::default(), ..p.clips[0].clone() });
    assert!(up.stretched() && up.speed() == 1.0 && !AudioProps { keep_length: true, ..AudioProps::default() }.stretched());
    let out = render(project, bank);
    let (secs, hz) = heard(&out[..RATE * 4]);
    assert!((secs - 1.0).abs() < 0.05 && (hz / 440.0 - 1.0).abs() < 0.03, "raised: {secs} s at {hz} Hz");
    let (secs, hz) = heard(&out[RATE * 4..]);
    assert!((secs - 1.0).abs() < 0.05 && (hz / 220.0 - 1.0).abs() < 0.03, "the sibling: {secs} s at {hz} Hz");
}

#[test]
fn a_clip_that_keeps_its_length_is_raised_when_launched_under_a_tempo_ramp() {
    use loopcraft_project::perform::{LaunchMode, Quantize};
    use loopcraft_project::{AutoPoint, AutomationClip, TEMPO_RANGE, sampler};
    // The sampler follows the tempo (stored at its own), and a ramp lies under the clip: it has a copy along the curve too.
    let up = AudioProps { transpose: 12.0, keep_length: true, ..AudioProps::default() };
    let (mut project, bank) = song(tone(220.0, 1.0), up);
    let p = Arc::make_mut(&mut project);
    let plugin = &mut p.channels.last_mut().unwrap().plugin;
    assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, 60.0));
    let value = |bpm: f32| (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip {
        target: Target::Tempo,
        points: vec![AutoPoint::at(0, value(60.0)), AutoPoint::at(PPQ * 4, value(90.0))],
        ..AutomationClip::default()
    });
    p.clips.push(Clip {
        track: 1,
        start: 0,
        len: PPQ * 4,
        offset: 0,
        source: ClipSource::Automation { index: 0 },
        muted: false,
        group: 0,
        audio: AudioProps::default(),
    });
    p.clips.push(Clip { track: 2, audio: AudioProps::default(), ..p.clips[0].clone() });
    // Launched alone, each plays from a performance: the raised one an octave up, as long as its sibling.
    let launched = |clip: usize| {
        let mut r = Renderer::new(project.clone(), bank.clone(), RATE as f32);
        r.mode = PlayMode::Song;
        r.perform(true, 0.0);
        r.launch(project.clips[clip].track, Some(clip), LaunchMode::Trigger, Quantize::None);
        r.play();
        let mut out = Vec::new();
        let mut block = [0.0f32; 512];
        for _ in 0..RATE * 2 / 256 {
            r.render(&mut block);
            out.extend(block.as_chunks::<2>().0.iter().map(|f| f[0]));
        }
        heard(&out)
    };
    let ((secs, hz), (sibling_secs, sibling_hz)) = (launched(0), launched(2));
    assert!((secs / sibling_secs - 1.0).abs() < 0.05 && (hz / 440.0 - 1.0).abs() < 0.03, "raised: {secs} s at {hz} Hz");
    assert!((sibling_hz / 220.0 - 1.0).abs() < 0.03, "sibling: {sibling_secs} s at {sibling_hz} Hz");
}

#[test]
fn a_stretched_clip_starts_as_far_into_its_sample_as_it_is_cut() {
    // The second half of a clip stretched twice is the second half of the sample: a tone, after silence.
    let mut sample = vec![0.0; RATE];
    sample.extend(tone(440.0, 1.0));
    let (mut project, bank) = song(sample, AudioProps { stretch: 2.0, ..AudioProps::default() });
    let clip = &mut Arc::make_mut(&mut project).clips[0];
    (clip.offset, clip.len) = (PPQ * 2, PPQ * 2);
    let out = render(project, bank);
    assert!(rms(&out[RATE / 4..RATE * 3 / 2]) > 0.25, "the tone is there from the start: {}", rms(&out[RATE / 4..RATE * 3 / 2]));
}

#[test]
fn what_is_neutral_changes_no_sample_and_asks_for_no_copy() {
    let ramp: Vec<f32> = (0..RATE * 4).map(|i| ((i % 251) as f32 / 251.0 - 0.5) * 0.8).collect();
    let (project, bank) = song(ramp.clone(), AudioProps::default());
    assert!(Stretched::default().fits(&project, &bank), "a clip as it is has no copy made");
    let plain = fingerprint(&render_offline(project, bank, RATE as u32, PlayMode::Song, 0.0));
    // Curves with no fade to shape and a stretch of one are not heard.
    let neutral = AudioProps { curve_in: FadeCurve::EqualPower, curve_out: FadeCurve::SCurve, stretch: 1.0, ..AudioProps::default() };
    let (project, bank) = song(ramp.clone(), neutral);
    assert!(Stretched::default().fits(&project, &bank));
    assert_eq!(fingerprint(&render_offline(project, bank, RATE as u32, PlayMode::Song, 0.0)), plain);
    // The audio of a frozen track is its sample from the first frame on: no envelope ramps it in.
    let (project, bank) = song(ramp.clone(), AudioProps { frozen: 7, ..AudioProps::default() });
    let frozen = render(project, bank);
    assert!(frozen[..RATE].iter().zip(&ramp).all(|(a, b)| (a - b).abs() < 1e-6), "{:?} {:?}", &frozen[..4], &ramp[..4]);
    // Straight fades are the ramps they were, whichever way they are spelled.
    let faded = |audio: AudioProps| {
        let (project, bank) = song(ramp.clone(), AudioProps { fade_in: PPQ, fade_out: PPQ * 2, ..audio });
        fingerprint(&render_offline(project, bank, RATE as u32, PlayMode::Song, 0.0))
    };
    let old = AudioProps::default();
    assert_eq!((old.stretch, old.curve_in, old.frozen), (1.0, FadeCurve::Linear, 0));
    assert_eq!(faded(old), faded(AudioProps { curve_in: FadeCurve::Linear, curve_out: FadeCurve::Linear, ..AudioProps::default() }));
    assert_ne!(faded(old), faded(AudioProps { curve_in: FadeCurve::EqualPower, ..AudioProps::default() }));
}

#[test]
fn a_clips_copy_is_made_once_and_kept() {
    let audio = AudioProps { stretch: 1.5, ..AudioProps::default() };
    let (project, bank) = song(tone(440.0, 1.0), audio);
    let plugin = &project.channels.last().unwrap().plugin;
    let made = Stretched::build(&project, &bank, &Stretched::default());
    assert!(!Stretched::default().fits(&project, &bank) && made.fits(&project, &bank));
    let copy = made.own(plugin, &bank, &audio, 60.0).unwrap().clone();
    assert_eq!(copy.frames(), RATE * 3 / 2);
    // Another clip stretched alike shares it, and an edit that leaves the stretch alone keeps it.
    let mut edited = (*project).clone();
    edited.clips.push(Clip { start: PPQ * 8, ..edited.clips[0].clone() });
    edited.clips[0].audio.gain = -3.0;
    let again = Stretched::build(&edited, &bank, &made);
    assert!(Arc::ptr_eq(&copy, again.own(plugin, &bank, &audio, 60.0).unwrap()) && again.fits(&edited, &bank));
    // Another stretch is another copy; back at one there is none.
    edited.clips[1].audio.stretch = 3.0;
    assert!(!again.fits(&edited, &bank));
    edited.clips.truncate(1);
    edited.clips[0].audio.stretch = 1.0;
    assert!(Stretched::build(&edited, &bank, &again).fits(&edited, &bank) && Stretched::default().fits(&edited, &bank));

    // Playing makes nothing: the renderer holds the copies it was given, block after block.
    let mut r = Renderer::new(project.clone(), bank.clone(), RATE as f32);
    let held = r.stretched();
    r.mode = PlayMode::Song;
    r.play();
    let mut block = [0.0f32; 512];
    for _ in 0..32 {
        r.render(&mut block);
    }
    assert!(Arc::ptr_eq(&held, &r.stretched()) && r.voice_count() == 1);
    assert_eq!(r.load.allocations, 0, "a stretched clip plays without a trip to the heap");
}
