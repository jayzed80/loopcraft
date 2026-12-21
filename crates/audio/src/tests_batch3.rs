//! The volume shaper, the stutter, the vocoder, the vowel filter, lo-fi, the maximizer, the
//! loudness meter and the tuner; the granular synth, the string ensemble and noise & tone.

use super::more::Song;
use super::tests::biggest_step;
use super::tests_more::{SR, energy, level_at, plugin_with, rms, sine, through, voice_of};
use super::*;
use loopcraft_project::{
    AutoPoint, AutomationClip, Channel, Clip, EffectSlot, Note, ParamDesc, Plugin, PluginKind, formant as vw, granular as gr, lofi as lf, loudness as ld,
    maximizer as mx, shaper as sh, strings as sg, stutter as st, tone_gen as tg, tuner as tn, vocoder as vc,
};

const NEW_EFFECTS: [PluginKind; 8] = [
    PluginKind::VolumeShaper,
    PluginKind::Stutter,
    PluginKind::Vocoder,
    PluginKind::Formant,
    PluginKind::LoFi,
    PluginKind::Maximizer,
    PluginKind::Loudness,
    PluginKind::Tuner,
];
const NEW_GENERATORS: [PluginKind; 3] = [PluginKind::Granular, PluginKind::Strings, PluginKind::ToneGen];
/// Ticks a frame at 120 BPM and 44.1 kHz, where a bar is two seconds.
const TPS: f64 = 120.0 * 96.0 / (60.0 * 44100.0);
const BAR: usize = 88200;

/// `left` and `right` through one effect at 44.1 kHz and 120 BPM in blocks of `block` frames: the
/// effect is the one `plugin_at` gives for the block that starts at a frame, `key` is on its
/// sidechain bus, and the song runs from its start at `tps` ticks a frame (0: it stands still, stopped).
fn chain_run(plugin_at: impl Fn(usize) -> Plugin, [left, right]: [&[f32]; 2], key: Option<&[f32]>, tps: f64, block: usize) -> ([Vec<f32>; 2], fx::FxChain) {
    let (mut l, mut r) = (left.to_vec(), right.to_vec());
    let (mut chain, mut at) = (fx::FxChain::default(), 0);
    for (l, r) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
        let effects = [EffectSlot { plugin: plugin_at(at), ..EffectSlot::default() }];
        let bus = key.map_or_else(|| vec![0.0; l.len()], |key| key[at..at + l.len()].to_vec());
        let song = Song { pos: at as f64 * tps, tps, bar: 384.0, stopped: tps == 0.0, slowed: false };
        chain.process_at(&effects, l, r, &[bus.clone(), bus], &Impulses::default(), &crate::Hosts::default(), &crate::hosted::Sent::NONE, &[], SR, 120.0, song);
        at += l.len();
    }
    ([l, r], chain)
}

/// `input` on both sides through `plugin` while the song plays; the left side of what comes out.
fn playing(plugin: &Plugin, input: &[f32], block: usize) -> Vec<f32> {
    let ([left, _], _) = chain_run(|_| plugin.clone(), [input, input], None, TPS, block);
    left
}

fn white(frames: usize, amp: f32) -> Vec<f32> {
    let mut noise = loopcraft_dsp::Noise(12345);
    (0..frames).map(|_| noise.next() * amp).collect()
}

/// Whether two stretches are the same bit for bit: what is not a number included.
fn same(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

/// The power of `x` per Hz between two frequencies, from one transform of its first 65536 samples.
fn density(x: &[f32], from: f32, to: f32) -> f32 {
    const SIZE: usize = 65536;
    let (mut re, mut im) = (vec![0.0; SIZE], vec![0.0; SIZE]);
    for (i, (re, s)) in re.iter_mut().zip(x).enumerate() {
        *re = s * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos());
    }
    loopcraft_dsp::Fft::new(SIZE).forward(&mut re, &mut im);
    let hz = |bin: usize| bin as f32 * SR / SIZE as f32;
    let power =
        re.iter().zip(&im).take(SIZE / 2).enumerate().filter(|(bin, _)| hz(*bin) >= from && hz(*bin) < to).map(|(_, (re, im))| re * re + im * im).sum::<f32>();
    power / (to - from)
}

/// The frequency of a tone: its rising zero crossings, timed between the samples.
fn pitch(x: &[f32]) -> f32 {
    let crossings: Vec<f32> = x.windows(2).enumerate().filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0).map(|(i, w)| i as f32 + w[0] / (w[0] - w[1])).collect();
    match (crossings.first(), crossings.last()) {
        (Some(first), Some(last)) if last > first => (crossings.len() - 1) as f32 * SR / (last - first),
        _ => 0.0,
    }
}

// ---- volume shaper ----

#[test]
fn volume_shaper_follows_its_curve_at_the_song_position_in_every_render() {
    let ones = vec![1.0f32; 2 * BAR];
    let shaper = |set: &[(usize, f32)]| plugin_with(PluginKind::VolumeShaper, &[&[(sh::SMOOTH, 0.0), (sh::DEPTH, 1.0)], set].concat());
    // A level of one comes out as the gain: at every frame what the curve has at that place in the bar.
    for shape in 0..sh::SHAPES.len() {
        for (length, bars) in sh::BARS.iter().enumerate() {
            let out = playing(&shaper(&[(sh::SHAPE, shape as f32), (sh::LENGTH, length as f32)]), &ones, 500);
            for frame in [0usize, 1234, 20000, 44100, 50000, 88200 + 777, 150_000] {
                let t = (frame as f32 / (BAR as f32 * bars)).fract();
                // Not on a gate's edge, where the last bit of the position decides.
                if ((t * 32.0).fract() - 0.5).abs() > 0.45 {
                    continue;
                }
                let want = timefx::curve(shape, t);
                assert!((out[frame] - want).abs() < 2e-3, "{} over {bars} bars at frame {frame}: {} for {want}", sh::SHAPES[shape], out[frame]);
            }
        }
    }
    // What the curves are: a duck starts shut and opens, a gate is open for half of each step.
    for duck in [0, 1] {
        let curve: Vec<f32> = (0..=100).map(|i| timefx::curve(duck, i as f32 / 100.0)).collect();
        assert!(curve[0] == 0.0 && curve[100] == 1.0 && curve.windows(2).all(|w| w[1] >= w[0]), "{curve:?}");
    }
    assert!(timefx::curve(1, 0.2) < timefx::curve(0, 0.2), "the hard duck opens later");
    assert_eq!([0.01, 0.07, 0.13, 0.19].map(|t| timefx::curve(2, t)), [1.0, 0.0, 1.0, 0.0]);
    assert_eq!([0.01, 0.04, 0.07, 0.10].map(|t| timefx::curve(3, t)), [1.0, 0.0, 1.0, 0.0]);
    assert!((0..16).map(|step| timefx::curve(4, (step as f32 + 0.5) / 16.0)).ne((0..16).map(|step| timefx::curve(5, (step as f32 + 0.5) / 16.0))));
    assert_eq!([timefx::curve(6, 0.25), timefx::curve(7, 0.25), timefx::curve(8, 0.0), timefx::curve(8, 0.5)], [0.25, 0.75, 1.0, 0.0]);

    // Depth, phase and mix: half the depth ducks half as far, a quarter turn moves the curve a
    // quarter of its length, and the mix leaves that much of the dry level in.
    let at = |set: &[(usize, f32)], frame: usize| playing(&shaper(&[&[(sh::SHAPE, 6.0), (sh::LENGTH, 2.0)], set].concat()), &ones, 500)[frame];
    assert!((at(&[], 22050) - 0.25).abs() < 1e-3 && (at(&[(sh::DEPTH, 0.5)], 22050) - 0.625).abs() < 1e-3);
    assert!((at(&[(sh::PHASE, 90.0)], 22050) - 0.5).abs() < 1e-3 && (at(&[(sh::MIX, 0.5)], 22050) - 0.625).abs() < 1e-3);
    // Smoothing takes the step out of a gate: the gain no longer jumps.
    let gate = |smooth: f32| playing(&shaper(&[(sh::SHAPE, 2.0), (sh::LENGTH, 2.0), (sh::SMOOTH, smooth)]), &ones, 500);
    assert!(biggest_step(&gate(0.0)) == 1.0 && biggest_step(&gate(10.0)) < 0.01);

    // It goes by the song, not by a clock of its own: whatever the blocks, the same gain at the
    // same place; and a song that stands still is left as it is.
    let duck = shaper(&[]);
    let (a, b) = (playing(&duck, &ones, 64), playing(&duck, &ones, 1000));
    // (But for the one frame where a pass of the curve ends, which the last bit of the position places.)
    assert!(a.iter().zip(&b).filter(|(a, b)| (*a - *b).abs() > 1e-4).count() <= 16 && playing(&duck, &ones, 64) == a);
    assert!(a[..BAR / 4] != a[BAR / 8..BAR / 8 + BAR / 4] && a[1..BAR / 4 - 1].iter().zip(&a[BAR / 4 + 1..BAR / 2 - 1]).all(|(a, b)| (a - b).abs() < 1e-4));
    let ([still, _], _) = chain_run(|_| duck.clone(), [&ones, &ones], None, 0.0, 500);
    assert!(still == ones);

    // In a song: a held tone under a gate of eight steps a bar sounds in the first half of each.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: plugin_with(PluginKind::ToneGen, &[(tg::SIGNAL, 3.0)]), volume: 1.0, insert: 1, ..Channel::default() }).unwrap();
    p.patterns[0].notes = [(p.channels[ch].id, vec![Note { key: 69, len: PPQ * 4, ..Note::default() }])].into();
    p.mixer[1].effects = vec![EffectSlot { plugin: shaper(&[(sh::SHAPE, 2.0), (sh::LENGTH, 2.0)]), ..EffectSlot::default() }];
    let p = Arc::new(p);
    let render = || render_offline(p.clone(), Arc::new(SampleBank::new()), 44100, PlayMode::Pattern(0), 0.0);
    let (out, again) = (render(), render());
    let step = |n: usize| rms(&out.channels[0][n * BAR / 16 + 500..(n + 1) * BAR / 16 - 500]);
    assert!((0..16).all(|n| if n % 2 == 0 { step(n) > 0.1 } else { step(n) == 0.0 }), "{:?}", (0..16).map(step).collect::<Vec<_>>());
    assert_eq!(fingerprint(&out), fingerprint(&again), "offline twice");
}

