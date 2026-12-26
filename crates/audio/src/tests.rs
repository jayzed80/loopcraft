use super::*;
use loopcraft_project::{Channel, Clip, EffectSlot, Note, Plugin, PluginKind, STEP};

fn bank() -> Arc<SampleBank> {
    Arc::new(SampleBank::new())
}

fn kick_pattern() -> Project {
    let mut p = Project::default();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, (0..4).map(|b| Note { start: b * 4 * STEP, ..Note::default() }).collect());
    p
}

fn energy(buf: &AudioBuffer, from: f64, to: f64) -> f32 {
    let sr = f64::from(buf.sample_rate);
    buf.channels[0][(from * sr) as usize..(to * sr) as usize].iter().map(|s| s * s).sum()
}

#[test]
fn four_on_the_floor_lands_on_the_beats() {
    let mut p = kick_pattern();
    p.tempo = 120.0;
    let out = render_offline(Arc::new(p), bank(), 44100, PlayMode::Pattern(0), 2.0);
    assert!(out.frames() >= 88200, "one bar at 120 bpm is two seconds");
    for beat in 0..4 {
        let t = f64::from(beat) * 0.5;
        assert!(energy(&out, t, t + 0.05) > 1.0, "kick on beat {beat}");
        assert!(energy(&out, t + 0.4, t + 0.45) * 10.0 < energy(&out, t, t + 0.05), "decayed before the next beat");
    }
    assert!(out.peak() <= 1.0);
}

#[test]
fn mute_solo_and_empty_song_are_silent_or_finite() {
    let mut p = kick_pattern();
    p.channels[0].muted = true;
    assert_eq!(render_offline(Arc::new(p.clone()), bank(), 22050, PlayMode::Pattern(0), 1.0).peak(), 0.0);
    p.channels[0].muted = false;
    p.mixer[1].muted = true;
    assert_eq!(render_offline(Arc::new(p.clone()), bank(), 22050, PlayMode::Pattern(0), 1.0).peak(), 0.0);
    assert_eq!(render_offline(Arc::new(p), bank(), 22050, PlayMode::Song, 1.0).frames(), 0);
}

#[test]
fn song_mode_plays_clips_at_their_position_with_offset() {
    let mut p = kick_pattern();
    p.tempo = 120.0;
    // Second half of the pattern (beats 3 and 4), placed at bar 2.
    p.clips.push(Clip {
        track: 0,
        start: 384,
        len: 192,
        offset: 192,
        source: ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let out = render_offline(Arc::new(p), bank(), 44100, PlayMode::Song, 0.5);
    assert!(energy(&out, 0.0, 1.9) == 0.0, "nothing before the clip");
    assert!(energy(&out, 2.0, 2.05) > 1.0 && energy(&out, 2.5, 2.55) > 1.0);
}

#[test]
fn every_generator_and_effect_renders_finite_audio() {
    for kind in PluginKind::ALL.iter().filter(|k| k.is_generator() && !k.plays_files()) {
        let mut p = Project::default();
        let ch = p.add_channel(Channel { plugin: Plugin::new(*kind), insert: 1, ..Channel::default() }).unwrap();
        let id = p.channels[ch].id;
        p.patterns[0].notes.insert(id, vec![Note { len: 96, ..Note::default() }]);
        p.mixer[1].effects =
            PluginKind::ALL.iter().filter(|k| !k.is_generator()).map(|k| EffectSlot { plugin: Plugin::new(*k), ..EffectSlot::default() }).collect();
        let out = render_offline(Arc::new(p), bank(), 44100, PlayMode::Pattern(0), 1.0);
        assert!(out.peak() > 0.01, "{kind:?} makes sound");
        assert!(out.channels.iter().flatten().all(|s| s.is_finite()));
    }
}

#[test]
fn sampler_plays_audio_clips_and_resumes_mid_clip() {
    let mut p = Project::default();
    let mut plugin = Plugin::new(PluginKind::Sampler);
    plugin.sample = "ramp".into();
    let ch = p.add_channel(Channel { plugin, volume: 1.0, ..Channel::default() }).unwrap();
    let id = p.channels[ch].id;
    p.tempo = 60.0;
    p.clips.push(Clip {
        track: 0,
        start: 0,
        len: 96 * 4,
        offset: 0,
        source: ClipSource::Audio { channel: id },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let mut b = SampleBank::new();
    b.insert("ramp".into(), Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![(0..32000).map(|i| i as f32 / 64000.0).collect()] }));
    let b = Arc::new(b);
    let out = render_offline(Arc::new(p.clone()), b.clone(), 8000, PlayMode::Song, 0.0);
    assert!((out.channels[0][16000] - 0.25).abs() < 0.01, "{} {:?}", out.frames(), &out.channels[0][15998..16003]);

    let mut r = Renderer::new(Arc::new(p), b, 8000.0);
    r.mode = PlayMode::Song;
    r.seek(96.0 * 2.0);
    r.play();
    let mut block = [0.0f32; 1600];
    r.render(&mut block);
    assert!((block[1598] - 0.2624).abs() < 0.01, "resumed two seconds in: {}", block[1598]);

    // An output that opens again, at the same rate or another, ends every voice: the clip goes on
    // from where the song is, once.
    for rate in [8000.0, 16000.0] {
        r.set_sample_rate(rate);
        let from = r.pos_ticks() / 96.0;
        let mut block = vec![0.0f32; rate as usize / 5];
        r.render(&mut block);
        let frames = block.len() / 2;
        // (Past the voice's fade in.)
        for frame in frames / 2..frames {
            let ramp = (from + frame as f64 / f64::from(rate)) as f32 * 0.125;
            assert!((block[2 * frame] - ramp).abs() < 0.01, "{rate} Hz, frame {frame}: {} for {ramp}", block[2 * frame]);
        }
        assert_eq!(r.voice_count(), 1);
    }
}

#[test]
fn held_notes_sound_until_released_and_stop_rewinds() {
    let mut p = Project::default();
    let ch = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() }).unwrap();
    let mut r = Renderer::new(Arc::new(p), bank(), 44100.0);
    r.note_on(ch, 60, 1.0);
    r.note_on(99, 60, 1.0);
    let mut block = vec![0.0f32; 8820];
    r.render(&mut block);
    assert!(block.iter().any(|s| s.abs() > 0.05) && r.voice_count() == 1);
    assert!(r.peaks[0][0] > 0.05);
    r.note_off(ch, 60);
    for _ in 0..10 {
        r.render(&mut block);
    }
    assert_eq!(r.voice_count(), 0);
    r.play();
    r.render(&mut block);
    assert!(r.pos_ticks() > 0.0);
    r.stop();
    assert!(!r.playing && r.pos_ticks() == 0.0);
}

#[test]
fn pattern_mode_loops() {
    let mut r = Renderer::new(Arc::new(kick_pattern()), bank(), 8000.0);
    r.play();
    let mut block = vec![0.0f32; 16000];
    for _ in 0..5 {
        r.render(&mut block);
    }
    assert!(r.playing && r.pos_ticks() < 384.0);
}

#[test]
fn metronome_clicks_on_beats_but_stays_out_of_the_meters() {
    let p = Project { tempo: 120.0, ..Project::default() };
    let mut r = Renderer::new(Arc::new(p), bank(), 8000.0);
    r.metronome = true;
    r.play();
    let mut block = vec![0.0f32; 16000];
    r.render(&mut block);
    let energy = |from: usize, to: usize| block[from * 2..to * 2].iter().map(|s| s * s).sum::<f32>();
    assert!(energy(0, 200) > 0.5 && energy(4000, 4200) > 0.5, "clicks at 0 s and 0.5 s");
    assert!(energy(2000, 3900) < 1e-6, "silence between beats");
    assert_eq!(r.peaks[0], [0.0, 0.0]);
}

#[test]
fn a_metronome_given_a_track_plays_through_its_fader_and_mute_only() {
    let mut p = kick_pattern();
    (p.tempo, p.channels[0].insert, p.channels[0].volume) = (120.0, 1, 0.3);
    let play = |p: &Project, track: Option<usize>, metronome: bool| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank(), 8000.0);
        (r.metronome, r.metronome_track) = (metronome, track);
        r.play();
        let mut block = vec![0.0f32; 16000];
        r.render(&mut block);
        (block, r.peaks.clone())
    };
    let (music, _) = play(&p, None, false);
    let click = |block: &[f32]| block.iter().zip(&music).map(|(a, b)| (a - b).powi(2)).sum::<f32>();
    let (full, peaks) = play(&p, Some(2), true);
    assert!(click(&full) > 0.5 && peaks[2][0] > 0.1, "heard, and on its track's meter");
    p.mixer[2].volume = 0.25;
    let (low, peaks) = play(&p, Some(2), true);
    assert!((click(&low) / click(&full) - 0.0625).abs() < 0.01, "{}", click(&low) / click(&full));
    assert!(peaks[1][0] > 0.01 && peaks[2][0] < 0.1, "the music on its own track, the click turned down on its");
    p.mixer[2].muted = true;
    assert_eq!(play(&p, Some(2), true).0, music, "muted, only the music is left");
    // A track that is not there plays the click straight out, as without one.
    assert_eq!(play(&p, Some(999), true).0, play(&p, None, true).0);
    p.mixer[0].volume = 0.0;
    assert!(play(&p, Some(0), true).0.iter().all(|&s| s == 0.0), "the master fader controls a click routed to Master");
    assert!(play(&p, None, true).0.iter().any(|s| s.abs() > 0.01), "Output bypasses the master fader");
}

#[test]
fn swing_delays_the_off_beat_sixteenths() {
    let onset = |swing: f32| {
        let mut p = Project { tempo: 120.0, swing, ..Project::default() };
        let id = p.channels[0].id;
        p.patterns[0].notes.insert(id, vec![Note { start: STEP, ..Note::default() }]);
        let out = render_offline(Arc::new(p), bank(), 8000, PlayMode::Pattern(0), 0.2);
        out.channels[0].iter().position(|s| s.abs() > 0.01).unwrap()
    };
    // One step at 120 bpm is 125 ms; full swing adds a third of that.
    assert!((onset(0.0) as i64 - 1000).abs() < 12, "{}", onset(0.0));
    assert!((onset(1.0) as i64 - 1333).abs() < 12, "{}", onset(1.0));
}

