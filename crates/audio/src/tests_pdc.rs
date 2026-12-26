//! Plugin delay compensation, the Maximizer's look-ahead that needs it, and the Peak and Envelope Controllers.

use super::tests_more::{plugin_with, rms, sine, through};
use super::*;
use loopcraft_dsp::gain_to_db;
use loopcraft_project::{Channel, EffectSlot, Note, Plugin, PluginKind, STEP, Send, envelope_controller as ev, maximizer as mx, peak_controller as pk};

const RATE: u32 = 44100;
/// Five milliseconds at [`RATE`], as the Maximizer rounds them.
const AHEAD: usize = 221;

fn slot(plugin: Plugin) -> EffectSlot {
    EffectSlot { plugin, ..EffectSlot::default() }
}

/// A Maximizer that leaves what is under full scale as it is, looking `ms` ahead.
fn ahead(ms: f32) -> EffectSlot {
    slot(plugin_with(PluginKind::Maximizer, &[(mx::GAIN, 0.0), (mx::CEILING, 0.0), (mx::LOOKAHEAD, ms)]))
}

fn beats() -> Vec<Note> {
    (0..4).map(|beat| Note { start: beat * 4 * STEP, ..Note::default() }).collect()
}

/// Two samplers that play the same click on every beat, one into mixer track 1 and one into 2.
fn clicks() -> (Project, Arc<SampleBank>) {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    for insert in [1, 2] {
        let plugin = Plugin { sample: "click".into(), ..Plugin::new(PluginKind::Sampler) };
        let ch = p.add_channel(Channel { plugin, insert, volume: 0.4, ..Channel::default() }).unwrap();
        p.patterns[0].notes.insert(p.channels[ch].id, beats());
    }
    let mut bank = SampleBank::new();
    let click = (0..64).map(|i| f32::from(u8::from(i == 8))).collect();
    bank.insert("click".into(), Arc::new(AudioBuffer { sample_rate: RATE, channels: vec![click] }));
    (p, Arc::new(bank))
}

fn offline(p: &Project, bank: &Arc<SampleBank>) -> AudioBuffer {
    render_offline(Arc::new(p.clone()), bank.clone(), RATE, PlayMode::Pattern(0), 0.25)
}

fn latency(p: &Project) -> usize {
    Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), RATE as f32).latency()
}

/// The furthest two renders are apart over the bar they both hold.
fn apart(a: &AudioBuffer, b: &AudioBuffer) -> f32 {
    assert!(a.frames().min(b.frames()) >= 2 * RATE as usize, "{} {}", a.frames(), b.frames());
    a.channels.iter().zip(&b.channels).flat_map(|(a, b)| a.iter().zip(b)).fold(0.0f32, |far, (a, b)| far.max((a - b).abs()))
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

#[test]
fn what_is_played_together_sounds_together_whatever_looks_ahead_on_its_way() {
    let (plain, bank) = clicks();
    let reference = offline(&plain, &bank);
    let top = peak(&reference.channels[0]);
    // The two clicks land on one sample: four beats, a few samples each, and nothing between.
    let lit = |out: &AudioBuffer| out.channels[0].iter().filter(|s| s.abs() > top * 0.05).count();
    assert!(top > 0.5 && lit(&reference) <= 16, "{top} {}", lit(&reference));
    assert_eq!((latency(&plain), pdc::Plan::of(&plain, RATE as f32, &Hosts::default()) == pdc::Plan::default()), (0, true));

    type Edit = fn(&mut Project);
    let cases: [(&str, usize, Edit); 5] = [
        ("one of the two tracks", AHEAD, |p| p.mixer[1].effects = vec![ahead(5.0)]),
        ("the master", AHEAD, |p| p.mixer[0].effects = vec![ahead(5.0)]),
        ("two in one chain, and the master", 3 * AHEAD, |p| {
            p.mixer[2].effects = vec![ahead(5.0), ahead(5.0)];
            p.mixer[0].effects = vec![ahead(5.0)];
        }),
        ("a send into a track that looks ahead too, beside a shorter way", 2 * AHEAD, |p| {
            p.mixer[1].effects = vec![ahead(5.0)];
            (p.mixer[1].to_master, p.mixer[1].sends) = (false, vec![Send { to: 3, level: 1.0, sidechain: false }]);
            p.mixer[3].effects = vec![ahead(5.0)];
            p.mixer[2].effects = vec![ahead(2.0)];
        }),
        ("an effect that is switched off delays nothing", 0, |p| p.mixer[1].effects = vec![EffectSlot { enabled: false, ..ahead(5.0) }]),
    ];
    for (what, late, edit) in cases {
        let mut p = plain.clone();
        edit(&mut p);
        assert_eq!(latency(&p), late, "{what}");
        // The export starts where it does without the delay, and the clicks are still one click.
        let out = offline(&p, &bank);
        assert!(apart(&out, &reference) < 1e-6 && lit(&out) == lit(&reference), "{what}: {} apart, {} lit", apart(&out, &reference), lit(&out));
        // A bounce of a span is cut the same way, and is as long as the span.
        let (span, body) = render_span(Arc::new(p), bank.clone(), RATE, PlayMode::Pattern(0), None, 0.0);
        assert!(body == 2 * RATE as usize && span.frames() >= body && apart(&span, &reference) < 1e-6, "{what}: a span of {body}");
    }
}

#[test]
fn an_insert_stem_compensates_only_the_latency_on_its_own_path() {
    let (mut p, bank) = clicks();
    p.mixer[1].to_master = false;
    p.mixer[1].sends.push(Send { to: 3, level: 1.0, sidechain: false });
    let stem = |p: &Project| Offline::span_output(Arc::new(p.clone()), bank.clone(), RATE, PlayMode::Pattern(0), None, 0.0, 3).run().0;
    let reference = stem(&p);
    p.mixer[1].effects.push(ahead(5.0));
    p.mixer[3].effects.push(ahead(2.0));
    p.mixer[0].effects.push(ahead(5.0));
    assert!(reference.peak() > 0.1 && apart(&stem(&p), &reference) < 1e-6);
}

#[test]
fn a_sidechain_key_stays_with_what_it_ducks() {
    // A kick heard nowhere keys a compressor on a pad's track, as in the sidechain test.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let kick = p.channels[0].id;
    p.patterns[0].notes.insert(kick, beats());
    let pad = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
    p.patterns[0].notes.insert(p.channels[pad].id, vec![Note { len: 16 * STEP, ..Note::default() }]);
    p.mixer[2].effects = vec![slot(plugin_with(PluginKind::Compressor, &[(0, -16.0), (1, 20.0), (2, 1.0), (3, 40.0), (5, 1.0)]))];
    let bank = Arc::new(SampleBank::new());
    let alone = offline(&p, &bank);
    (p.mixer[1].to_master, p.mixer[1].sends) = (false, vec![Send { to: 2, level: 1.0, sidechain: true }]);
    let ducked = offline(&p, &bank);
    assert!(apart(&ducked, &alone) > 0.05, "the key ducks the pad");
    // The key comes late, or the pad does (after its compressor), or both by different amounts:
    // the pad is ducked where it was.
    for (key, pad) in [(5.0, 0.0), (0.0, 5.0), (5.0, 2.0), (2.0, 5.0)] {
        let mut late = p.clone();
        late.mixer[1].effects = vec![ahead(key)];
        late.mixer[2].effects.push(ahead(pad));
        assert!(latency(&late) > 0);
        assert!(apart(&offline(&late, &bank), &ducked) < 1e-5, "key {key} ms, pad {pad} ms: {}", apart(&offline(&late, &bank), &ducked));
    }
}

#[test]
fn the_metronome_waits_with_the_mix_and_the_delays_are_staged_not_made_in_a_block() {
    let (mut p, bank) = clicks();
    let first_click = |p: &Project| {
        let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), RATE as f32);
        r.metronome = true;
        r.play();
        let mut block = [0.0f32; 2048];
        r.render(&mut block);
        block.iter().position(|s| *s != 0.0).unwrap() / 2
    };
    let early = first_click(&p);
    p.mixer[0].effects = vec![ahead(5.0)];
    p.mixer[1].effects = vec![ahead(5.0)];
    assert_eq!(first_click(&p), early + 2 * AHEAD);

    // Looping, warm: nothing is allocated, nor when the delays change under it, which is staged.
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.play();
    let mut block = [0.0f32; 512];
    let mut play = |r: &mut Renderer| (0..800).for_each(|_| r.render(&mut block));
    play(&mut r);
    let warm = r.load.allocations;
    play(&mut r);
    p.mixer[1].effects = vec![ahead(10.0), ahead(1.0)];
    p.mixer[2].sends = vec![Send { to: 1, level: 0.5, sidechain: false }];
    r.set_project(Arc::new(p.clone()));
    play(&mut r);
    assert_eq!((r.load.allocations, r.latency()), (warm, AHEAD + 441 + 44));
    // Back to no delay at all: the renderer is the one it was before effects looked ahead.
    p.mixer.iter_mut().for_each(|insert| insert.effects.clear());
    r.set_project(Arc::new(p));
    play(&mut r);
    assert_eq!((r.load.allocations, r.latency()), (warm, 0));
}

/// The highest level of `x` between its samples, as the Maximizer reads it.
fn true_peak(x: &[f32]) -> f32 {
    let mut between = meter::TruePeak::default();
    x.iter().fold(0.0f32, |top, s| top.max(between.push(*s)).max(s.abs()))
}

/// What of `x` is not its sine at `hz`, over that sine: `x` must hold whole periods of it.
fn distortion(x: &[f32], hz: f32) -> f32 {
    let wave = |i: usize| (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(RATE)).sin_cos();
    let (sin, cos) = x.iter().enumerate().fold((0.0, 0.0), |(sin, cos), (i, s)| (sin + f64::from(*s) * wave(i).0, cos + f64::from(*s) * wave(i).1));
    let (sin, cos) = (2.0 * sin / x.len() as f64, 2.0 * cos / x.len() as f64);
    let rest: Vec<f32> = x.iter().enumerate().map(|(i, s)| (f64::from(*s) - sin * wave(i).0 - cos * wave(i).1) as f32).collect();
    rms(&rest) / (sin.hypot(cos) as f32 * std::f32::consts::FRAC_1_SQRT_2)
}

