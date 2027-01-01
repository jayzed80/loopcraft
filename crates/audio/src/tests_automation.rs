//! Automation depth on the render path: shaped curves, the clip LFO and the newer targets are
//! heard, read the same on every render, and written in place without an allocation.

use super::*;
use loopcraft_project::{
    AutoPoint, AutomationClip, Channel, ChannelSettings, Clip, CurveMode, EffectSlot, Lfo, LfoShape, Note, Plugin, PluginKind, STEP, Send, sampler,
};

const SR: u32 = 24000;

fn clip(track: usize, start: u32, len: u32, source: ClipSource) -> Clip {
    Clip { track, start, len, offset: 0, source, muted: false, group: 0, audio: Default::default() }
}

fn shaped(mode: CurveMode, tension: f32, from: f32, to: f32) -> Vec<AutoPoint> {
    vec![AutoPoint { tick: 0, value: from, tension, mode, steps: 3, ..AutoPoint::default() }, AutoPoint::at(384, to)]
}

#[test]
fn reversed_hold_times_the_whole_interval_at_its_held_tempo() {
    let mut p = Project::default();
    let points = vec![AutoPoint { mode: CurveMode::ReversedHold, ..AutoPoint::at(100, 170.0 / 512.0) }, AutoPoint::at(112, 50.0 / 512.0)];
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    let mut placed = clip(0, 0, 12, ClipSource::Automation { index: 0 });
    placed.offset = 100;
    p.clips.push(placed);
    let map = TempoMap::of(&p);
    for tick in [0.5, 6.0, 12.0] {
        let expected = tick / f64::from(PPQ);
        assert!((song_secs(&p, tick) - expected).abs() < 1e-9);
        assert!((map.secs(&p, tick) - expected).abs() < 1e-9);
    }
}

#[test]
fn reversed_steps_play_the_tempo_following_each_jump() {
    for (mode, expected) in [(CurveMode::ReversedPulse, [180.0, 60.0, 180.0, 60.0]), (CurveMode::ReversedStairs, [120.0, 120.0, 60.0, 60.0])] {
        let mut p = Project::default();
        let points = vec![AutoPoint { mode, steps: 2, ..AutoPoint::at(0, 170.0 / 512.0) }, AutoPoint::at(24, 50.0 / 512.0)];
        p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
        p.clips.push(clip(0, 0, 24, ClipSource::Automation { index: 0 }));
        let map = TempoMap::of(&p);
        let first_tick = 60.0 / (f64::from(expected[0]) * f64::from(PPQ));
        assert!((song_secs(&p, 1.0) - first_tick).abs() < 1e-9);
        assert!((map.secs(&p, 1.0) - first_tick).abs() < 1e-9);
        let duration: f64 = expected.iter().map(|&bpm| 6.0 * 60.0 / (f64::from(bpm) * f64::from(PPQ))).sum();
        assert!((song_secs(&p, 24.0) - duration).abs() < 1e-9);
        assert!((map.secs(&p, 24.0) - duration).abs() < 1e-9);
        let mut renderer = looping(Arc::new(p));
        for (tick, bpm) in [0.0, 6.0, 12.0, 18.0].into_iter().zip(expected) {
            renderer.pos = tick;
            assert_eq!(renderer.block_tempo(), bpm);
        }
    }
}

#[test]
fn pulse_span_renders_each_note_at_its_song_time() {
    let mut p = Project::default();
    let points = vec![AutoPoint { mode: CurveMode::ReversedPulse, steps: 2, ..AutoPoint::at(0, 170.0 / 512.0) }, AutoPoint::at(24, 50.0 / 512.0)];
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    p.clips.push(clip(0, 0, 24, ClipSource::Automation { index: 0 }));
    p.clips.push(clip(1, 0, 24, ClipSource::Pattern { index: 0 }));
    for (tick, frame) in [(0, 0), (6, 1000), (12, 4000), (18, 5000)] {
        p.patterns[0].notes.insert(p.channels[0].id, vec![Note { start: tick, ..Note::default() }]);
        let (audio, body) = render_span(Arc::new(p.clone()), Arc::new(SampleBank::new()), 48000, PlayMode::Song, Some((0, 24)), 0.0);
        assert_eq!(body, 8000);
        let onset = audio.channels[0].iter().position(|s| s.abs() > 1e-6).unwrap();
        assert!((frame..=frame + 2).contains(&onset), "tick {tick} sounds at frame {onset}");
    }
}