#[test]
fn automation_clips_drive_their_target_only_while_they_last() {
    use loopcraft_project::{AutoPoint, AutomationClip, Target};
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 1, volume: 1.0, ..Channel::default() }).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].notes.insert(id, vec![Note { len: 384 * 3, ..Note::default() }]);
    p.clips.push(Clip {
        track: 0,
        start: 0,
        len: 384 * 3,
        offset: 0,
        source: ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    // Bar 2 only: the insert fades from unity to silence across it.
    p.automation.push(AutomationClip {
        target: Target::InsertVolume { insert: 1 },
        points: vec![AutoPoint::at(0, 0.8), AutoPoint::at(384, 0.0)],
        ..AutomationClip::default()
    });
    p.clips.push(Clip {
        track: 1,
        start: 384,
        len: 384,
        offset: 0,
        source: ClipSource::Automation { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let out = render_offline(Arc::new(p), bank(), 8000, PlayMode::Song, 0.0);
    let level = |secs: f64| energy(&out, secs, secs + 0.2);
    assert!(level(1.0) > 1.0, "bar 1 plays at the stored volume");
    assert!(level(2.1) > level(3.0) * 4.0, "bar 2 fades");
    assert!(level(3.7) < level(1.0) * 0.01, "nearly silent at the end of the fade: {} vs {}", level(3.7), level(1.0));
    assert!(level(4.5) > level(1.0) * 0.5, "bar 3: the clip is over and the stored volume is back");
}

/// The kick pattern with the kick on `insert`, which leaves the master route and sends to `to`.
fn sent(insert: usize, to: &[(usize, f32)]) -> Project {
    use loopcraft_project::Send;
    let mut p = kick_pattern();
    p.channels[0].insert = insert;
    p.mixer[insert].to_master = false;
    p.mixer[insert].sends = to.iter().map(|&(to, level)| Send { to, level, sidechain: false }).collect();
    p
}

fn pattern(p: &Project) -> AudioBuffer {
    render_offline(Arc::new(p.clone()), bank(), 22050, PlayMode::Pattern(0), 0.5)
}

#[test]
fn sends_route_through_the_destination_and_leaving_the_master_is_silent() {
    let direct = pattern(&kick_pattern());
    assert_eq!(pattern(&sent(1, &[])).peak(), 0.0, "off the master with no sends");

    let mut p = sent(1, &[(5, 1.0)]);
    assert_eq!(pattern(&p).channels, direct.channels, "a full-level send is the same signal");
    p.mixer[1].sends[0].level = 0.5;
    assert!((pattern(&p).peak() - direct.peak() * 0.5).abs() < 1e-4);
    p.mixer[5].effects = vec![EffectSlot { plugin: Plugin::new(PluginKind::Distortion), ..EffectSlot::default() }];
    let through = pattern(&p);
    assert!(through.peak() > 0.01 && through.channels != direct.channels, "the destination's effects are heard");
    p.mixer[5].muted = true;
    assert_eq!(pattern(&p).peak(), 0.0, "the destination's fader is in the path");
}

#[test]
fn send_chains_render_in_dependency_order() {
    let direct = pattern(&kick_pattern());
    // Against the index order: 3 → 2 → 1 → master.
    let mut p = sent(3, &[(2, 1.0)]);
    p.mixer[2] = sent(2, &[(1, 1.0)]).mixer[2].clone();
    assert_eq!(pattern(&p).channels, direct.channels);
    p.mixer[1].to_master = false;
    assert_eq!(pattern(&p).peak(), 0.0);
}

#[test]
fn feedback_loops_and_stale_sends_in_a_file_render_finite_audio() {
    // 1 → 2 → 3 → 1, a send to itself, one past the end and one with a broken level.
    let mut p = sent(1, &[(2, 1.0), (1, 1.0), (999, 1.0), (4, f32::NAN)]);
    p.mixer[2] = sent(2, &[(3, 1.0)]).mixer[2].clone();
    p.mixer[3] = sent(3, &[(1, 1.0)]).mixer[3].clone();
    p.mixer[3].to_master = true;
    let out = pattern(&p);
    assert!(out.peak() > 0.01 && out.peak() <= 1.0, "the loop is broken, the rest still plays");
    assert!(out.channels.iter().flatten().all(|s| s.is_finite()));
    // Inserts can vanish under a playing renderer.
    p.mixer.truncate(2);
    assert!(pattern(&p).channels.iter().flatten().all(|s| s.is_finite()));
}

#[test]
fn a_sidechained_compressor_ducks_on_the_beats_and_the_send_stays_out_of_the_mix() {
    use loopcraft_project::Send;
    // The kick is heard nowhere: it only keys the compressor on the pad's insert.
    let mut p = sent(1, &[]);
    p.tempo = 120.0;
    let pad = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
    let id = p.channels[pad].id;
    p.patterns[0].notes.insert(id, vec![Note { len: 16 * STEP, ..Note::default() }]);
    let keyed = plugin_with(PluginKind::Compressor, &[(0, -16.0), (1, 20.0), (2, 1.0), (3, 40.0), (5, 1.0)]);
    p.mixer[2].effects = vec![EffectSlot { plugin: keyed, ..EffectSlot::default() }];
    let alone = pattern(&p);
    assert!(energy(&alone, 0.5, 0.55) > 0.1, "with nothing on the sidechain bus the pad plays untouched");

    p.mixer[1].sends = vec![Send { to: 2, level: 1.0, sidechain: true }];
    let ducked = pattern(&p);
    for beat in 0..4 {
        let t = f64::from(beat) * 0.5;
        assert!(energy(&ducked, t + 0.01, t + 0.06) * 4.0 < energy(&alone, t + 0.01, t + 0.06), "ducked on beat {beat}");
        assert!(energy(&ducked, t + 0.42, t + 0.48) > energy(&alone, t + 0.42, t + 0.48) * 0.8, "back up before beat {}", beat + 1);
    }
    p.mixer[2].effects[0].enabled = false;
    assert_eq!(pattern(&p).channels, alone.channels, "the kick itself never reaches the pad's insert");
    // An audio send of the same kick does.
    p.mixer[1].sends[0].sidechain = false;
    assert_ne!(pattern(&p).channels, alone.channels);
}

// ---- sampler depth, wavetable, parametric EQ ----

use loopcraft_project::{parametric_eq as peq, sampler, wavetable as wt};

fn plugin_with(kind: PluginKind, set: &[(usize, f32)]) -> Plugin {
    let mut plugin = Plugin::new(kind);
    for &(i, v) in set {
        assert!(plugin.set(i, v));
    }
    plugin
}

/// A sampler voice at 8 kHz on the root key, as left-side samples (at most `max`).
fn sampler_voice(set: &[(usize, f32)], sample: Vec<f32>, gate: f64, max: usize) -> Vec<f32> {
    let mut b = SampleBank::new();
    b.insert("s".into(), Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![sample] }));
    let ch = Channel { plugin: Plugin { sample: "s".into(), ..plugin_with(PluginKind::Sampler, set) }, ..Channel::default() };
    let Some(mut v) = voice::Voice::new(0, &ch, &b, None, 8000.0, 60, 1.0, 0.0, 0, gate, 0.0) else { return Vec::new() };
    std::iter::from_fn(|| v.next()).take(max).map(|(l, _)| l).collect()
}

fn ramp(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| i as f32 / frames as f32).collect()
}

pub(super) fn biggest_step(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn sampler_one_shots_play_the_region_forwards_or_backwards() {
    let shot = |set: &[(usize, f32)], frames: usize| sampler_voice(set, ramp(frames), 100.0, 9999);
    assert_eq!(shot(&[], 4), [0.0, 0.25, 0.5, 0.75], "the defaults play the sample as it is");
    assert_eq!(shot(&[(sampler::REVERSE, 1.0)], 4), [0.75, 0.5, 0.25, 0.0], "reverse plays the last sample first");
    let middle = [0.25, 0.375, 0.5, 0.625];
    assert_eq!(shot(&[(sampler::START, 0.25), (sampler::END, 0.75)], 8), middle);
    assert_eq!(shot(&[(sampler::START, 0.75), (sampler::END, 0.25)], 8), middle, "a start after the end swaps them");
    assert_eq!(shot(&[(sampler::START, 0.75), (sampler::END, 0.25), (sampler::REVERSE, 1.0)], 8), [0.625, 0.5, 0.375, 0.25]);
    assert!(shot(&[(sampler::START, 0.5), (sampler::END, 0.5)], 8).is_empty(), "an empty region is silent");
    assert!(shot(&[], 0).is_empty(), "so is an empty sample");

    let loud = shot(&[(sampler::GAIN, 6.0206)], 4);
    assert!((loud[2] - 1.0).abs() < 1e-3, "+6 dB doubles: {loud:?}");
    let sharp = shot(&[(sampler::TUNE, 100.0)], 800).len();
    assert!((750..=760).contains(&sharp), "a semitone up is about 6% shorter: {sharp}");

    // Declick at 10 ms is 80 frames at 8 kHz, in and out.
    let soft = sampler_voice(&[(sampler::DECLICK, 10.0)], vec![1.0; 800], 100.0, 9999);
    assert_eq!((soft.len(), soft[0]), (800, 0.0));
    assert!((soft[40] - 0.5).abs() < 0.02 && soft[400] == 1.0 && (soft[759] - 0.5).abs() < 0.02 && soft[799] < 0.02, "{} {}", soft[40], soft[759]);
    assert!(biggest_step(&soft) < 0.02);
}

#[test]
fn sampler_loops_keep_sounding_past_the_end_without_a_click() {
    let held = |set: &[(usize, f32)]| sampler_voice(set, ramp(800), f64::INFINITY, 4000);
    assert_eq!(held(&[]).len(), 800, "without a loop the voice ends with the sample");

    let forward = held(&[(sampler::LOOP, 1.0)]);
    assert_eq!(forward.len(), 4000, "a loop sounds for as long as the note is held");
    assert!(forward[3200..].iter().map(|s| s * s).sum::<f32>() > 50.0);
    // The ramp jumps from 1 to 0 at the seam: that step is spread over 5 ms (40 frames).
    assert!(biggest_step(&forward[100..]) < 0.03, "{}", biggest_step(&forward[100..]));
    assert!((forward[1200] - 0.5).abs() < 0.01 && (forward[3600] - 0.5).abs() < 0.01, "the loop keeps its length");

    let bounce = held(&[(sampler::LOOP, 2.0)]);
    assert_eq!(bounce.len(), 4000);
    assert!((bounce[1000] - 0.75).abs() < 0.01 && (bounce[2000] - 0.5).abs() < 0.01, "back down, then up again: {} {}", bounce[1000], bounce[2000]);
    assert!(biggest_step(&bounce[100..]) < 0.005);

    // A loop inside the region: once in, the read head stays between the loop points.
    let inner = held(&[(sampler::LOOP, 1.0), (sampler::LOOP_START, 0.5), (sampler::LOOP_END, 0.75), (sampler::REVERSE, 1.0)]);
    assert!(inner.len() == 4000 && inner[400..].iter().all(|s| (0.45..0.8).contains(s)));
    // Loop points too close to loop end the voice with the sample; a looped step ends after its gate.
    assert_eq!(held(&[(sampler::LOOP, 1.0), (sampler::LOOP_START, 0.5), (sampler::LOOP_END, 0.5)]).len(), 800);
    let stepped = sampler_voice(&[(sampler::LOOP, 1.0)], ramp(800), 100.0, 40000).len();
    assert!(stepped < 2000, "a looped note still ends: {stepped}");
}

fn wavetable_voice(set: &[(usize, f32)], key: u8, frames: usize) -> Vec<(f32, f32)> {
    let ch = Channel { plugin: plugin_with(PluginKind::Wavetable, set), ..Channel::default() };
    let mut v = voice::Voice::new(0, &ch, &SampleBank::new(), None, 44100.0, key, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
    (0..frames).map(|_| v.next().unwrap()).collect()
}

#[test]
fn wavetable_is_finite_audible_and_stereo_only_with_spread() {
    for table in 0..wavetable::TABLES {
        for position in [0.0, 0.33, 0.5, 1.0] {
            for key in [12, 60, 127] {
                let out = wavetable_voice(&[(wt::TABLE, table as f32), (wt::POSITION, position), (wt::LFO_DEPTH, 1.0), (wt::LFO_RATE, 20.0)], key, 4000);
                let peak = out.iter().fold(0.0f32, |m, (l, r)| m.max(l.abs()).max(r.abs()));
                assert!(out.iter().all(|(l, r)| l.is_finite() && r.is_finite()));
                assert!(peak > 0.05 && peak <= 0.5, "table {table} at {position}, key {key}: peak {peak}");
                assert!(out.iter().all(|(l, r)| l == r), "one voice sits in the centre");
            }
        }
    }
    let wide = wavetable_voice(&[(wt::UNISON, 6.0), (wt::SPREAD, 1.0), (wt::DETUNE, 0.5), (wt::CUTOFF, 0.7), (wt::RESONANCE, 0.9)], 48, 20000);
    assert!(wide.iter().all(|(l, r)| l.is_finite() && r.is_finite() && l.abs() <= 1.0 && r.abs() <= 1.0));
    let side = wide.iter().map(|(l, r)| (l - r).powi(2)).sum::<f32>();
    let mid = wide.iter().map(|(l, r)| (l + r).powi(2)).sum::<f32>();
    assert!(side > mid * 0.05, "spread voices differ between the sides: side {side}, mid {mid}");
    let narrow = wavetable_voice(&[(wt::UNISON, 6.0), (wt::SPREAD, 0.0), (wt::DETUNE, 0.5)], 48, 4000);
    assert!(narrow.iter().all(|(l, r)| l == r) && narrow.iter().any(|(l, _)| l.abs() > 0.05), "no spread is mono");
}

/// The share of a signal's energy further than eight bins from every harmonic of `hz`, and the
/// second harmonic's energy relative to the first (Hann window, plain DFT).
fn off_harmonic_share(x: &[f32], hz: f32, sr: f32) -> (f32, f32) {
    let n = x.len();
    let turn: Vec<(f32, f32)> = (0..n).map(|i| (std::f32::consts::TAU * i as f32 / n as f32).sin_cos()).collect();
    let windowed: Vec<f32> = x.iter().zip(&turn).map(|(s, (_, cos))| s * 0.5 * (1.0 - cos)).collect();
    let (mut on, mut off, mut first, mut second) = (0.0, 0.0, 0.0, 0.0);
    for bin in 1..n / 2 {
        let (re, im) = windowed.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, s)| (re + s * turn[bin * i % n].1, im + s * turn[bin * i % n].0));
        let power = re * re + im * im;
        let harmonic = (bin as f32 * sr / n as f32 / hz).round();
        if harmonic >= 1.0 && (bin as f32 - harmonic * hz * n as f32 / sr).abs() <= 8.0 {
            on += power;
            match harmonic as usize {
                1 => first += power,
                2 => second += power,
                _ => {}
            }
        } else {
            off += power;
        }
    }
    (off / (on + off), second / first)
}

#[test]
fn wavetable_does_not_alias_at_a_high_note() {
    // Key 108 is 4186 Hz: at 44.1 kHz only five harmonics fit under Nyquist, and whatever is not
    // on a harmonic is aliasing (or interpolation noise).
    let (sr, key) = (44100.0, 108);
    let hz = note_hz(f32::from(key));
    let steady = |set: &[(usize, f32)]| -> Vec<f32> {
        let held = [set, &[(wt::ATTACK, 0.0), (wt::SUSTAIN, 1.0)]].concat();
        wavetable_voice(&held, key, 6048)[4000..].iter().map(|(l, _)| *l).collect()
    };
    for (table, position) in [(0.0, 0.667), (0.0, 1.0), (1.0, 0.9), (2.0, 1.0), (3.0, 1.0)] {
        let (off, _) = off_harmonic_share(&steady(&[(wt::TABLE, table), (wt::POSITION, position)]), hz, sr);
        assert!(off < 1e-3, "table {table} at {position}: {off} of the energy is off the harmonics");
    }
    // The saw keeps the overtones that fit (it is not simply turned into a sine)…
    let (_, second) = off_harmonic_share(&steady(&[(wt::POSITION, 0.667)]), hz, sr);
    assert!(second > 0.15, "second harmonic: {second}");
    // …and the check has teeth: a naive saw at the same pitch fails it by a wide margin.
    let naive: Vec<f32> = (0..2048).map(|i| 2.0 * (i as f32 * hz / sr).fract() - 1.0).collect();
    assert!(off_harmonic_share(&naive, hz, sr).0 > 0.02, "{}", off_harmonic_share(&naive, hz, sr).0);
}

#[test]
fn parametric_eq_boosts_and_cuts_where_set() {
    // Steady-state gain in dB of a sine at `hz` through the equalizer.
    let gain_at = |set: &[(usize, f32)], hz: f32| {
        let slot = [EffectSlot { plugin: plugin_with(PluginKind::ParametricEq, set), ..EffectSlot::default() }];
        let sr = 44100.0;
        let mut l: Vec<f32> = (0..22050).map(|i| 0.25 * (std::f32::consts::TAU * hz * i as f32 / sr).sin()).collect();
        let mut r = l.clone();
        let mut chain = fx::FxChain::default();
        for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            chain.process(&slot, l, r, &Default::default(), &Default::default(), sr, 120.0);
        }
        assert_eq!(l, r, "both sides get the same curve");
        loopcraft_dsp::gain_to_db(l[11025..].iter().fold(0.0f32, |m, s| m.max(s.abs())) / 0.25)
    };
    let near = |db: f32, want: f32| (db - want).abs() < 0.3;
    assert!(near(gain_at(&[], 1000.0), 0.0), "flat by default");
    let boost = [(peq::FREQ + 2, 1000.0), (peq::GAIN + 2, 12.0), (peq::Q + 2, 2.0)];
    assert!(near(gain_at(&boost, 1000.0), 12.0), "{}", gain_at(&boost, 1000.0));
    assert!(near(gain_at(&boost, 60.0), 0.0) && near(gain_at(&boost, 12000.0), 0.0), "and only there");
    let cut = [(peq::FREQ + 3, 4000.0), (peq::GAIN + 3, -12.0)];
    assert!(near(gain_at(&cut, 4000.0), -12.0) && near(gain_at(&cut, 100.0), 0.0));
    let shelves = [(peq::FREQ, 200.0), (peq::GAIN, 6.0), (peq::FREQ + 4, 5000.0), (peq::GAIN + 4, -9.0)];
    assert!(near(gain_at(&shelves, 30.0), 6.0) && near(gain_at(&shelves, 18000.0), -9.0) && near(gain_at(&shelves, 1000.0), 0.0));
    // A narrow band reaches less far than a wide one.
    let q = |q: f32| gain_at(&[(peq::FREQ + 1, 500.0), (peq::GAIN + 1, 12.0), (peq::Q + 1, q)], 1000.0);
    assert!(q(0.3) > q(8.0) + 3.0, "{} vs {}", q(0.3), q(8.0));
}