// ---- stutter ----

/// A second and a half of `input` through the stutter, held from frame `from` to frame `to`.
fn stuttered(set: &[(usize, f32)], input: &[f32], from: usize, to: usize) -> Vec<f32> {
    let plugin_at = |at: usize| plugin_with(PluginKind::Stutter, &[set, &[(st::HOLD, if (from..to).contains(&at) { 1.0 } else { 0.0 })]].concat());
    chain_run(plugin_at, [input, input], None, TPS, 441).0[0].clone()
}

#[test]
fn stutter_repeats_the_last_slice_stops_like_a_tape_and_plays_backwards_without_a_click() {
    // An eighth of a bar at 120 BPM is a quarter of a second.
    const SLICE: usize = 11025;
    const FROM: usize = 22050;
    let noise = white(3 * 44100, 0.5);
    let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
    let (inside, pass) = (200..SLICE - 200, |n: usize| FROM + n * SLICE);

    // Repeat: the quarter second before the hold, again and again; and the sound as it is once let go.
    let out = stuttered(&[], &noise, FROM, FROM + 4 * SLICE + 441);
    assert!(out[..FROM] == noise[..FROM], "nothing before the hold");
    for n in 0..4 {
        assert!(close(&out[pass(n)..][inside.clone()], &noise[FROM - SLICE..][inside.clone()]), "pass {n}");
    }
    assert!(out[pass(4) + 1000..] == noise[pass(4) + 1000..], "the sound comes back");
    // The gate shuts each pass early, and a count ends the repeats while still held.
    let gated = stuttered(&[(st::GATE, 0.5)], &noise, FROM, FROM + 4 * SLICE);
    assert!(
        close(&gated[pass(1)..][200..SLICE / 2 - 200], &noise[FROM - SLICE..][200..SLICE / 2 - 200]) && energy(&gated[pass(1) + SLICE / 2 + 1..pass(2)]) == 0.0
    );
    let counted = stuttered(&[(st::REPEATS, 2.0)], &noise, FROM, 3 * 44100);
    assert!(close(&counted[pass(1)..][inside.clone()], &noise[FROM - SLICE..][inside.clone()]) && counted[pass(2) + 200..] == noise[pass(2) + 200..]);
    // Another slice length, and the mix.
    let short = stuttered(&[(st::LENGTH, 1.0)], &noise, FROM, 2 * 44100);
    assert!(close(&short[FROM + 3 * (SLICE / 2)..][200..SLICE / 2 - 200], &noise[FROM - SLICE / 2..][200..SLICE / 2 - 200]));
    let half = stuttered(&[(st::MIX, 0.5)], &noise, FROM, 2 * 44100);
    assert!((half[pass(1) + 3000] - (noise[pass(1) + 3000] + noise[FROM - SLICE + 3000]) * 0.5).abs() < 1e-6);

    // Reverse: the same slice, mirrored.
    let reversed = stuttered(&[(st::MODE, 2.0)], &noise, FROM, 2 * 44100);
    for n in 0..2 {
        assert!(inside.clone().all(|i| (reversed[pass(n) + i] - noise[FROM - 1 - i]).abs() < 1e-6), "pass {n}");
    }

    // Tape stop: the pitch falls all the way, and then there is silence for as long as it is held.
    let tone = sine(880.0, 0.5, 3 * 44100);
    let stopped = stuttered(&[(st::MODE, 1.0), (st::STOP_TIME, 0.5)], &tone, FROM, 2 * 44100);
    let falling: Vec<f32> = (0..4).map(|n| pitch(&stopped[FROM + n * 4410..FROM + (n + 1) * 4410])).collect();
    assert!(falling[0] < 880.0 && falling.windows(2).all(|w| w[1] < w[0] - 50.0) && falling[3] < 600.0, "{falling:?}");
    assert!((pitch(&stopped[FROM..FROM + 4410]) - 880.0 * 0.9).abs() < 20.0, "half way through the first tenth it runs at nine tenths");
    assert!(rms(&stopped[FROM + 21000..FROM + 22000]) < 0.1 && energy(&stopped[FROM + 22050..2 * 44100]) == 0.0);
    assert!(stopped[2 * 44100 + 1000..] == tone[2 * 44100 + 1000..], "let go, the sound is back");

    // Into a hold, round a slice and out of it, nothing steps further than the fades allow.
    let low = sine(220.0, 0.5, 3 * 44100);
    for mode in [0.0, 1.0, 2.0] {
        let out = stuttered(&[(st::MODE, mode), (st::GATE, 0.7)], &low, FROM + 3000, 2 * 44100);
        assert!(biggest_step(&out) < 0.04, "mode {mode}: {} against the tone's own {}", biggest_step(&out), biggest_step(&low));
    }
}

// ---- vocoder ----

