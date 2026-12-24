//! The renderer takes any project there can be in memory, not only what a loader repaired or a
//! command made: every number in it may be NaN, infinite or absurd, every index may point at
//! nothing, sends and layers may run in circles. Whatever it is given, it renders, and what it
//! renders is finite and inside full scale. (The engine's `fuzz` test damages files and runs
//! random commands; this one poisons the project's fields directly, which no file can: JSON has
//! no NaN.)

use std::collections::BTreeMap;

use loopcraft_project::{
    AudioProps, AutoPoint, AutomationClip, ChannelSettings, Clip, ControllerLink, CurveMode, EffectSlot, Lfo, LfoShape, Note, Plugin, PluginKind, Send,
};

use super::*;

/// One of everything: each instrument with notes, each effect, sends (one a sidechain, one back
/// into its own source), layers in a circle, clips of each kind (some of nothing the project
/// has), and automation of every kind of target under every curve shape and LFO.
fn everything() -> (Project, Arc<SampleBank>) {
    let mut p = Project { tempo: 140.0, swing: 0.5, ..Project::default() };
    let mut bank = SampleBank::new();
    bank.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: 8000, channels: vec![(0..2000).map(|i| (i as f32 * 0.2).sin()).collect()] }));
    let (mut notes, mut effects) = (BTreeMap::new(), 0);
    for kind in PluginKind::ALL.iter().copied() {
        let mut plugin = Plugin::new(kind);
        if kind.is_generator() {
            plugin.sample = "tone".into();
            // (Of the Drum Pads only: the pad its note on key 67 strikes, and one more.)
            plugin.set_pad(7, "tone");
            plugin.set_pad(0, "tone");
            let at = p.add_channel(Channel { plugin, insert: 1 + p.channels.len() % 4, ..Channel::default() }).unwrap();
            notes.insert(p.channels[at].id, (0..4).map(|i| Note { start: i * 20, len: 30, key: 40 + 9 * i as u8, slide: i == 3, ..Note::default() }).collect());
        } else {
            p.mixer[effects % 5].effects.push(EffectSlot { plugin, smart_disable: effects % 2 == 0, ..EffectSlot::default() });
            effects += 1;
        }
    }
    let ids: Vec<u32> = p.channels.iter().map(|c| c.id).collect();
    for (i, channel) in p.channels.iter_mut().enumerate() {
        channel.settings.layer = vec![ids[(i + 1) % ids.len()], ids[i], 9999];
        for (id, value) in
            [("arp", (i % 5) as f32), ("echoes", 16.0), ("echo_time", 0.0), ("cut", 1.0), ("cut_by", 1.0), ("porta", 50.0), ("mono", (i % 2) as f32)]
        {
            channel.settings.set(id, value);
        }
    }
    p.patterns[0].notes = notes;
    p.mixer[1].sends =
        vec![Send { to: 2, level: 1.0, sidechain: false }, Send { to: 3, level: 1.0, sidechain: true }, Send { to: 1, level: 1.0, sidechain: false }];
    p.mixer[2].sends =
        vec![Send { to: 1, level: 1.0, sidechain: false }, Send { to: 999, level: 1.0, sidechain: false }, Send { to: 0, level: 1.0, sidechain: true }];
    p.mixer[0].sends = vec![Send { to: 1, level: 1.0, sidechain: false }];
    let targets = [
        Target::Tempo,
        Target::ChannelVolume { channel: ids[0] },
        Target::ChannelPan { channel: ids[1] },
        Target::ChannelPitch { channel: ids[2] },
        Target::ChannelParam { channel: ids[3], param: 0 },
        Target::ChannelSetting { channel: ids[0], setting: 2 },
        Target::InsertVolume { insert: 0 },
        Target::InsertPan { insert: 1 },
        Target::EffectMix { insert: 1, slot: 0 },
        Target::EffectEnabled { insert: 2, slot: 0 },
        Target::EffectParam { insert: 0, slot: 0, param: 0 },
        Target::SendLevel { insert: 1, to: 2 },
        Target::EffectParam { insert: 77, slot: 77, param: 77 },
        Target::ChannelVolume { channel: 4242 },
    ];
    for (i, target) in targets.into_iter().enumerate() {
        let point = |tick, value| AutoPoint {
            tick,
            value,
            tension: [-1.0, 0.0, 1.0][i % 3],
            mode: CurveMode::ALL[i % 6],
            steps: [0, 1, 255][i % 3],
            ..AutoPoint::default()
        };
        let lfo = Lfo { on: i % 4 != 0, shape: LfoShape::ALL[i % 5], sync: i % 2 == 0, beats: 0.03125, hz: 40.0, depth: 1.0, phase: 0.5, multiply: i % 3 == 0 };
        // (The points of one are out of order, and those of another share a tick.)
        let points = if i == 3 { vec![point(96, 1.0), point(0, 0.0)] } else { vec![point(0, 0.0), point(10, 1.0), point(10, 0.0), point(300, 1.0)] };
        p.automation.push(AutomationClip { target: target.clone(), points, lfo, ..AutomationClip::default() });
        p.clips.push(Clip {
            track: i,
            start: 0,
            len: 400,
            offset: i as u32,
            source: ClipSource::Automation { index: i },
            muted: false,
            group: 0,
            audio: AudioProps::default(),
        });
        p.controllers.push(ControllerLink { channel: 0, cc: i as u8, target, mapping: Default::default() });
    }
    let clip = |track, start, len, source| Clip {
        track,
        start,
        len,
        offset: 0,
        source,
        muted: false,
        group: 0,
        audio: AudioProps { gain: 6.0, fade_in: 10, fade_out: 10, reversed: track % 2 == 1, ..AudioProps::default() },
    };
    let sampler = p.channels.iter().find(|c| c.plugin.kind == PluginKind::Sampler).map_or(0, |c| c.id);
    p.clips.extend([
        clip(0, 0, 384, ClipSource::Pattern { index: 0 }),
        clip(0, 0, 384, ClipSource::Pattern { index: 0 }),
        clip(1, 5, 0, ClipSource::Pattern { index: 0 }),
        clip(2, 0, 384, ClipSource::Audio { channel: sampler }),
        clip(3, 7, 384, ClipSource::Audio { channel: sampler }),
        clip(9999, 0, 384, ClipSource::Pattern { index: 77 }),
        clip(4, 0, 384, ClipSource::Audio { channel: 4242 }),
        clip(5, 0, 384, ClipSource::Automation { index: 4242 }),
    ]);
    (p, Arc::new(bank))
}