#[test]
fn a_loop_region_wraps_the_playhead_and_retriggers_its_start() {
    let mut p = kick_pattern();
    p.tempo = 120.0;
    // Kicks in bar 2 and bar 4 only: silence at 4 s can only be bar 3, a kick there only bar 2 again.
    for start in [384, 1152] {
        p.clips.push(Clip {
            track: 0,
            start,
            len: 384,
            offset: 0,
            source: ClipSource::Pattern { index: 0 },
            muted: false,
            group: 0,
            audio: Default::default(),
        });
    }
    let project = Arc::new(p);
    let mut r = Renderer::new(project.clone(), bank(), 44100.0);
    r.mode = PlayMode::Song;
    r.set_loop(Some((384, 768)));
    r.play();
    let (mut left, mut block) = (Vec::new(), vec![0.0f32; 4410 * 2]);
    for _ in 0..90 {
        r.render(&mut block);
        assert!(r.playing && r.pos_ticks() < 768.5, "the playhead stays inside the loop: {}", r.pos_ticks());
        left.extend(block.as_chunks::<2>().0.iter().map(|f| f[0]));
    }
    let energy = |secs: f64| left[(secs * 44100.0) as usize..((secs + 0.05) * 44100.0) as usize].iter().map(|s| s * s).sum::<f32>();
    assert_eq!(energy(0.5), 0.0, "bar 1 is empty");
    for pass in [2.0, 4.0, 6.0, 8.0] {
        assert!(energy(pass) > 1.0, "the kick at the loop start sounds at {pass} s");
    }
    // An empty or backwards range is no loop; pattern mode and offline export ignore the region.
    r.set_loop(Some((768, 768)));
    assert_eq!(r.wrap(), (0.0, Some(1536.0)));
    r.set_loop(Some((384, 768)));
    r.mode = PlayMode::Pattern(0);
    assert_eq!(r.wrap(), (0.0, Some(384.0)));
    let whole = render_offline(project, bank(), 8000, PlayMode::Song, 0.0).frames();
    assert!((64000..64000 + 1024).contains(&whole), "export plays the four bars through once: {whole}");
}

// ---- tempo-synced stretching ----

/// A two-second 440 Hz sampler clip (four beats at its own 120 BPM) with eight beats of playlist
/// to sound in, rendered at 8 kHz at `tempo`.
fn stretched_clip(set: &[(usize, f32)], tempo: f32) -> (Project, Arc<SampleBank>, AudioBuffer) {
    let mut p = Project { tempo, ..Project::default() };
    let plugin = Plugin { sample: "tone".into(), ..plugin_with(PluginKind::Sampler, set) };
    let ch = p.add_channel(Channel { plugin, volume: 1.0, ..Channel::default() }).unwrap();
    p.clips.push(Clip {
        track: 0,
        start: 0,
        len: PPQ * 8,
        offset: 0,
        source: ClipSource::Audio { channel: p.channels[ch].id },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let tone = (0..16000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 8000.0).sin() * 0.5).collect();
    let mut b = SampleBank::new();
    b.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![tone] }));
    let b = Arc::new(b);
    let out = render_offline(Arc::new(p.clone()), b.clone(), 8000, PlayMode::Song, 0.0);
    (p, b, out)
}

/// Rising zero crossings per second between two times.
fn hz(buf: &AudioBuffer, from: f64, to: f64) -> f64 {
    let sr = f64::from(buf.sample_rate);
    buf.channels[0][(from * sr) as usize..(to * sr) as usize].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64 / (to - from)
}

#[test]
fn a_stretched_clip_follows_the_tempo_and_keeps_its_pitch() {
    let fit = [(sampler::STRETCH, 1.0), (sampler::TEMPO, 120.0)];
    let near = |hz: f64, want: f64| (hz / want - 1.0).abs() < 0.02;

    let (.., plain) = stretched_clip(&[(sampler::TEMPO, 120.0)], 240.0);
    assert!(energy(&plain, 1.1, 1.9) > 100.0 && near(hz(&plain, 0.2, 0.8), 440.0), "without stretch the clip takes its two seconds");
    let (.., fast) = stretched_clip(&fit, 240.0);
    assert!(energy(&fast, 0.1, 0.9) > 100.0 && energy(&fast, 1.1, 1.9) < 1e-3, "at double tempo it lasts half as long");
    assert!(near(hz(&fast, 0.2, 0.8), 440.0), "at the same pitch: {}", hz(&fast, 0.2, 0.8));
    let (.., slow) = stretched_clip(&fit, 60.0);
    assert!(energy(&slow, 2.2, 3.8) > 200.0 && near(hz(&slow, 1.0, 3.0), 440.0), "at half tempo twice as long: {}", hz(&slow, 1.0, 3.0));

    // An octave up: the same length when stretched, half of it when not.
    let (.., high) = stretched_clip(&[(sampler::STRETCH, 1.0), (sampler::TEMPO, 120.0), (sampler::PITCH, 12.0)], 120.0);
    assert!(energy(&high, 1.1, 1.9) > 100.0 && energy(&high, 2.1, 3.9) < 1e-3 && near(hz(&high, 0.5, 1.5), 880.0), "{}", hz(&high, 0.5, 1.5));
    let (.., short) = stretched_clip(&[(sampler::PITCH, 12.0)], 120.0);
    assert!(energy(&short, 1.1, 1.9) < 1e-3 && near(hz(&short, 0.2, 0.8), 880.0), "{}", hz(&short, 0.2, 0.8));
    let (.., unknown) = stretched_clip(&[(sampler::STRETCH, 1.0)], 240.0);
    assert_eq!(unknown, stretched_clip(&[], 240.0).2, "a sample of unknown tempo is left alone");
}

#[test]
fn stretched_audio_is_made_once_and_remade_when_the_tempo_changes() {
    let (mut p, b, _) = stretched_clip(&[(sampler::STRETCH, 1.0), (sampler::TEMPO, 120.0)], 240.0);
    let ch = p.channels.len() - 1;
    let mut r = Renderer::new(Arc::new(p.clone()), b.clone(), 8000.0);
    // The copy channel `ch` of `p` plays.
    let copy = |r: &Renderer, p: &Project, b: &SampleBank| r.stretched.get(&p.channels.get(ch)?.plugin, b, sane_tempo(p.tempo)).cloned();
    let made = copy(&r, &p, &b).unwrap();
    assert_eq!((made.frames(), r.stretched.get(&p.channels[0].plugin, &b, 240.0).is_none()), (8000, true));
    r.set_stretched(Arc::new(Stretched::build(&p, &b, &r.stretched())));
    assert!(Arc::ptr_eq(&made, &copy(&r, &p, &b).unwrap()), "the same request reuses the audio");
    // The renderer stretches nothing itself: at a new tempo it plays the copy it has until it is handed the new one.
    p.tempo = 80.0;
    r.set_project(Arc::new(p.clone()));
    r.set_bank(b.clone());
    assert!(Arc::ptr_eq(&made, &copy(&r, &p, &b).unwrap()) && !r.stretched().fits(&p, &b));
    r.set_stretched(Arc::new(Stretched::build(&p, &b, &r.stretched())));
    assert_eq!((copy(&r, &p, &b).unwrap().frames(), r.stretched().fits(&p, &b)), (24000, true));
    // A missing sample, a channel that went away and a tempo that is not a number are survived.
    assert!(copy(&r, &p, &bank()).is_none() && Stretched::build(&p, &bank(), &r.stretched()).fits(&p, &bank()));
    p.tempo = f32::NAN;
    p.channels.truncate(1);
    r.set_project(Arc::new(p.clone()));
    assert!(copy(&r, &p, &b).is_none() && !r.stretched().fits(&p, &b));
    assert!(Stretched::build(&p, &b, &r.stretched()).fits(&p, &b));
}

// ---- per-note pan, fine pitch, mute and slide ----

/// One bar at 120 bpm of a pure tone (FM with no modulation) playing `notes`.
fn tone(notes: Vec<Note>) -> AudioBuffer {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: plugin_with(PluginKind::Fm, &[(1, 0.0)]), ..Channel::default() }).unwrap();
    p.patterns[0].notes = [(p.channels[ch].id, notes)].into();
    render_offline(Arc::new(p), bank(), 44100, PlayMode::Pattern(0), 0.0)
}

fn held(key: u8) -> Note {
    Note { key, len: PPQ * 4, ..Note::default() }
}

fn near(hz: f64, want: f64) -> bool {
    (hz / want - 1.0).abs() < 0.01
}

#[test]
fn a_note_pans_tunes_by_cents_and_is_silent_when_muted() {
    let plain = tone(vec![held(69)]);
    assert!(near(hz(&plain, 0.5, 1.5), 440.0) && plain.channels[0] == plain.channels[1], "{}", hz(&plain, 0.5, 1.5));

    let right = tone(vec![Note { pan: 1.0, ..held(69) }]);
    assert!(energy(&right, 0.5, 1.5) == 0.0 && right.channels[1] == plain.channels[1], "panned hard right, the left side is silent");

    // Cents beyond a semitone (a hand-edited file) count as one.
    for (fine, want) in [(100.0, 466.16), (-50.0, 427.47), (1e9, 466.16)] {
        let out = tone(vec![Note { fine, ..held(69) }]);
        assert!(near(hz(&out, 0.5, 1.5), want), "{fine} cents: {}", hz(&out, 0.5, 1.5));
    }

    assert_eq!(tone(vec![Note { muted: true, ..held(69) }]).peak(), 0.0);
    assert_eq!(tone(vec![held(69), Note { muted: true, ..held(81) }]), plain, "a muted note leaves the others as they were");
}

#[test]
fn the_pitch_wheel_bends_the_notes_of_its_channel_within_its_bend_range() {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: plugin_with(PluginKind::Fm, &[(1, 0.0)]), ..Channel::default() }).unwrap();
    p.channels[ch].settings.bend_range = 12.0;
    let mut r = Renderer::new(Arc::new(p), bank(), 44100.0);
    // Half a second at a time in blocks of 256 frames (a bend glides across one), as the left side.
    let half = |r: &mut Renderer| {
        let mut out = vec![0.0; 44032];
        out.chunks_mut(512).for_each(|block| r.render(block));
        AudioBuffer { sample_rate: 44100, channels: vec![out.iter().step_by(2).copied().collect()] }
    };
    r.note_on(ch, 69, 1.0);
    assert!(near(hz(&half(&mut r), 0.1, 0.49), 440.0));
    r.bend(ch, 1.0);
    assert!(near(hz(&half(&mut r), 0.1, 0.49), 880.0), "all the way up: the range, an octave");
    r.bend(ch, -0.5);
    assert!(near(hz(&half(&mut r), 0.1, 0.49), 311.13), "half way down: six semitones");
    r.bend(ch + 1, 1.0);
    r.bend(ch, f32::NAN);
    assert!(near(hz(&half(&mut r), 0.1, 0.49), 440.0), "back in the middle; a channel that is not there bends nothing");
}