/// A full-scale tone at two fifths of the rate, set so that no sample falls near a crest: the
/// samples top out half a dB under its amplitude, 1, which is its true peak.
fn crests_between(frames: usize) -> Vec<f32> {
    let phase = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI / 10.0;
    (0..frames).map(|i| (std::f32::consts::TAU * 0.4 * (i % 5) as f32 + phase).sin()).collect()
}

#[test]
fn the_loudness_meter_reads_the_crests_a_bright_tone_hides_between_its_samples() {
    let tone = crests_between(4410);
    // Read once the interpolator holds nothing but the tone: it rings for its first samples.
    let mut between = meter::MeterPeak::default();
    for s in &tone[..64] {
        between.push(*s);
    }
    let read = tone[64..].iter().fold(0.0f32, |top, s| top.max(between.push(*s)));
    let sampled = peak(&tone);
    assert!(sampled < 0.96, "the samples miss the crests: {sampled}");
    assert!(read > sampled * 1.03 && read < 1.05, "{read} for samples up to {sampled}");
}

/// A full-scale cosine of `hz` at `sr`, `phase` into its cycle at the first sample.
fn cosine(sr: f32, hz: f32, phase: f64, frames: usize) -> Vec<f32> {
    (0..frames).map(|i| (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(sr) + phase).cos() as f32).collect()
}