#[test]
fn fractional_steps_and_placement_ends_follow_the_song_clock() {
    for (mode, steps, tension, point, placement, note) in
        [(CurveMode::ReversedPulse, 64, 0.0, 1, 1, 1), (CurveMode::ReversedPulse, 4, -0.4, 25, 25, 17), (CurveMode::ReversedHold, 0, 0.0, 24, 96, 97)]
    {
        let mut p = Project::default();
        let end = placement + 2;
        let levels = if mode.held() { (1.0, 50.0 / 512.0) } else { (1.0, 0.0) };
        let points = vec![AutoPoint { mode, steps, tension, ..AutoPoint::at(0, levels.0) }, AutoPoint::at(point, levels.1)];
        p.automation.push(AutomationClip { target: Target::Tempo, points, ..Default::default() });
        p.clips.push(clip(0, 0, placement, ClipSource::Automation { index: 0 }));
        p.clips.push(clip(1, 0, end, ClipSource::Pattern { index: 0 }));
        p.patterns[0].notes.insert(p.channels[0].id, vec![Note { start: note, ..Note::default() }]);
        let expected = |tick| (48000.0 * song_secs(&p, f64::from(tick))).round() as usize;
        let (duration, onset) = (expected(end), expected(note));
        let (audio, body) = render_span(Arc::new(p), Arc::new(SampleBank::new()), 48000, PlayMode::Song, Some((0, end)), 0.0);
        assert!(body.abs_diff(duration) <= 1, "{mode:?}: body {body}, expected {duration}");
        let first = audio.channels[0].iter().position(|s| s.abs() > 1e-6).unwrap();
        assert!(first.abs_diff(onset) <= 2, "{mode:?}: onset {first}, expected {onset}");
    }
}

/// Renders a note at `note` and the span to `end` at 48 kHz, and checks both against the song clock.
fn renders_on_the_song_clock(mut p: Project, note: u32, end: u32) {
    p.clips.push(clip(1, 0, end, ClipSource::Pattern { index: 0 }));
    p.patterns[0].notes.insert(p.channels[0].id, vec![Note { start: note, ..Note::default() }]);
    let expected = |tick| (48000.0 * song_secs(&p, f64::from(tick))).round() as usize;
    let (duration, onset) = (expected(end), expected(note));
    let (audio, body) = render_span(Arc::new(p), Arc::new(SampleBank::new()), 48000, PlayMode::Song, Some((0, end)), 0.0);
    assert!(body.abs_diff(duration) <= 1, "body {body}, expected {duration}");
    let first = audio.channels[0].iter().position(|s| s.abs() > 1e-6).unwrap();
    assert!(first.abs_diff(onset) <= 2, "onset {first}, expected {onset}");
}

#[test]
fn a_trimmed_placement_plays_the_new_tempo_from_a_fractional_step() {
    // 1.0 and 0.0 are 522 and 10 BPM; at 100 and 10 BPM the first step lands on frame 50 at 48 kHz.
    for (offset, high) in [(96, 1.0), (192, 90.0 / 512.0)] {
        let mut p = Project::default();
        let points = vec![AutoPoint { mode: CurveMode::ReversedPulse, steps: 3, ..AutoPoint::at(offset, high) }, AutoPoint::at(offset + 1, 0.0)];
        p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
        let mut placed = clip(0, 0, 1, ClipSource::Automation { index: 0 });
        placed.offset = offset;
        p.clips.push(placed);
        // Just past the transition at 5/6, the tempo is the one the curve names after it.
        let after = (5.0f64 / 6.0).next_up().next_up();
        assert_eq!(tempo_after(&p, after), tempo_after(&p, 0.9));
        renders_on_the_song_clock(p, 1, 3);
    }
}

#[test]
fn a_flipped_volume_hold_plays_its_held_level_from_the_first_tick() {
    let render = |mode| {
        let mut p = Project::default();
        let target = Target::ChannelVolume { channel: p.channels[0].id };
        let points = vec![AutoPoint { mode, ..AutoPoint::at(0, 1.0) }, AutoPoint::at(96, 0.0)];
        p.automation.push(AutomationClip { target, points, ..AutomationClip::default() });
        p.clips.push(clip(0, 0, 96, ClipSource::Automation { index: 0 }));
        p.clips.push(clip(1, 0, 96, ClipSource::Pattern { index: 0 }));
        p.patterns[0].notes.insert(p.channels[0].id, vec![Note { start: 1, ..Note::default() }]);
        let (audio, _) = render_span(Arc::new(p), Arc::new(SampleBank::new()), 48000, PlayMode::Song, Some((0, 48)), 0.0);
        audio.peak()
    };
    // The reflected hold is full only at tick 0 itself: the note after it is silent.
    assert!(render(CurveMode::Hold) > 0.05);
    assert_eq!(render(CurveMode::ReversedHold), 0.0);
}