#[test]
fn a_slide_note_glides_the_held_note_to_its_key_without_a_click() {
    // A3 held for the bar; from beat 2 a slide takes one beat to reach A4.
    let slide = Note { start: PPQ, len: PPQ, slide: true, ..held(69) };
    let out = tone(vec![held(57), slide.clone()]);
    assert!(near(hz(&out, 0.1, 0.45), 220.0), "its own pitch first: {}", hz(&out, 0.1, 0.45));
    let rising = [hz(&out, 0.5, 0.75), hz(&out, 0.75, 1.0)];
    assert!(220.0 < rising[0] && rising[0] < rising[1] && rising[1] < 440.0, "then it rises: {rising:?}");
    assert!(near(hz(&out, 1.1, 1.9), 440.0), "and stays on the slide's key: {}", hz(&out, 1.1, 1.9));
    // No step is steeper than the final tone's, and no second voice started: the level is one note's.
    let sr = 44100;
    let step = |from: usize, to: usize| biggest_step(&out.channels[0][from..to]);
    assert!(step(sr / 2, sr) <= step(sr, sr * 3 / 2) * 1.01, "{} vs {}", step(sr / 2, sr), step(sr, sr * 3 / 2));
    assert!((energy(&out, 1.0, 1.5) / energy(&tone(vec![held(69)]), 1.0, 1.5) - 1.0).abs() < 0.05);

    assert_eq!(tone(vec![slide.clone()]).peak(), 0.0, "a slide with nothing to bend is silent");
    // A note that ended before the slide, and one that starts after it began, keep their pitch.
    let apart = tone(vec![Note { len: PPQ / 2, ..held(57) }, slide.clone(), Note { start: PPQ * 2, len: PPQ * 2, ..held(57) }]);
    assert!(near(hz(&apart, 1.1, 1.9), 220.0), "{}", hz(&apart, 1.1, 1.9));
    // Sliding back to the note's own key lands on it.
    let back = tone(vec![held(57), Note { len: PPQ / 2, ..slide }, Note { start: PPQ * 2, len: PPQ / 2, slide: true, ..held(57) }]);
    assert!(near(hz(&back, 1.4, 1.9), 220.0), "{}", hz(&back, 1.4, 1.9));
}

#[test]
fn every_generator_survives_a_slide_and_a_bent_string_rings_in_tune() {
    for kind in PluginKind::ALL.iter().filter(|k| k.is_generator() && !k.plays_files()) {
        let mut p = Project::default();
        let ch = p.add_channel(Channel { plugin: Plugin::new(*kind), ..Channel::default() }).unwrap();
        // To the top of the keyboard and back to the bottom: further than a voice may bend.
        let slides = [(PPQ, 127), (PPQ * 2, 0)].map(|(start, key)| Note { start, key, len: PPQ / 2, slide: true, ..Note::default() });
        p.patterns[0].notes = [(p.channels[ch].id, [held(60)].into_iter().chain(slides).collect())].into();
        let out = render_offline(Arc::new(p), bank(), 22050, PlayMode::Pattern(0), 0.5);
        assert!(out.channels.iter().flatten().all(|s| s.is_finite()) && out.peak() <= 1.0 && energy(&out, 0.6, 0.9) > 0.0, "{kind:?}");
    }
    // A plucked A3 at 44.1 kHz repeats every 200 frames; an octave up, every 100.
    let alike = |semis: f32| {
        let ch = Channel { plugin: Plugin::new(PluginKind::Pluck), ..Channel::default() };
        let mut v = voice::Voice::new(0, &ch, &bank(), None, 44100.0, 57, 1.0, 0.0, 0, f64::INFINITY, 0.0).unwrap();
        v.tune(semis);
        let x: Vec<f32> = std::iter::from_fn(|| v.next()).take(8000).map(|(l, _)| l).skip(2000).collect();
        [100, 200].map(|lag| x.iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f32>() / x.iter().map(|a| a * a).sum::<f32>())
    };
    let (plain, bent) = (alike(0.0), alike(12.0));
    assert!(plain[1] > 0.8 && plain[0] < 0.5 && bent[0] > 0.8, "{plain:?} {bent:?}");
}

// ---- gate, multiband, transient shaper, distortion curves, auto-pan, vibrato, ring modulator, ping-pong ----

use loopcraft_project::{auto_pan, multiband as mb};

const SR: f32 = 44100.0;

fn sine(hz: f32, amp: f32, frames: usize) -> Vec<f32> {
    (0..frames).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR).sin()).collect()
}

/// `input` on both sides through one effect at 44.1 kHz and 120 BPM, in blocks, with nothing on
/// the sidechain bus.
fn through(plugin: Plugin, input: &[f32]) -> [Vec<f32>; 2] {
    through_at(plugin, input, 120.0)
}

/// [`through`] with the song at `tempo`.
fn through_at(plugin: Plugin, input: &[f32], tempo: f32) -> [Vec<f32>; 2] {
    through_song(plugin, input, tempo, false)
}

/// [`through_at`], at half speed when `slowed` (`tempo` is then the halved one).
fn through_song(plugin: Plugin, input: &[f32], tempo: f32, slowed: bool) -> [Vec<f32>; 2] {
    let slot = [EffectSlot { plugin, ..EffectSlot::default() }];
    let (mut l, mut r) = (input.to_vec(), input.to_vec());
    let mut chain = fx::FxChain::default();
    let song = crate::more::Song { slowed, ..Default::default() };
    for (l, r) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
        chain.process_at(&slot, l, r, &Default::default(), &Default::default(), &Default::default(), &crate::hosted::Sent::NONE, &[], SR, tempo, song);
    }
    [l, r]
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// The amplitude of the `hz` component of `x`, which holds a whole number of its cycles.
fn level_at(x: &[f32], hz: f32) -> f32 {
    let (re, im) = x.iter().enumerate().fold((0.0f64, 0.0f64), |(re, im), (i, s)| {
        let (sin, cos) = (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(SR)).sin_cos();
        (re + f64::from(*s) * cos, im + f64::from(*s) * sin)
    });
    (2.0 * re.hypot(im) / x.len() as f64) as f32
}

#[test]
fn gate_silences_what_is_below_the_threshold_and_passes_what_is_above() {
    // Half a second at -50 dB, then half a second at -6 dB, through a gate at -20 dB.
    let half = 22050;
    let input = [sine(440.0, 0.003, half), sine(440.0, 0.5, half)].concat();
    let gate = |set: &[(usize, f32)]| {
        let [out, _] = through(plugin_with(PluginKind::Gate, &[&[(0, -20.0)], set].concat()), &input);
        out
    };
    let (quiet, loud) = (4410..half, half + 4410..2 * half);
    let out = gate(&[]);
    assert!(rms(&out[quiet.clone()]) < 1e-6, "closed: {}", rms(&out[quiet.clone()]));
    assert!((rms(&out[loud.clone()]) / rms(&input[loud.clone()]) - 1.0).abs() < 0.01, "open: {}", rms(&out[loud.clone()]));
    // The range is how far a closed gate turns the signal down.
    let ducked = rms(&gate(&[(4, -12.0)])[quiet.clone()]) / rms(&input[quiet]);
    assert!((loopcraft_dsp::gain_to_db(ducked) + 12.0).abs() < 0.2, "{ducked}");
    // Keyed, it listens to the sidechain bus, and nothing is on it.
    assert!(rms(&gate(&[(5, 1.0)])[loud]) < 1e-4);
}

#[test]
fn multiband_sums_flat_when_neutral_and_turns_down_only_the_loud_band() {
    let (second, half) = (44100, 22050);
    let neutral = [0, 1, 2].map(|band| (band * mb::BAND_STRIDE + mb::THRESHOLD, 0.0));
    // Across the bands and right on both crossovers.
    for hz in [50.0, 200.0, 1000.0, 3000.0, 10000.0] {
        let [out, _] = through(plugin_with(PluginKind::Multiband, &neutral), &sine(hz, 0.25, second));
        let db = loopcraft_dsp::gain_to_db(level_at(&out[half..], hz) / 0.25);
        assert!(db.abs() < 0.1, "{hz} Hz comes out {db} dB off");
    }
    // A loud bass note under a quiet high one: only the low band is over its threshold.
    let input: Vec<f32> = sine(60.0, 0.5, second).iter().zip(sine(5000.0, 0.05, second)).map(|(a, b)| a + b).collect();
    let low_only = [&neutral[..], &[(mb::THRESHOLD, -30.0), (mb::RATIO, 10.0)]].concat();
    let [out, _] = through(plugin_with(PluginKind::Multiband, &low_only), &input);
    let (low, high) = (level_at(&out[half..], 60.0), level_at(&out[half..], 5000.0));
    assert!(low < 0.5 * 0.2, "the bass is compressed: {low}");
    assert!((high / 0.05 - 1.0).abs() < 0.03, "the highs are left alone: {high}");
}

#[test]
fn transient_shaper_moves_the_attack_and_leaves_the_held_note() {
    let quarter = 11025;
    let input = [vec![0.0; quarter], sine(440.0, 0.25, quarter)].concat();
    let shaped = |attack: f32| {
        let [out, _] = through(plugin_with(PluginKind::TransientShaper, &[(0, attack)]), &input);
        out
    };
    let (onset, held) = (quarter..quarter + 441, quarter + 6615..2 * quarter);
    let (punchy, soft) = (shaped(1.0), shaped(-1.0));
    assert!(rms(&punchy[onset.clone()]) > rms(&input[onset.clone()]) * 2.0, "{}", rms(&punchy[onset.clone()]));
    assert!(rms(&soft[onset.clone()]) < rms(&input[onset]) * 0.5);
    for out in [&punchy, &soft, &shaped(0.0)] {
        assert!((rms(&out[held.clone()]) / rms(&input[held.clone()]) - 1.0).abs() < 0.1, "{}", rms(&out[held.clone()]));
    }
}

#[test]
fn distortion_curves_stay_bounded_and_add_their_harmonics() {
    let input = sine(441.0, 0.8, 44100);
    let driven = |set: &[(usize, f32)]| {
        let [out, _] = through(plugin_with(PluginKind::Distortion, &[&[(0, 0.5), (1, 1.0)], set].concat()), &input);
        out
    };
    assert!(level_at(&input, 1323.0) < 1e-4, "the input is a pure tone");
    for curve in [0.0, 1.0, 2.0] {
        let out = driven(&[(2, curve)]);
        assert!(out.iter().all(|s| s.abs() <= 1.0), "curve {curve} stays within full scale");
        assert!(level_at(&out, 1323.0) > 0.05, "curve {curve} adds a third harmonic: {}", level_at(&out, 1323.0));
    }
    // Only the lopsided curve adds even harmonics.
    assert!(level_at(&driven(&[(2, 1.0)]), 882.0) > 0.02 && level_at(&driven(&[]), 882.0) < 1e-3);
    assert!(level_at(&driven(&[(3, 0.0)]), 1323.0) < level_at(&driven(&[]), 1323.0) * 0.5, "the tone knob takes the edge off");
    assert!((level_at(&driven(&[(4, 0.0)]), 441.0) - 0.8).abs() < 1e-3, "dry at no mix");
    // A project from before the curve, tone and mix sounds as it did.
    let old = Plugin { params: vec![0.5, 0.7], ..Plugin::new(PluginKind::Distortion) };
    let was: Vec<f32> = input.iter().map(|x| (x * 13.0).tanh() * 0.7).collect();
    assert!(through(old, &input)[0].iter().zip(&was).all(|(a, b)| (a - b).abs() < 1e-6));
}

#[test]
fn auto_pan_moves_the_sound_between_the_sides_at_its_rate() {
    let input = vec![0.5; 44100];
    let pan = |set: &[(usize, f32)]| through(plugin_with(PluginKind::AutoPan, set), &input);
    let [l, r] = pan(&[(auto_pan::RATE, 2.0)]);
    // Two sweeps a second: the sound is on one side every quarter second, alternately.
    for quarter in 0..4 {
        let at = (0.125 + 0.25 * quarter as f32) * SR;
        let window = (at - 0.02 * SR) as usize..(at + 0.02 * SR) as usize;
        let (quiet, loud) = if quarter % 2 == 0 { (&l, &r) } else { (&r, &l) };
        assert!(rms(&loud[window.clone()]) > 0.45 && rms(&quiet[window.clone()]) < 0.02, "quarter {quarter}");
    }
    assert_eq!(pan(&[(auto_pan::SYNC, 3.0)]), [l, r], "a sweep per beat at 120 BPM is the same two a second");
    // Half speed at the slowest tempo (5 BPM): a beat is 12 s, as two beats are at 10 BPM.
    let synced = |beats: f32, tempo: f32| through_at(plugin_with(PluginKind::AutoPan, &[(auto_pan::SYNC, beats)]), &input, tempo);
    assert!(synced(3.0, 5.0) == synced(4.0, 10.0) && synced(3.0, 5.0) != synced(3.0, 10.0));
    let [l, r] = pan(&[(auto_pan::PHASE, 0.0), (auto_pan::SHAPE, 2.0)]);
    assert!(l == r && l[100] == 0.0 && l[33000] == 0.5, "with no phase offset the sides move together; a square is on or off");
}

#[test]
fn vibrato_bends_the_pitch_and_not_the_level() {
    let [out, right] = through(plugin_with(PluginKind::Vibrato, &[(0, 5.0), (1, 100.0)]), &sine(1000.0, 0.5, 44100));
    assert_eq!(out, right);
    // The time of each rising zero crossing, to a fraction of a sample.
    let rising = out[4410..].windows(2).enumerate().filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0);
    let crossings: Vec<f32> = rising.map(|(i, w)| i as f32 - w[0] / (w[1] - w[0])).collect();
    let pitches = crossings.windows(2).map(|w| SR / (w[1] - w[0]));
    let (low, high) = pitches.fold((f32::MAX, 0.0f32), |(low, high), hz| (low.min(hz), high.max(hz)));
    // A hundred cents either way of 1 kHz.
    let bend = 1000.0 * (2f32.powf(100.0 / 1200.0) - 1.0);
    assert!((low - (1000.0 - bend)).abs() < 8.0 && (high - (1000.0 + bend)).abs() < 8.0, "{low}..{high}");
    for window in out[4410..].as_chunks::<2205>().0 {
        assert!((rms(window) / (0.5 * std::f32::consts::FRAC_1_SQRT_2) - 1.0).abs() < 0.03, "{}", rms(window));
    }
}