/// The tones whose samples fall the same few ways every period, the worst case for reading what
/// is between them: at `a / b` of the rate, `b` up to twelve, from a sixth of the rate to 20 kHz.
fn tones_near_half_the_rate(sr: f32) -> impl Iterator<Item = (usize, usize)> {
    let gcd = |mut a: usize, mut b: usize| {
        while b > 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    (2..=12usize).flat_map(|b| (1..b).map(move |a| (a, b))).filter(move |&(a, b)| gcd(a, b) == 1 && a * 6 >= b && sr * a as f32 / b as f32 <= 20000.0)
}

/// The true peak the Loudness Meter reads of `input` on both sides at `sr`, in dB, with a tenth
/// of a second of silence after it, so that its last reading has heard all of it.
fn metered(sr: f32, input: &[f32]) -> f32 {
    let (mut meter, key) = (meter::Loudness::new(sr), [Vec::new(), Vec::new()]);
    let ctx = more::Ctx { key: &key, sr, tempo: 120.0, song: more::Song::default(), mix: 1.0 };
    for block in [input, &vec![0.0; sr as usize / 10 + 64]].concat().chunks(500) {
        meter.process(block, block, &ctx);
    }
    meter.readings()[3]
}

#[test]
fn the_loudness_meter_never_reads_a_true_peak_under_the_samples() {
    // 19.2 kHz at 48 kHz brought up over a second, its samples on its crests at full scale. No
    // phase of Annex 2 falls on a sample, and the four between them read it a quarter of a dB low.
    let ramped: Vec<f32> = cosine(48000.0, 19200.0, 0.0, 96000).iter().enumerate().map(|(i, s)| s * (i as f32 / 48000.0).min(1.0)).collect();
    let (read, sampled) = (metered(48000.0, &ramped), gain_to_db(peak(&ramped)));
    assert!(read >= sampled, "{read} dBTP for samples at {sampled} dB");
    for sr in [44100.0, 48000.0] {
        for (a, b) in tones_near_half_the_rate(sr) {
            for turn in 0..12 {
                let tone = cosine(sr, sr * a as f32 / b as f32, std::f64::consts::PI * f64::from(turn) / 12.0, 9600);
                let (read, sampled) = (metered(sr, &tone), gain_to_db(peak(&tone)));
                assert!(read >= sampled, "{a}/{b} of {sr} Hz, {turn}/24 of a turn in: {read} dBTP for samples at {sampled} dB");
            }
        }
    }
}

#[test]
fn the_loudness_meter_publishes_a_peak_no_lower_than_any_sample_it_has_taken_in() {
    // 4,800 frames of silence at 48 kHz, the last at full scale, read at the 100 ms update that
    // frame completes: nothing after it lets the interpolator catch up.
    let sr = 48000.0;
    let (mut meter, key) = (meter::Loudness::new(sr), [Vec::new(), Vec::new()]);
    let ctx = more::Ctx { key: &key, sr, tempo: 120.0, song: more::Song::default(), mix: 1.0 };
    let mut click = vec![0.0; 4800];
    if let Some(last) = click.last_mut() {
        *last = 1.0;
    }
    meter.process(&click, &click, &ctx);
    assert!(meter.readings()[3] >= 0.0, "{} dBTP for a sample at 0 dB", meter.readings()[3]);
}

#[test]
fn the_loudness_meter_forgets_the_last_song_when_it_starts_again() {
    // A full-scale tone while the song plays and on while it stands still (a tail, live input),
    // then the song started again on silence: the peak is the new run's, which is nothing, not the
    // tone still held between the samples.
    let sr = 48000.0;
    let (mut meter, key) = (meter::Loudness::new(sr), [Vec::new(), Vec::new()]);
    let ctx = |tps: f64| more::Ctx { key: &key, sr, tempo: 120.0, song: more::Song { tps, stopped: tps == 0.0, ..more::Song::default() }, mix: 1.0 };
    let tone = cosine(sr, 1000.0, 0.0, 4800);
    meter.process(&tone, &tone, &ctx(1.0));
    meter.process(&tone[..480], &tone[..480], &ctx(0.0));
    let silence = vec![0.0; 4800];
    meter.process(&silence, &silence, &ctx(1.0));
    assert!(meter.readings()[3] < -60.0, "{} dBTP for a run of silence", meter.readings()[3]);
}

#[test]
fn the_loudness_meter_reads_peaks_between_samples_as_close_as_the_manual_says() {
    // The manual: steady tones up to 20 kHz read at most 0.3 dB low, a short burst at most 0.8 dB.
    for sr in [44100.0f32, 48000.0] {
        for (a, b) in tones_near_half_the_rate(sr) {
            for turn in 0..24 {
                let tone = cosine(sr, sr * a as f32 / b as f32, std::f64::consts::TAU * f64::from(turn) / 24.0, 4800);
                let read = metered(sr, &tone);
                assert!(read > -0.3, "{a}/{b} of {sr} Hz, {turn}/24 of a turn in: {read} dBTP");
            }
        }
        // A burst whose crest, at 0 dB, falls anywhere between two samples, up to 20 kHz.
        for hz in [0.35 * sr, 0.42 * sr, 20000.0] {
            for k in 0..16 {
                let at = 2048.0 + f64::from(k) / 16.0;
                let burst: Vec<f32> = (0..4096)
                    .map(|i| {
                        let t = i as f64 - at;
                        let x = std::f64::consts::PI * 0.03 * t;
                        let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                        (sinc * sinc * (std::f64::consts::TAU * f64::from(hz) / f64::from(sr) * t).cos()) as f32
                    })
                    .collect();
                let read = metered(sr, &burst);
                assert!(read > -0.8, "a burst at {hz} Hz, its crest {k}/16 past a sample at {sr} Hz: {read} dBTP");
            }
        }
    }
}

#[test]
fn a_maximizer_that_looks_ahead_holds_the_peaks_between_the_samples_and_distorts_less() {
    let maximizer = |ms: f32, gain: f32, ceiling: f32, input: &[f32]| {
        through(plugin_with(PluginKind::Maximizer, &[(mx::GAIN, gain), (mx::CEILING, ceiling), (mx::LOOKAHEAD, ms)]), input)
    };
    // The signals of the test without look-ahead.
    let mut noise = loopcraft_dsp::Noise(12345);
    let white: Vec<f32> = (0..88200).map(|_| noise.next()).collect();
    let bursts: Vec<f32> = sine(1000.0, 1.0, 88200).iter().enumerate().map(|(i, s)| if (i / 4410) % 2 == 0 { *s } else { 0.0 }).collect();
    let clicks: Vec<f32> = (0..44100).map(|i| if i % 1000 == 0 { 1.0 } else { 0.0 }).collect();
    let between: Vec<f32> = (0..44100).map(|i| (std::f32::consts::TAU * ((i % 4) as f32 / 4.0 + 0.125)).sin()).collect();
    let mut passed = 0;
    for ceiling in [0.0, -0.3, -6.0, -12.0] {
        let top = db_to_gain(ceiling);
        for gain in [0.0, 12.0, 24.0] {
            for input in [&white, &bursts, &clicks, &sine(40.0, 1.0, 44100), &between] {
                for ms in [1.0, 5.0, 20.0] {
                    let out = maximizer(ms, gain, ceiling, input);
                    assert!(out.iter().all(|s| s.is_finite()) && peak(&out) <= top, "{gain} dB into {ceiling} dB, {ms} ms: {}", peak(&out));
                    // (The gain still moves a little under the interpolator's twelve samples: two hundredths of a dB.)
                    assert!(true_peak(&out) <= top * 1.002, "{gain} dB into {ceiling} dB, {ms} ms: a true peak of {} over {top}", true_peak(&out));
                    assert!(peak(&out) > top * 0.5, "and it gets there: {}", peak(&out));
                }
                // Without, what it only sees six samples late has passed by then.
                passed += usize::from(true_peak(&maximizer(0.0, gain, ceiling, input)) > top * 1.01);
            }
        }
    }
    assert!(passed >= 30, "{passed}");

    // What is under the ceiling comes out as it went in, at its gain, as late as the look-ahead.
    let quiet = sine(440.0, 0.1, 44100);
    let lifted = maximizer(5.0, 6.0, -0.3, &quiet);
    assert!(lifted[..AHEAD].iter().all(|s| *s == 0.0));
    assert!(lifted[AHEAD..].iter().zip(&quiet).all(|(a, b)| (a - b * db_to_gain(6.0)).abs() < 1e-6));
    // The dry part of a slot's mix is as late as the wet: the two never comb.
    let half = EffectSlot { mix: 0.5, ..ahead(5.0) };
    let mut chain = fx::FxChain::new(std::slice::from_ref(&half), RATE as f32);
    let (mut l, mut r) = (quiet.clone(), quiet.clone());
    chain.process(std::slice::from_ref(&half), &mut l, &mut r, &Default::default(), &Impulses::default(), RATE as f32, 120.0);
    assert!(l[AHEAD..].iter().zip(&quiet).all(|(a, b)| (a - b).abs() < 1e-6));

    // A sine pushed 12 dB into the ceiling: the gain glides where it stepped, and less of what
    // comes out is not the sine. Lower still with more to look ahead by.
    // Most where the release lets the gain move inside a period; high up there was little to begin with.
    for (hz, of) in [(50.0, 0.7), (100.0, 0.7), (441.0, 0.7), (2205.0, 1.0)] {
        let pushed = |ms: f32| distortion(&maximizer(ms, 12.0, -0.3, &sine(hz, 1.0, 88200))[44100..], hz);
        let (stepped, glided, further) = (pushed(0.0), pushed(5.0), pushed(20.0));
        assert!(glided < stepped * of && further <= glided * 1.05, "{hz} Hz: {stepped} without, {glided} with 5 ms, {further} with 20 ms");
    }
}

/// A kick on mixer track 1 that is heard nowhere (its Peak Controller mutes it) and a held pad
/// on track 2, whose level the controller drives when it is linked.
fn pumped(link: Option<Target>) -> Project {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let kick = p.channels[0].id;
    p.patterns[0].notes.insert(kick, beats());
    let pad = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
    p.patterns[0].notes.insert(p.channels[pad].id, vec![Note { len: 16 * STEP, ..Note::default() }]);
    let follower = plugin_with(PluginKind::PeakController, &[(pk::ATTACK, 1.0), (pk::RELEASE, 60.0), (pk::BASE, 0.8), (pk::AMOUNT, -1.0), (pk::MUTE, 1.0)]);
    p.mixer[1].effects = vec![EffectSlot { link, ..slot(follower) }];
    p
}

#[test]
fn a_peak_controller_ducks_another_track_on_every_hit_and_lets_it_back_up() {
    let bank = Arc::new(SampleBank::new());
    let energy = |out: &AudioBuffer, from: f64, to: f64| out.channels[0][(from * 44100.0) as usize..(to * 44100.0) as usize].iter().map(|s| s * s).sum::<f32>();
    let alone = offline(&pumped(None), &bank);
    assert!(energy(&alone, 0.02, 0.07) > 0.1, "unlinked, the pad plays untouched and the kick is muted");
    // No compressor, no automation clip, pattern mode: the controller alone moves the fader.
    let project = pumped(Some(Target::InsertVolume { insert: 2 }));
    assert!(project.clips.is_empty() && project.automation.is_empty());
    let ducked = offline(&project, &bank);
    for beat in 0..4 {
        let t = f64::from(beat) * 0.5;
        assert!(energy(&ducked, t + 0.02, t + 0.07) * 4.0 < energy(&alone, t + 0.02, t + 0.07), "ducked on beat {beat}");
        let (back, was) = (energy(&ducked, t + 0.44, t + 0.49), energy(&alone, t + 0.44, t + 0.49));
        assert!(back > was * 0.7 && back < was * 1.01, "back up before beat {}: {back} of {was}", beat + 1);
    }
    // The project itself is not written to, and a bounce is the same twice.
    assert_eq!(project.mixer[2].volume, 1.0);
    assert_eq!(fingerprint(&ducked), fingerprint(&offline(&project, &bank)));

    // Its amount turned the other way, the hits lift what the base holds down.
    let mut lifted = project.clone();
    for (param, value) in [(pk::BASE, 0.2), (pk::AMOUNT, 1.0)] {
        lifted.mixer[1].effects[0].plugin.set(param, value);
    }
    let lifted = offline(&lifted, &bank);
    assert!(energy(&lifted, 0.02, 0.07) > energy(&lifted, 0.44, 0.49) * 4.0);
    // Switched off, or with its target gone, it drives nothing; unmuted, the kick passes as it came.
    for unlinked in
        [|p: &mut Project| p.mixer[1].effects[0].enabled = false, |p: &mut Project| p.mixer[1].effects[0].link = Some(Target::InsertVolume { insert: 99 })]
    {
        let mut p = project.clone();
        unlinked(&mut p);
        let out = offline(&p, &bank);
        assert!(energy(&out, 0.02, 0.07) >= energy(&alone, 0.02, 0.07));
    }
    let mut heard = pumped(None);
    heard.mixer[1].effects[0].plugin.set(pk::MUTE, 0.0);
    let mut bare = heard.clone();
    bare.mixer[1].effects.clear();
    assert_eq!(fingerprint(&offline(&heard, &bank)), fingerprint(&offline(&bare, &bank)));

    // The live output: one block behind the hit, never allocating once warm.
    let mut r = Renderer::new(Arc::new(project), bank, RATE as f32);
    r.play();
    let mut block = [0.0f32; 512];
    let mut play = |r: &mut Renderer| (0..400).for_each(|_| r.render(&mut block));
    play(&mut r);
    let warm = r.load.allocations;
    play(&mut r);
    assert_eq!(r.load.allocations, warm);
}

/// A silent channel 1 with a note on every beat, and a held pad on mixer track 2 whose fader an
/// Envelope Controller on track 3 drives from nothing up to full, set by `set`.
fn enveloped(set: &[(usize, f32)]) -> Project {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.channels[0].volume = 0.0;
    let beat = p.channels[0].id;
    p.patterns[0].notes.insert(beat, beats());
    let pad = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
    p.patterns[0].notes.insert(p.channels[pad].id, vec![Note { len: 16 * STEP, ..Note::default() }]);
    let shape = [(ev::ATTACK, 1.0), (ev::DECAY, 40.0), (ev::SUSTAIN, 0.0), (ev::RELEASE, 20.0), (ev::BASE, 0.0), (ev::AMOUNT, 1.0)];
    let mut envelope = plugin_with(PluginKind::EnvelopeController, &shape);
    for &(param, value) in set {
        envelope.set(param, value);
    }
    p.mixer[3].effects = vec![EffectSlot { link: Some(Target::InsertVolume { insert: 2 }), ..slot(envelope) }];
    p
}

#[test]
fn an_envelope_controller_moves_its_link_along_the_envelope_of_every_triggering_note() {
    let bank = Arc::new(SampleBank::new());
    let energy = |out: &AudioBuffer, from: f64, to: f64| out.channels[0][(from * 44100.0) as usize..(to * 44100.0) as usize].iter().map(|s| s * s).sum::<f32>();
    let mut unlinked = enveloped(&[]);
    unlinked.mixer[3].effects[0].link = None;
    let alone = offline(&unlinked, &bank);
    assert!(energy(&alone, 0.3, 0.45) > 0.1, "unlinked, the pad plays untouched");

    // Every note of channel 1 (the pattern's, and the channel's by its number) opens the pad and
    // lets it fall away again by its decay: the fader follows each one, a block late.
    for trigger in [&[][..], &[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]] {
        let project = enveloped(trigger);
        let out = offline(&project, &bank);
        assert!(out.channels.iter().flatten().all(|s| s.is_finite()));
        for beat in 0..4 {
            let t = f64::from(beat) * 0.5;
            let (hit, gone) = (energy(&out, t + 0.02, t + 0.06), energy(&out, t + 0.3, t + 0.45));
            assert!(hit > gone * 20.0 && hit > 0.01, "beat {beat} ({trigger:?}): {hit} on the note, {gone} after");
        }
        assert_eq!(project.mixer[2].volume, 1.0, "the project itself is not written to");
        assert_eq!(fingerprint(&out), fingerprint(&offline(&project, &bank)));
    }

    // With a sustain it holds for as long as the note does, and falls by its release after. (Set
    // to the pattern, the pad's own long note would hold it all bar long.)
    let held = offline(&enveloped(&[(ev::SUSTAIN, 0.6), (ev::TRIGGER, 1.0)]), &bank);
    for beat in 0..4 {
        let t = f64::from(beat) * 0.5;
        let (sustained, released) = (energy(&held, t + 0.08, t + 0.12), energy(&held, t + 0.3, t + 0.45));
        assert!(sustained > released * 20.0 && sustained > energy(&alone, t + 0.08, t + 0.12) * 0.1, "beat {beat}: {sustained} held, {released} after");
    }

    // Set to the pad's own channel, its one long note starts it once: the beats do nothing.
    let mut own = enveloped(&[(ev::TRIGGER, 1.0)]);
    let pad = own.channels.iter().position(|ch| ch.plugin.kind == PluginKind::TripleOsc && ch.insert == 2).unwrap_or(0);
    own.mixer[3].effects[0].plugin.set(ev::CHANNEL, (pad + 1) as f32);
    let own = offline(&own, &bank);
    assert!(energy(&own, 0.02, 0.06) > 0.01 && energy(&own, 0.52, 0.56) * 20.0 < energy(&own, 0.02, 0.06));
    // A channel the project lacks starts nothing: the fader stays at the base.
    let none = offline(&enveloped(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 999.0)]), &bank);
    assert!(energy(&none, 0.0, 2.0) < 1e-6);

    // The live output: never allocating once warm.
    let mut r = Renderer::new(Arc::new(enveloped(&[])), bank, RATE as f32);
    r.play();
    let mut block = [0.0f32; 512];
    let mut play = |r: &mut Renderer| (0..400).for_each(|_| r.render(&mut block));
    play(&mut r);
    let warm = r.load.allocations;
    play(&mut r);
    assert_eq!(r.load.allocations, warm);
}