#[test]
fn a_placement_switches_tempo_where_it_starts_before_its_first_point() {
    let mut p = Project { tempo: 130.0, ..Project::default() };
    let (sixty, fast) = (50.0 / 512.0, 170.0 / 512.0);
    let points = vec![AutoPoint { mode: CurveMode::ReversedHold, ..AutoPoint::at(24, sixty) }, AutoPoint::at(48, fast)];
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    p.clips.push(clip(0, 24, 48, ClipSource::Automation { index: 0 }));
    assert_eq!(tempo_after(&p, 24.0), 60.0);
    renders_on_the_song_clock(p, 25, 30);
}

#[test]
fn the_song_clock_lets_a_placement_take_over_the_step_added_after_a_final_jump() {
    let mut p = Project::default();
    for bpm in [60.0f32, 180.0] {
        p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, (bpm - 10.0) / 512.0)], ..AutomationClip::default() });
    }
    // Listed first, the 60 BPM clip still wins inside the added step of the later one (from 390).
    p.clips.push(clip(0, 396, 104, ClipSource::Automation { index: 0 }));
    let mut tailed = clip(1, 0, 408, ClipSource::Automation { index: 1 });
    tailed.audio.automation_tail = Some((384, 390));
    p.clips.push(tailed);
    for (tick, bpm) in [(392.0, 180.0), (396.0, 60.0), (400.0, 60.0)] {
        assert_eq!((tempo_after(&p, tick), tempo_at(&p, tick)), (bpm, bpm), "tick {tick}");
    }
    let expected = (396.0 / 180.0 + 14.0 / 60.0) * 60.0 / f64::from(PPQ);
    assert!((song_secs(&p, 410.0) - expected).abs() < 1e-9);
    assert!((TempoMap::of(&p).secs(&p, 410.0) - expected).abs() < 1e-9);
}

#[test]
fn a_tempo_synced_audio_clip_follows_a_stepped_tempo_within_a_knot() {
    // At 90 BPM stored, each twelve-tick knot takes the stored time: only its halves are warped.
    let points = vec![AutoPoint { mode: CurveMode::ReversedPulse, steps: 2, ..AutoPoint::at(0, 170.0 / 512.0) }, AutoPoint::at(24, 50.0 / 512.0)];
    for tempo in [120.0, 90.0] {
        let (p, bank, id, audio) = synced_clip(tempo, points.clone(), 16000);
        let made = stretch::Stretched::build(&p, &bank, &stretch::Stretched::default());
        for tick in [6.0, 12.0, 18.0, 24.0] {
            let (_, secs) = made.clip(id, &bank["tone"], &audio, tick).unwrap();
            assert!((secs - song_secs(&p, tick)).abs() < 1e-9, "{tempo} BPM, tick {tick}: {secs} against {}", song_secs(&p, tick));
        }
    }
}

/// A 120 BPM sampler clip of `frames` at 8 kHz, twice as long as the tempo clip of `points` it starts with.
fn synced_clip(tempo: f32, points: Vec<AutoPoint>, frames: usize) -> (Project, SampleBank, u32, Clip) {
    let len = points.last().map_or(0, |p| p.tick);
    let mut p = Project { tempo, ..Project::default() };
    let mut plugin = Plugin { sample: "tone".into(), ..Plugin::new(PluginKind::Sampler) };
    assert!(plugin.set(sampler::STRETCH, 1.0) && plugin.set(sampler::TEMPO, 120.0));
    let ch = p.add_channel(Channel { plugin, volume: 1.0, ..Channel::default() }).unwrap();
    let id = p.channels[ch].id;
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    p.clips.push(clip(1, 0, len, ClipSource::Automation { index: 0 }));
    let audio = clip(0, 0, 2 * len, ClipSource::Audio { channel: id });
    p.clips.push(audio.clone());
    let mut bank = SampleBank::new();
    bank.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; frames]] }));
    (p, bank, id, audio)
}