#[test]
fn ring_modulator_makes_the_sum_and_difference_frequencies() {
    let input = sine(1000.0, 0.5, 44100);
    let ring = |mix: f32| {
        let [out, _] = through(plugin_with(PluginKind::RingMod, &[(0, 300.0), (1, mix)]), &input);
        out
    };
    let out = ring(1.0);
    let (difference, sum) = (level_at(&out, 700.0), level_at(&out, 1300.0));
    assert!((difference - 0.25).abs() < 0.005 && (sum - 0.25).abs() < 0.005, "{difference} {sum}");
    assert!(level_at(&out, 1000.0) < 0.005, "and the note itself is gone");
    assert_eq!(ring(0.0), input);
}

#[test]
fn ping_pong_delay_alternates_sides() {
    let mut input = vec![0.0; 26460];
    input[0] = 1.0;
    // A sixteenth at 120 BPM: an echo every eighth of a second.
    let echoes = |ping_pong: f32| through(plugin_with(PluginKind::Delay, &[(0, 0.25), (1, 0.5), (2, 1.0), (3, ping_pong)]), &input);
    let peak = |x: &[f32], echo: usize| {
        let at = (echo as f32 * 0.125 * SR) as usize;
        x[at - 20..at + 20].iter().fold(0.0f32, |m, s| m.max(s.abs()))
    };
    let [l, r] = echoes(1.0);
    for echo in 1..=4 {
        let (loud, quiet) = if echo % 2 == 1 { (&l, &r) } else { (&r, &l) };
        assert!(peak(loud, echo) > 0.03 && peak(quiet, echo) == 0.0, "echo {echo}: {} / {}", peak(loud, echo), peak(quiet, echo));
    }
    let [l, r] = echoes(0.0);
    assert!(l == r && peak(&l, 2) > 0.05, "and stays put when it is off");
}

#[test]
fn a_delay_repeats_when_its_beats_say_at_half_speed() {
    // A beat at 5 BPM (a 10 BPM song at half speed) is 12 s; four at 17.5 BPM (35 BPM halved) are 13.7 s.
    // At its own tempo a song keeps the 8 s it always had: four beats at 20 BPM repeat at 8 s, not 12.
    for (beats, tempo, slowed, secs) in [(1.0, 5.0, true, 12.0), (4.0, 17.5, true, 240.0 / 17.5), (4.0, 20.0, false, 8.0)] {
        let mut input = vec![0.0; (14.0 * SR) as usize];
        input[0] = 1.0;
        let [out, _] = through_song(plugin_with(PluginKind::Delay, &[(0, beats), (1, 0.0), (2, 1.0), (3, 0.0)]), &input, tempo, slowed);
        let repeat = (secs * SR) as usize;
        let loudest = |x: &[f32]| x.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(loudest(&out[100..repeat - 100]) < 1e-6 && loudest(&out[repeat - 20..repeat + 20]) > 0.03, "{beats} beats at {tempo} BPM");
    }
}

#[test]
fn half_speed_turned_on_or_off_while_playing_lets_sounding_notes_play_on() {
    // A pattern note held for four beats, and a key held live, each on a tone of its own.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let tone = || Channel { plugin: plugin_with(PluginKind::Fm, &[(1, 0.0)]), ..Channel::default() };
    let (pattern, live) = (p.add_channel(tone()).unwrap(), p.add_channel(tone()).unwrap());
    p.patterns[0].notes = [(p.channels[pattern].id, vec![held(69)])].into();
    let mut r = Renderer::new(Arc::new(p), bank(), 8000.0);
    r.mode = PlayMode::Pattern(0);
    r.note_on(live, 60, 1.0);
    r.play();
    let mut block = vec![0.0f32; 2 * 2000];
    r.render(&mut block);
    for half in [true, false] {
        r.set_half_speed(half);
        r.render(&mut block);
        assert!(r.voice_count() == 2 && rms(&block[block.len() / 2..]) > 0.05, "half {half}: {} voices", r.voice_count());
    }
}

#[test]
fn every_effect_is_finite_at_default_and_extreme_settings_and_the_master_stays_within_full_scale() {
    let frames = 11025;
    let mut noise = loopcraft_dsp::Noise::default();
    let mut impulse = vec![0.0; frames];
    impulse[0] = 1.0;
    let signals = [vec![0.0; frames], impulse, (0..frames).map(|_| noise.next()).collect::<Vec<f32>>()];
    let mut b = SampleBank::new();
    b.insert("noise".into(), Arc::new(AudioBuffer { sample_rate: 44100, channels: vec![signals[2].clone()] }));
    let b = Arc::new(b);
    for kind in PluginKind::ALL.iter().filter(|k| !k.is_generator()) {
        let table = kind.params();
        let picks: [fn(&loopcraft_project::ParamDesc) -> f32; 3] = [|d| d.default, |d| d.min, |d| d.max];
        for params in picks.map(|pick| table.iter().map(pick).collect::<Vec<f32>>()) {
            let plugin = Plugin { params, ..Plugin::new(*kind) };
            for signal in &signals {
                assert!(through(plugin.clone(), signal).iter().flatten().all(|s| s.is_finite()), "{kind:?} at {:?}", plugin.params);
            }
            // Whatever an effect does to full-scale noise, the master never goes over.
            let mut p = Project::default();
            let sampler = Plugin { sample: "noise".into(), ..Plugin::new(PluginKind::Sampler) };
            let ch = p.add_channel(Channel { plugin: sampler, insert: 1, volume: 1.0, ..Channel::default() }).unwrap();
            p.clips.push(Clip {
                track: 0,
                start: 0,
                len: PPQ,
                offset: 0,
                source: ClipSource::Audio { channel: p.channels[ch].id },
                muted: false,
                group: 0,
                audio: Default::default(),
            });
            p.mixer[1].effects = vec![EffectSlot { plugin: plugin.clone(), ..EffectSlot::default() }];
            let out = render_offline(Arc::new(p), b.clone(), 44100, PlayMode::Song, 0.0);
            assert!(out.channels.iter().flatten().all(|s| s.is_finite() && s.abs() <= 1.0), "{kind:?} at {:?}", plugin.params);
        }
    }
}

// ---- tempo and instrument-parameter automation ----

use loopcraft_project::{AutoPoint, AutomationClip, TEMPO_RANGE, osc3};

/// The curve value of a tempo automation clip that stands for `bpm`.
fn tempo_value(bpm: f32) -> f32 {
    (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0)
}

/// `p` with pattern 0 as a one-bar song and an automation clip across it taking `target` from `from` to `to`.
fn automated_bar(mut p: Project, target: Target, from: f32, to: f32) -> Arc<Project> {
    p.automation.push(AutomationClip { target, points: vec![AutoPoint::at(0, from), AutoPoint::at(384, to)], ..AutomationClip::default() });
    for (track, source) in [ClipSource::Pattern { index: 0 }, ClipSource::Automation { index: 0 }].into_iter().enumerate() {
        p.clips.push(Clip { track, start: 0, len: 384, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    Arc::new(p)
}

#[test]
fn a_kept_cue_falls_on_the_frame_playback_plays_its_marker_on() {
    // One kick half way through a bar whose tempo ramps from 60 to 120 BPM, a marker on it, and
    // one at the song's end, which the render never reaches.
    let mut p = kick_pattern();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Note { start: 192, ..Note::default() }]);
    let mut p = (*automated_bar(p, Target::Tempo, tempo_value(60.0), tempo_value(120.0))).clone();
    p.markers = [192, 384].map(|tick| loopcraft_project::Marker { tick, ..Default::default() }).to_vec();
    let mut render = Offline::span(Arc::new(p), bank(), 48000, PlayMode::Song, None, 0.0);
    render.keep_cues();
    while render.step(usize::MAX) {}
    let cues = render.cues();
    let (out, body) = render.finish();
    let onset = out.channels[0].iter().position(|s| s.abs() > 1e-4).unwrap();
    assert!(cues.len() == 1 && cues[0].abs_diff(onset) <= 1, "cue {cues:?}, kick at {onset}");
    assert!(cues[0] < body);
    // Not kept, none.
    let mut plain = Offline::span(Arc::new(Project::default()), bank(), 48000, PlayMode::Song, None, 0.0);
    while plain.step(usize::MAX) {}
    assert!(plain.cues().is_empty());
}

#[test]
fn dense_automation_of_other_targets_leaves_song_time_alone_and_costs_it_nothing() {
    let ramp = automated_bar(kick_pattern(), Target::Tempo, tempo_value(60.0), tempo_value(120.0));
    let mut p = (*ramp).clone();
    // Forty volume curves of a point a tick each, the most a clip holds, past the tempo clip.
    let points = 16_384u32;
    for i in 0..40 {
        let curve = (0..points).map(|t| AutoPoint::at(t, (t % 7) as f32 / 7.0)).collect();
        p.automation.push(AutomationClip { target: Target::ChannelVolume { channel: 0 }, points: curve, ..AutomationClip::default() });
        let source = ClipSource::Automation { index: p.automation.len() - 1 };
        p.clips.push(Clip { track: 2 + i, start: 0, len: points, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let started = std::time::Instant::now();
    let (dense, plain) = (song_secs(&p, f64::from(points)), song_secs(&ramp, f64::from(points)));
    assert!((dense - plain).abs() < 1e-9, "{dense} {plain}");
    assert!(started.elapsed().as_secs_f64() < 1.0, "{:?}", started.elapsed());
}

#[test]
fn a_tempo_ramp_makes_its_bar_last_as_long_as_the_curve_says() {
    let p = automated_bar(kick_pattern(), Target::Tempo, tempo_value(60.0), tempo_value(120.0));
    // Beats along a ramp from 60 BPM take 4 · ln(tempo reached / 60) seconds: 2.77 for the bar,
    // which at the stored 130 BPM would take 1.85.
    let bar = 4.0 * std::f64::consts::LN_2;
    assert!((song_secs(&p, 384.0) - bar).abs() < 1e-3 && (song_secs(&p, 192.0) - 4.0 * 1.5f64.ln()).abs() < 1e-3, "{}", song_secs(&p, 384.0));
    assert!((song_secs(&p, 768.0) - bar - ticks_to_secs(&p, 384)).abs() < 1e-3, "past the clip the stored tempo is back");
    assert_eq!((song_secs(&p, -1.0), song_secs(&p, f64::NAN)), (0.0, 0.0));
    // Offline, in 1024-frame blocks that each run at the tempo they start with.
    let offline = render_offline(p.clone(), bank(), 8000, PlayMode::Song, 0.0).frames() as f64 / 8000.0;
    assert!((offline - bar).abs() < 2.0 * 1024.0 / 8000.0, "{offline}");
    // In real time, in small blocks.
    let mut r = Renderer::new(p, bank(), 48000.0);
    (r.mode, r.looping) = (PlayMode::Song, false);
    r.play();
    let (mut block, mut frames) = ([0.0f32; 128], 0);
    while r.playing {
        r.render(&mut block);
        frames += block.len() / 2;
    }
    assert!((frames as f64 / 48000.0 - bar).abs() < 0.005, "{frames}");
}

#[test]
fn a_tempo_change_keeps_an_audio_clip_its_length_in_ticks() {
    // A looping tone under a two-beat audio clip, at a tempo that doubles half way through it.
    let mut p = Project { tempo: 60.0, ..Project::default() };
    let plugin = Plugin { sample: "tone".into(), ..plugin_with(PluginKind::Sampler, &[(sampler::LOOP, 1.0)]) };
    let ch = p.add_channel(Channel { plugin, volume: 1.0, ..Channel::default() }).unwrap();
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, tempo_value(120.0))], ..AutomationClip::default() });
    for (track, (start, len, source)) in
        [(0, 2, ClipSource::Audio { channel: p.channels[ch].id }), (0, 4, ClipSource::Pattern { index: 0 }), (1, 3, ClipSource::Automation { index: 0 })]
            .into_iter()
            .enumerate()
    {
        p.clips.push(Clip { track, start: PPQ * start, len: PPQ * len, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let mut b = SampleBank::new();
    b.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] }));
    let out = render_offline(Arc::new(p), Arc::new(b), 8000, PlayMode::Song, 0.0);
    // One beat at 60 and one at 120 BPM: the clip ends after a second and a half, not after two.
    assert!(energy(&out, 1.0, 1.4) > 100.0 && energy(&out, 1.7, 2.0) < 1e-3, "{} {}", energy(&out, 1.0, 1.4), energy(&out, 1.7, 2.0));
}

#[test]
fn an_automated_instrument_parameter_is_heard_from_note_to_note() {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), volume: 1.0, ..Channel::default() }).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].notes.insert(id, (0..4).map(|beat| Note { start: beat * PPQ, len: PPQ / 2, ..Note::default() }).collect());
    // The filter opens across the bar: from 80 Hz at the first note to 5 kHz at the last.
    let out = render_offline(automated_bar(p, Target::ChannelParam { channel: id, param: osc3::CUTOFF }, 0.2, 1.0), bank(), 22050, PlayMode::Song, 0.0);
    // Brightness: the energy of the sample-to-sample steps against the energy of the samples.
    let bright = |from: f64| {
        let s = &out.channels[0][(from * 22050.0) as usize..((from + 0.2) * 22050.0) as usize];
        s.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / s.iter().map(|x| x * x).sum::<f32>()
    };
    assert!(bright(0.0) > 0.0 && bright(1.0) > bright(0.0) * 1.5 && bright(1.5) > bright(1.0) * 1.5, "{} {} {}", bright(0.0), bright(1.0), bright(1.5));
}