#[test]
fn an_envelope_follows_its_stages_and_starts_again_from_where_it_is() {
    let p = plugin_with(PluginKind::EnvelopeController, &[(ev::ATTACK, 10.0), (ev::DECAY, 10.0), (ev::SUSTAIN, 0.5), (ev::RELEASE, 10.0)]);
    let mut env = crate::more::Envelope::default();
    env.follow(&p, 1000.0, 5, |i| i == 0, |_| true);
    assert!((env.level() - 0.5).abs() < 0.01, "half way up a 10 ms attack after 5 ms: {}", env.level());
    env.follow(&p, 1000.0, 200, |_| false, |_| true);
    assert!((env.level() - 0.5).abs() < 0.01, "down at the sustain: {}", env.level());
    env.follow(&p, 1000.0, 200, |_| false, |_| false);
    assert!(env.level() < 0.01, "released: {}", env.level());
    // A new note rises from where the envelope stands.
    env.follow(&p, 1000.0, 3, |i| i == 0, |_| true);
    assert!(env.level() > 0.25 && env.level() < 0.35, "{}", env.level());
    // Whatever it is given, the level stays a number in 0..1.
    let mut wild = p.clone();
    for value in wild.params.iter_mut() {
        *value = f32::NAN;
    }
    env.follow(&wild, 1000.0, 100, |i| i % 7 == 0, |i| i % 3 == 0);
    assert!((0.0..=1.0).contains(&env.level()));
}

/// The frames of a live block in the tests below.
const BLOCK: usize = 512;

/// The level the Envelope Controller on mixer track 3, slot 0, stands at after the last block.
fn envelope_level(r: &Renderer) -> f32 {
    r.fx.get(3).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN)
}

/// Renders `count` blocks of `r`, and answers the peak of each.
fn blocks(r: &mut Renderer, count: usize) -> Vec<f32> {
    let mut out = [0.0f32; 2 * BLOCK];
    (0..count)
        .map(|_| {
            r.render(&mut out);
            out.iter().fold(0.0f32, |peak, s| peak.max(s.abs()))
        })
        .collect()
}

/// A project with nothing written in it and an Envelope Controller on mixer track 3 that rises
/// and falls within milliseconds and holds at full between, set further by `set`.
fn keyed(set: &[(usize, f32)]) -> Project {
    let mut p = Project::default();
    let mut envelope = plugin_with(PluginKind::EnvelopeController, &[(ev::ATTACK, 1.0), (ev::DECAY, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0)]);
    for &(param, value) in set {
        envelope.set(param, value);
    }
    p.mixer[3].effects = vec![slot(envelope)];
    p
}

#[test]
fn an_envelope_controller_is_let_go_by_the_key_that_was_pressed() {
    let bank = Arc::new(SampleBank::new());
    // A transposed channel plays 72 for the 60 that is pressed.
    let mut transposed = keyed(&[]);
    transposed.channels[0].settings.set("coarse", 12.0);
    // A layer plays its child, which the controller listens to, for its own key.
    let mut layered = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0)]);
    let child = layered.channels[1].id;
    layered.channels[0].settings.layer.push(child);
    // An arpeggio has notes still to start when the key comes up.
    let mut arpeggio = keyed(&[]);
    arpeggio.channels[0].settings.set("arp", 1.0);
    for (name, p) in [("transposed", transposed), ("layered", layered), ("arpeggio", arpeggio)] {
        let mut r = Renderer::new(Arc::new(p), bank.clone(), RATE as f32);
        r.note_on(0, 60, 1.0);
        blocks(&mut r, 4);
        assert!(envelope_level(&r) > 0.9, "{name}: held, {}", envelope_level(&r));
        r.note_off(0, 60);
        assert!(r.gates.iter().all(|g| g.on < 0.0 && g.off.is_finite()), "{name}: nothing is held or waits to start");
        blocks(&mut r, 40);
        assert!(envelope_level(&r) < 0.01, "{name}: let go, {}", envelope_level(&r));
        assert!(r.gates.is_empty(), "{name}");
    }
}

#[test]
fn an_envelope_controller_lets_go_where_its_note_ends_whatever_the_tempo_does_meanwhile() {
    let bank = Arc::new(SampleBank::new());
    // A beat-long note at 120 BPM: half a second, unless the tempo changes on the way.
    let mut p = Project { tempo: 120.0, ..keyed(&[]) };
    p.channels[0].volume = 0.0;
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Note { len: 4 * STEP, ..Note::default() }]);
    let secs = |n: usize| (n * BLOCK) as f64 / f64::from(RATE);
    for (tempo, held, gone) in [(120.0, 0.45, 0.55), (60.0, 0.7, 0.8), (240.0, 0.33, 0.43)] {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), RATE as f32);
        r.play();
        // A quarter of a second in (a little over), the tempo changes: the note has as many
        // ticks left as before, now at the new tempo.
        let (mut n, mut level) = (0, Vec::new());
        while secs(n) < 0.25 {
            blocks(&mut r, 1);
            n += 1;
        }
        r.set_project(Arc::new(Project { tempo, ..p.clone() }));
        while secs(n) < 1.0 {
            blocks(&mut r, 1);
            n += 1;
            level.push((secs(n), envelope_level(&r)));
        }
        let at = |t: f64| level.iter().find(|(secs, _)| *secs >= t).map_or(f32::NAN, |(_, level)| *level);
        assert!(at(held) > 0.9 && at(gone) < 0.05, "at {tempo} BPM: {} held at {held} s, {} at {gone} s", at(held), at(gone));
    }
}

#[test]
fn an_envelope_controller_hears_the_notes_before_a_stop_marker_in_its_block() {
    let bank = Arc::new(SampleBank::new());
    // A long note, and a stop marker a step (an eighth of a second) into the song: a single block
    // holds both. The release is long, so what the note started is still there after it.
    let mut p = Project { tempo: 120.0, ..keyed(&[(ev::RELEASE, 500.0)]) };
    p.channels[0].volume = 0.0;
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Note { len: 384, ..Note::default() }]);
    p.clips.push(Clip { track: 0, start: 0, len: 384, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() });
    p.markers.push(loopcraft_project::Marker { tick: STEP, kind: MarkerKind::Stop, ..Default::default() });
    let mut r = Renderer::new(Arc::new(p), bank, RATE as f32);
    r.mode = PlayMode::Song;
    r.play();
    let mut out = vec![0.0f32; 2 * 8192];
    r.render(&mut out);
    assert!(!r.playing, "the marker stopped the song");
    // Held for 5512 frames, then released for the 2680 left: e^(-2680 / 22050) of it is left.
    assert!((envelope_level(&r) - 0.885).abs() < 0.05, "{}", envelope_level(&r));
    // And then it falls away.
    blocks(&mut r, 200);
    assert!(envelope_level(&r) < 0.01 && r.gates.is_empty());
}

#[test]
fn an_envelope_controller_moves_its_link_the_block_after_its_note() {
    // The pad's fader stands at nothing until a beat opens it: its note's own block is silent
    // (or for a beat after the first, as faint as the decay left it), and the next one is loud.
    let mut r = Renderer::new(Arc::new(enveloped(&[])), Arc::new(SampleBank::new()), RATE as f32);
    r.play();
    let peaks = blocks(&mut r, 50);
    // The second beat, half a second in, falls in block 43 (frames 22016 to 22527).
    let second = 22050 / BLOCK;
    assert_eq!(peaks[0], 0.0, "the first beat's block");
    assert!(peaks[1] > 0.01, "the block after it: {}", peaks[1]);
    assert!(peaks[second - 1] < 1e-4 && peaks[second] < 1e-4, "{} {}", peaks[second - 1], peaks[second]);
    assert!(peaks[second + 1] > 0.01, "the block after the second beat: {}", peaks[second + 1]);
}

#[test]
fn an_envelope_controller_drives_its_link_by_its_automated_amount() {
    let bank = Arc::new(SampleBank::new());
    let song = |amount: Option<f32>| {
        let mut p = enveloped(&[]);
        let clip = |track: usize, source: ClipSource| Clip { track, start: 0, len: 384, offset: 0, source, muted: false, group: 0, audio: Default::default() };
        p.clips.push(clip(0, ClipSource::Pattern { index: 0 }));
        if let Some(amount) = amount {
            let target = Target::EffectParam { insert: 3, slot: 0, param: ev::AMOUNT };
            p.automation.push(loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, amount)], ..Default::default() });
            p.clips.push(clip(1, ClipSource::Automation { index: 0 }));
        }
        render_offline(Arc::new(p), bank.clone(), RATE, PlayMode::Song, 0.0)
    };
    let energy = |out: &AudioBuffer| out.channels[0].iter().take(RATE as usize * 2).map(|s| s * s).sum::<f32>();
    let (stored, none, half) = (energy(&song(None)), energy(&song(Some(0.5))), energy(&song(Some(0.75))));
    // Automated to 0 (the middle of -1..1), the envelope moves nothing; to 0.5, half as far up
    // the fader (whose scale is not one of gain).
    assert!(stored > 1.0 && none < 1e-6, "{stored} {none}");
    assert!(half > 0.1 && half < stored * 0.5, "{half} against {stored}");
}

#[test]
fn an_envelope_controller_drives_its_link_while_automation_has_it_on() {
    let bank = Arc::new(SampleBank::new());
    // The beats' song, with the controller stored on or off and an automation clip that switches it.
    let song = |stored: bool, automated: f32| {
        let mut p = enveloped(&[]);
        p.mixer[3].effects[0].enabled = stored;
        let clip = |track: usize, source: ClipSource| Clip { track, start: 0, len: 384, offset: 0, source, muted: false, group: 0, audio: Default::default() };
        p.clips.push(clip(0, ClipSource::Pattern { index: 0 }));
        let target = Target::EffectEnabled { insert: 3, slot: 0 };
        p.automation.push(loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, automated)], ..Default::default() });
        p.clips.push(clip(1, ClipSource::Automation { index: 0 }));
        render_offline(Arc::new(p), bank.clone(), RATE, PlayMode::Song, 0.0)
    };
    let energy = |out: &AudioBuffer, from: f64, to: f64| out.channels[0][(from * 44100.0) as usize..(to * 44100.0) as usize].iter().map(|s| s * s).sum::<f32>();
    // Switched off, it leaves the pad's fader where it is stored: the pad plays on evenly.
    let off = song(true, 0.0);
    let (hit, gone) = (energy(&off, 0.52, 0.56), energy(&off, 0.8, 0.84));
    assert!(hit > 0.01 && hit < gone * 2.0 && gone < hit * 2.0, "off: {hit} on the beat, {gone} after");
    // Stored off and switched on, it opens the fader on every beat.
    let on = song(false, 1.0);
    let (hit, gone) = (energy(&on, 0.52, 0.56), energy(&on, 0.8, 0.84));
    assert!(hit > 0.01 && hit > gone * 20.0, "on: {hit} on the beat, {gone} after");
}