#[test]
fn a_dense_tempo_curve_keeps_clip_timing_bounded() {
    // A one-tick stretch of 64 pulses each: 128 tempo changes a tick.
    let points: Vec<_> = (0..=3072).map(|i| AutoPoint { mode: CurveMode::Pulse, steps: 64, ..AutoPoint::at(i, (i % 2) as f32) }).collect();
    // A short sample (some 19 ticks at 120 BPM) is timed only as far as it plays.
    let (p, bank, id, audio) = synced_clip(120.0, points.clone(), 800);
    let made = stretch::Stretched::build(&p, &bank, &stretch::Stretched::default());
    assert!(made.clip(id, &bank["tone"], &audio, 6.0).is_some());
    assert!(made.timing_entries() < 4000, "{} entries", made.timing_entries());
    // One playing to the end would pass the budget: it keeps the stored tempo's copy.
    let (p, bank, id, audio) = synced_clip(120.0, points, 160_000);
    let made = stretch::Stretched::build(&p, &bank, &stretch::Stretched::default());
    assert!(made.clip(id, &bank["tone"], &audio, 6.0).is_none());
}

#[test]
fn repeated_dense_pulses_keep_bounded_clock_data() {
    let mut p = Project::default();
    let points = (0..=128).map(|i| AutoPoint { mode: CurveMode::Pulse, steps: 64, ..AutoPoint::at(i * 256, (i % 2) as f32) }).collect();
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    let placed = clip(0, 0, 32768, ClipSource::Automation { index: 0 });
    p.clips.extend(std::iter::repeat_n(placed.clone(), 256));
    p.clips.push(Clip { start: 32768, muted: true, ..placed });
    let map = TempoMap::of(&p);
    assert!(map.0.len() <= MAX_TEMPO_STEPS);
    let pair = (2.0 / 10.0 + 2.0 / 522.0) * 60.0 / f64::from(PPQ);
    let beyond = map.secs(&p, 32768.0 + f64::from(PPQ)) - map.secs(&p, 32768.0);
    assert!((beyond - 60.0 / f64::from(p.tempo)).abs() < 1e-9);
    for tick in [2, 4, 16384, 32766, 32768] {
        let first_bpm = if tick / 256 % 2 == 0 { 10.0 } else { 522.0 };
        let first_half = f64::from(tick % 4) / first_bpm * 60.0 / f64::from(PPQ);
        assert!((map.secs(&p, f64::from(tick)) - (f64::from(tick / 4) * pair + first_half)).abs() < 1e-7);
    }
}

#[test]
fn consecutive_dense_pulses_reuse_the_curve_clock() {
    let mut p = Project::default();
    let points = (0..16_384).map(|i| AutoPoint { mode: CurveMode::Pulse, steps: 64, ..AutoPoint::at(i * 128, (i % 2) as f32) }).collect();
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..Default::default() });
    let length = 16_383 * 128;
    p.clips.extend((0..256).map(|i| clip(0, i * length, length, ClipSource::Automation { index: 0 })));
    let started = std::time::Instant::now();
    let map = TempoMap::of(&p);
    let end = 256.0 * f64::from(length);
    let expected = end * 0.5 * (1.0 / 10.0 + 1.0 / 522.0) * 60.0 / f64::from(PPQ);
    assert!((map.secs(&p, end) - expected).abs() < 1e-4);
    assert!(map.0.len() <= MAX_TEMPO_STEPS);
    assert!(started.elapsed().as_secs() < 30, "staging took {:?}", started.elapsed());
}

#[test]
fn trimmed_tempo_clip_times_a_fractional_stair_transition() {
    let mut p = Project::default();
    // In the reflected stretch, the jump occurs at 20 * (1 - sqrt(0.5)).
    let points =
        vec![AutoPoint { mode: CurveMode::ReversedStairs, tension: -0.25, steps: 2, ..AutoPoint::at(0, 170.0 / 512.0) }, AutoPoint::at(20, 50.0 / 512.0)];
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    let mut placed = clip(0, 8, 10, ClipSource::Automation { index: 0 });
    placed.offset = 3;
    p.clips.push(placed);
    let before_jump = 20.0 * (1.0 - 0.5_f64.sqrt()) - 3.0;
    let duration = (before_jump * 0.5 + (10.0 - before_jump)) / f64::from(PPQ);
    let expected = ticks_to_secs(&p, 8) + duration;
    assert!((song_secs(&p, 18.0) - expected).abs() < 1e-9);
    assert!((TempoMap::of(&p).secs(&p, 18.0) - expected).abs() < 1e-9);
}