#[test]
fn a_span_renders_to_the_frame_and_its_tail_is_counted_apart() {
    // A beat per clip: four kicks, 0.5 s apart at 120 BPM.
    let mut p = kick_pattern();
    p.tempo = 120.0;
    p.clips.push(Clip {
        track: 0,
        start: 0,
        len: p.pattern_len(0),
        offset: 0,
        source: ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let (project, beat) = (Arc::new(p.clone()), 4000);
    let span = |span, tail| render_span(project.clone(), bank(), 8000, PlayMode::Song, span, tail);
    let (whole, body) = span(None, 0.0);
    assert_eq!((whole.frames(), body), (beat * 4, beat * 4), "no tail: the song to the frame");
    let (ringing, body) = span(None, 2.0);
    assert!(body == beat * 4 && ringing.frames() > body && ringing.frames() <= body + 16000, "{}", ringing.frames());
    // Beats two and three: a kick at the start of each, and the one on beat four never starts.
    let (region, body) = span(Some((PPQ, PPQ * 3)), 0.5);
    assert!(body == beat * 2 && region.frames() > body, "{body} of {}", region.frames());
    let (first, second, after) = (energy(&region, 0.0, 0.1), energy(&region, 0.5, 0.6), energy(&region, 1.0, 1.1));
    assert!(first > 1.0 && second > 1.0 && after < first * 0.05, "{first} {second} {after}");
    // A region past the end of the song is silence of its length; an empty one is nothing.
    assert_eq!(span(Some((PPQ * 100, PPQ * 101)), 0.0).0.peak(), 0.0);
    assert_eq!(render_span(Arc::new(Project::default()), bank(), 8000, PlayMode::Song, None, 1.0).0.frames(), 0);
}

use loopcraft_dsp::{Adsr, Onset, Preset, Region, SoundFont};
use loopcraft_project::{additive as add, slicer, soundfont as sf};

/// A bank whose "kit" is both a sample for the Slicer (a ramp from 0 to 1 over 16000 frames, with
/// two transients marked by hand) and a SoundFont over two sines at 44.1 kHz: 441 frames of
/// 100 Hz and 100 frames of 441 Hz. Preset 0 splits the keyboard: the first sine, looped, at key
/// 60 up to key 63, the second, played once, at key 72 above. Preset 1 splits by velocity: soft
/// notes are quiet and on the left, hard ones on the right with a long release.
pub(super) fn kit() -> SampleBank {
    let sine = |frames: usize| (0..frames).map(move |i| 0.8 * (std::f32::consts::TAU * i as f32 / frames as f32).sin());
    let pool: Vec<f32> = sine(441).chain([0.0; 46]).chain(sine(100)).chain([0.0; 46]).collect();
    let region = Region {
        keys: (0, 63),
        velocities: (0, 127),
        span: (0, 441),
        looped: Some((0, 441)),
        sample_rate: 44100,
        root: 60.0,
        pan: 0.0,
        gain: 1.0,
        envelope: Adsr { attack: 0.001, decay: 0.001, sustain: 1.0, release: 0.001 },
    };
    let split = vec![region.clone(), Region { keys: (64, 127), span: (487, 587), looped: None, root: 72.0, ..region.clone() }];
    let long = Adsr { release: 2.0, ..region.envelope };
    let layers = vec![
        Region { keys: (0, 127), velocities: (0, 63), pan: -1.0, gain: 0.25, ..region.clone() },
        Region { keys: (0, 127), velocities: (64, 127), pan: 1.0, envelope: long, ..region },
    ];
    let preset = |name: &str, program: u16, regions: Vec<Region>| Preset { name: name.into(), bank: 0, program, regions };
    let font = SoundFont {
        name: "Kit".into(),
        pool: Arc::new(AudioBuffer { sample_rate: 44100, channels: vec![pool] }),
        presets: vec![preset("Split", 0, split), preset("Velocity", 1, layers)],
    };
    let mut b = SampleBank::new();
    b.insert("kit".into(), Arc::new(AudioBuffer { sample_rate: 44100, channels: vec![ramp(16000)] }));
    b.fonts.insert("kit".into(), Arc::new(font));
    b.onsets.insert("kit".into(), [Onset { frame: 4000, strength: 1.0 }, Onset { frame: 9000, strength: 0.3 }].into());
    b
}

/// A voice of `kind` playing the kit at 44.1 kHz: `key` struck at `vel`, held for `gate` frames
/// and bent by `bend` semitones, as frames (at most `max`).
fn kit_voice(kind: PluginKind, set: &[(usize, f32)], (key, vel, bend): (u8, f32, f32), gate: f64, max: usize) -> Vec<(f32, f32)> {
    let ch = Channel { plugin: Plugin { sample: "kit".into(), ..plugin_with(kind, set) }, ..Channel::default() };
    let Some(mut v) = voice::Voice::new(0, &ch, &kit(), None, 44100.0, key, vel, 0.0, 0, gate, 0.0) else { return Vec::new() };
    v.tune(bend);
    std::iter::from_fn(|| v.next()).take(max).collect()
}

fn left(frames: &[(f32, f32)]) -> Vec<f32> {
    frames.iter().map(|(l, _)| *l).collect()
}

/// The amplitude of the sine at `hz` in `x` (Hann window, one bin of a DFT).
fn windowed_level_at(x: &[f32], hz: f32, sr: f32) -> f32 {
    let n = x.len() as f64;
    let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, s)| {
        let windowed = f64::from(*s) * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n).cos());
        let (sin, cos) = (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(sr)).sin_cos();
        (re + windowed * cos, im + windowed * sin)
    });
    (4.0 * (re * re + im * im).sqrt() / n) as f32
}

/// A held Additive note at 44.1 kHz once its envelope has settled, left side.
fn additive_steady(set: &[(usize, f32)], note: (u8, f32, f32), frames: usize) -> Vec<f32> {
    let held = [&[(add::ATTACK, 0.0), (add::DECAY, 0.01), (add::SUSTAIN, 1.0)], set].concat();
    left(&kit_voice(PluginKind::Additive, &held, note, f64::INFINITY, 4410 + frames)[4410..])
}

#[test]
fn additive_keeps_every_partial_under_nyquist() {
    // The fullest spectrum there is: 32 partials, all as loud as the first. At key 108 (4186 Hz)
    // five of them fit under half of 44.1 kHz, at key 127 (12.5 kHz) one; a partial let through
    // above that would fold back to where no harmonic is.
    let sr = 44100.0;
    let full = [(add::HARMONICS, 32.0), (add::BRIGHTNESS, 1.0)];
    for key in [96, 108, 115, 127] {
        for extra in [&[][..], &[(add::FORMANT, 1.0), (add::FORMANT_AMOUNT, 1.0)], &[(add::ODD_EVEN, 1.0)], &[(add::ENV_AMOUNT, -1.0)]] {
            let (off, _) = off_harmonic_share(&additive_steady(&[&full, extra].concat(), (key, 1.0, 0.0), 2048), note_hz(f32::from(key)), sr);
            assert!(off < 1e-3, "key {key} with {extra:?}: {off} of the energy is off the harmonics");
        }
    }
    // The partials that fit are all there…
    let (_, second) = off_harmonic_share(&additive_steady(&full, (108, 1.0, 0.0), 2048), note_hz(108.0), sr);
    assert!(second > 0.8, "second harmonic: {second}");
    // …and a bend takes partials over the edge with it: an octave up, key 108 has two left.
    let (off, second) = off_harmonic_share(&additive_steady(&full, (108, 1.0, 12.0), 2048), note_hz(120.0), sr);
    assert!(off < 1e-3 && second > 0.8, "bent: {off} off the harmonics, second {second}");
    // Off the harmonic series too: fully stretched, key 115 keeps its third partial (20.6 kHz),
    // and nothing sounds where its fourth (29 kHz) would fold to.
    let partial = |n: f32| note_hz(115.0) * n * ((1.0 + 0.01 * n * n) / 1.01).sqrt();
    let stretched = additive_steady(&[&full[..], &[(add::STRETCH, 1.0)]].concat(), (115, 1.0, 0.0), 8192);
    assert!(partial(3.0) < sr / 2.0 && partial(4.0) > sr / 2.0);
    let (kept, folded) = (windowed_level_at(&stretched, partial(3.0), sr), windowed_level_at(&stretched, sr - partial(4.0), sr));
    assert!(kept > 0.1 && folded < kept * 1e-3, "kept {kept}, folded {folded}");
}

#[test]
fn additive_parameters_shape_the_spectrum() {
    // A2, 110 Hz: every one of 32 partials is far below Nyquist.
    let (sr, hz) = (44100.0, 110.0);
    let levels = |set: &[(usize, f32)], at: &[f32]| -> Vec<f32> {
        let x = additive_steady(set, (45, 1.0, 0.0), 22050);
        at.iter().map(|ratio| windowed_level_at(&x, hz * ratio, sr)).collect()
    };
    let plain = levels(&[], &[1.0, 2.0, 3.0, 9.0, 16.0, 17.0]);
    assert!(plain[0] > 0.1 && plain[1] < plain[0] && plain[2] < plain[1], "the spectrum tilts down: {plain:?}");
    assert!(plain[4] > 1e-3 && plain[5] < plain[4] * 0.01, "sixteen harmonics by default: {plain:?}");
    let one = levels(&[(add::HARMONICS, 1.0)], &[1.0, 2.0]);
    assert!(one[1] < one[0] * 0.01, "one harmonic is a sine: {one:?}");

    let odd = levels(&[(add::ODD_EVEN, 1.0)], &[1.0, 2.0, 3.0]);
    let even = levels(&[(add::ODD_EVEN, -1.0)], &[1.0, 2.0, 3.0]);
    assert!(odd[1] < odd[2] * 0.01 && odd[0] > 0.1, "odd only: {odd:?}");
    assert!(even[0] < even[1] * 0.01 && even[2] < even[1] * 0.01, "even only: {even:?}");

    let tilt = |brightness: f32| levels(&[(add::BRIGHTNESS, brightness)], &[1.0, 8.0]);
    let (dark, bright) = (tilt(0.1), tilt(0.9));
    assert!(dark[1] < dark[0] * 0.01 && bright[1] > bright[0] * 0.4, "dark {dark:?}, bright {bright:?}");

    // The formant at half way sits at 1 kHz, where the ninth harmonic is.
    let formant = levels(&[(add::FORMANT, 0.5), (add::FORMANT_AMOUNT, 1.0)], &[1.0, 9.0]);
    assert!(formant[1] / formant[0] > 5.0 * plain[3] / plain[0], "formant {formant:?}, plain {plain:?}");

    // Stretched, the eighth partial moves from 8 to 10.2 times the fundamental, which stays put.
    let moved = 8.0 * (1.64f32 / 1.01).sqrt();
    let stretched = levels(&[(add::STRETCH, 1.0)], &[1.0, 8.0, moved]);
    assert!(stretched[0] > 0.1 && stretched[2] > stretched[1] * 20.0, "{stretched:?}");

    // With the envelope down at a quarter, a full amount takes three quarters of the brightness
    // away, and a negative one adds them (to no more than full brightness).
    let follow = |amount: f32| {
        let l = levels(&[(add::BRIGHTNESS, 0.9), (add::SUSTAIN, 0.25), (add::ENV_AMOUNT, amount)], &[1.0, 4.0]);
        l[1] / l[0]
    };
    let (fixed, darker, brighter) = (follow(0.0), follow(1.0), follow(-1.0));
    assert!(fixed > 0.5 && darker < 0.05 && brighter > fixed && brighter <= 1.01, "{fixed} {darker} {brighter}");
}

// ---- piano ----

use loopcraft_project::piano;

/// A Piano note at 44.1 kHz: `key` struck at `vel` and held for `gate` frames, left side (at most `max` frames).
fn piano_voice(set: &[(usize, f32)], key: u8, vel: f32, gate: f64, max: usize) -> Vec<f32> {
    left(&kit_voice(PluginKind::Piano, set, (key, vel, 0.0), gate, max))
}

/// The RMS of `x` (at 44.1 kHz) from `from` to `to` seconds.
fn rms_in(x: &[f32], from: f32, to: f32) -> f32 {
    rms(&x[(from * SR) as usize..(to * SR) as usize])
}

/// How bright `x` is: the level of its slope over its own. A sine of `hz` scores `2π hz / sr`.
fn brightness(x: &[f32]) -> f32 {
    rms(&x.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>()) / rms(x)
}

/// A Piano playing `notes` at 120 BPM, its tail rendered for up to `tail` seconds, left side.
fn piano_song(set: &[(usize, f32)], notes: Vec<Note>, tail: f32) -> Vec<f32> {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel { plugin: plugin_with(PluginKind::Piano, set), ..Channel::default() }).unwrap();
    p.patterns[0].notes = [(p.channels[ch].id, notes)].into();
    render_offline(Arc::new(p), bank(), 44100, PlayMode::Pattern(0), tail).channels.swap_remove(0)
}