#[test]
fn vocoder_gives_the_carrier_the_level_the_modulator_has_in_each_band() {
    let carrier = white(88200, 0.5);
    let vocoded = |set: &[(usize, f32)], modulator: &[f32], key: Option<&[f32]>| {
        let plugin = plugin_with(PluginKind::Vocoder, &[&[(vc::HIGH_PASS, 0.0)], set].concat());
        chain_run(|_| plugin.clone(), [modulator, modulator], key, 0.0, 500).0[0][22050..].to_vec()
    };
    // Noise as the carrier, a sine as the modulator: the noise comes out where the sine is, and
    // far down two octaves and more away: the further the more bands there are.
    for (hz, far) in [(1000.0, 4000.0), (4000.0, 1000.0), (300.0, 2400.0)] {
        for bands in [0.0, 1.0, 2.0] {
            let out = vocoded(&[(vc::BANDS, bands)], &sine(hz, 0.5, 88200), Some(&carrier));
            let (near, away) = (density(&out, hz / 1.15, hz * 1.15), density(&out, far / 1.15, far * 1.15));
            assert!(
                rms(&out) > 0.05 && rms(&out) < 1.0 && near > away * [50.0, 500.0, 3000.0][bands as usize],
                "{hz} Hz, bands {bands}: {near} against {away}, rms {}",
                rms(&out)
            );
        }
    }
    // More bands are narrower ones.
    let width = |bands: f32| {
        let out = vocoded(&[(vc::BANDS, bands)], &sine(1000.0, 0.5, 88200), Some(&carrier));
        density(&out, 1300.0, 1500.0) / density(&out, 950.0, 1050.0)
    };
    assert!(width(0.0) > width(1.0) * 2.0 && width(1.0) > width(2.0) * 2.0, "{} {} {}", width(0.0), width(1.0), width(2.0));
    // The formant shift plays each band higher up than it was measured.
    let shifted = vocoded(&[(vc::FORMANT, 12.0)], &sine(1000.0, 0.5, 88200), Some(&carrier));
    assert!(density(&shifted, 1800.0, 2200.0) > density(&shifted, 900.0, 1100.0) * 100.0);

    // The level follows the modulator, as fast as the release lets it fall.
    let bursts: Vec<f32> = sine(1000.0, 0.5, 88200).iter().enumerate().map(|(i, s)| if i < 44100 { *s } else { 0.0 }).collect();
    let (fast, slow) = (vocoded(&[(vc::RELEASE, 5.0)], &bursts, Some(&carrier)), vocoded(&[(vc::RELEASE, 500.0)], &bursts, Some(&carrier)));
    assert!(rms(&fast[..20000]) > 0.02 && rms(&fast[24050..26050]) < rms(&fast[..20000]) * 0.01 && rms(&slow[24050..26050]) > rms(&fast[24050..26050]) * 20.0);
    // Nothing in, nothing out, whatever the carrier.
    assert!(energy(&vocoded(&[], &vec![0.0; 88200], Some(&carrier))) == 0.0 && energy(&vocoded(&[], &vec![0.0; 88200], None)) == 0.0);

    // With nothing on the bus the carrier is its own: a saw on its key, so its harmonics and
    // nothing between them; or noise, which has no lines.
    let (speech, steady) = (white(88200, 0.5), sine(1000.0, 0.5, 88200));
    let own = vocoded(&[(vc::PITCH, 45.0)], &steady, None);
    assert!(rms(&own) > 0.03 && rms(&own) < 1.0 && level_at(&own[..32768], 990.0) > level_at(&own[..32768], 1045.0) * 20.0, "{}", rms(&own));
    let octave = vocoded(&[(vc::PITCH, 57.0)], &steady, None);
    assert!(level_at(&octave[..32768], 880.0) > level_at(&octave[..32768], 990.0) * 20.0);
    let hiss = vocoded(&[(vc::CARRIER, 1.0)], &steady, None);
    assert!(rms(&hiss) > 0.02 && level_at(&hiss[..32768], 990.0) < level_at(&hiss[..32768], 1045.0) * 5.0);
    // The modulator's top end passes on its own when asked to, and the mix brings the dry sound back.
    let highs = |through: f32| density(&vocoded(&[(vc::HIGH_PASS, through), (vc::CARRIER, 0.0)], &speech, None), 12000.0, 16000.0);
    assert!(highs(1.0) > highs(0.0) * 100.0);
    let dry = plugin_with(PluginKind::Vocoder, &[(vc::MIX, 0.0)]);
    assert!(through(dry, &speech) == speech);
}

// ---- vowel filter ----

#[test]
fn vowel_filter_peaks_at_the_formants_of_its_vowel() {
    let noise = white(4 * 44100, 0.5);
    let vowel = |set: &[(usize, f32)]| through(plugin_with(PluginKind::Formant, &[&[(vw::RESONANCE, 0.8)], set].concat()), &noise)[8820..].to_vec();
    let around = |x: &[f32], hz: f32| density(x, hz / 1.05, hz * 1.05);
    for (n, formants) in vw::VOWELS.iter().enumerate() {
        let out = vowel(&[(vw::VOWEL, n as f32)]);
        // Each formant stands out of what lies half an octave to either side of it, unless another formant is there.
        for hz in formants {
            for beside in [hz / 1.45, hz * 1.45] {
                if formants.iter().all(|other| (other / beside).max(beside / other) > 1.25) {
                    assert!(around(&out, *hz) > around(&out, beside) * 2.0, "vowel {n}: {hz} Hz against {beside} Hz");
                }
            }
        }
        assert!(around(&out, formants[0]) > around(&out, 60.0) * 20.0 && around(&out, formants[2]) > around(&out, 9000.0) * 20.0, "vowel {n}");
    }
    assert_eq!(vocoder::formants(0.0), vw::VOWELS[0]);
    assert_eq!(vocoder::formants(4.0), vw::VOWELS[4]);
    let between = vocoder::formants(0.5);
    assert!((between[0] - (730.0f32 * 530.0).sqrt()).abs() < 1.0 && (between[1] - (1090.0f32 * 1840.0).sqrt()).abs() < 1.0, "{between:?}");

    // More resonance, narrower peaks.
    let sharpness = |resonance: f32| {
        let out = vowel(&[(vw::RESONANCE, resonance)]);
        around(&out, 730.0) / around(&out, 400.0)
    };
    assert!(sharpness(1.0) > sharpness(0.3) * 2.0, "{} {}", sharpness(1.0), sharpness(0.3));
    // The LFO moves the vowel in time; the envelope moves it with the level, so a loud sound is
    // not just the quiet one made louder.
    // Where between 200 Hz and 4.2 kHz the power lies, in Hz.
    let centre = |x: &[f32]| {
        (0..40).map(|n| 200.0 + 100.0 * n as f32).map(|hz| (hz + 50.0) * density(x, hz, hz + 100.0)).sum::<f32>() / density(x, 200.0, 4200.0) / 40.0
    };
    let swept = vowel(&[(vw::VOWEL, 2.0), (vw::LFO_AMOUNT, 1.0), (vw::LFO_RATE, 0.25)]);
    // A quarter of a cycle in the vowel is two further on (U), three quarters in two back (A).
    let (up, down) = (centre(&swept[44100 - 8820 - 16384..]), centre(&swept[3 * 44100 - 8820 - 16384..]));
    assert!((up - down).abs() > 100.0, "{up} {down}");
    let still = vowel(&[(vw::VOWEL, 2.0)]);
    assert!((centre(&still[..65536]) - centre(&still[65536..])).abs() < 60.0);
    let level = |amp: f32| {
        let input: Vec<f32> = noise.iter().map(|s| s * amp).collect();
        through(plugin_with(PluginKind::Formant, &[(vw::ENV_AMOUNT, 1.0)]), &input)[8820..].to_vec()
    };
    assert!((centre(&level(2.0)) - centre(&level(0.02))).abs() > 100.0);
    assert!(through(plugin_with(PluginKind::Formant, &[(vw::MIX, 0.0)]), &noise) == noise);
}

// ---- lo-fi ----

#[test]
fn lofi_wobbles_the_pitch_narrows_the_band_and_adds_as_much_hiss_as_asked() {
    // Everything off: the sound as it came.
    let clean = [(lf::WOW, 0.0), (lf::FLUTTER, 0.0), (lf::SATURATION, 0.0), (lf::BANDWIDTH, 20000.0), (lf::HISS, 0.0), (lf::CRACKLE, 0.0)];
    let lofi = |set: &[(usize, f32)], input: &[f32]| playing(&plugin_with(PluginKind::LoFi, &[&clean[..], set].concat()), input, 512);
    let tone = sine(1000.0, 0.5, 4 * 44100);
    assert!(lofi(&[], &tone) == tone);

    // Wow: the pitch drifts up and down by a percent or so, slowly; flutter by less and faster.
    let pitches = |set: &[(usize, f32)], window: usize| lofi(set, &tone).chunks(window).map(pitch).collect::<Vec<f32>>();
    let swing = |pitches: &[f32]| pitches.iter().fold(0.0f32, |m, hz| m.max(*hz)) - pitches.iter().fold(f32::MAX, |m, hz| m.min(*hz));
    let (wow, half) = (swing(&pitches(&[(lf::WOW, 1.0)], 11025)), swing(&pitches(&[(lf::WOW, 0.5)], 11025)));
    assert!(wow > 15.0 && wow < 25.0 && (wow / half - 2.0).abs() < 0.2, "{wow} Hz, {half} Hz at half");
    let flutter = swing(&pitches(&[(lf::FLUTTER, 1.0)], 1764));
    assert!(flutter > 4.0 && flutter < 12.0 && swing(&pitches(&[(lf::FLUTTER, 1.0)], 44100)) < 1.0, "{flutter}");

    // Hiss with nothing going in: as loud as its knob says, and none at nothing.
    let silence = vec![0.0; 44100];
    let hiss = |amount: f32| rms(&lofi(&[(lf::HISS, amount)], &silence));
    assert!(hiss(0.0) == 0.0 && hiss(1.0) > 0.005 && hiss(1.0) < 0.02 && (hiss(1.0) / hiss(0.5) - 2.0).abs() < 0.05, "{} {}", hiss(1.0), hiss(0.5));
    assert!((hiss(0.25) / hiss(0.5) - 0.5).abs() < 0.02);
    // The tape runs with the song: standing still, all the wear there is makes no sound of its own.
    let worn = plugin_with(PluginKind::LoFi, &[(lf::HISS, 1.0), (lf::CRACKLE, 1.0), (lf::AGE, 1.0)]);
    let ([still, _], _) = chain_run(|_| worn.clone(), [&silence, &silence], None, 0.0, 512);
    assert!(still.iter().all(|s| *s == 0.0));
    // It comes up to speed as the song starts, in a moment and without a click.
    let ([moving, _], _) = chain_run(|_| worn.clone(), [&silence, &silence], None, TPS, 512);
    assert!(rms(&moving[..22050]) > 0.005 && moving[..64].iter().all(|s| s.abs() < 0.05));
    // Crackle: rare ticks, most of the time nothing; the same ones in every render.
    let crackle = lofi(&[(lf::CRACKLE, 1.0)], &vec![0.0; 4 * 44100]);
    let loud = crackle.iter().filter(|s| s.abs() > 0.01).count();
    assert!(peak(&crackle) > 0.05 && loud > 100 && loud < crackle.len() / 10 && crackle == lofi(&[(lf::CRACKLE, 1.0)], &vec![0.0; 4 * 44100]), "{loud}");
    assert!(energy(&lofi(&[(lf::CRACKLE, 0.3)], &vec![0.0; 4 * 44100])) < energy(&crackle) * 0.5);

    // The band: the top comes off above the bandwidth, and a saturated tone grows harmonics.
    let noise = white(2 * 44100, 0.25);
    let narrow = lofi(&[(lf::BANDWIDTH, 2000.0)], &noise);
    assert!(
        density(&narrow, 8000.0, 10000.0) < density(&noise, 8000.0, 10000.0) * 0.01 && density(&narrow, 300.0, 600.0) > density(&noise, 300.0, 600.0) * 0.8
    );
    let driven = lofi(&[(lf::SATURATION, 1.0)], &tone);
    assert!(level_at(&driven[..32768], 3000.0) > 0.02 && level_at(&tone[..32768], 3000.0) < 1e-4 && peak(&driven) <= 1.0);
    // Age is all of it at once.
    let aged = through(plugin_with(PluginKind::LoFi, &[&clean[..], &[(lf::AGE, 1.0)]].concat()), &noise);
    // (Against the middle of the band, which the saturation has made louder.)
    let ends = |x: &[f32]| [density(x, 8000.0, 10000.0), density(x, 20.0, 60.0)].map(|end| end / density(x, 500.0, 1000.0));
    assert!(ends(&aged)[0] < ends(&noise)[0] * 0.5 && ends(&aged)[1] < ends(&noise)[1] * 0.5, "{:?} {:?}", ends(&aged), ends(&noise));
    assert!(rms(&playing(&plugin_with(PluginKind::LoFi, &[&clean[..], &[(lf::AGE, 1.0)]].concat()), &silence, 512)) > 0.001, "an old tape hisses");
    // Full-scale noise at every extreme stays bounded.
    for age in [0.0, 1.0] {
        let all: Vec<(usize, f32)> = PluginKind::LoFi.params().iter().enumerate().map(|(i, d)| (i, if i == lf::AGE { age } else { d.max })).collect();
        let out = through(plugin_with(PluginKind::LoFi, &all), &white(44100, 1.0));
        assert!(out.iter().all(|s| s.is_finite()) && peak(&out) < 2.5, "{}", peak(&out));
    }
}