/// Two bars of a kick and a bass line through a distortion that sends on to another mixer track,
/// with a clip for a bar from the second beat on each of the newer targets, every shape and two LFOs.
fn song() -> Project {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let kick = p.channels[0].id;
    p.patterns[0].notes.insert(kick, (0..8).map(|b| Note { start: b * 4 * STEP, ..Note::default() }).collect());
    let bass = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
    let bass = p.channels[bass].id;
    p.patterns[0].notes.insert(bass, (0..16).map(|b| Note { key: 48, start: b * 2 * STEP, len: STEP, ..Note::default() }).collect());
    p.mixer[2].effects = vec![EffectSlot { plugin: Plugin::new(PluginKind::Distortion), ..EffectSlot::default() }];
    p.mixer[2].sends = vec![Send { to: 3, level: 0.5, sidechain: false }];
    p.mixer[3].effects = vec![EffectSlot { plugin: Plugin::new(PluginKind::Delay), ..EffectSlot::default() }];
    p.clips.push(clip(0, 0, 768, ClipSource::Pattern { index: 0 }));
    let fine = ChannelSettings::FIELDS.iter().position(|f| f.desc.id == "fine").unwrap();
    let lfo = |shape, sync, multiply| Lfo { on: true, shape, sync, multiply, beats: 0.5, hz: 5.0, depth: 0.8, phase: 0.1 };
    let curves = [
        (Target::SendLevel { insert: 2, to: 3 }, shaped(CurveMode::Stairs, 0.3, 0.0, 1.0), Lfo::default()),
        (Target::EffectEnabled { insert: 2, slot: 0 }, shaped(CurveMode::Pulse, 0.0, 0.0, 1.0), Lfo::default()),
        (Target::ChannelPitch { channel: bass }, shaped(CurveMode::Smooth, -0.5, 0.5, 0.6), Lfo::default()),
        (Target::ChannelSetting { channel: bass, setting: fine }, shaped(CurveMode::HalfSine, 0.4, 0.2, 0.9), Lfo::default()),
        (Target::EffectMix { insert: 3, slot: 0 }, shaped(CurveMode::Hold, 0.0, 0.3, 1.0), Lfo::default()),
        (Target::ChannelVolume { channel: kick }, shaped(CurveMode::Single, 0.7, 0.9, 0.4), lfo(LfoShape::Random, true, true)),
        (Target::InsertPan { insert: 2 }, shaped(CurveMode::Single, 0.0, 0.5, 0.5), lfo(LfoShape::Sine, false, false)),
    ];
    for (index, (target, points, lfo)) in curves.into_iter().enumerate() {
        p.automation.push(AutomationClip { target, points, lfo, ..AutomationClip::default() });
        p.clips.push(clip(1 + index, 96, 384, ClipSource::Automation { index }));
    }
    p
}

fn looping(project: Arc<Project>) -> Renderer {
    let mut r = Renderer::new(project, Arc::new(SampleBank::new()), SR as f32);
    r.mode = PlayMode::Song;
    r.play();
    r
}

fn played(r: &mut Renderer, block: usize, blocks: usize) -> Vec<f32> {
    let mut buf = vec![0.0f32; block * 2];
    (0..blocks)
        .flat_map(|_| {
            r.render(&mut buf);
            buf.clone()
        })
        .collect()
}

#[test]
fn shapes_lfos_and_the_newer_targets_are_heard_the_same_on_every_render() {
    let project = Arc::new(song());
    let offline = |project: &Arc<Project>| render_offline(project.clone(), Arc::new(SampleBank::new()), SR, PlayMode::Song, 0.5);
    let out = offline(&project);
    assert!(out.peak() > 0.05 && out.channels.iter().flatten().all(|s| s.is_finite() && s.abs() <= 1.0));
    assert_eq!(fingerprint(&out), fingerprint(&offline(&project)), "the random LFO is no dice: a bounce is the same twice");
    // The live output is the bounce, block for block (the song is four seconds long).
    let live = played(&mut looping(project.clone()), 1024, 3 * SR as usize / 1024);
    let bounced: Vec<f32> = out.channels[0].iter().zip(&out.channels[1]).flat_map(|(l, r)| [*l, *r]).take(live.len()).collect();
    assert!(live == bounced, "what plays is what is bounced");
    // And each clip is heard: muting any one of them makes another song.
    for muted in 1..project.clips.len() {
        let mut without = (*project).clone();
        without.clips[muted].muted = true;
        assert_ne!(fingerprint(&offline(&Arc::new(without))), fingerprint(&out), "{:?}", project.automation[muted - 1].target);
    }
}