#[test]
fn a_piano_note_sounds_its_key_with_a_struck_attack_and_a_decaying_body() {
    let x = piano_voice(&[], 69, 1.0, f64::INFINITY, 3 * 44100);
    // A4: the fundamental is on 440 Hz, the strongest of the frequencies around it.
    let steady = &x[8820..8820 + 16384];
    let loudest = (420u32..=460).max_by(|a, b| windowed_level_at(steady, *a as f32, SR).total_cmp(&windowed_level_at(steady, *b as f32, SR)));
    assert!(loudest.is_some_and(|hz| hz.abs_diff(440) <= 1), "{loudest:?}");
    // The upper partials sit a little sharp of the harmonics, as on a stiff string.
    let second = (875..=895).max_by(|a, b| windowed_level_at(steady, *a as f32, SR).total_cmp(&windowed_level_at(steady, *b as f32, SR)));
    assert!(second.is_some_and(|hz| (880..=890).contains(&hz)), "{second:?}");
    // It starts from nothing, is loudest as it is struck, falls fast and then rings on, darker.
    assert!(x[0].abs() < 0.01 && rms_in(&x, 0.0, 0.002) < rms_in(&x, 0.002, 0.02), "no click as it starts");
    let (strike, prompt, ring, late) = (rms_in(&x, 0.0, 0.02), rms_in(&x, 0.3, 0.4), rms_in(&x, 1.0, 1.1), rms_in(&x, 2.8, 2.9));
    assert!(strike > 1.5 * prompt && prompt > 1.2 * ring && ring > 1.5 * late && late > 0.003, "{strike} {prompt} {ring} {late}");
    assert!(brightness(&x[..4410]) > 1.2 * brightness(&x[2 * 44100..2 * 44100 + 4410]), "the high partials go first");
    // A high note rings shorter, and once it has died away the voice ends, held or not.
    let high = piano_voice(&[], 96, 1.0, f64::INFINITY, 20 * 44100);
    assert!((44100..5 * 44100).contains(&high.len()), "{}", high.len());
    assert!(piano_voice(&[], 36, 1.0, f64::INFINITY, 10 * 44100).len() == 10 * 44100, "a low one rings on");
}

#[test]
fn a_soft_piano_note_is_quieter_and_darker_than_a_hard_one() {
    // Once the knock has gone, a third of the way through a hard note's brightness at default touch.
    let bright = |set: &[(usize, f32)], vel: f32| brightness(&piano_voice(set, 60, vel, f64::INFINITY, 44100)[4410..22050]);
    assert!(bright(&[], 0.3) < 0.9 * bright(&[], 1.0), "{} {}", bright(&[], 0.3), bright(&[], 1.0));
    let even = [(piano::TOUCH, 0.0)];
    assert!((bright(&even, 0.3) / bright(&even, 1.0) - 1.0).abs() < 1e-3, "without touch the velocity leaves the tone");
    // Struck harder, the knock is more of the start.
    let knock = |vel: f32| {
        let x = piano_voice(&[], 60, vel, f64::INFINITY, 4410);
        brightness(&x[..441]) / brightness(&x[2205..])
    };
    assert!(knock(1.0) > knock(0.3), "{} {}", knock(1.0), knock(0.3));
    // Through the mixer a soft note is quieter.
    let level = |vel: f32| rms_in(&piano_song(&[], vec![Note { key: 60, vel, len: PPQ, ..Note::default() }], 0.0), 0.0, 0.4);
    assert!(level(0.3) < 0.5 * level(1.0), "{} {}", level(0.3), level(1.0));
}

#[test]
fn piano_tone_decay_and_release_do_what_they_say() {
    let x = |set: &[(usize, f32)], gate: f64| piano_voice(set, 60, 1.0, gate, 10 * 44100);
    let bright = |tone: f32| brightness(&x(&[(piano::TONE, tone)], f64::INFINITY)[4410..22050]);
    assert!(bright(1.0) > 1.3 * bright(0.0), "{} {}", bright(1.0), bright(0.0));
    let at = |decay: f32| rms_in(&x(&[(piano::DECAY, decay)], f64::INFINITY), 1.5, 1.6);
    assert!(at(16.0) > 3.0 * at(2.0), "{} {}", at(16.0), at(2.0));
    // Let go after a tenth of a second, the note falls silent over its release.
    let after = |release: f32| x(&[(piano::RELEASE, release)], 4410.0).len() - 4410;
    assert!(after(0.05) < 4410 && after(2.0) > 44100, "{} {}", after(0.05), after(2.0));
    assert!(after(0.05) < after(0.3) && after(0.3) < after(2.0));
}

#[test]
fn piano_notes_overlap_repeat_and_release_on_their_own() {
    let note = |key: u8, start: u32, len: u32| Note { key, start, len, vel: 0.8, ..Note::default() };
    // A chord whose notes are let go one after another: what plays is each note as if it were alone.
    let (c, e, g) = (note(60, 0, 4 * PPQ), note(64, 0, PPQ), note(67, 0, 3 * PPQ));
    let chord = piano_song(&[], vec![c.clone(), e.clone(), g.clone()], 2.0);
    let alone = [c, e, g].map(|n| piano_song(&[], vec![n], 2.0));
    let at = |x: &[f32], i: usize| x.get(i).copied().unwrap_or(0.0);
    let off = (0..chord.len()).map(|i| (at(&chord, i) - alone.iter().map(|x| at(x, i)).sum::<f32>()).abs()).fold(0.0, f32::max);
    assert!(off < 1e-4 && chord.iter().all(|s| s.is_finite() && s.abs() <= 1.0), "{off}");
    // E is let go at half a second and is gone 0.6 s later, while G rings on; G is let go at 1.5 s
    // and C at 2 s, and the render ends (its tail is over once nothing sounds) as C's release does.
    assert!(rms_in(&alone[1], 1.2, 1.3) == 0.0 && rms_in(&alone[2], 1.2, 1.3) > 0.01 && alone[2].len() < (2.2 * SR) as usize);
    assert!(rms_in(&chord, 1.7, 1.8) > 0.01 && ((2.5 * SR) as usize..(2.7 * SR) as usize).contains(&chord.len()), "{}", chord.len());
    // The same key struck again and again: every strike is heard as a new attack over the last one's release.
    let repeated = piano_song(&[], (0..4).map(|i| note(60, i * PPQ / 2, PPQ / 4)).collect(), 1.0);
    for strike in 1..4 {
        let t = 0.25 * strike as f32;
        assert!(rms_in(&repeated, t, t + 0.02) > 2.0 * rms_in(&repeated, t - 0.02, t), "strike {strike}");
    }
}

#[test]
fn soundfont_plays_the_region_of_the_key_at_its_pitch_and_loops_while_held() {
    let font = |set: &[(usize, f32)], note: (u8, f32, f32), gate: f64| kit_voice(PluginKind::SoundFont, set, note, gate, 44100);
    let cycles = |x: &[(f32, f32)]| x.windows(2).filter(|w| w[0].0 < 0.0 && w[1].0 >= 0.0).count();
    // Key 60 is the looped 100 Hz sine at its own pitch: 441 frames that last for as long as the note.
    let held = font(&[], (60, 1.0, 0.0), f64::INFINITY);
    assert!(held.len() == 44100 && (99..=101).contains(&cycles(&held)), "{} frames, {} cycles", held.len(), cycles(&held));
    assert!(biggest_step(&left(&held)) < 0.02 && held.iter().all(|(l, r)| l == r && l.abs() <= 0.8), "the loop has no seam");
    for (note, want) in [((48, 1.0, 0.0), 50), ((62, 1.0, 0.0), 112), ((63, 1.0, 0.0), 119), ((60, 1.0, 12.0), 200), ((60, 1.0, -12.0), 50)] {
        assert!(cycles(&font(&[], note, f64::INFINITY)).abs_diff(want) <= 1, "{note:?}: {} cycles", cycles(&font(&[], note, f64::INFINITY)));
    }
    // Above the split the other sample plays: once, at 441 Hz on key 72, twice as fast an octave up.
    let blip = font(&[], (72, 1.0, 0.0), f64::INFINITY);
    assert!(blip.len() == 100 && blip[25].0 > 0.3 && blip[75].0 < -0.7 && font(&[], (84, 1.0, 0.0), f64::INFINITY).len() == 50, "{} frames", blip.len());
    assert_eq!(font(&[], (64, 1.0, 0.0), f64::INFINITY).len(), (100.0 * 2f64.powf(8.0 / 12.0)).ceil() as usize, "key 64 is the second region, lower");

    // A released note ends with the file's envelope (a millisecond here) unless the plugin's is on.
    let custom = [(sf::RELEASE, 0.5)];
    let ends = |set: &[(usize, f32)]| font(set, (60, 1.0, 0.0), 4410.0).len();
    assert!(ends(&[]) < 4700 && ends(&custom) < 4700, "{} {}", ends(&[]), ends(&custom));
    assert!(ends(&[&custom[..], &[(sf::ENVELOPE, 1.0)]].concat()) > 15000);

    // The second preset splits by velocity: soft is quiet and left, hard is right and rings on.
    let peak = |x: &[(f32, f32)], side: usize| x.iter().map(|f| [f.0, f.1][side].abs()).fold(0.0, f32::max);
    let soft = font(&[(sf::PRESET, 1.0)], (60, 0.4, 0.0), 4410.0);
    assert!((peak(&soft, 0) - 0.2).abs() < 0.01 && peak(&soft, 1) == 0.0 && soft.len() < 4700, "{} {}", peak(&soft, 0), peak(&soft, 1));
    let hard = font(&[(sf::PRESET, 1.0)], (60, 1.0, 0.0), 4410.0);
    assert!(peak(&hard, 0) == 0.0 && (peak(&hard, 1) - 0.8).abs() < 0.01 && hard.len() > 15000, "{} {}", peak(&hard, 0), peak(&hard, 1));
    assert_eq!(font(&[(sf::PRESET, 255.0)], (60, 1.0, 0.0), 4410.0), hard, "a preset past the last is the last");

    // No font, no voice.
    let ch = Channel { plugin: Plugin { sample: "missing".into(), ..Plugin::new(PluginKind::SoundFont) }, ..Channel::default() };
    assert!(voice::Voice::new(0, &ch, &kit(), None, 44100.0, 60, 1.0, 0.0, 0, 100.0, 0.0).is_none());
}

#[test]
fn slicer_plays_the_slice_of_the_key() {
    let slice = |set: &[(usize, f32)], note: (u8, f32, f32), gate: f64| {
        left(&kit_voice(PluginKind::Slicer, &[&[(slicer::FADE, 0.0)], set].concat(), note, gate, 99999))
    };
    let one = |set: &[(usize, f32)], key: u8| slice(set, (key, 1.0, 0.0), 10.0);
    // Sixteen equal slices of a 16000-frame ramp: key 60 + n plays frames n * 1000 onwards,
    // whatever the note's length.
    for n in [0u8, 3, 15] {
        let out = one(&[], 60 + n);
        assert_eq!((out.len(), out[0], out[999]), (1000, f32::from(n) / 16.0, (f32::from(n) * 1000.0 + 999.0) / 16000.0), "slice {n}");
    }
    assert!(one(&[], 59).is_empty() && one(&[], 76).is_empty() && one(&[], 127).is_empty(), "no slice, no sound");
    assert_eq!(one(&[(slicer::SLICES, 4.0)], 63).len(), 4000);
    assert_eq!(one(&[(slicer::SLICES, 1.0)], 60).len(), 16000);
    // An octave up (by a bend here) a slice takes half the time.
    assert_eq!(slice(&[], (61, 1.0, 12.0), 10.0).len(), 500);

    // Held, a slice ends with its note; it still ends where the next one starts.
    let held = [(slicer::PLAY, 1.0)];
    assert!((100..400).contains(&slice(&held, (61, 1.0, 0.0), 100.0).len()));
    assert_eq!(slice(&held, (61, 1.0, 0.0), f64::INFINITY).len(), 1000);

    // The fade (5 ms is 220 frames) brings both ends of a slice to nothing and leaves the middle alone.
    let faded = left(&kit_voice(PluginKind::Slicer, &[(slicer::FADE, 5.0)], (61, 1.0, 0.0), 10.0, 99999));
    assert!(faded.len() == 1000 && faded[0] == 0.0 && faded[999].abs() < 0.001 && faded[500] == one(&[], 61)[500], "{} {}", faded[0], faded[999]);
    assert!(biggest_step(&faded) < 0.001, "{}", biggest_step(&faded));

    // At transients, the sensitivity says which of them count: here one at 4000 and a weaker one at 9000.
    let cut = |sensitivity: f32, key: u8| {
        let out = one(&[(slicer::MODE, 1.0), (slicer::SENSITIVITY, sensitivity)], key);
        (out.len(), out.first().map(|s| (s * 16000.0).round() as usize))
    };
    assert_eq!([cut(1.0, 60), cut(1.0, 61), cut(1.0, 62), cut(1.0, 63)], [(4000, Some(0)), (5000, Some(4000)), (7000, Some(9000)), (0, None)]);
    assert_eq!([cut(0.3, 60), cut(0.3, 61), cut(0.3, 62)], [(4000, Some(0)), (12000, Some(4000)), (0, None)]);
    assert_eq!([cut(0.0, 60), cut(0.0, 61), cut(0.0, 62)], [(4000, Some(0)), (12000, Some(4000)), (0, None)]);
}