#[test]
fn an_envelope_controller_hears_its_channel_through_a_rack_edit_during_a_note() {
    let bank = Arc::new(SampleBank::new());
    // Channel 2 plays a note of half a bar (a second) from the start, and the controller listens to it.
    let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0)]) };
    let id = p.channels[1].id;
    p.channels[1].volume = 0.0;
    p.patterns[0].notes.insert(id, vec![Note { len: 8 * STEP, ..Note::default() }]);
    let secs = |n: usize| (n * BLOCK) as f64 / f64::from(RATE);
    let was: Vec<u32> = p.channels.iter().map(|ch| ch.id).collect();
    // A quarter of a second in, the rack is edited: channel 2 moves to the end (the number
    // follows it, and another channel takes its row), or is deleted.
    let mut moved = p.clone();
    let channel = moved.channels.remove(1);
    moved.channels.push(channel);
    moved.follow_channels(&was);
    assert_eq!(moved.mixer[3].effects[0].plugin.get(ev::CHANNEL), moved.channels.len() as f32);
    let mut deleted = p.clone();
    deleted.channels.remove(1);
    deleted.patterns[0].notes.remove(&id);
    deleted.follow_channels(&was);
    for (edit, edited, held, at) in [("moved", moved, true, 0.9), ("deleted", deleted, false, 0.35)] {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), RATE as f32);
        r.play();
        let mut n = 0;
        while secs(n) < 0.25 {
            blocks(&mut r, 1);
            n += 1;
        }
        assert!(envelope_level(&r) > 0.9, "{edit}: held before the edit");
        r.set_project(Arc::new(edited));
        while secs(n) < at {
            blocks(&mut r, 1);
            n += 1;
        }
        assert_eq!(envelope_level(&r) > 0.9, held, "{edit}: at {at} s, {}", envelope_level(&r));
        if held {
            // And it lets go where the note ends, a second in.
            while secs(n) < 1.1 {
                blocks(&mut r, 1);
                n += 1;
            }
            assert!(envelope_level(&r) < 0.05, "{edit}: let go, {}", envelope_level(&r));
        }
    }
}

#[test]
fn an_envelope_controller_lets_go_of_a_slow_arpeggio_step_with_its_key() {
    // An arpeggio of eight steps (a second) a note: the step that sounds as the key comes up is
    // let go there, not where it would have ended.
    let mut p = keyed(&[]);
    p.channels[0].settings.set("arp", 1.0);
    p.channels[0].settings.set("arp_rate", 10.0);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 8);
    assert!(envelope_level(&r) > 0.9, "held: {}", envelope_level(&r));
    r.note_off(0, 60);
    blocks(&mut r, 2);
    assert!(envelope_level(&r) < 0.05, "let go within two blocks: {}", envelope_level(&r));
}

#[test]
fn a_step_that_was_waiting_when_a_controller_starts_listening_is_its_own() {
    let bank = Arc::new(SampleBank::new());
    // Listening to channel 2. Channel 1 holds a slow arpeggio, whose next step waits; then
    // channel 2 holds a note of its own, queued after that step.
    let mut p = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0)]);
    p.channels[0].settings.set("arp", 1.0);
    p.channels[0].settings.set("arp_rate", 10.0);
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(0, 60, 1.0);
    assert!(r.gates.iter().any(|g| g.on >= BLOCK as f64), "a step waits");
    blocks(&mut r, 2);
    r.note_on(1, 64, 1.0);
    // (So the order notes were queued in puts the waiting step before channel 2's note.)
    let (first, second) = (p.channels[0].id, p.channels[1].id);
    let queued = |id: u32, waiting: bool| r.gates.iter().filter(|g| g.id == id && (g.on > 0.0) == waiting).map(|g| g.seq).min();
    assert!(queued(first, true).zip(queued(second, false)).is_some_and(|(step, note)| step < note));
    blocks(&mut r, 2);
    assert!(envelope_level(&r) > 0.9, "channel 2's note: {}", envelope_level(&r));
    // Set to channel 1: the step that sounds started before, and holds nothing...
    let mut arpeggio = p.clone();
    arpeggio.mixer[3].effects[0].plugin.set(ev::CHANNEL, 1.0);
    r.set_project(Arc::new(arpeggio));
    blocks(&mut r, 4);
    assert!(envelope_level(&r) < 0.01, "held by a step it never heard start: {}", envelope_level(&r));
    // ...and the step that waited opens it where it sounds.
    let levels: Vec<f32> = (0..400)
        .map(|_| {
            blocks(&mut r, 1);
            envelope_level(&r)
        })
        .collect();
    assert!(levels.iter().any(|level| *level > 0.9), "the waiting step moved nothing");
}

#[test]
fn a_note_already_held_when_a_controller_starts_listening_opens_nothing() {
    let bank = Arc::new(SampleBank::new());
    // Listening to channel 1, which plays nothing, while channel 2 holds a long note.
    let p = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]);
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(1, 60, 1.0);
    blocks(&mut r, 4);
    assert!(envelope_level(&r) < 0.01, "{}", envelope_level(&r));
    // Set to channel 2 halfway through that note, and a new controller beside it listening to
    // every note: both stay at their base until a note starts.
    let mut listening = p.clone();
    listening.mixer[3].effects[0].plugin.set(ev::CHANNEL, 2.0);
    listening.mixer[3].effects.push(slot(plugin_with(PluginKind::EnvelopeController, &[(ev::ATTACK, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0)])));
    r.set_project(Arc::new(listening));
    let level = |r: &Renderer, slot: usize| r.fx.get(3).and_then(|chain| chain.level(slot)).unwrap_or(f32::NAN);
    for _ in 0..10 {
        blocks(&mut r, 1);
        assert!(level(&r, 0) < 0.01 && level(&r, 1) < 0.01, "opened by the held note: {} {}", level(&r, 0), level(&r, 1));
    }
    // The next note of channel 2 starts them both.
    r.note_on(1, 62, 1.0);
    blocks(&mut r, 4);
    assert!(level(&r, 0) > 0.9 && level(&r, 1) > 0.9, "{} {}", level(&r, 0), level(&r, 1));
    // And that note let go, they fall back to their base: the note held from before is still
    // held, but it was never theirs.
    r.note_off(1, 62);
    blocks(&mut r, 10);
    assert!(level(&r, 0) < 0.01 && level(&r, 1) < 0.01, "held by the older note: {} {}", level(&r, 0), level(&r, 1));
    // Until a new note starts them again.
    r.note_on(1, 64, 1.0);
    blocks(&mut r, 4);
    assert!(level(&r, 0) > 0.9 && level(&r, 1) > 0.9, "{} {}", level(&r, 0), level(&r, 1));
}

#[test]
fn an_envelope_controller_lets_go_where_a_launched_clip_is_cut() {
    use loopcraft_project::perform::{LaunchMode, Quantize};
    // A gate clip of a long note, launched and let go a quarter of a second later.
    let mut p = Project { tempo: 120.0, ..keyed(&[]) };
    let id = p.channels[0].id;
    p.channels[0].volume = 0.0;
    p.patterns[0].notes.insert(id, vec![Note { len: 3 * PPQ, ..Note::default() }]);
    p.clips =
        vec![Clip { track: 0, start: 0, len: 4 * PPQ, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    assert!(r.launch(0, Some(0), LaunchMode::Gate, Quantize::None).is_some());
    r.play();
    blocks(&mut r, 20);
    assert!(envelope_level(&r) > 0.9, "held: {}", envelope_level(&r));
    assert!(r.gates.iter().all(|g| g.lane == 1), "its notes are the lane's");
    r.release(0, 0);
    blocks(&mut r, 3);
    assert!(envelope_level(&r) < 0.05, "let go with the clip: {}", envelope_level(&r));
    assert!(r.gates.is_empty() || r.gates.iter().all(|g| g.lane == 0 && g.off <= 0.0));
}

#[test]
fn a_controller_switched_off_during_a_note_lets_go_of_it_unheard() {
    let bank = Arc::new(SampleBank::new());
    let p = keyed(&[]);
    let switched = |on: bool| {
        let mut p = p.clone();
        p.mixer[3].effects[0].enabled = on;
        Arc::new(p)
    };
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 4);
    assert!(envelope_level(&r) > 0.9, "held: {}", envelope_level(&r));
    // Switched off at the sustain, the key comes up and time passes; switched on again, it
    // stands where the release has taken it (at its base), and plays no release again.
    r.set_project(switched(false));
    blocks(&mut r, 2);
    r.note_off(0, 60);
    blocks(&mut r, 40);
    r.set_project(switched(true));
    let mut levels = Vec::new();
    for _ in 0..4 {
        blocks(&mut r, 1);
        levels.push(envelope_level(&r));
    }
    assert!(levels.iter().all(|level| *level < 0.01), "back at its base: {levels:?}");
}

#[test]
fn an_envelope_keeps_its_place_when_another_effect_joins_its_insert() {
    let bank = Arc::new(SampleBank::new());
    // A slow attack that falls to nothing after it: a note held through the edit rises on.
    let p = keyed(&[(ev::ATTACK, 200.0), (ev::SUSTAIN, 0.0)]);
    let reverb = slot(Plugin::new(PluginKind::Reverb));
    for (place, at) in [("after", 0), ("before", 1)] {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), RATE as f32);
        let level = |r: &Renderer| r.fx.get(3).and_then(|chain| chain.level(at)).unwrap_or(f32::NAN);
        r.note_on(0, 60, 1.0);
        blocks(&mut r, 4);
        let before = envelope_level(&r);
        assert!(before > 0.1 && before < 0.5, "{place}: part way up, {before}");
        let mut edited = p.clone();
        edited.mixer[3].effects.insert(1 - at, reverb.clone());
        r.set_project(Arc::new(edited));
        blocks(&mut r, 2);
        assert!(level(&r) > before, "{place}: still rising, {} after {before}", level(&r));
    }
}