#[test]
fn a_switch_curve_is_the_switch_and_a_send_curve_the_send() {
    let level = |target: Target, value: f32| {
        let mut p = song();
        p.clips.truncate(1);
        p.automation = vec![AutomationClip { target, points: vec![AutoPoint::at(0, value)], ..AutomationClip::default() }];
        p.clips.push(clip(1, 0, 768, ClipSource::Automation { index: 0 }));
        p
    };
    // No tail: past the song's end the curve is over and the stored switch is back.
    let bounce = |p: Project| render_offline(Arc::new(p), Arc::new(SampleBank::new()), SR, PlayMode::Song, 0.0);
    // Held off, the effect is as good as switched off in the project; held on, as good as on.
    let switch = Target::EffectEnabled { insert: 2, slot: 0 };
    let stored = |enabled: bool| {
        let mut p = level(switch.clone(), 0.0);
        (p.mixer[2].effects[0].enabled, p.clips[1].muted) = (enabled, true);
        fingerprint(&bounce(p))
    };
    assert_eq!((fingerprint(&bounce(level(switch.clone(), 0.2))), fingerprint(&bounce(level(switch.clone(), 0.5)))), (stored(false), stored(true)));
    assert_ne!(stored(false), stored(true));
    // The send's curve is its level: the delay on the track it feeds is heard as far as the curve is up.
    let send = Target::SendLevel { insert: 2, to: 3 };
    let energy = |p: Project| bounce(p).channels.iter().flatten().map(|s| f64::from(*s).powi(2)).sum::<f64>();
    let (shut, half, open) = (energy(level(send.clone(), 0.0)), energy(level(send.clone(), 0.5)), energy(level(send, 1.0)));
    assert!(shut < half && half < open, "{shut} {half} {open}");
}

#[test]
fn a_slipped_clip_plays_its_curve_from_its_offset_and_another_from_its_own() {
    let mut p = Project::default();
    p.automation.push(AutomationClip {
        target: Target::InsertPan { insert: 1 },
        points: vec![AutoPoint::at(0, 0.0), AutoPoint::at(384, 1.0)],
        ..AutomationClip::default()
    });
    // The four-beat curve trimmed to two beats and slipped by one, then placed whole later on.
    p.clips.push(Clip { offset: 96, ..clip(0, 0, 192, ClipSource::Automation { index: 0 }) });
    p.clips.push(clip(1, 768, 384, ClipSource::Automation { index: 0 }));
    // Each value playing at `pos`, in hundredths.
    let at = |pos: f64| automation_at(&p, pos).map(|(_, value)| (value * 100.0).round() as i32).collect::<Vec<_>>();
    assert_eq!([at(0.0), at(96.0), at(192.0)], [vec![25], vec![50], vec![]], "beats two and three, under a clip that stays put");
    assert_eq!([at(768.0), at(864.0)], [vec![0], vec![25]], "the other clip plays the curve from its start");
}

#[test]
fn the_newer_targets_are_written_in_place_and_put_back() {
    let project = Arc::new(song());
    let mut live = realtime::Live::of(&project).unwrap();
    for pos in [0.0, 96.0, 200.0, 479.0, 480.0, 700.0, 300.0, 20.0] {
        let mut copy = (*project).clone();
        let playing = automation_at(&project, pos).map(|(target, value)| copy.apply_automation(target, value)).count();
        let inside = (96.0..480.0).contains(&pos);
        assert_eq!((playing, live.automate(&project, Some(pos), &[])), (if inside { 7 } else { 0 }, inside), "at {pos}");
        assert!(live.project.channels == copy.channels && live.project.mixer == copy.mixer && live.project.tempo == copy.tempo, "at {pos}");
        assert_eq!(inside, copy != *project, "at {pos}");
    }
}

#[test]
fn a_warm_renderer_plays_them_without_an_allocation() {
    for block in [64, 1024] {
        let mut r = looping(Arc::new(song()));
        played(&mut r, block, 8 * SR as usize / block);
        let warm = (r.load.allocations, r.held());
        let out = played(&mut r, block, 8 * SR as usize / block);
        assert!(out.iter().any(|s| s.abs() > 0.05));
        assert_eq!((r.load.allocations, r.held()), warm, "{block} frames a block");
    }
}