#[test]
fn the_new_generators_are_finite_and_within_full_scale_at_every_extreme() {
    let bank = kit();
    for kind in [PluginKind::Additive, PluginKind::SoundFont, PluginKind::Slicer] {
        let all = |pick: fn(&loopcraft_project::ParamDesc) -> f32| kind.params().iter().map(pick).enumerate().collect::<Vec<_>>();
        // The defaults, everything at its lowest, everything at its highest, and each parameter
        // alone at either end.
        let (lowest, highest) = (all(|d| d.min), all(|d| d.max));
        let mut settings = vec![Vec::new(), lowest.clone(), highest.clone()];
        settings.extend(lowest.into_iter().chain(highest).map(|one| vec![one]));
        let mut heard = false;
        for set in &settings {
            for (key, sr, bend) in [(0, 8000.0, 48.0), (60, 44100.0, 0.0), (72, 48000.0, -48.0), (127, 192_000.0, 48.0), (127, 8000.0, 0.0)] {
                // A transposed channel, a note struck harder than hard, a glide as far as a voice
                // bends, then the release.
                let ch = Channel { plugin: Plugin { sample: "kit".into(), ..plugin_with(kind, set) }, pitch: bend / 4.0, ..Channel::default() };
                let Some(mut v) = voice::Voice::new(0, &ch, &bank, None, sr, key, 1.5, 0.0, 0, 1500.0, 0.0) else { continue };
                v.glide(200, bend, 600.0);
                let out: Vec<(f32, f32)> = std::iter::from_fn(|| v.next()).take(3000).collect();
                assert!(out.iter().all(|(l, r)| l.is_finite() && r.is_finite() && l.abs() <= 1.0 && r.abs() <= 1.0), "{kind:?} {set:?}: key {key} at {sr} Hz");
                heard |= set.is_empty() && out.iter().any(|(l, _)| l.abs() > 0.05);
            }
        }
        assert!(heard, "{kind:?} makes sound");
        // In a project too, as two octaves at once through the mixer, with nothing loaded and with the kit.
        for (sample, bank) in [("", SampleBank::new()), ("kit", kit())] {
            let mut p = Project::default();
            let ch = p.add_channel(Channel { plugin: Plugin { sample: sample.into(), ..Plugin::new(kind) }, volume: 1.0, ..Channel::default() }).unwrap();
            p.patterns[0].notes = [(p.channels[ch].id, (0..24).map(|i| Note { key: 48 + i, vel: 1.0, len: PPQ, ..Note::default() }).collect())].into();
            let out = render_offline(Arc::new(p), Arc::new(bank), 44100, PlayMode::Pattern(0), 1.0);
            assert!(out.channels.iter().flatten().all(|s| s.is_finite()) && out.peak() <= 1.0, "{kind:?} with '{sample}'");
            assert_eq!(out.peak() > 0.05, kind == PluginKind::Additive || sample == "kit", "{kind:?} with '{sample}' sounds only when it can");
        }
    }
}

#[test]
fn the_metronome_accents_the_bar_of_the_time_signature() {
    for (beats_per_bar, beat_unit, bar_frames) in [(3, 4, 12000), (6, 8, 12000), (4, 4, 16000)] {
        let p = Project { tempo: 120.0, beats_per_bar, beat_unit, ..Project::default() };
        let mut r = Renderer::new(Arc::new(p), bank(), 8000.0);
        r.metronome = true;
        r.play();
        // Two bars and the downbeat of the third, through the pattern's loop point.
        let (project, tps) = (r.project.clone(), r.ticks_per_sample(120.0));
        r.advance(&project.channels, 2 * bar_frames + 8, tps);
        let starts: Vec<(usize, bool)> = r.clicks.iter().map(|c| (c.0, c.2 > 1000.0)).collect();
        let accents: Vec<usize> = starts.iter().filter(|c| c.1).map(|c| c.0).collect();
        assert_eq!(accents.len(), 3, "{beats_per_bar}/{beat_unit}: {starts:?}");
        assert!(accents.iter().enumerate().all(|(bar, at)| at.abs_diff(bar * bar_frames) < 4), "{beats_per_bar}/{beat_unit}: a bar apart, {accents:?}");
        assert_eq!(starts.len(), 2 * beats_per_bar as usize + 1, "{beats_per_bar}/{beat_unit}: a click on every beat of the signature");
    }
}

#[test]
fn each_click_sound_keeps_the_beats_and_the_accent_in_a_timbre_of_its_own() {
    const BEAT: usize = 4000;
    // One bar of a silent 3/4 pattern at 120 BPM, mono: played with the metronome, or counted in.
    let bar = |sound: ClickSound, lead_in: LeadIn| {
        let p = Project { tempo: 120.0, beats_per_bar: 3, beat_unit: 4, ..Project::default() };
        let mut r = Renderer::new(Arc::new(p), bank(), 8000.0);
        (r.metronome, r.click_sound, r.lead_in) = (lead_in == LeadIn::None, sound, lead_in);
        r.play();
        let mut block = vec![0.0f32; 2 * 3 * BEAT];
        r.render(&mut block);
        block.chunks(2).map(|f| f[0]).collect::<Vec<f32>>()
    };
    let crossings = |w: &[f32]| w.windows(2).filter(|p| (p[0] < 0.0) != (p[1] < 0.0)).count();
    // Where the sound of each beat starts (the one before it has long died away).
    let onsets = |w: &[f32]| {
        (0..3).map(|b| (b * BEAT).saturating_sub(8)).map(|from| from + w[from..].iter().position(|s| s.abs() > 1e-3).unwrap_or(BEAT)).collect::<Vec<_>>()
    };
    let clicks: Vec<Vec<f32>> = ClickSound::ALL.iter().map(|&sound| bar(sound, LeadIn::None)).collect();
    let beats = onsets(&clicks[0]);
    assert!(beats.iter().enumerate().all(|(b, at)| at.abs_diff(b * BEAT) < 4), "a click on each beat: {beats:?}");
    for (sound, w) in ClickSound::ALL.iter().zip(&clicks) {
        assert_eq!(onsets(w), beats, "{sound:?}: the beats of every sound are the same");
        assert!(beats.iter().all(|on| w[on + 700..on + BEAT - 8].iter().all(|s| s.abs() < 1e-3)), "{sound:?}: each click has died away before the next");
        assert!(w.iter().all(|s| s.abs() <= 0.5), "{sound:?}: well under full scale");
        let pitch: Vec<usize> = beats.iter().map(|on| crossings(&w[*on..on + 300])).collect();
        assert!(pitch[0] * 2 >= pitch[1] * 3 && pitch[1].abs_diff(pitch[2]) <= 2, "{sound:?}: the first beat is higher, {pitch:?}");
        let count = bar(*sound, LeadIn::Count);
        assert_eq!(onsets(&count), beats, "{sound:?}: the count-in clicks the same beats");
        assert!(beats.iter().all(|on| count[*on..on + 700].iter().zip(&w[*on..on + 700]).all(|(c, w)| (c - w).abs() < 1e-5)), "{sound:?}: with the same sound");
    }
    // Every two sounds differ in timbre: their weak beats hardly correlate.
    let click = |w: &Vec<f32>| w[beats[1]..beats[1] + 700].to_vec();
    let norm = |w: &[f32]| w.iter().map(|s| s * s).sum::<f32>().sqrt();
    for (i, a) in clicks.iter().map(click).enumerate() {
        for b in clicks[i + 1..].iter().map(click) {
            let likeness = a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>() / (norm(&a) * norm(&b));
            assert!(likeness.abs() < 0.8, "{:?}: {likeness}", ClickSound::ALL[i]);
        }
    }
}

#[test]
fn the_metronome_clicks_the_loop_point_once_across_blocks() {
    let p = Project { tempo: 120.0, ..Project::default() };
    let mut r = Renderer::new(Arc::new(p), bank(), 44100.0);
    r.metronome = true;
    r.play();
    let (project, tps) = (r.project.clone(), r.ticks_per_sample(120.0));
    let (mut starts, mut played) = (Vec::new(), 0);
    // Eight seconds of 512-frame blocks: the one-bar pattern wraps three times, mid-block.
    while played < 44100 * 8 {
        r.clicks.clear();
        r.advance(&project.channels, 512, tps);
        starts.extend(r.clicks.iter().map(|c| (c.0 + played, c.2 > 1000.0)));
        played += 512;
    }
    // Sixteen beats and the downbeat that starts the fifth pass, in the last block.
    assert_eq!(starts.len(), 17, "one click a beat: {starts:?}");
    assert!(starts.windows(2).all(|w| w[1].0.abs_diff(w[0].0 + 22050) < 2), "a beat apart: {starts:?}");
    assert!(starts.iter().enumerate().all(|(i, c)| c.1 == (i % 4 == 0)), "the bar accented: {starts:?}");
}

#[test]
fn the_metronome_clicks_once_at_markers_that_let_playback_continue() {
    for kind in [MarkerKind::Record, MarkerKind::Jump] {
        let marker = loopcraft_project::Marker { tick: PPQ, kind, to: 0, ..Default::default() };
        let p = Arc::new(Project { tempo: 123.0, markers: vec![marker], jumps: loopcraft_project::perform::Quantize::Bar, ..Project::default() });
        let mut r = Renderer::new(p.clone(), bank(), 44100.0);
        r.mode = PlayMode::Song;
        r.loop_range = Some((0.0, f64::from(4 * PPQ)));
        r.metronome = true;
        r.seek(f64::from(PPQ - 1));
        r.play();
        let tps = r.ticks_per_sample(p.tempo);
        r.advance(&p.channels, 512, tps);
        if kind == MarkerKind::Jump {
            assert_eq!(r.jump, Some((f64::from(4 * PPQ), 0.0)));
        } else {
            assert!(r.take_record());
        }
        let starts: Vec<_> = r.clicks.iter().map(|click| click.0).collect();
        assert_eq!(starts, [(1.0 / tps) as usize], "{kind:?}");
    }
}

#[test]
fn the_host_reports_how_long_a_block_took() {
    let mut r = Renderer::new(Arc::new(Project::default()), bank(), 48000.0);
    // Half of the 10 ms the block plays for.
    r.took(0.005, 480);
    assert!((r.load.peak - 0.5).abs() < 1e-6 && r.load.average > 0.0 && r.load.average < 0.5 && r.load.block == 480);
    for _ in 0..200 {
        r.took(0.001, 480);
    }
    assert!((r.load.average - 0.1).abs() < 0.01, "the average settles: {}", r.load.average);
    assert!(r.load.peak > 0.2 && r.load.peak < 0.5, "the peak falls back slowly: {}", r.load.peak);
    // A clock that went wrong and an empty block are no load, never a NaN.
    r.took(f64::NAN, 0);
    r.took(f64::INFINITY, 0);
    assert!(r.load.average.is_finite() && r.load.peak.is_finite());
}

#[test]
fn a_render_made_a_slice_at_a_time_is_the_render_made_at_once() {
    let (project, bank) = tests_realtime::busy();
    let end = project.song_len();
    for span in [None, Some((end / 3, end))] {
        let whole = render_span(project.clone(), bank.clone(), 8000, PlayMode::Song, span, 0.3);
        let mut sliced = Offline::span(project.clone(), bank.clone(), 8000, PlayMode::Song, span, 0.3);
        let mut seen = 0;
        while sliced.step(1500) {
            assert!(sliced.rendered() >= seen && sliced.rendered() <= seen + 1500 + 1024, "a slice ends at the first block boundary past it");
            seen = sliced.rendered();
        }
        let sliced = sliced.finish();
        assert!(whole.0.frames() > 0 && sliced.0.channels == whole.0.channels && sliced.1 == whole.1);
    }
    let whole = render_offline(project.clone(), bank.clone(), 8000, PlayMode::Pattern(0), 0.3);
    let mut sliced = Offline::whole(project, bank, 8000, PlayMode::Pattern(0), 0.3);
    while sliced.step(1) {}
    assert!(sliced.finish().0.channels == whole.channels);
}

#[test]
fn the_metronome_clicks_once_on_the_loop_point() {
    // Tempos and blocks whose last block before the loop point runs a little past it.
    for (bpm, rate, block) in [(120.0, 44100.0, 512), (130.0, 44100.0, 512), (97.0, 48000.0, 256)] {
        let p = Project { tempo: bpm, ..Project::default() };
        let mut r = Renderer::new(Arc::new(p), bank(), rate);
        r.metronome = true;
        r.play();
        let (project, tps) = (r.project.clone(), r.ticks_per_sample(bpm));
        let (mut starts, mut played) = (Vec::new(), 0);
        // Eight seconds: the one-bar pattern goes round three times or more.
        while played < rate as usize * 8 {
            r.clicks.clear();
            r.advance(&project.channels, block, tps);
            starts.extend(r.clicks.iter().map(|c| c.0 + played));
            played += block;
        }
        let doubled: Vec<_> = starts.windows(2).filter(|w| w[1].abs_diff(w[0]) < 8).collect();
        assert!(doubled.is_empty(), "{bpm} bpm, {block}-frame blocks: clicks on top of each other at {doubled:?}");
        let beats = (played as f64 / f64::from(rate) * f64::from(bpm) / 60.0).ceil() as usize;
        assert_eq!(starts.len(), beats, "{bpm} bpm: one click a beat");
    }
}

#[test]
fn the_metronome_clicks_once_on_a_recording_marker_on_a_downbeat() {
    // A Start recording marker on the second bar's downbeat of a two-bar song loop.
    let marker = loopcraft_project::Marker { tick: 4 * PPQ, kind: MarkerKind::Record, ..Default::default() };
    let p = Arc::new(Project { tempo: 130.0, markers: vec![marker], ..Project::default() });
    let mut r = Renderer::new(p.clone(), bank(), 44100.0);
    r.mode = PlayMode::Song;
    r.loop_range = Some((0.0, f64::from(8 * PPQ)));
    r.metronome = true;
    r.play();
    let tps = r.ticks_per_sample(p.tempo);
    let (mut starts, mut played, mut recorded) = (Vec::new(), 0, false);
    while played < 44100 * 8 {
        r.clicks.clear();
        r.advance(&p.channels, 512, tps);
        recorded |= r.take_record();
        starts.extend(r.clicks.iter().map(|c| (c.0 + played, c.2 > 1000.0)));
        played += 512;
    }
    assert!(recorded, "the marker starts recording");
    let beats = (played as f64 / 44100.0 * 130.0 / 60.0).ceil() as usize;
    assert_eq!(starts.len(), beats, "one click a beat: {starts:?}");
    let beat = 44100.0 * 60.0 / 130.0;
    assert!(starts.iter().enumerate().all(|(i, c)| c.0.abs_diff((i as f64 * beat) as usize) < 2), "on the beats: {starts:?}");
    assert!(starts.iter().enumerate().all(|(i, c)| c.1 == (i % 4 == 0)), "the bar accented: {starts:?}");
}