#[test]
fn deleting_one_envelope_controller_leaves_the_others_where_they_stand() {
    let bank = Arc::new(SampleBank::new());
    // Two controllers on one track, one listening to channel 1 and one to channel 2; only
    // channel 1 plays, so the first is up and the second is down. (A slow release, so that a level
    // handed to the wrong one would still show.)
    let mut p = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0), (ev::RELEASE, 500.0)]);
    let mut second = p.mixer[3].effects[0].clone();
    second.renew();
    second.plugin.set(ev::CHANNEL, 2.0);
    p.mixer[3].effects.push(second);
    for (deleted, kept, up) in [(0, 1, false), (1, 0, true)] {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), RATE as f32);
        r.note_on(0, 60, 1.0);
        blocks(&mut r, 4);
        let level = |r: &Renderer, slot: usize| r.fx.get(3).and_then(|chain| chain.level(slot)).unwrap_or(f32::NAN);
        assert!(level(&r, 0) > 0.9 && level(&r, 1) < 0.01, "{} {}", level(&r, 0), level(&r, 1));
        let mut edited = p.clone();
        edited.mixer[3].effects.remove(deleted);
        r.set_project(Arc::new(edited));
        blocks(&mut r, 2);
        assert_eq!(level(&r, 0) > 0.9, up, "slot {kept} left, after slot {deleted} went: {}", level(&r, 0));
        assert!(level(&r, 0) > 0.9 || level(&r, 0) < 0.01, "{}", level(&r, 0));
    }
}

#[test]
fn a_pasted_copy_left_when_its_original_goes_keeps_its_own_envelope() {
    let bank = Arc::new(SampleBank::new());
    let level = |r: &Renderer, slot: usize| r.fx.get(3).and_then(|chain| chain.level(slot)).unwrap_or(f32::NAN);
    // The original is up and lets go slowly; a copy set the same is pasted beside it after the
    // key comes up, so it stays down. Then the original is deleted.
    let p = keyed(&[(ev::RELEASE, 500.0)]);
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 4);
    r.note_off(0, 60);
    let mut pasted = p.clone();
    let mut copy = pasted.mixer[3].effects[0].clone();
    copy.renew();
    pasted.mixer[3].effects.push(copy);
    r.set_project(Arc::new(pasted.clone()));
    blocks(&mut r, 2);
    assert!(level(&r, 0) > 0.9 && level(&r, 1) < 0.01, "{} {}", level(&r, 0), level(&r, 1));
    pasted.mixer[3].effects.remove(0);
    r.set_project(Arc::new(pasted));
    blocks(&mut r, 2);
    assert!(level(&r, 0) < 0.01, "the copy is still down: {}", level(&r, 0));
}

#[test]
fn an_envelope_keeps_its_place_when_what_it_drives_moves_up_its_insert() {
    let bank = Arc::new(SampleBank::new());
    // A reverb, a filter and a controller with a slow attack that drives the filter's cutoff.
    let mut p = keyed(&[(ev::ATTACK, 200.0), (ev::SUSTAIN, 0.0)]);
    let mut envelope = p.mixer[3].effects.remove(0);
    envelope.link = Some(Target::EffectParam { insert: 3, slot: 1, param: 0 });
    p.mixer[3].effects = vec![slot(Plugin::new(PluginKind::Reverb)), slot(Plugin::new(PluginKind::Filter)), envelope];
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 4);
    let before = r.fx.get(3).and_then(|chain| chain.level(2)).unwrap_or(f32::NAN);
    assert!(before > 0.1 && before < 0.5, "part way up: {before}");
    // The reverb is deleted: the filter and the controller move up, and the link with them.
    let mut edited = p.clone();
    edited.mixer[3].effects.remove(0);
    if let Some(slot) = edited.mixer[3].effects.get_mut(1) {
        slot.link = Some(Target::EffectParam { insert: 3, slot: 0, param: 0 });
    }
    r.set_project(Arc::new(edited));
    blocks(&mut r, 2);
    let after = r.fx.get(3).and_then(|chain| chain.level(1)).unwrap_or(f32::NAN);
    assert!(after > before, "still rising: {after} after {before}");
}

#[test]
fn envelope_controllers_moved_past_each_other_keep_their_own_envelopes() {
    let bank = Arc::new(SampleBank::new());
    let level = |r: &Renderer, slot: usize| r.fx.get(3).and_then(|chain| chain.level(slot)).unwrap_or(f32::NAN);
    // One controller listens to channel 1, which plays, and the one below it to channel 2.
    let mut p = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0), (ev::RELEASE, 500.0)]);
    let mut second = EffectSlot { plugin: p.mixer[3].effects[0].plugin.clone(), ..EffectSlot::default() };
    second.plugin.set(ev::CHANNEL, 2.0);
    p.mixer[3].effects.push(second);
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 4);
    assert!(level(&r, 0) > 0.9 && level(&r, 1) < 0.01, "{} {}", level(&r, 0), level(&r, 1));
    // The second is moved above the first: each envelope goes with its controller.
    let mut moved = p.clone();
    moved.mixer[3].effects.swap(0, 1);
    r.set_project(Arc::new(moved));
    blocks(&mut r, 2);
    assert!(level(&r, 0) < 0.01 && level(&r, 1) > 0.9, "{} {}", level(&r, 0), level(&r, 1));
}

#[test]
fn envelope_controllers_moved_past_each_other_leave_the_delay_beside_them_ringing() {
    let bank = Arc::new(SampleBank::new());
    // Channel 1 plays into mixer track 3 through a delay that repeats it, above two controllers
    // that listen to channels 1 and 2.
    let mut p = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]);
    p.channels[0].insert = 3;
    let mut delay = Plugin::new(PluginKind::Delay);
    for (id, value) in [("feedback", 0.7), ("wet", 0.5)] {
        if let Some(param) = PluginKind::Delay.param_index(id) {
            delay.set(param, value);
        }
    }
    let mut second = EffectSlot { plugin: p.mixer[3].effects[0].plugin.clone(), ..EffectSlot::default() };
    second.plugin.set(ev::CHANNEL, 2.0);
    p.mixer[3].effects.insert(0, slot(delay));
    p.mixer[3].effects.push(second);
    let mut moved = p.clone();
    moved.mixer[3].effects.swap(1, 2);
    // The note is let go, and while its echoes ring the controllers change places.
    let run = |edit: bool| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), RATE as f32);
        r.note_on(0, 60, 1.0);
        blocks(&mut r, 4);
        r.note_off(0, 60);
        blocks(&mut r, 10);
        if edit {
            r.set_project(Arc::new(moved.clone()));
        }
        blocks(&mut r, 40)
    };
    let (still, moved) = (run(false), run(true));
    assert!(still.iter().skip(20).any(|peak| *peak > 0.01), "the delay rings on: {still:?}");
    assert_eq!(still, moved, "and rings on the same through the move");
}

#[test]
fn an_envelope_keeps_its_place_when_its_mixer_track_moves() {
    let bank = Arc::new(SampleBank::new());
    // A slow attack that falls to nothing after it: a note held through the move rises on.
    let p = keyed(&[(ev::ATTACK, 200.0), (ev::SUSTAIN, 0.0)]);
    let mut r = Renderer::new(Arc::new(p.clone()), bank, RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 4);
    let before = envelope_level(&r);
    assert!(before > 0.1 && before < 0.5, "part way up: {before}");
    // Mixer track 3 moves to 4.
    let mut moved = p.clone();
    moved.mixer.swap(3, 4);
    r.set_project(Arc::new(moved));
    blocks(&mut r, 2);
    let after = r.fx.get(4).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN);
    assert!(after > before, "still rising: {after} after {before}");
}

#[test]
fn an_edit_elsewhere_never_lets_a_controller_switched_off_by_automation_drive_for_a_block() {
    // The beats' song with the controller stored on and switched off by an automation clip: the
    // pad plays on at its stored level.
    let mut p = enveloped(&[]);
    let clip = |track: usize, source: ClipSource| Clip { track, start: 0, len: 384, offset: 0, source, muted: false, group: 0, audio: Default::default() };
    p.clips.push(clip(0, ClipSource::Pattern { index: 0 }));
    let target = Target::EffectEnabled { insert: 3, slot: 0 };
    p.automation.push(loopcraft_project::AutomationClip { target, points: vec![loopcraft_project::AutoPoint::at(0, 0.0)], ..Default::default() });
    p.clips.push(clip(1, ClipSource::Automation { index: 0 }));
    let p = Arc::new(p);
    let mut r = Renderer::new(p.clone(), Arc::new(SampleBank::new()), RATE as f32);
    r.mode = PlayMode::Song;
    r.play();
    // Before every block the project is set again: unchanged (a command that changed nothing),
    // or changed somewhere else.
    let mut peaks = Vec::new();
    for n in 0..80 {
        if n % 2 == 0 {
            r.set_project(p.clone());
        } else {
            r.set_project(Arc::new(Project { title: format!("take {n}"), ..(*p).clone() }));
        }
        peaks.extend(blocks(&mut r, 1));
    }
    assert!(peaks.iter().skip(8).all(|peak| *peak > 0.01), "{peaks:?}");
}