/// Sets every float of the project that `which` picks to `value`: 0 the project's own, 1 the
/// channels', 2 the notes', 3 the mixer's, 4 the automation's, 5 the clips', else all of them.
fn poison(p: &mut Project, which: usize, value: f32) {
    let on = |group: usize| which == group || which > 5;
    if on(0) {
        (p.tempo, p.swing) = (value, value);
    }
    for channel in p.channels.iter_mut().filter(|_| on(1)) {
        (channel.volume, channel.pan, channel.pitch) = (value, value, value);
        channel.plugin.params.iter_mut().for_each(|param| *param = value);
        // (Not through `set`, which would clamp: a field is poisoned as memory can be.)
        let mut all = serde_free(&channel.settings, value);
        std::mem::swap(&mut channel.settings, &mut all);
    }
    for note in p.patterns.iter_mut().flat_map(|pattern| pattern.notes.values_mut()).flatten().filter(|_| on(2)) {
        (note.vel, note.pan, note.fine) = (value, value, value);
    }
    for insert in p.mixer.iter_mut().filter(|_| on(3)) {
        (insert.volume, insert.pan) = (value, value);
        insert.sends.iter_mut().for_each(|send| send.level = value);
        for slot in &mut insert.effects {
            slot.mix = value;
            slot.plugin.params.iter_mut().for_each(|param| *param = value);
        }
    }
    for clip in p.automation.iter_mut().filter(|_| on(4)) {
        clip.points.iter_mut().for_each(|point| (point.value, point.tension) = (value, value));
        (clip.lfo.beats, clip.lfo.hz, clip.lfo.depth, clip.lfo.phase) = (value, value, value, value);
    }
    for clip in p.clips.iter_mut().filter(|_| on(5)) {
        clip.audio.gain = value;
    }
}