// ---- maximizer ----

#[test]
fn maximizer_never_lets_a_sample_over_its_ceiling() {
    let maximizer = |gain: f32, ceiling: f32, input: &[f32]| through(plugin_with(PluginKind::Maximizer, &[(mx::GAIN, gain), (mx::CEILING, ceiling)]), input);
    let bursts: Vec<f32> = sine(1000.0, 1.0, 88200).iter().enumerate().map(|(i, s)| if (i / 4410) % 2 == 0 { *s } else { 0.0 }).collect();
    let clicks: Vec<f32> = (0..44100).map(|i| if i % 1000 == 0 { 1.0 } else { 0.0 }).collect();
    for ceiling in [0.0, -0.3, -6.0, -12.0] {
        for gain in [0.0, 12.0, 24.0] {
            for input in [&white(88200, 1.0), &bursts, &clicks, &sine(40.0, 1.0, 44100)] {
                let out = maximizer(gain, ceiling, input);
                assert!(out.iter().all(|s| s.is_finite()) && peak(&out) <= db_to_gain(ceiling), "{gain} dB into {ceiling} dB: {}", peak(&out));
                assert!(peak(&out) > db_to_gain(ceiling) * 0.7, "and it gets there: {}", peak(&out));
            }
        }
    }
    // What is under the ceiling passes at its gain, untouched; what is pushed into it gets louder.
    let quiet = sine(440.0, 0.1, 44100);
    let lifted = maximizer(6.0, -0.3, &quiet);
    assert!(lifted.iter().zip(&quiet).all(|(a, b)| (a - b * db_to_gain(6.0)).abs() < 1e-6));
    let music: Vec<f32> = white(88200, 0.5).iter().zip(sine(110.0, 0.4, 88200)).map(|(a, b)| a * b + b * 0.5).collect();
    assert!(rms(&maximizer(18.0, -0.3, &music)) > rms(&music) * 2.0);
    // The gain comes back over the release.
    let after = |release: f32| {
        let input = [sine(1000.0, 1.0, 22050), sine(1000.0, 0.05, 22050)].concat();
        let out = through(plugin_with(PluginKind::Maximizer, &[(mx::GAIN, 20.0), (mx::RELEASE, release)]), &input);
        rms(&out[22050 + 2205..22050 + 4410])
    };
    assert!(after(1.0) > after(1000.0) * 3.0, "{} {}", after(1.0), after(1000.0));
    // It hears the peak between the samples: a sine at a quarter of the rate whose samples all
    // fall at 0.707 of a full-scale peak is turned down as the full-scale sound it is.
    let between: Vec<f32> = (0..44100).map(|i| (std::f32::consts::TAU * ((i % 4) as f32 / 4.0 + 0.125)).sin()).collect();
    assert!((peak(&between) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
    let out = maximizer(0.0, -3.0, &between);
    assert!(peak(&out[100..]) < 0.52 && peak(&out[100..]) > 0.48, "{}", peak(&out[100..]));
}

// ---- loudness meter ----

/// What the loudness meter reads after `left` and `right` have passed through.
fn loudness(left: &[f32], right: &[f32], tps: f64) -> [f32; 4] {
    let ([l, r], chain) = chain_run(|_| Plugin::new(PluginKind::Loudness), [left, right], None, tps, 500);
    assert!(same(&l, left) && same(&r, right), "it only listens");
    chain.spectrum(0).unwrap().try_into().unwrap()
}

#[test]
fn loudness_meter_reads_the_reference_levels_and_gates_what_is_too_quiet() {
    let at = |lufs: f32, secs: usize| sine(1000.0, db_to_gain(lufs), secs * 44100);
    // A 1 kHz sine on both sides reads its level in dB as LUFS: -23 is the broadcast reference.
    let tone = at(-23.0, 10);
    let [momentary, short, integrated, true_peak] = loudness(&tone, &tone, 0.0);
    assert!((momentary + 23.0).abs() < 0.2 && (short + 23.0).abs() < 0.2 && (integrated + 23.0).abs() < 0.2, "{momentary} {short} {integrated}");
    assert!((true_peak + 23.0).abs() < 0.1, "{true_peak} dBTP");
    // The recommendation's own check: a full-scale 997 Hz sine on one side reads -3.01.
    let full = sine(997.0, 1.0, 5 * 44100);
    let [.., integrated, true_peak] = loudness(&full, &vec![0.0; full.len()], 0.0);
    assert!((integrated + 3.01).abs() < 0.1 && true_peak.abs() < 0.1, "{integrated} LUFS, {true_peak} dBTP");
    // The weighting: bass counts for less, the presence range for more.
    let weight = |hz: f32| loudness(&sine(hz, 0.1, 5 * 44100), &sine(hz, 0.1, 5 * 44100), 0.0)[2] + 20.0;
    assert!(
        (weight(1000.0)).abs() < 0.1 && weight(50.0) < -4.0 && weight(50.0) > -8.0 && (weight(4000.0) - 2.7).abs() < 0.6,
        "{} {}",
        weight(50.0),
        weight(4000.0)
    );

    // Silence after the sound: the momentary reading falls away, the short-term one after its
    // three seconds, and the integrated one stays, where a plain mean would have halved.
    let gap = [at(-23.0, 5), vec![0.0; 10 * 44100]].concat();
    let [momentary, short, integrated, _] = loudness(&gap, &gap, 0.0);
    assert!(momentary == ld::FLOOR && short == ld::FLOOR && (integrated + 23.0).abs() < 0.3, "{momentary} {short} {integrated}");
    // A stretch more than 10 LU under the rest is left out; one less far under counts.
    let quiet = [at(-23.0, 5), at(-45.0, 5)].concat();
    assert!((loudness(&quiet, &quiet, 0.0)[2] + 23.0).abs() < 0.3, "{}", loudness(&quiet, &quiet, 0.0)[2]);
    let softer = [at(-23.0, 5), at(-30.0, 5)].concat();
    let mean = 10.0 * ((10f32.powf(-2.3) + 10f32.powf(-3.0)) / 2.0).log10();
    assert!((loudness(&softer, &softer, 0.0)[2] - mean).abs() < 0.3, "{} for {mean}", loudness(&softer, &softer, 0.0)[2]);
    // Before any sound, and for what is not a number, it reads the floor.
    assert_eq!(loudness(&[0.0; 4410], &[0.0; 4410], 0.0), [ld::FLOOR; 4]);
    assert_eq!(loudness(&[f32::NAN; 44100], &[f32::INFINITY; 44100], 0.0), [ld::FLOOR; 4]);
    // The true peak is the peak between the samples (see the maximizer's test for the tone).
    let between: Vec<f32> = (0..44100).map(|i| (std::f32::consts::TAU * ((i % 4) as f32 / 4.0 + 0.125)).sin()).collect();
    assert!(loudness(&between, &between, 0.0)[3].abs() < 0.3 && loopcraft_dsp::gain_to_db(peak(&between)) < -2.9);

    // The integrated figure is the song's since it last started: what was heard before is forgotten.
    let slot = [EffectSlot { plugin: Plugin::new(PluginKind::Loudness), ..EffectSlot::default() }];
    let mut chain = fx::FxChain::default();
    let mut pass = |audio: &[f32], tps: f64| {
        for (n, block) in audio.chunks(441).enumerate() {
            let song = Song { pos: n as f64 * 441.0 * tps, tps, bar: 384.0, stopped: tps == 0.0, slowed: false };
            chain.process_at(
                &slot,
                &mut block.to_vec(),
                &mut block.to_vec(),
                &Default::default(),
                &Impulses::default(),
                &crate::Hosts::default(),
                &crate::hosted::Sent::NONE,
                &[],
                SR,
                120.0,
                song,
            );
        }
        chain.spectrum(0).unwrap()[2]
    };
    let (loud, song) = (pass(&at(-10.0, 5), 0.0), pass(&at(-23.0, 5), TPS));
    assert!((loud + 10.0).abs() < 0.2 && (song + 23.0).abs() < 0.3, "{loud} {song}");
}

// ---- tuner ----

/// What the tuner reads after `input`: the pitch in Hz, the nearest key and the cents off it.
fn tuned(input: &[f32], reference: f32) -> [f32; 3] {
    let ([l, _], chain) = chain_run(|_| plugin_with(PluginKind::Tuner, &[(tn::REFERENCE, reference)]), [input, input], None, 0.0, 500);
    assert!(same(&l, input), "it only listens");
    chain.spectrum(0).unwrap().try_into().unwrap()
}

#[test]
fn tuner_names_the_note_within_a_few_cents_and_reads_nothing_in_silence() {
    let [hz, key, cents] = tuned(&sine(440.0, 0.5, 44100), 440.0);
    assert!((hz - 440.0).abs() < 1.0 && key == 69.0 && cents.abs() < 5.0, "{hz} Hz: key {key}, {cents} cents");
    // Across the keyboard, loud and quiet, sharp and flat.
    for (hz, key, cents) in
        [(82.41, 40.0, 0.0), (110.0, 45.0, 0.0), (261.63, 60.0, 0.0), (447.69, 69.0, 30.0), (432.44, 69.0, -30.0), (1046.5, 84.0, 0.0), (41.2, 28.0, 0.0)]
    {
        for amp in [0.9, 0.01] {
            let [read, nearest, off] = tuned(&sine(hz, amp, 44100), 440.0);
            assert!(nearest == key && (off - cents).abs() < 5.0 && (read / hz - 1.0).abs() < 0.003, "{hz} Hz at {amp}: {read} Hz, key {nearest}, {off} cents");
        }
    }
    // A tone with harmonics is read at its fundamental, not at one of them.
    let rich: Vec<f32> =
        (0..44100).map(|i| (1..8).map(|h| (std::f32::consts::TAU * 110.0 * h as f32 * i as f32 / SR).sin() / h as f32).sum::<f32>() * 0.3).collect();
    let [hz, key, cents] = tuned(&rich, 440.0);
    assert!((hz - 110.0).abs() < 0.5 && key == 45.0 && cents.abs() < 5.0, "{hz}");
    // Another reference moves every note with it.
    let [_, key, cents] = tuned(&sine(432.0, 0.5, 44100), 432.0);
    assert!(key == 69.0 && cents.abs() < 5.0);
    assert!((tuned(&sine(440.0, 0.5, 44100), 432.0)[2] - 31.8).abs() < 5.0);
    // Silence, noise and what is not a number have no pitch, and a note that has stopped is forgotten.
    assert_eq!(tuned(&vec![0.0; 44100], 440.0), [0.0; 3]);
    assert_eq!(tuned(&white(44100, 0.5), 440.0), [0.0; 3]);
    assert_eq!(tuned(&[f32::NAN; 44100], 440.0), [0.0; 3]);
    assert_eq!(tuned(&[sine(440.0, 0.5, 44100), vec![0.0; 22050]].concat(), 440.0), [0.0; 3]);
    // Other sample rates thin the copy by another factor.
    for sr in [8000.0f32, 48000.0, 96000.0] {
        let mut tuner = meter::Tuner::new(sr);
        let tone: Vec<f32> = (0..sr as usize).map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / sr).sin() * 0.5).collect();
        tuner.process(&Plugin::new(PluginKind::Tuner), &tone, &tone);
        assert!(tuner.readings()[1] == 57.0 && tuner.readings()[2].abs() < 5.0, "{sr}: {:?}", tuner.readings());
    }
}