#[test]
fn an_attack_ends_at_the_top_wherever_a_block_ends() {
    // No attack: a note from half way up is at the top at once, and the decay starts from there,
    // whether the block ends between the two frames or not.
    let p = plugin_with(PluginKind::EnvelopeController, &[(ev::ATTACK, 0.0), (ev::DECAY, 10.0), (ev::SUSTAIN, 0.5), (ev::RELEASE, 10.0)]);
    let half = || {
        let mut env = crate::more::Envelope::default();
        env.follow(&p, 1000.0, 200, |i| i == 0, |_| true);
        env
    };
    let (mut whole, mut split) = (half(), half());
    assert!((whole.level() - 0.5).abs() < 0.01);
    whole.follow(&p, 1000.0, 2, |i| i == 0, |_| true);
    split.follow(&p, 1000.0, 1, |i| i == 0, |_| true);
    assert_eq!(split.level(), 1.0);
    split.follow(&p, 1000.0, 1, |_| false, |_| true);
    assert!((whole.level() - split.level()).abs() < 1e-6 && whole.level() < 1.0, "{} {}", whole.level(), split.level());
}

#[test]
fn held_arpeggios_elsewhere_never_keep_a_note_from_its_envelope_controller() {
    // Two keys held on a slow arpeggio (a step a second) queue every step they have, as many as
    // the controller keeps notes for; the controller listens to channel 2.
    let mut p = keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0)]);
    p.channels[0].settings.set("arp", 1.0);
    p.channels[0].settings.set("arp_rate", 10.0);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    r.note_on(0, 64, 1.0);
    assert_eq!(r.gates.len(), MAX_VOICES, "the arpeggios fill what is kept");
    // A key on channel 2 is heard all the same, and opens the envelope.
    r.note_on(1, 60, 1.0);
    blocks(&mut r, 4);
    assert!(envelope_level(&r) > 0.9, "{}", envelope_level(&r));
    assert!(r.gates.len() <= MAX_VOICES);
    // And so a key pressed later, while the arpeggios still hold what is kept.
    r.note_off(1, 60);
    blocks(&mut r, 20);
    assert!(envelope_level(&r) < 0.05, "let go: {}", envelope_level(&r));
    r.note_on(1, 62, 1.0);
    blocks(&mut r, 4);
    assert!(envelope_level(&r) > 0.9, "again: {}", envelope_level(&r));
}

#[test]
fn an_envelope_controller_hears_every_arpeggio_step_its_channel_still_plays() {
    // Three keys held at once on arpeggios of a step every quarter of a sixteenth (31 ms at 120
    // BPM, 128 steps a key): more steps than are kept. As the voices do, the steps of the key
    // pressed last stay; the controller listens to that key's channel, and its envelope falls
    // away between steps, so each step shows as a rise.
    let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0), (ev::DECAY, 5.0), (ev::SUSTAIN, 0.0)]) };
    for channel in 0..2 {
        p.channels[channel].settings.set("arp", 1.0);
        p.channels[channel].settings.set("arp_rate", 0.0);
    }
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    r.note_on(0, 64, 1.0);
    r.note_on(1, 60, 1.0);
    let level: Vec<f32> = (0..400)
        .map(|_| {
            blocks(&mut r, 1);
            envelope_level(&r)
        })
        .collect();
    let block = BLOCK as f64 / f64::from(RATE);
    let top = |from: f64, to: f64| level[(from / block) as usize..(to / block) as usize].iter().fold(0.0f32, |top, l| top.max(*l));
    // Early steps and late ones (past the 85th, 2.7 s in) alike, up to the last (4 s).
    for (from, to) in [(0.1, 0.6), (2.9, 3.4), (3.5, 3.9)] {
        assert!(top(from, to) > 0.5, "steps from {from} s to {to} s: {}", top(from, to));
    }
    // After the last step, nothing.
    assert!(top(4.2, 4.6) < 0.05, "{}", top(4.2, 4.6));
}

#[test]
fn a_hosted_instruments_arpeggio_never_pushes_out_what_a_built_in_one_plays() {
    // Two built-in channels hold a key each on the same fast arpeggio, filling the voices; a
    // hosted instrument holds a third, whose steps queue for it apart from the voices. The
    // controller listens to the first built-in channel, whose arpeggio sounds all along.
    let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0), (ev::DECAY, 5.0), (ev::SUSTAIN, 0.0)]) };
    p.channels[2].plugin = Plugin::new(PluginKind::HostedInstrument);
    for channel in 0..3 {
        p.channels[channel].settings.set("arp", 1.0);
        p.channels[channel].settings.set("arp_rate", 0.0);
    }
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    for channel in 0..3 {
        r.note_on(channel, 60, 1.0);
    }
    assert_eq!((r.voice_count(), r.pending.len()), (MAX_VOICES, channel::MAX_EVENTS), "the voices are full, and the hosted steps queue apart");
    assert!(r.gates.len() <= 2 * MAX_VOICES);
    let level: Vec<f32> = (0..400)
        .map(|_| {
            blocks(&mut r, 1);
            envelope_level(&r)
        })
        .collect();
    let block = BLOCK as f64 / f64::from(RATE);
    let top = |from: f64, to: f64| level[(from / block) as usize..(to / block) as usize].iter().fold(0.0f32, |top, l| top.max(*l));
    for (from, to) in [(0.1, 0.6), (2.0, 2.5), (3.5, 3.9)] {
        assert!(top(from, to) > 0.5, "steps from {from} s to {to} s: {}", top(from, to));
    }
}

#[test]
fn an_envelope_controller_lets_go_of_a_note_a_mono_channel_cuts_off() {
    // On a mono channel a long note (a second) is cut off by a short one a quarter of a second
    // in, which ends half a second in: with or without a glide, nothing sounds after that, and
    // the controller lets go there too.
    for porta in [0.0, 50.0] {
        let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]) };
        p.channels[0].volume = 0.0;
        p.channels[0].settings.set("mono", 1.0);
        p.channels[0].settings.set("porta", porta);
        let id = p.channels[0].id;
        let long = Note { len: 8 * STEP, ..Note::default() };
        p.patterns[0].notes.insert(id, vec![long.clone(), Note { start: 2 * STEP, len: 2 * STEP, key: 64, ..long }]);
        let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
        r.play();
        let level: Vec<f32> = (0..80)
            .map(|_| {
                blocks(&mut r, 1);
                envelope_level(&r)
            })
            .collect();
        let at = |secs: f64| level[(secs * f64::from(RATE) / BLOCK as f64) as usize];
        assert!(at(0.4) > 0.9, "porta {porta}: held by the second note, {}", at(0.4));
        assert!(at(0.6) < 0.05, "porta {porta}: let go with the second note, {}", at(0.6));
    }
}

#[test]
fn a_glide_onto_a_note_already_cut_off_ends_where_the_cut_is() {
    // A mono channel with a glide plays a long note; on another clip, a quarter of a second in,
    // a channel of a cut group that cuts it plays, and on a third an eighth of a second in, the
    // mono channel glides to a second long note. Both clips are laid out in one block, the cut
    // first: the voice stops at the cut, and so does what the controller hears of the glide.
    let song = |cut: bool| {
        let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]) };
        for ch in &mut p.channels[..2] {
            ch.plugin = Plugin::new(PluginKind::TripleOsc);
            ch.volume = 0.0;
        }
        p.channels[0].settings.set("mono", 1.0);
        p.channels[0].settings.set("porta", 50.0);
        p.channels[0].settings.set("cut_by", 1.0);
        p.channels[1].settings.set("cut", 1.0);
        let (glider, cutter) = (p.channels[0].id, p.channels[1].id);
        let long = Note { len: 8 * STEP, ..Note::default() };
        p.patterns[0].notes.insert(glider, vec![long.clone()]);
        if cut {
            p.patterns[0].notes.insert(cutter, vec![Note { start: 2 * STEP, len: STEP, ..Note::default() }]);
        }
        p.patterns.push(loopcraft_project::Pattern::default());
        p.patterns[1].notes.insert(glider, vec![Note { start: STEP, key: 64, ..long }]);
        let clip = |track: usize, index: usize| Clip {
            track,
            start: 0,
            len: 384,
            offset: 0,
            source: ClipSource::Pattern { index },
            muted: false,
            group: 0,
            audio: Default::default(),
        };
        p.clips = vec![clip(0, 0), clip(1, 1)];
        let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
        r.mode = PlayMode::Song;
        r.play();
        // A third of a second in one block.
        let mut out = vec![0.0f32; 2 * 16384];
        r.render(&mut out);
        envelope_level(&r)
    };
    assert!(song(false) > 0.9, "without the cut the glide holds it: {}", song(false));
    assert!(song(true) < 0.05, "let go at the cut: {}", song(true));
}

#[test]
fn a_new_note_on_a_full_pool_takes_the_gate_of_the_voice_it_takes() {
    // A mono channel with a glide holds a key, the oldest voice; held keys on two more channels
    // fill the voices. A second key on the mono channel glides that oldest voice to a note that is
    // newer than all the others, and a new key then takes that voice: the gate that goes is the
    // glide's, and every voice that plays on keeps its own.
    let mut p = keyed(&[]);
    for ch in &mut p.channels[..3] {
        ch.plugin = Plugin::new(PluginKind::TripleOsc);
    }
    p.channels[0].settings.set("mono", 1.0);
    p.channels[0].settings.set("porta", 50.0);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    for n in 0..MAX_VOICES - 1 {
        r.note_on(1 + n / 128, (n % 128) as u8, 1.0);
    }
    r.note_on(0, 62, 1.0);
    blocks(&mut r, 1);
    assert_eq!(r.voice_count(), MAX_VOICES);
    let voiced = |r: &Renderer| r.voices.iter().filter(|v| v.cue != 0).all(|v| r.gates.iter().any(|g| g.seq == v.cue));
    assert!(voiced(&r));
    let glided = r.voices.first().map_or(0, |v| v.cue);
    r.note_on(2, 127, 1.0);
    assert!(voiced(&r), "every voice keeps its gate");
    assert!(r.voices.iter().all(|v| v.cue != glided), "the glided voice was taken");
    assert!(r.gates.iter().filter(|g| g.seq == glided).all(|g| g.off <= 0.0 && !g.voiced), "the glide's gate ended with its voice");
    assert!(r.gates.len() <= MAX_VOICES + 1);
    blocks(&mut r, 1);
    assert!(voiced(&r) && r.gates.len() <= MAX_VOICES);
}