/// `settings` with every number of it `value`, the layer kept.
fn serde_free(settings: &ChannelSettings, value: f32) -> ChannelSettings {
    ChannelSettings {
        max_voices: value,
        mono: value,
        porta: value,
        cut: value,
        cut_by: value,
        arp: value,
        arp_range: value,
        arp_rate: value,
        arp_gate: value,
        arp_repeat: value,
        echoes: value,
        echo_time: value,
        echo_feedback: value,
        echo_pitch: value,
        echo_pan: value,
        swing: value,
        offset: value,
        gate: value,
        coarse: value,
        fine: value,
        vel_amount: value,
        key_low: value,
        key_high: value,
        fixed_vel: value,
        bend_range: value,
        layer: settings.layer.clone(),
    }
}

/// Sets every tick, count and index of the project to `value`.
fn warp(p: &mut Project, value: u32) {
    let index = value as usize;
    (p.beats_per_bar, p.beat_unit) = (value, value);
    for pattern in &mut p.patterns {
        pattern.bars = value;
        for (i, note) in pattern.notes.values_mut().flatten().enumerate() {
            // (Every other note keeps its place, so that some still start inside what is rendered.)
            (note.start, note.len, note.key) = (if i % 2 == 0 { value } else { note.start }, value, value as u8);
        }
    }
    for channel in &mut p.channels {
        channel.insert = index;
    }
    for (i, clip) in p.clips.iter_mut().enumerate() {
        (clip.start, clip.len, clip.offset, clip.audio.fade_in, clip.audio.fade_out) = (if i % 2 == 0 { value } else { 0 }, value, value, value, value);
        clip.track = index;
    }
    for clip in &mut p.automation {
        clip.points.iter_mut().for_each(|point| (point.tick, point.steps) = (value, value as u8));
    }
    p.mixer.iter_mut().flat_map(|insert| &mut insert.sends).for_each(|send| send.to = index);
    p.markers.iter_mut().for_each(|marker| marker.tick = value);
}

/// Plays `project` from `at` in `mode` at `rate` and holds what comes out to finite and full scale.
fn safe(project: &Project, bank: &Arc<SampleBank>, mode: PlayMode, at: f64, rate: f32, what: &str) {
    let mut r = Renderer::new(Arc::new(project.clone()), bank.clone(), rate);
    r.mode = mode;
    r.metronome = true;
    r.seek(at);
    r.play();
    // A key held from outside the pattern too, on a channel that is there and on one that is not.
    r.note_on(0, 60, 1.0);
    r.note_on(999, 200, f32::NAN);
    let mut block = [0.0f32; 512];
    for n in 0..6 {
        r.render(&mut block);
        let bad = block.iter().find(|x| !x.is_finite() || x.abs() > 1.0);
        assert!(bad.is_none(), "{what}, {mode:?} from {at} at {rate} Hz, block {n}: the sample {bad:?}");
    }
    // What the meters and the scope show comes from the same numbers.
    let mut heard = Snapshot::default();
    r.snapshot(&mut heard);
    assert!(heard.peaks.iter().flatten().all(|peak| peak.is_finite()) && heard.tick.is_finite(), "{what}: the snapshot {:?} {}", heard.peaks, heard.tick);
}

const MODES: [(PlayMode, f64); 5] =
    [(PlayMode::Song, 0.0), (PlayMode::Pattern(0), 0.0), (PlayMode::Pattern(77), 0.0), (PlayMode::Song, 4e9), (PlayMode::Pattern(0), f64::MAX)];