// ---- granular ----

/// Two seconds: a 220 Hz sine, then an 880 Hz one.
fn two_tones() -> Arc<SampleBank> {
    let mut bank = SampleBank::new();
    let audio = [sine(220.0, 0.8, 44100), sine(880.0, 0.8, 44100)].concat();
    bank.insert("tones".into(), Arc::new(AudioBuffer { sample_rate: 44100, channels: vec![audio] }));
    Arc::new(bank)
}

fn granular(set: &[(usize, f32)]) -> Plugin {
    Plugin { sample: "tones".into(), ..plugin_with(PluginKind::Granular, &[&[(gr::POSITION_JITTER, 0.0), (gr::ATTACK, 0.0)], set].concat()) }
}

/// A second of a held note of the granular synth, both sides; `seed` is the note's own, if it has one.
fn grains(set: &[(usize, f32)], key: u8, seed: Option<u32>) -> [Vec<f32>; 2] {
    let ch = Channel { plugin: granular(set), ..Channel::default() };
    let mut v = voice::Voice::new(0, &ch, &two_tones(), None, SR, key, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
    if let Some(seed) = seed {
        v.seed(seed);
    }
    let out: Vec<(f32, f32)> = std::iter::from_fn(|| v.next()).take(44100).collect();
    [out.iter().map(|f| f.0).collect(), out.iter().map(|f| f.1).collect()]
}

#[test]
fn granular_reads_where_its_position_says_and_is_the_same_cloud_for_the_same_note() {
    let tone = |x: &[f32], hz: f32| level_at(&x[4410..4410 + 32768], hz);
    // The position picks the part of the sample the grains come from.
    let [early, _] = grains(&[(gr::POSITION, 0.25)], 60, None);
    let [late, _] = grains(&[(gr::POSITION, 0.75)], 60, None);
    assert!(tone(&early, 220.0) > 0.03 && tone(&early, 220.0) > tone(&early, 880.0) * 50.0, "{} {}", tone(&early, 220.0), tone(&early, 880.0));
    assert!(tone(&late, 880.0) > 0.03 && tone(&late, 880.0) > tone(&late, 220.0) * 50.0, "{} {}", tone(&late, 880.0), tone(&late, 220.0));
    // With the position scattered all over, both parts are heard.
    let [both, _] = grains(&[(gr::POSITION, 0.5), (gr::POSITION_JITTER, 1.0)], 60, None);
    assert!(tone(&both, 220.0) > 0.005 && tone(&both, 880.0) > 0.005, "{} {}", tone(&both, 220.0), tone(&both, 880.0));
    // The keyboard and the pitch knob play the grains faster; the pitch jitter smears the tone.
    let [octave, _] = grains(&[], 72, None);
    let [tuned, _] = grains(&[(gr::PITCH, 12.0)], 60, None);
    assert!(tone(&octave, 440.0) > tone(&octave, 220.0) * 50.0 && tone(&tuned, 440.0) > tone(&tuned, 220.0) * 50.0);
    let on_pitch = |x: &[f32]| density(x, 205.0, 235.0) * 30.0 / (density(x, 50.0, 2000.0) * 1950.0);
    let [smeared, _] = grains(&[(gr::PITCH_JITTER, 12.0)], 60, None);
    assert!(on_pitch(&early) > 0.9 && on_pitch(&smeared) < 0.5, "{} {}", on_pitch(&early), on_pitch(&smeared));
    // Backwards a sine is still that sine, but not the same samples.
    let [backwards, _] = grains(&[(gr::REVERSE, 1.0)], 60, None);
    assert!(tone(&backwards, 220.0) > tone(&backwards, 880.0) * 50.0 && backwards != early);

    // The same note is the same cloud; another note's seed draws another.
    let draws = [(gr::POSITION_JITTER, 0.3), (gr::PITCH_JITTER, 2.0), (gr::REVERSE, 0.5)];
    assert!(grains(&draws, 60, None) == grains(&draws, 60, None) && grains(&draws, 60, Some(7)) == grains(&draws, 60, Some(7)));
    assert!(grains(&draws, 60, Some(7)) != grains(&draws, 60, Some(8)) && grains(&draws, 60, Some(7)) != grains(&draws, 60, None));
    // Spread pans the grains apart; without it both sides are the same.
    let [l, r] = grains(&[(gr::SPREAD, 0.0)], 60, None);
    assert!(l == r);
    let [l, r] = grains(&[(gr::SPREAD, 1.0)], 60, None);
    assert!(l != r && rms(&l) > 0.05 && rms(&r) > 0.05);
    // The windows shape the grains differently, and sparse short grains leave gaps.
    let shapes: Vec<Vec<f32>> = (0..4).map(|w| grains(&[(gr::WINDOW, w as f32)], 60, None)[0].clone()).collect();
    assert!((1..4).all(|n| shapes[n] != shapes[n - 1] && rms(&shapes[n]) > 0.05));
    let [sparse, _] = grains(&[(gr::SIZE, 10.0), (gr::DENSITY, 5.0)], 60, None);
    let silent = sparse.iter().filter(|s| **s == 0.0).count();
    assert!(silent > 44100 * 8 / 10 && silent < 44100 && peak(&sparse) > 0.3, "{silent}");
    // More grains than a voice holds: the rest are left out, and the sum stays within full scale.
    let [dense, _] = grains(&[(gr::SIZE, 500.0), (gr::DENSITY, 100.0)], 60, None);
    assert!(peak(&dense) <= 1.0 && rms(&dense) > 0.05);
    // Without its sample there is no voice.
    let ch = Channel { plugin: Plugin::new(PluginKind::Granular), ..Channel::default() };
    assert!(voice::Voice::new(0, &ch, &two_tones(), None, SR, 60, 1.0, 0.0, 0, 1e3, 0.0).is_none());

    // In a song: two renders are the same, what is played live is what is exported whatever the
    // blocks (a note is the same cloud; the frame a later note starts on is the engine's to round),
    // and two notes on a key at different places in the pattern are different clouds.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: granular(&draws), volume: 1.0, ..Channel::default() }).unwrap();
    p.patterns[0].notes = [(p.channels[ch].id, vec![Note { len: PPQ, ..Note::default() }, Note { start: PPQ * 2, len: PPQ, ..Note::default() }])].into();
    let p = Arc::new(p);
    let offline = render_offline(p.clone(), two_tones(), 44100, PlayMode::Pattern(0), 0.0);
    assert_eq!(fingerprint(&offline), fingerprint(&render_offline(p.clone(), two_tones(), 44100, PlayMode::Pattern(0), 0.0)));
    let live = |frames: usize| {
        let mut live = Renderer::new(p.clone(), two_tones(), SR);
        live.play();
        let mut block = vec![0.0f32; 2 * frames];
        let mut heard = Vec::new();
        for _ in 0..80000 / frames {
            live.render(&mut block);
            heard.extend(block.as_chunks::<2>().0.iter().map(|f| f[0]));
        }
        heard
    };
    let (as_exported, small) = (live(1024), live(441));
    assert!(as_exported == offline.channels[0][..as_exported.len()] && rms(&as_exported) > 0.02);
    assert!(small[..40000] == offline.channels[0][..40000] && small[..22050] != small[44100..44100 + 22050]);
}

// ---- string ensemble ----

/// Two seconds of a held note of the string ensemble, both sides.
fn strings(set: &[(usize, f32)], key: u8) -> [Vec<f32>; 2] {
    let ch = Channel {
        plugin: plugin_with(PluginKind::Strings, &[&[(sg::ATTACK, 0.005), (sg::VIBRATO, 0.0), (sg::BODY, 0.0)], set].concat()),
        ..Channel::default()
    };
    let mut v = voice::Voice::new(0, &ch, &SampleBank::new(), None, SR, key, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
    let out: Vec<(f32, f32)> = std::iter::from_fn(|| v.next()).take(2 * 44100).collect();
    [out.iter().map(|f| f.0).collect(), out.iter().map(|f| f.1).collect()]
}

#[test]
fn string_ensemble_spreads_each_partial_and_mixes_its_ranks() {
    // How much of the power around the fundamental of A5 lies right on it.
    let on_pitch = |x: &[f32]| density(&x[8820..], 877.0, 883.0) * 6.0 / (density(&x[8820..], 840.0, 920.0) * 80.0);
    let [plain, plain_r] = strings(&[(sg::ENSEMBLE, 0.0)], 81);
    let [wide, wide_r] = strings(&[(sg::ENSEMBLE, 1.0)], 81);
    assert!(on_pitch(&plain) > 0.99 && on_pitch(&wide) < 0.7, "{} {}", on_pitch(&plain), on_pitch(&wide));
    assert!(on_pitch(&strings(&[(sg::ENSEMBLE, 0.3)], 81)[0]) > on_pitch(&wide), "less ensemble spreads it less");
    // The three delays go to different sides: a mono oscillator comes out as a stereo section.
    assert!(plain == plain_r && wide != wide_r && (rms(&wide) / rms(&wide_r) - 1.0).abs() < 0.3 && rms(&wide) > 0.05);
    assert!(on_pitch(&strings(&[(sg::ENSEMBLE, 0.0), (sg::VIBRATO, 50.0)], 81)[0]) < 0.7, "vibrato moves the pitch too");

    // The ranks: a saw has every harmonic and a pulse only the odd ones; the 4' rank is an octave up.
    let partial = |set: &[(usize, f32)], n: f32| level_at(&strings(&[&[(sg::ENSEMBLE, 0.0)], set].concat(), 57)[0][8820..8820 + 32768], 220.0 * n);
    assert!(partial(&[(sg::SHAPE, 0.0), (sg::OCTAVE, 0.0)], 2.0) > partial(&[(sg::SHAPE, 0.0), (sg::OCTAVE, 0.0)], 1.0) * 0.4);
    assert!(partial(&[(sg::SHAPE, 1.0), (sg::OCTAVE, 0.0)], 2.0) < partial(&[(sg::SHAPE, 1.0), (sg::OCTAVE, 0.0)], 1.0) * 0.02);
    assert!(partial(&[(sg::SHAPE, 1.0), (sg::OCTAVE, 1.0)], 2.0) > partial(&[(sg::SHAPE, 1.0), (sg::OCTAVE, 1.0)], 1.0) * 0.8);
    // The body lifts what lies at its resonances.
    let body = |amount: f32, hz: f32| level_at(&strings(&[(sg::ENSEMBLE, 0.0), (sg::BODY, amount)], 36)[0][8820..8820 + 32768], hz);
    let c = loopcraft_dsp::note_hz(36.0);
    assert!(body(1.0, c * 8.0) > body(0.0, c * 8.0) * 1.5 && body(1.0, c * 60.0) < body(0.0, c * 60.0) * 1.2, "{} {}", body(1.0, c * 8.0), body(0.0, c * 8.0));
    // It comes in slowly and rings out after the key is let go.
    let note = |attack: f32, release: f32| {
        let ch = Channel { plugin: plugin_with(PluginKind::Strings, &[(sg::ATTACK, attack), (sg::RELEASE, release)]), ..Channel::default() };
        let mut v = voice::Voice::new(0, &ch, &SampleBank::new(), None, SR, 57, 1.0, 0.0, 0, 44100.0, 0.0).unwrap();
        std::iter::from_fn(|| v.next()).take(8 * 44100).map(|f| f.0).collect::<Vec<f32>>()
    };
    let slow = note(1.0, 0.1);
    assert!(rms(&slow[..4410]) < rms(&slow[40000..44100]) * 0.2 && rms(&note(0.005, 0.1)[..4410]) > rms(&slow[40000..44100]) * 0.5);
    assert!(note(0.1, 2.0).len() > note(0.1, 0.1).len() + 44100);
}

#[test]
fn string_ensemble_vibrato_depth_moves_a_held_note() {
    let on_pitch = |x: &[f32]| density(x, 877.0, 883.0) * 6.0 / (density(x, 840.0, 920.0) * 80.0);
    let mut ch = Channel {
        plugin: plugin_with(PluginKind::Strings, &[(sg::ATTACK, 0.005), (sg::VIBRATO, 0.0), (sg::BODY, 0.0), (sg::ENSEMBLE, 0.0)]),
        ..Channel::default()
    };
    let mut v = voice::Voice::new(0, &ch, &SampleBank::new(), None, SR, 81, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
    let play = |v: &mut voice::Voice| std::iter::from_fn(|| v.next()).take(2 * 44100).map(|f| f.0).collect::<Vec<f32>>();
    let still = play(&mut v);
    // The depth is turned up while the note is held (as automation does): the note takes it.
    ch.plugin.set(sg::VIBRATO, 50.0);
    v.follow(&ch);
    let moving = play(&mut v);
    assert!(on_pitch(&still[8820..]) > 0.99 && on_pitch(&moving[8820..]) < 0.7, "{} {}", on_pitch(&still[8820..]), on_pitch(&moving[8820..]));
}

// ---- noise & tone ----

#[test]
fn noise_and_tone_makes_noise_of_three_colours_a_sine_and_a_sweep_at_its_level() {
    let made = |set: &[(usize, f32)], frames: usize| voice_of(plugin_with(PluginKind::ToneGen, &[&[(tg::LEVEL, 0.0)], set].concat()), 69, 1.0, frames);
    // Power per Hz against frequency: flat for white, 3 dB an octave down for pink, 6 for brown.
    for (colour, slope) in [(0.0, 0.0), (1.0, -3.0), (2.0, -6.0)] {
        let noise = made(&[(tg::SIGNAL, colour)], 4 * 44100);
        let octaves: Vec<f32> = (0..6).map(|n| 250.0 * 2f32.powi(n)).map(|hz| 10.0 * density(&noise[4410..], hz, hz * 2.0).log10()).collect();
        let falls: Vec<f32> = octaves.windows(2).map(|w| w[1] - w[0]).collect();
        let mean = falls.iter().sum::<f32>() / falls.len() as f32;
        assert!((mean - slope).abs() < 0.5 && falls.iter().all(|fall| (fall - slope).abs() < 1.5), "colour {colour}: {falls:?}");
        assert!(peak(&noise) <= 1.0 && rms(&noise) > 0.1 && noise.iter().filter(|s| s.abs() >= 1.0).count() == 0, "colour {colour}: rms {}", rms(&noise));
        assert!(noise == made(&[(tg::SIGNAL, colour)], 4 * 44100), "the same noise every time");
    }
    // The sine is on the key at the level asked for, and follows a bend; the level is in decibels.
    let tone = made(&[(tg::SIGNAL, 3.0), (tg::LEVEL, -12.0)], 44100);
    assert!((pitch(&tone[4410..]) - 440.0).abs() < 0.5 && (peak(&tone) - db_to_gain(-12.0)).abs() < 0.005, "{} {}", pitch(&tone[4410..]), peak(&tone));
    assert!((rms(&made(&[(tg::SIGNAL, 0.0), (tg::LEVEL, -20.0)], 44100)[4410..]) / rms(&made(&[(tg::SIGNAL, 0.0)], 44100)[4410..]) - 0.1).abs() < 0.005);
    let ch = Channel { plugin: plugin_with(PluginKind::ToneGen, &[(tg::SIGNAL, 3.0)]), ..Channel::default() };
    let mut bent = voice::Voice::new(0, &ch, &SampleBank::new(), None, SR, 69, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
    bent.tune(12.0);
    assert!((pitch(&std::iter::from_fn(|| bent.next()).take(44100).map(|f| f.0).collect::<Vec<_>>()[4410..]) - 880.0).abs() < 1.0);
    // The sweep climbs from 20 Hz to 20 kHz in its time, by the same ratio every tenth of it, and starts again.
    let sweep = made(&[(tg::SIGNAL, 4.0), (tg::SWEEP, 2.0)], 3 * 44100);
    let at = |secs: f32| pitch(&sweep[(secs * SR) as usize - 441..(secs * SR) as usize + 441]);
    for (secs, hz) in [(0.5, 112.5), (1.0, 632.5), (1.5, 3557.0), (2.5, 112.5)] {
        assert!((at(secs) / hz - 1.0).abs() < 0.05, "{secs} s: {} Hz for {hz}", at(secs));
    }
    assert!((peak(&sweep[44100..]) - 1.0).abs() < 0.01 && biggest_step(&sweep[..44100]) < 0.2);
}

// ---- every new kind: finite, within full scale, nothing allocated ----

#[test]
fn the_new_generators_are_finite_and_within_full_scale_at_every_extreme() {
    for kind in NEW_GENERATORS {
        let all = |pick: fn(&ParamDesc) -> f32| kind.params().iter().map(pick).enumerate().collect::<Vec<_>>();
        let (lowest, highest) = (all(|d| d.min), all(|d| d.max));
        let mut settings = vec![Vec::new(), lowest.clone(), highest.clone()];
        settings.extend(lowest.into_iter().chain(highest).map(|one| vec![one]));
        let mut heard = false;
        for set in &settings {
            for (key, sr, bend) in [(0, 8000.0, 48.0), (60, 44100.0, 0.0), (72, 48000.0, -48.0), (127, 192_000.0, 48.0), (127, 8000.0, 0.0)] {
                let plugin = Plugin { sample: "tones".into(), ..plugin_with(kind, set) };
                let ch = Channel { plugin, pitch: bend / 4.0, ..Channel::default() };
                let mut v = voice::Voice::new(0, &ch, &two_tones(), None, sr, key, 1.5, 0.0, 0, 1500.0, 0.0).unwrap();
                v.glide(200, bend, 600.0);
                v.fade_out(2500);
                let out: Vec<(f32, f32)> = std::iter::from_fn(|| v.next()).take(3000).collect();
                assert!(out.iter().all(|(l, r)| l.is_finite() && r.is_finite() && l.abs() <= 1.0 && r.abs() <= 1.0), "{kind:?} {set:?}: key {key} at {sr} Hz");
                heard |= set.is_empty() && out.iter().any(|(l, _)| l.abs() > 0.02);
            }
        }
        assert!(heard, "{kind:?} makes sound");
    }
}

#[test]
fn the_new_effects_are_finite_and_bounded_at_every_extreme() {
    let loud = [white(22050, 1.0), sine(60.0, 1.0, 11025), vec![f32::NAN; 64], vec![0.0; 11025]].concat();
    for kind in NEW_EFFECTS {
        let all = |pick: fn(&ParamDesc) -> f32| kind.params().iter().map(pick).enumerate().collect::<Vec<_>>();
        let (lowest, highest) = (all(|d| d.min), all(|d| d.max));
        let mut settings = vec![Vec::new(), lowest.clone(), highest.clone()];
        settings.extend(lowest.into_iter().chain(highest).map(|one| vec![one]));
        for set in &settings {
            for (tps, key) in [(0.0, None), (TPS, Some(&loud[..]))] {
                let plugin = plugin_with(kind, set);
                let ([l, r], _) = chain_run(|_| plugin.clone(), [&loud, &loud], key, tps, 500);
                // What is not a number may pass a meter as it came (the mixer takes it out); nothing else makes one.
                let sound = |x: &[f32]| x.iter().zip(&loud).all(|(out, dry)| (out.is_finite() && out.abs() < 64.0) || !dry.is_finite());
                assert!(sound(&l) && sound(&r), "{kind:?} {set:?}: {} {}", peak(&l), peak(&r));
            }
        }
    }
}

/// Four bars with every new kind in them: the three instruments, each through some of the
/// effects, the vocoder keyed from another track, and the stutter's hold automated on and off.
fn feature_project() -> (Arc<Project>, Arc<SampleBank>) {
    let mut p = Project { tempo: 140.0, ..Project::default() };
    let notes = |keys: &[u8]| {
        (0..8u32).flat_map(|n| keys.iter().map(move |key| Note { key: *key, start: n * PPQ * 2, len: PPQ, ..Note::default() })).collect::<Vec<_>>()
    };
    for (insert, (kind, keys)) in
        [(PluginKind::Granular, &[60u8, 67][..]), (PluginKind::Strings, &[48, 55, 64]), (PluginKind::ToneGen, &[69])].into_iter().enumerate()
    {
        let plugin = Plugin { sample: "tones".into(), ..Plugin::new(kind) };
        let ch = p.add_channel(Channel { plugin, insert: insert + 1, ..Channel::default() }).unwrap();
        let id = p.channels[ch].id;
        p.patterns[0].notes.insert(id, notes(keys));
    }
    let slot = |kind: PluginKind| EffectSlot { plugin: Plugin::new(kind), ..EffectSlot::default() };
    p.mixer[1].effects = [PluginKind::Stutter, PluginKind::LoFi, PluginKind::Formant].map(slot).into();
    p.mixer[2].effects = [PluginKind::VolumeShaper, PluginKind::Vocoder, PluginKind::Tuner].map(slot).into();
    p.mixer[3].sends.push(loopcraft_project::Send { to: 2, level: 1.0, sidechain: true });
    p.mixer[0].effects = [PluginKind::Maximizer, PluginKind::Loudness].map(slot).into();
    let clip = |track: usize, source: ClipSource| Clip { track, start: 0, len: PPQ * 16, offset: 0, source, muted: false, group: 0, audio: Default::default() };
    p.clips.push(clip(0, ClipSource::Pattern { index: 0 }));
    // The hold goes on and off, a bar each way.
    let points = [0, 1, 0, 1, 0].iter().enumerate().map(|(bar, hold)| AutoPoint::at(bar as u32 * PPQ * 4, *hold as f32)).collect();
    let target = Target::EffectParam { insert: 1, slot: 0, param: st::HOLD };
    p.automation.push(AutomationClip { target, points, ..AutomationClip::default() });
    p.clips.push(clip(1, ClipSource::Automation { index: 0 }));
    (Arc::new(p), two_tones())
}

#[test]
fn a_song_of_the_new_kinds_is_the_same_in_every_render_and_allocates_nothing_once_warm() {
    let (project, bank) = feature_project();
    assert!(NEW_EFFECTS.iter().all(|kind| project.mixer.iter().flat_map(|insert| &insert.effects).any(|slot| slot.plugin.kind == *kind)));
    assert!(NEW_GENERATORS.iter().all(|kind| project.channels.iter().any(|ch| ch.plugin.kind == *kind)));
    let offline = render_offline(project.clone(), bank.clone(), 24000, PlayMode::Song, 1.0);
    assert!(offline.peak() > 0.05 && offline.peak() <= 1.0 && offline.channels.iter().flatten().all(|s| s.is_finite()));
    assert_eq!(fingerprint(&offline), fingerprint(&render_offline(project.clone(), bank.clone(), 24000, PlayMode::Song, 1.0)));
    for block in [64, 256, 1024] {
        let mut r = Renderer::new(project.clone(), bank.clone(), 24000.0);
        r.mode = PlayMode::Song;
        r.play();
        let mut buf = vec![0.0f32; block * 2];
        let mut play = |r: &mut Renderer, frames: usize| {
            let mut loudest = 0.0f32;
            for _ in 0..frames / block {
                r.render(&mut buf);
                loudest = buf.iter().fold(loudest, |m, s| m.max(s.abs()));
            }
            loudest
        };
        // Twice round the song: every note has had its turn over the tail of the round before.
        play(&mut r, 16 * 24000);
        let warm = (r.load.allocations, r.held());
        assert!(warm.0 > 0, "the first notes' grains and delays were counted");
        let loudest = play(&mut r, 16 * 24000);
        assert!(loudest > 0.05 && loudest <= 1.0);
        assert_eq!((r.load.allocations, r.held()), warm, "{block} frames a block");
        // The readings of the meters reach the interface without one either, the second time.
        let mut heard = Snapshot { spectra: vec![(0, 1, Vec::new()), (2, 2, Vec::new())], ..Snapshot::default() };
        r.snapshot(&mut heard);
        let room: Vec<usize> = heard.spectra.iter().map(|(.., readings)| readings.capacity()).collect();
        r.snapshot(&mut heard);
        assert_eq!(heard.spectra.iter().map(|(.., readings)| (readings.len(), readings.capacity())).collect::<Vec<_>>(), [(4, room[0]), (3, room[1])]);
        assert!(heard.spectra[0].2[2] > -40.0 && heard.spectra[0].2[2] < 0.0, "the song's loudness: {:?}", heard.spectra[0].2);
    }
    // A stutter that sleeps wakes with the first sound, like any effect with smart disable.
    let (mut smart, _) = feature_project();
    let p = Arc::make_mut(&mut smart);
    p.mixer.iter_mut().flat_map(|insert| &mut insert.effects).for_each(|slot| slot.smart_disable = true);
    p.clips.clear();
    let strings = p.channels.iter().position(|ch| ch.plugin.kind == PluginKind::Strings).unwrap();
    let mut r = Renderer::new(smart, bank, 24000.0);
    let mut block = vec![0.0f32; 2 * 24000];
    (0..12).for_each(|_| r.render(&mut block));
    // Every one of them: with the song stopped, the lo-fi's tape stands still and does not hiss.
    assert_eq!(r.effects_asleep(), 8);
    r.note_on(strings, 60, 1.0);
    r.render(&mut block);
    // The strings' track and the master wake; the first track's three sleep on.
    assert!(r.effects_asleep() == 3 && peak(&block) > 0.01, "{}", r.effects_asleep());
}

#[test]
fn a_sleeping_lofi_wakes_and_hisses_as_the_song_starts() {
    // A Lo-Fi alone on a track nothing plays into: a layer of noise, with smart disable on.
    let mut p = Project::default();
    let hiss = plugin_with(PluginKind::LoFi, &[(lf::HISS, 1.0), (lf::CRACKLE, 0.0)]);
    p.mixer[1].effects = vec![EffectSlot { plugin: hiss, smart_disable: true, ..EffectSlot::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 24000.0);
    let mut block = vec![0.0f32; 2 * 12000];
    (0..4).for_each(|_| r.render(&mut block));
    assert!(r.effects_asleep() == 1 && peak(&block) == 0.0, "stopped, it sleeps: {}", r.effects_asleep());
    r.play();
    r.render(&mut block);
    assert!(r.effects_asleep() == 0 && peak(&block) > 0.005, "playing, it hisses: {} {}", r.effects_asleep(), peak(&block));
    r.stop();
    (0..4).for_each(|_| r.render(&mut block));
    assert!(r.effects_asleep() == 1 && peak(&block) == 0.0, "stopped again, it sleeps again");
}

/// Prints what the heavier of the new kinds cost: `cargo test --release -p loopcraft-audio batch3_cost -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn batch3_cost() {
    let input = white(10 * 44100, 0.3);
    for (kind, set) in [
        (PluginKind::VolumeShaper, vec![]),
        (PluginKind::Stutter, vec![(st::HOLD, 1.0)]),
        (PluginKind::Vocoder, vec![(vc::BANDS, 0.0)]),
        (PluginKind::Vocoder, vec![(vc::BANDS, 1.0)]),
        (PluginKind::Vocoder, vec![(vc::BANDS, 2.0)]),
        (PluginKind::Formant, vec![]),
        (PluginKind::LoFi, vec![]),
        (PluginKind::Maximizer, vec![]),
        (PluginKind::Loudness, vec![]),
        (PluginKind::Tuner, vec![]),
    ] {
        let effects = [EffectSlot { plugin: plugin_with(kind, &set), ..EffectSlot::default() }];
        let (mut l, mut r) = (input.clone(), input.clone());
        let mut chain = fx::FxChain::new(&effects, SR);
        let (started, mut worst) = (std::time::Instant::now(), std::time::Duration::ZERO);
        for (n, (l, r)) in l.chunks_mut(256).zip(r.chunks_mut(256)).enumerate() {
            let block = std::time::Instant::now();
            let song = Song { pos: n as f64 * 256.0 * TPS, tps: TPS, bar: 384.0, stopped: false, slowed: false };
            chain.process_at(
                &effects,
                l,
                r,
                &Default::default(),
                &Impulses::default(),
                &crate::Hosts::default(),
                &crate::hosted::Sent::NONE,
                &[],
                SR,
                120.0,
                song,
            );
            worst = worst.max(block.elapsed());
        }
        println!("{kind:?} {set:?}: {:.2} ms per second of stereo audio at 44.1 kHz, worst block of 256 {worst:?}", started.elapsed().as_secs_f64() * 100.0);
    }
    for kind in NEW_GENERATORS {
        let ch = Channel { plugin: Plugin { sample: "tones".into(), ..Plugin::new(kind) }, ..Channel::default() };
        let mut v = voice::Voice::new(0, &ch, &two_tones(), None, SR, 60, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
        let started = std::time::Instant::now();
        let sum: f32 = (0..10 * 44100).filter_map(|_| v.next()).map(|f| f.0).sum();
        println!("{kind:?}: {:.2} ms per second of one voice at 44.1 kHz ({sum})", started.elapsed().as_secs_f64() * 100.0);
    }
}