#[test]
fn glides_on_a_full_pool_keep_the_start_of_the_note_they_glide_from() {
    // Held keys on two channels fill all the voices but one. A mono channel with a glide plays a
    // note at the start of the song and glides on twice, 52 ms and 104 ms in, all in one block: its
    // controller's slow attack starts with the first note, not the first glide, whatever the
    // glides let go of.
    let song = |full: bool| {
        let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0), (ev::ATTACK, 200.0)]) };
        for ch in &mut p.channels[..3] {
            ch.plugin = Plugin::new(PluginKind::TripleOsc);
            ch.volume = 0.0;
        }
        p.channels[0].settings.set("mono", 1.0);
        p.channels[0].settings.set("porta", 20.0);
        let id = p.channels[0].id;
        let note = |start: u32, key: u8| Note { start, len: 2 * PPQ, key, ..Note::default() };
        p.patterns[0].notes.insert(id, vec![note(0, 60), note(10, 62), note(20, 64)]);
        let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
        if full {
            for n in 0..MAX_VOICES - 1 {
                r.note_on(1 + n / 128, (n % 128) as u8, 1.0);
            }
        }
        r.play();
        // 186 ms in one block.
        let mut out = vec![0.0f32; 2 * 8192];
        r.render(&mut out);
        if full {
            assert_eq!(r.voice_count(), MAX_VOICES);
        }
        envelope_level(&r)
    };
    let (free, full) = (song(false), song(true));
    assert!(free > 0.85, "most of the way up a 200 ms attack: {free}");
    assert!((full - free).abs() < 1e-4, "the same with every voice taken: {full} against {free}");
}

#[test]
fn a_cut_waiting_in_a_later_block_lets_go_where_it_cuts_whatever_the_tempo_does() {
    // Channel 2 holds a key on a slow arpeggio whose next step, blocks ahead, cuts channel 1 (its
    // cut group). A key held on channel 1 is cut off there, and its controller lets go there: a
    // tempo change on the way stretches what is written, not where a waiting note cuts.
    for tempo in [120.0, 60.0, 240.0] {
        let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]) };
        for ch in &mut p.channels[..2] {
            ch.plugin = Plugin::new(PluginKind::TripleOsc);
            ch.volume = 0.0;
        }
        p.channels[0].settings.set("cut_by", 1.0);
        p.channels[1].settings.set("cut", 1.0);
        p.channels[1].settings.set("arp", 1.0);
        p.channels[1].settings.set("arp_rate", 10.0);
        let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), RATE as f32);
        r.play();
        r.note_on(1, 48, 1.0);
        r.note_on(0, 60, 1.0);
        let cut = r.voices.iter().filter(|v| v.channel == 1 && v.delay > 0).map(|v| v.delay).min().unwrap_or(0);
        assert!(cut > 8 * BLOCK, "the next step is blocks ahead: {cut}");
        let (mut n, mut level) = (0, Vec::new());
        while (n + 1) * BLOCK < cut + RATE as usize / 10 {
            if n == 4 {
                r.set_project(Arc::new(Project { tempo, ..p.clone() }));
            }
            blocks(&mut r, 1);
            n += 1;
            level.push(envelope_level(&r));
        }
        // The levels after the blocks that end just before the cut, and a few blocks after it.
        let before = level[cut / BLOCK - 1];
        let after = level[(cut + RATE as usize / 50) / BLOCK];
        assert!(before > 0.9 && after < 0.05, "at {tempo} BPM: {before} before the cut, {after} after it");
    }
}

#[test]
fn a_project_without_an_envelope_controller_keeps_no_notes_for_one() {
    // Without one, no note is kept for one; with one, they are, and those of a channel that is
    // deleted go as the rack changes.
    let mut none = keyed(&[]);
    none.mixer[3].effects.clear();
    let mut r = Renderer::new(Arc::new(none.clone()), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    r.note_on(1, 60, 1.0);
    blocks(&mut r, 2);
    assert!(r.gates.is_empty() && !r.enveloping);
    let with = keyed(&[]);
    r.set_project(Arc::new(with.clone()));
    r.note_on(0, 62, 1.0);
    r.note_on(1, 62, 1.0);
    blocks(&mut r, 1);
    assert!(r.enveloping && r.gates.len() >= 2);
    let mut deleted = with.clone();
    let gone = deleted.channels.remove(1).id;
    r.set_project(Arc::new(deleted));
    assert!(!r.gates.is_empty() && r.gates.iter().all(|g| g.id != gone));
    r.set_project(Arc::new(none));
    assert!(r.gates.is_empty());
}

#[test]
fn a_hosted_instruments_arpeggio_stops_with_its_key() {
    // A hosted instrument holds a key on an arpeggio of a step a second: as the key comes up,
    // the steps still to start are never sent to it, the one it plays ends, and the controller
    // lets go.
    let mut p = keyed(&[]);
    p.channels[0].plugin = Plugin::new(PluginKind::HostedInstrument);
    p.channels[0].settings.set("arp", 1.0);
    p.channels[0].settings.set("arp_rate", 10.0);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    assert!(r.pending.len() > 1, "its steps queue");
    blocks(&mut r, 8);
    assert!(envelope_level(&r) > 0.9, "held: {}", envelope_level(&r));
    r.note_off(0, 60);
    assert!(r.pending.iter().all(|p| p.on < 0.0 && p.on + p.gate <= 0.0), "nothing waits to start, nothing is held");
    assert!(r.gates.iter().all(|g| g.on < 0.0 && g.off <= 0.0));
    blocks(&mut r, 2);
    assert!(r.pending.is_empty(), "every note of it ended");
    assert!(envelope_level(&r) < 0.05, "let go within two blocks: {}", envelope_level(&r));
}

#[test]
fn an_audio_clip_that_takes_a_voice_takes_its_note_from_the_envelope_controller() {
    // Two keys held on a fast arpeggio fill the voices; an audio clip at the start of the song
    // takes the oldest. What the controller hears is what the voices still play.
    let mut p = Project { tempo: 120.0, ..keyed(&[(ev::TRIGGER, 1.0), (ev::CHANNEL, 1.0)]) };
    p.channels[0].settings.set("arp", 1.0);
    p.channels[0].settings.set("arp_rate", 0.0);
    let mut plugin = Plugin::new(PluginKind::Sampler);
    plugin.sample = "tone".into();
    let ch = p.add_channel(Channel { plugin, ..Channel::default() }).unwrap();
    let audio = Clip {
        track: 0,
        start: 0,
        len: PPQ,
        offset: 0,
        source: ClipSource::Audio { channel: p.channels[ch].id },
        muted: false,
        group: 0,
        audio: Default::default(),
    };
    p.clips.push(audio);
    let mut bank = SampleBank::new();
    bank.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: RATE, channels: vec![sine(440.0, 0.5, RATE as usize)] }));
    let mut r = Renderer::new(Arc::new(p), Arc::new(bank), RATE as f32);
    r.mode = PlayMode::Song;
    r.note_on(0, 60, 1.0);
    r.note_on(0, 64, 1.0);
    assert_eq!((r.voice_count(), r.gates.len()), (MAX_VOICES, MAX_VOICES));
    r.play();
    blocks(&mut r, 1);
    assert!(r.voices.iter().any(|v| v.cue == 0), "the clip plays");
    assert!(r.gates.iter().all(|g| r.voices.iter().any(|v| v.cue == g.seq)), "every note heard has its voice");
    assert_eq!(r.gates.len(), MAX_VOICES - 1);
}

#[test]
fn an_envelope_controller_lets_go_of_the_notes_a_new_sample_rate_ends() {
    let mut r = Renderer::new(Arc::new(keyed(&[])), Arc::new(SampleBank::new()), RATE as f32);
    r.note_on(0, 60, 1.0);
    blocks(&mut r, 4);
    assert!(envelope_level(&r) > 0.9);
    // The device changes rate: the held note is gone, and the envelope with it.
    r.set_sample_rate(48000.0);
    assert!(r.gates.is_empty());
    blocks(&mut r, 20);
    assert!(envelope_level(&r) < 0.05, "{}", envelope_level(&r));
}

#[test]
fn a_controller_switches_another_on_a_block_late_whatever_their_order() {
    let bank = Arc::new(SampleBank::new());
    // The beats' controller stored off, and a second one that stands at full (Base 1, Amount 0)
    // linked to its on/off: before it in the mixer, or after.
    let song = |switch_first: bool| {
        let mut p = enveloped(&[]);
        p.mixer[3].effects[0].enabled = false;
        let switch = |driven: usize| EffectSlot {
            link: Some(Target::EffectEnabled { insert: 3, slot: driven }),
            ..slot(plugin_with(PluginKind::EnvelopeController, &[(ev::BASE, 1.0), (ev::AMOUNT, 0.0)]))
        };
        if switch_first {
            let beats = p.mixer[3].effects.remove(0);
            p.mixer[3].effects = vec![switch(1), beats];
        } else {
            p.mixer[3].effects.push(switch(0));
        }
        offline(&p, &bank)
    };
    let energy = |out: &AudioBuffer, from: f64, to: f64| out.channels[0][(from * 44100.0) as usize..(to * 44100.0) as usize].iter().map(|s| s * s).sum::<f32>();
    let (after, before) = (song(false), song(true));
    for beat in 1..4 {
        let t = f64::from(beat) * 0.5;
        let (hit, gone) = (energy(&after, t + 0.02, t + 0.06), energy(&after, t + 0.3, t + 0.45));
        assert!(hit > 0.01 && hit > gone * 20.0, "beat {beat}: {hit} on the note, {gone} after");
    }
    assert_eq!(fingerprint(&after), fingerprint(&before), "the order of the two in the mixer is no matter");
}