#[test]
fn no_number_in_a_project_makes_the_renderer_panic_or_shout() {
    let (project, bank) = everything();
    for (mode, at) in MODES {
        safe(&project, &bank, mode, at, 8000.0, "as it is");
    }
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30, f32::MIN_POSITIVE, -0.0, 1e-30] {
        for which in 0..7 {
            let mut hostile = project.clone();
            poison(&mut hostile, which, value);
            for (mode, at) in MODES.into_iter().take(if which > 5 { 5 } else { 2 }) {
                safe(&hostile, &bank, mode, at, 8000.0, &format!("floats of group {which} set to {value}"));
            }
        }
    }
}

#[test]
fn no_tick_count_or_index_in_a_project_makes_the_renderer_panic_or_shout() {
    let (project, bank) = everything();
    for value in [0, 1, u32::MAX / 2, u32::MAX / 2 + 1, u32::MAX - 1, u32::MAX] {
        let mut hostile = project.clone();
        warp(&mut hostile, value);
        for (mode, at) in MODES {
            safe(&hostile, &bank, mode, at, 8000.0, &format!("ticks, counts and indexes set to {value}"));
        }
        // Both at once.
        poison(&mut hostile, 6, f32::NAN);
        safe(&hostile, &bank, PlayMode::Song, 0.0, 8000.0, &format!("everything set to {value} and NaN"));
    }
}

/// The Piano at both ends of every knob and with knobs no file can hold, from the lowest key to
/// the highest, struck softer than soft and harder than hard and bent as far as a voice goes:
/// finite and inside full scale. Every note after the first takes the partials the last one left.
#[test]
fn the_piano_stays_finite_and_bounded_at_every_extreme_and_reuses_its_voices() {
    let kind = PluginKind::Piano;
    let all = |pick: fn(&loopcraft_project::ParamDesc) -> f32| kind.params().iter().map(pick).collect::<Vec<_>>();
    let mut settings = vec![all(|d| d.default), all(|d| d.min), all(|d| d.max), vec![f32::NAN; 5], vec![f32::INFINITY; 5], vec![-1e30; 5]];
    for (i, d) in kind.params().iter().enumerate() {
        for end in [d.min, d.max] {
            let mut one = all(|d| d.default);
            one[i] = end;
            settings.push(one);
        }
    }
    let (bank, mut spare) = (SampleBank::new(), voice::Spare::new(4));
    for params in settings {
        let ch = Channel { plugin: Plugin { params: params.clone(), ..Plugin::new(kind) }, ..Channel::default() };
        for (key, sr, vel, bend) in
            [(0, 8000.0, 1.5, -48.0), (21, 44100.0, 0.0, 0.0), (60, 44100.0, f32::NAN, 12.0), (108, 48000.0, 1.0, 48.0), (127, 384_000.0, 0.01, 48.0)]
        {
            let mut v = voice::Voice::start(0, &ch, &bank, None, sr, key, vel, 0.0, 0, 3000.0, 0.0, &mut spare).unwrap();
            v.glide(100, bend, 500.0);
            let out: Vec<(f32, f32)> = std::iter::from_fn(|| v.next()).take(4000).collect();
            assert!(out.iter().all(|(l, r)| l.is_finite() && r.is_finite() && l.abs() <= 1.0 && r.abs() <= 1.0), "{params:?}: key {key} at {sr} Hz");
            v.reclaim(&mut spare);
        }
    }
    assert_eq!(spare.made, 1, "one set of partials, reused by every note after the first");
}

#[test]
fn no_sample_rate_or_position_makes_the_renderer_panic_or_shout() {
    let (project, bank) = everything();
    for rate in [f32::NAN, 0.0, -1.0, 1.0, f32::INFINITY, 1e30, 384_000.0] {
        for at in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e300] {
            safe(&project, &bank, PlayMode::Song, at, rate, "as it is");
        }
    }
    // A project with nothing in it at all.
    let empty = Project { channels: Vec::new(), patterns: Vec::new(), tracks: Vec::new(), mixer: Vec::new(), ..Project::default() };
    for (mode, at) in MODES {
        safe(&empty, &bank, mode, at, 8000.0, "empty");
    }
    assert!(song_secs(&empty, f64::NAN).is_finite() && song_secs(&project, f64::INFINITY) >= 0.0 && ticks_to_secs(&empty, u32::MAX).is_finite());
}
