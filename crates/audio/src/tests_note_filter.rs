//! A note's own filter cutoff and resonance: they move the filter of an instrument that has one,
//! as the note starts, and leave an instrument without a filter sounding as it did.

use super::*;
use loopcraft_project::{Channel, Clip, EffectSlot, Note, Plugin, PluginKind, sampler as sm};

const SR: u32 = 24000;

/// A beat of `kind` (its parameters `set`) playing one note with the filter shifts `cutoff` and `resonance`.
fn render(kind: PluginKind, set: &[(usize, f32)], cutoff: f32, resonance: f32) -> Vec<f32> {
    render_notes(kind, set, &[], vec![Note { key: 48, start: 0, len: 96, cutoff, resonance, ..Note::default() }])
}

/// `kind` (its parameters `set`, its channel's settings `settings`) playing `notes`, at 120 BPM.
fn render_notes(kind: PluginKind, set: &[(usize, f32)], settings: &[(&str, f32)], notes: Vec<Note>) -> Vec<f32> {
    let (p, bank) = project(kind, set, settings, notes);
    let out = render_offline(p, bank, SR, PlayMode::Song, 0.0).channels[0].clone();
    assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0), "{kind:?}");
    out
}

/// The project [`render_notes`] plays, and its samples.
fn project(kind: PluginKind, set: &[(usize, f32)], settings: &[(&str, f32)], notes: Vec<Note>) -> (Arc<Project>, Arc<SampleBank>) {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let mut plugin = Plugin::new(kind);
    plugin.sample = "noise".into();
    for (index, value) in set {
        plugin.set(*index, *value);
    }
    let mut channel = Channel { plugin, ..Channel::default() };
    for (id, value) in settings {
        assert!(channel.settings.set(id, *value), "{id}");
    }
    let ch = p.add_channel(channel).unwrap();
    let id = p.channels[ch].id;
    let len = notes.iter().map(|n| n.start + n.len).max().unwrap_or(96);
    p.patterns[0].notes.insert(id, notes);
    p.clips.push(Clip { track: 0, start: 0, len, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() });
    let mut bank = SampleBank::new();
    // A second of white noise for the sampler.
    let mut x = 1u32;
    let noise = (0..SR).map(|_| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    });
    bank.insert("noise".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![noise.collect()] }));
    (Arc::new(p), Arc::new(bank))
}

/// How much of the energy of the note's middle is in its sample-to-sample movement: its highs.
fn brightness(left: &[f32]) -> f32 {
    brightness_in(left, 0.125, 0.25)
}

/// [`brightness`] from `from` to `to` seconds.
fn brightness_in(left: &[f32], from: f32, to: f32) -> f32 {
    let part = &left[(from * SR as f32) as usize..(to * SR as f32) as usize];
    let moved: f32 = part.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
    moved / part.iter().map(|s| s * s).sum::<f32>().max(1e-9)
}

#[test]
fn a_lower_cutoff_takes_highs_off_every_instrument_with_a_filter() {
    let filtered: [(PluginKind, &[(usize, f32)]); 5] = [
        (PluginKind::TripleOsc, &[]),
        (PluginKind::SuperSaw, &[]),
        (PluginKind::Wavetable, &[]),
        (PluginKind::BassLine, &[]),
        (PluginKind::Sampler, &[(sm::FILTER, 1.0)]),
    ];
    for (kind, set) in filtered {
        let (bright, dull) = (brightness(&render(kind, set, 0.0, 0.0)), brightness(&render(kind, set, -0.5, 0.0)));
        assert!(dull > 0.0 && dull < 0.7 * bright, "{kind:?}: {dull} {bright}");
    }
}

#[test]
fn resonance_changes_the_sound_of_a_filtered_note() {
    let set = [(loopcraft_project::osc3::CUTOFF, 0.5)];
    assert_ne!(render(PluginKind::TripleOsc, &set, 0.0, 0.0), render(PluginKind::TripleOsc, &set, 0.0, 0.9));
}

#[test]
fn resonance_alone_engages_a_filter_left_all_the_way_open() {
    // Triple Osc and Wavetable start with their cutoff all the way up, where the filter is left out.
    for kind in [PluginKind::TripleOsc, PluginKind::Wavetable] {
        assert_ne!(render(kind, &[], 0.0, 0.0), render(kind, &[], 0.0, 0.9), "{kind:?}");
    }
}

#[test]
fn a_legato_note_brings_its_own_filter_when_it_takes_over() {
    // A dull note for two beats; a neutral one starts on the second beat, while it is held, and glides.
    let glide = [("mono", 1.0), ("porta", 50.0)];
    let first = Note { key: 48, start: 0, len: 192, cutoff: -0.6, ..Note::default() };
    let notes = |second: Note| vec![first.clone(), Note { key: 50, start: 96, len: 96, ..second }];
    let handed = render_notes(PluginKind::TripleOsc, &[], &glide, notes(Note::default()));
    let kept = render_notes(PluginKind::TripleOsc, &[], &glide, notes(Note { cutoff: -0.6, ..Note::default() }));
    let onset = SR as usize / 2;
    // (The second beat lands on its frame give or take the rounding of ticks to frames.)
    let differs = handed.iter().zip(&kept).position(|(a, b)| a != b);
    assert!(differs.is_some_and(|at| at.abs_diff(onset) <= 1), "the first note keeps its own filter until the second takes over: {differs:?}");
    let (before, after) = (brightness_in(&handed, 0.2, 0.45), brightness_in(&handed, 0.7, 0.95));
    assert!(after > 1.5 * before, "the second note opens the filter: {before} {after}");
    assert!(brightness_in(&kept, 0.7, 0.95) < 0.7 * after, "a second dull note keeps it shut");
}

#[test]
fn legato_notes_starting_in_one_block_each_take_over_the_filter_in_turn() {
    // At 24 kHz and 120 BPM a tick is 125 frames: ticks 99 and 103 both start in the offline
    // render's block from frame 12288 to 13312, before any of it is played.
    let glide = [("mono", 1.0), ("porta", 50.0)];
    let notes = |second: f32| {
        vec![
            Note { key: 48, start: 0, len: 240, cutoff: -0.6, ..Note::default() },
            Note { key: 50, start: 99, len: 141, cutoff: second, ..Note::default() },
            Note { key: 52, start: 103, len: 137, cutoff: -0.6, ..Note::default() },
        ]
    };
    let (open, dull) = (render_notes(PluginKind::TripleOsc, &[], &glide, notes(0.0)), render_notes(PluginKind::TripleOsc, &[], &glide, notes(-0.6)));
    // The second note's own filter is heard between its start and the third's.
    let (bright, shut) = (brightness_in(&open, 0.518, 0.535), brightness_in(&dull, 0.518, 0.535));
    assert!(bright > 1.3 * shut, "the second note opens the filter: {shut} {bright}");
    // And the third shuts it again.
    let (later, still) = (brightness_in(&open, 0.6, 0.9), brightness_in(&dull, 0.6, 0.9));
    assert!((later / still - 1.0).abs() < 0.1, "the third note brings its own filter: {later} {still}");
}

#[test]
fn every_echo_of_overlapping_legato_notes_brings_its_own_notes_filter() {
    // Two long notes a tick (125 frames) apart, nine echoes each two steps (6000 frames) apart:
    // 19 legato notes wait on the one voice before its first block is played. Each echo of
    // the second note takes over from the first's just before it.
    let glide = [("mono", 1.0), ("porta", 50.0), ("echoes", 9.0), ("echo_time", 6.0)];
    let notes = |second: f32| {
        vec![Note { key: 48, start: 0, len: 480, cutoff: -0.6, ..Note::default() }, Note { key: 50, start: 1, len: 480, cutoff: second, ..Note::default() }]
    };
    let (open, dull) = (render_notes(PluginKind::TripleOsc, &[], &glide, notes(0.0)), render_notes(PluginKind::TripleOsc, &[], &glide, notes(-0.6)));
    // After the second note's last two echoes (at 2.005 and 2.255 seconds) its own filter is heard.
    for (from, to) in [(2.03, 2.24), (2.28, 2.45)] {
        let (bright, shut) = (brightness_in(&open, from, to), brightness_in(&dull, from, to));
        assert!(bright > 1.3 * shut, "{from}s: the second note's echo opens the filter: {shut} {bright}");
    }
}

#[test]
fn every_filter_of_a_crowd_of_echoed_legato_notes_is_heard_and_nothing_is_allocated() {
    // 17 notes 11 ticks (1375 frames, 57 ms) apart, sixteen echoes each two beats (a second)
    // apart: 288 legato notes wait on the one voice. Every other note is open, the rest dull.
    let glide = [("mono", 1.0), ("porta", 5.0), ("echoes", 16.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let notes = |odd: f32| -> Vec<Note> {
        let crowd = (0..17).map(|i| Note { key: 48 + (i % 5) as u8, start: 11 * i, len: 192, cutoff: if i % 2 == 1 { odd } else { -0.6 }, ..Note::default() });
        // (A silent note at the end keeps the song going for all the echoes.)
        crowd.chain([Note { key: 48, start: 17 * 192, len: 1, muted: true, ..Note::default() }]).collect()
    };
    let (open, dull) = (render_notes(PluginKind::TripleOsc, &[], &glide, notes(0.0)), render_notes(PluginKind::TripleOsc, &[], &glide, notes(-0.6)));
    // The second half of each note's 57 ms, in the first, the middle and the last echo.
    for echo in [0, 8, 16] {
        for note in [1, 2, 9, 10, 15, 16] {
            let from = echo as f32 + note as f32 * 11.0 * 125.0 / SR as f32 + 0.03;
            let (heard, shut) = (brightness_in(&open, from, from + 0.025), brightness_in(&dull, from, from + 0.025));
            if note % 2 == 1 {
                assert!(heard > 1.3 * shut, "echo {echo}, note {note}: its own open filter: {shut} {heard}");
            } else {
                assert!((heard / shut - 1.0).abs() < 0.1, "echo {echo}, note {note}: its own dull filter: {shut} {heard}");
            }
        }
    }
    // Played live, block by block, none of it goes to the heap.
    let (p, bank) = project(PluginKind::TripleOsc, &[], &glide, notes(0.0));
    for block in [64, 1024] {
        let mut r = Renderer::new(p.clone(), bank.clone(), SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        let mut buf = vec![0.0f32; block * 2];
        for _ in 0..17 * SR as usize / block {
            r.render(&mut buf);
        }
        assert_eq!(r.load.allocations, 0, "{block} frames a block");
    }
}

#[test]
fn distant_echoes_of_many_channels_never_crowd_out_a_notes_filter() {
    // Fourteen mono channels of dull notes a tick apart, each echoed sixteen times two beats
    // apart: over 40,000 legato notes to come, more than all that can wait at once.
    // Thirteen are silent and go on to tick 190; on the one heard, whose notes stop at tick 150,
    // a last note starts at tick 170, between echoes.
    let glide = [("mono", 1.0), ("porta", 5.0), ("echoes", 16.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    // (Each is held through all its echoes, so every echo glides into the channel's one voice.)
    let notes = |end: u32| (0..end).map(|i| Note { key: 48 + (i % 5) as u8, start: i, len: 17 * 192, cutoff: -0.6, ..Note::default() });
    let crowd = || notes(190);
    // Layered or not: each channel may have a layer under it, a silent mono channel that echoes
    // all the notes of all of them as well (twice the notes waiting).
    let song = |last: f32, layered: bool| {
        let notes = notes(150).chain([
            Note { key: 60, start: 170, len: 17 * 192, cutoff: last, ..Note::default() },
            Note { key: 48, start: 600, len: 1, muted: true, ..Note::default() },
        ]);
        let (p, bank) = project(PluginKind::TripleOsc, &[], &glide, notes.collect());
        let mut p = (*p).clone();
        for _ in 0..13 {
            let mut silent = Channel { volume: 0.0, ..Channel::default() };
            silent.plugin = Plugin::new(PluginKind::TripleOsc);
            for (id, value) in glide {
                assert!(silent.settings.set(id, value));
            }
            let ch = p.add_channel(silent).unwrap();
            let id = p.channels[ch].id;
            p.patterns[0].notes.insert(id, crowd().collect());
        }
        if layered {
            let mut child = Channel { volume: 0.0, plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
            for (id, value) in glide {
                assert!(child.settings.set(id, value));
            }
            let child = p.add_channel(child).unwrap();
            let child = p.channels[child].id;
            for ch in p.channels.iter_mut().filter(|ch| ch.settings.mono()) {
                ch.settings.layer = vec![child];
            }
        }
        (Arc::new(p), bank)
    };
    for layered in [false, true] {
        let play = |last: f32| {
            let (p, bank) = song(last, layered);
            render_offline(p, bank, SR, PlayMode::Song, 0.0).channels[0].clone()
        };
        let (open, dull) = (play(0.0), play(-0.6));
        // The last note (from 0.885 s) and its first echo (from 1.885 s), each until the crowd's next echoes.
        for from in [0.9, 1.9] {
            let (heard, shut) = (brightness_in(&open, from, from + 0.09), brightness_in(&dull, from, from + 0.09));
            assert!(heard > 1.3 * shut, "layered {layered}, {from}s: the last note's open filter: {shut} {heard}");
        }
        // Played live, block by block, none of it goes to the heap.
        let (p, bank) = song(0.0, layered);
        let mut r = Renderer::new(p, bank, SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        let mut buf = vec![0.0f32; 256 * 2];
        for _ in 0..3 * SR as usize / 256 {
            r.render(&mut buf);
        }
        assert_eq!(r.load.allocations, 0, "layered {layered}");
    }
}

/// The left side of `p` played live from the start, `block` frames at a time, for `secs`
/// seconds; `midway` is done to the renderer after `at` seconds.
fn live(p: Arc<Project>, bank: Arc<SampleBank>, block: usize, secs: f32, (at, midway): (f32, &dyn Fn(&mut Renderer))) -> Vec<f32> {
    let mut r = Renderer::new(p, bank, SR as f32);
    r.mode = PlayMode::Song;
    r.play();
    let (mut buf, mut left) = (vec![0.0f32; block * 2], Vec::new());
    let mut done = false;
    while left.len() < (secs * SR as f32) as usize {
        if !done && left.len() >= (at * SR as f32) as usize {
            midway(&mut r);
            done = true;
        }
        r.render(&mut buf);
        left.extend(buf.iter().step_by(2));
    }
    left
}

/// The loudness of `left` from `from` to `to` seconds.
fn level(left: &[f32], from: f32, to: f32) -> f32 {
    let part = &left[(from * SR as f32) as usize..(to * SR as f32) as usize];
    (part.iter().map(|s| s * s).sum::<f32>() / part.len().max(1) as f32).sqrt()
}

#[test]
fn a_waiting_echo_and_a_new_note_in_one_block_go_in_the_order_they_sound() {
    // A long note whose echo (two beats on) waits; a short note glides in just before the echo
    // and ends before it, so the echo starts a note of its own. With 8192 frames a block the
    // short note (tick 170) and the echo (tick 192) fall in one block; with 64, in different ones.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let notes = vec![Note { key: 48, start: 0, len: 200, ..Note::default() }, Note { key: 55, start: 170, len: 10, ..Note::default() }];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, notes);
    let nothing: &dyn Fn(&mut Renderer) = &|_| {};
    let (one, apart) = (live(p.clone(), bank.clone(), 8192, 1.6, (0.0, nothing)), live(p, bank, 64, 1.6, (0.0, nothing)));
    // The echo starts at 1 s, a fresh note: as loud as the first from its start, in both.
    let held = level(&one, 0.2, 0.4);
    for out in [&one, &apart] {
        assert!(level(out, 1.0, 1.05) > 0.8 * held, "the echo sounds from its start: {} of {held}", level(out, 1.0, 1.05));
    }
    assert!((level(&one, 1.0, 1.1) / level(&apart, 1.0, 1.1) - 1.0).abs() < 0.05, "the block size changes nothing");
}

#[test]
fn a_full_queue_keeps_a_ninth_layered_destinations_notes_in_order_at_any_block_size() {
    // A parent's notes go to nine layered mono channels with portamento, the ninth heard: the long
    // note and the short one as in the test before, its echo at 1 s starting a fresh note. Twelve
    // silent mono channels play eight keys a tick from tick 145, each echoed sixteen times six
    // ticks apart: far more waits than there is room for as the short note comes. With 8192
    // frames a block the crowd, the short note and the echo fall in one block; with 64, apart.
    let (base, bank) = project(PluginKind::TripleOsc, &[], &[], Vec::new());
    let mut p = (*base).clone();
    p.patterns[0].notes.clear();
    let channel = |volume: f32, settings: &[(&str, f32)]| {
        let mut ch = Channel { volume, plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
        for (id, value) in settings {
            assert!(ch.settings.set(id, *value), "{id}");
        }
        ch
    };
    let crowd = [("mono", 1.0), ("porta", 5.0), ("echoes", 16.0), ("echo_time", 0.0), ("echo_feedback", 1.0)];
    let mut ids = Vec::new();
    for _ in 0..24 {
        let ch = p.add_channel(channel(0.0, &crowd)).unwrap();
        ids.push(p.channels[ch].id);
    }
    let heard = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let layer: Vec<u32> = (0..9)
        .map(|i| {
            let ch = if i < 8 { channel(0.0, &[("mono", 1.0), ("porta", 5.0)]) } else { channel(1.0, &heard) };
            let ch = p.add_channel(ch).unwrap();
            p.channels[ch].id
        })
        .collect();
    let mut parent = channel(0.0, &[]);
    parent.settings.layer = layer;
    let parent = p.add_channel(parent).unwrap();
    let parent = p.channels[parent].id;
    let notes = vec![
        Note { key: 48, start: 0, len: 200, ..Note::default() },
        Note { key: 55, start: 170, len: 10, ..Note::default() },
        Note { key: 48, start: 600, len: 1, muted: true, ..Note::default() },
    ];
    p.patterns[0].notes.insert(parent, notes);
    if let Some(clip) = p.clips.last_mut() {
        clip.len = 601;
    }
    let alone = Arc::new(p.clone());
    for id in ids {
        let notes = (132..170).flat_map(|start| (0..8).map(move |k| Note { key: 40 + k, start, len: 400, ..Note::default() }));
        p.patterns[0].notes.insert(id, notes.collect());
    }
    let crowded = Arc::new(p);
    // Until the short note's own echo (at 1.885 s, past the room left), the heard channel plays as
    // it does without the crowd, at either size of block.
    let nothing: &dyn Fn(&mut Renderer) = &|_| {};
    for block in [8192, 64] {
        let (heard, clear) = (live(crowded.clone(), bank.clone(), block, 1.6, (0.0, nothing)), live(alone.clone(), bank.clone(), block, 1.6, (0.0, nothing)));
        let off = heard.iter().zip(&clear).position(|(a, b)| (a - b).abs() > 1e-4);
        assert!(off.is_none(), "{block} frames a block: the crowd changes the heard notes from {:?} s", off.map(|at| at as f32 / SR as f32));
        // (There the short note takes over the long one and ends at 0.94 s, and the echo starts afresh.)
        let held = level(&clear, 0.2, 0.4);
        assert!(level(&clear, 0.96, 0.99) < 0.5 * held && level(&clear, 1.0, 1.05) > 0.8 * held, "{block}: the short note ends before the echo");
    }
}

#[test]
fn a_waiting_echo_is_held_for_its_ticks_at_the_tempo_it_starts_at() {
    // A beat-long note at 120 BPM echoed two beats on, at 1 s; half a second in the tempo halves,
    // so the echo is held a second, not the half second a beat was as the note started.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let notes = vec![Note { key: 48, start: 0, len: 96, ..Note::default() }, Note { key: 48, start: 600, len: 1, muted: true, ..Note::default() }];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, notes);
    let slower = Arc::new(Project { tempo: 60.0, ..(*p).clone() });
    let slow = move |r: &mut Renderer| r.set_project(slower.clone());
    let out = live(p, bank, 256, 2.4, (0.6, &slow));
    let first = level(&out, 0.1, 0.4);
    assert!(level(&out, 1.6, 1.9) > 0.5 * first, "the echo is still held: {} of {first}", level(&out, 1.6, 1.9));
    assert!(level(&out, 2.1, 2.4) < 0.05 * first, "and ends a beat on: {}", level(&out, 2.1, 2.4));
}

#[test]
fn an_echo_in_the_tail_is_held_for_its_ticks_at_the_tempo_the_song_ended_at() {
    // The same beat-long note, the song ending with it: the tempo halves at 0.3 s and the song
    // ends at 0.7 s, before its echo at 1 s, which is held a beat at the tempo the song ended at.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, vec![Note { key: 48, start: 0, len: 96, ..Note::default() }]);
    let slower = Arc::new(Project { tempo: 60.0, ..(*p).clone() });
    let slow = move |r: &mut Renderer| {
        r.set_project(slower.clone());
        r.looping = false;
    };
    let out = live(p, bank, 256, 2.4, (0.3, &slow));
    let first = level(&out, 0.1, 0.3);
    assert!(level(&out, 0.85, 0.98) < 0.05 * first, "the song has ended: {}", level(&out, 0.85, 0.98));
    assert!(level(&out, 1.6, 1.9) > 0.5 * first, "the echo is still held: {} of {first}", level(&out, 1.6, 1.9));
    assert!(level(&out, 2.1, 2.4) < 0.05 * first, "and ends a beat on: {}", level(&out, 2.1, 2.4));
}

#[test]
fn an_echo_in_the_tail_keeps_the_tempo_of_a_clip_that_ends_with_the_song() {
    // The beat-long note at 58.59375 BPM (a tick is 256 frames to the bit), set by a tempo clip
    // over the song (the stored tempo is 120): the song ends after 1.024 s, on the edge of a
    // 256-frame block, and the clip with it. Its echo at 2.048 s is held a beat at the clip's
    // tempo (to 3.072 s), not at the stored tempo past the clip's end (to 2.56 s).
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, vec![Note { key: 48, start: 0, len: 96, ..Note::default() }]);
    let mut p = (*p).clone();
    let (low, high) = loopcraft_project::TEMPO_RANGE;
    let points = vec![loopcraft_project::AutoPoint::at(0, (58.59375 - low) / (high - low))];
    p.automation.push(loopcraft_project::AutomationClip { target: Target::Tempo, points, ..Default::default() });
    let index = p.automation.len() - 1;
    p.clips.push(Clip { track: 1, start: 0, len: 96, offset: 0, source: ClipSource::Automation { index }, muted: false, group: 0, audio: Default::default() });
    let once = |r: &mut Renderer| r.looping = false;
    let out = live(Arc::new(p), bank, 256, 3.4, (0.0, &once));
    let first = level(&out, 0.1, 0.4);
    assert!(level(&out, 1.3, 1.9) < 0.05 * first, "the song has ended: {}", level(&out, 1.3, 1.9));
    assert!(level(&out, 2.6, 2.9) > 0.5 * first, "the echo is still held: {} of {first}", level(&out, 2.6, 2.9));
    assert!(level(&out, 3.2, 3.4) < 0.05 * first, "and ends a beat on: {}", level(&out, 3.2, 3.4));
}

#[test]
fn an_export_rings_on_through_a_silent_gap_to_a_waiting_echo() {
    // A short note that ends the song, echoed two beats on (at 1 s): the export's tail goes on
    // through the silence between them and has the echo.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, vec![Note { key: 48, start: 0, len: 24, ..Note::default() }]);
    let out = render_offline(p, bank, SR, PlayMode::Song, 3.0).channels[0].clone();
    assert!(out.len() > (1.1 * SR as f32) as usize, "the export stops at {} s", out.len() as f32 / SR as f32);
    let first = level(&out, 0.02, 0.1);
    assert!(level(&out, 0.5, 0.95) < 0.05 * first, "a silent gap: {}", level(&out, 0.5, 0.95));
    assert!(level(&out, 1.02, 1.1) > 0.5 * first, "the echo is heard: {} of {first}", level(&out, 1.02, 1.1));
}

#[test]
fn a_released_gate_clip_lets_go_of_the_echoes_still_waiting_for_its_lane() {
    use loopcraft_project::envelope_controller as ev;
    use loopcraft_project::perform::{LaunchMode, Quantize};
    // A short note on a mono channel with portamento, echoed two beats on (at 1 s), launched as a
    // gate clip with an Envelope Controller that follows every note: the clip is let go at a
    // quarter of a second, and neither the echo nor the controller comes back at 1 s.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, vec![Note { key: 48, start: 0, len: 24, ..Note::default() }]);
    let mut p = (*p).clone();
    let mut envelope = Plugin::new(PluginKind::EnvelopeController);
    for (param, value) in [(ev::ATTACK, 1.0), (ev::DECAY, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0)] {
        envelope.set(param, value);
    }
    p.mixer[3].effects = vec![EffectSlot { plugin: envelope, ..EffectSlot::default() }];
    let clip = p.clips.len() - 1;
    p.clips[clip].len = 4 * PPQ;
    let mut r = Renderer::new(Arc::new(p), bank, SR as f32);
    let level = |r: &Renderer| r.fx.get(3).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN);
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    assert!(r.launch(0, Some(clip), LaunchMode::Gate, Quantize::None).is_some());
    r.play();
    let mut out = vec![0.0f32; 2 * 256];
    let mut heard = 0.0f32;
    for block in 0..(1.4 * SR as f32) as usize / 256 {
        if block == (0.25 * SR as f32) as usize / 256 {
            r.release(0, clip);
        }
        r.render(&mut out);
        let at = (block * 256) as f32 / SR as f32;
        if at < 0.1 {
            heard = heard.max(level(&r));
        }
        if at > 0.5 {
            assert!(level(&r) < 0.05, "at {at} s the controller is at {}", level(&r));
            assert!(out.iter().all(|s| s.abs() < 1e-3), "at {at} s the echo sounds");
        }
    }
    assert!(heard > 0.5, "the note opened the controller: {heard}");
}

#[test]
fn lanes_stopped_at_once_let_go_of_the_echoes_still_waiting_for_them() {
    use loopcraft_project::perform::{LaunchMode, Quantize};
    // A short note echoed two beats on (at 1 s), in a looping clip: every lane is stopped at a
    // quarter of a second (as at a switch of arrangement in a take), and the echo never comes.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, vec![Note { key: 48, start: 0, len: 24, ..Note::default() }]);
    let mut p = (*p).clone();
    let clip = p.clips.len() - 1;
    p.clips[clip].len = 4 * PPQ;
    let mut r = Renderer::new(Arc::new(p), bank, SR as f32);
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    assert!(r.launch(0, Some(clip), LaunchMode::Loop, Quantize::None).is_some());
    r.play();
    let mut out = vec![0.0f32; 2 * 256];
    let mut heard = 0.0f32;
    for block in 0..(1.4 * SR as f32) as usize / 256 {
        if block == (0.25 * SR as f32) as usize / 256 {
            r.stop_lanes_now();
        }
        r.render(&mut out);
        let at = (block * 256) as f32 / SR as f32;
        if at < 0.1 {
            heard = heard.max(out.iter().fold(0.0f32, |m, s| m.max(s.abs())));
        }
        if at > 0.5 {
            assert!(out.iter().all(|s| s.abs() < 1e-3), "at {at} s the echo sounds");
        }
    }
    assert!(heard > 0.05, "the note was heard: {heard}");
}

#[test]
fn a_waiting_echo_follows_its_channel_when_the_rack_is_reordered() {
    // A note whose echo is two beats on; half a beat in, the channel swaps places with a silent
    // one, which holds a long note of its own all the while.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_feedback", 1.0)];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, vec![Note { key: 48, start: 0, len: 100, ..Note::default() }]);
    let mut p = (*p).clone();
    let other = p.add_channel(Channel { volume: 0.0, plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() }).unwrap();
    let other = p.channels[other].id;
    p.patterns[0].notes.insert(other, vec![Note { key: 60, start: 0, len: 400, ..Note::default() }]);
    let mut moved = p.clone();
    let n = moved.channels.len();
    moved.channels.swap(n - 2, n - 1);
    let mine = moved.channels[n - 1].id;
    let moved = Arc::new(moved);
    let swap = {
        let moved = moved.clone();
        move |r: &mut Renderer| r.set_project(moved.clone())
    };
    let out = live(Arc::new(p.clone()), bank.clone(), 256, 1.6, (0.25, &swap));
    assert!(level(&out, 1.05, 1.4) > 0.5 * level(&out, 0.1, 0.2), "the echo plays on its own channel: {}", level(&out, 1.05, 1.4));
    // Each sounding note is on its own channel: the echo a note of its own, the other's note untouched.
    let mut r = Renderer::new(Arc::new(p), bank, SR as f32);
    r.mode = PlayMode::Song;
    r.play();
    let mut buf = vec![0.0f32; 256 * 2];
    for block in 0..(1.1 * SR as f32) as usize / 256 {
        if block == (0.25 * SR as f32) as usize / 256 {
            r.set_project(moved.clone());
        }
        r.render(&mut buf);
    }
    let sounding: Vec<(u32, u8)> = r.voices.iter().filter(|v| v.held_at(0)).map(|v| (moved.channels[v.channel].id, v.key)).collect();
    assert!(sounding.contains(&(mine, 48)) && sounding.contains(&(other, 60)), "{sounding:?}");
    assert!(r.voices.iter().all(|v| moved.channels[v.channel].id == v.channel_id));
}

#[test]
fn a_waiting_echo_keeps_the_time_it_was_given_when_the_echo_time_changes() {
    // A short note echoed twice half a second apart; after the first echo the echo time doubles.
    let set = [("mono", 1.0), ("porta", 5.0), ("echoes", 2.0), ("echo_time", 8.0), ("echo_feedback", 1.0)];
    let notes = vec![Note { key: 48, start: 0, len: 24, ..Note::default() }, Note { key: 48, start: 600, len: 1, muted: true, ..Note::default() }];
    let (p, bank) = project(PluginKind::TripleOsc, &[], &set, notes);
    let mut longer = (*p).clone();
    if let Some(ch) = longer.channels.last_mut() {
        assert!(ch.settings.set("echo_time", 10.0));
    }
    let longer = Arc::new(longer);
    let change = move |r: &mut Renderer| r.set_project(longer.clone());
    let out = live(p, bank, 256, 2.3, (0.6, &change));
    let first = level(&out, 0.02, 0.1);
    for at in [0.5, 1.0] {
        assert!(level(&out, at + 0.02, at + 0.1) > 0.5 * first, "the echo at {at}s sounds: {}", level(&out, at + 0.02, at + 0.1));
    }
    assert!(level(&out, 1.5, 2.25) < 0.05 * first, "and nothing after it: {}", level(&out, 1.5, 2.25));
}

#[test]
fn a_full_waiting_list_lets_only_the_latest_go() {
    let event = Event { channel: 0, at: 0.0, key: 60, vel: 1.0, pan: 0.0, fine: 0.0, cutoff: 0.0, resonance: 0.0, release: 0.0, len: 1.0, porta: false };
    let w = |frame: u64| Waiting { frame, order: frame, channel: 1, event, tps: 1.0, played: None, seed: 0, lane: 0 };
    let (mut heap, mut cut) = (std::collections::BinaryHeap::with_capacity(8), None);
    for frame in (1..=8).map(|i| i * 10) {
        wait_for(&mut heap, &mut cut, 8, w(frame));
    }
    // Full: the latest makes way for an earlier one, and what comes after it is let go too.
    wait_for(&mut heap, &mut cut, 8, w(5));
    wait_for(&mut heap, &mut cut, 8, w(90));
    let frames = |heap: &std::collections::BinaryHeap<Waiting>| heap.clone().into_sorted_vec().iter().rev().map(|w| w.frame).collect::<Vec<_>>();
    assert_eq!(frames(&heap), [5, 10, 20, 30, 40, 50, 60, 70]);
    assert_eq!(heap.capacity(), 8, "nothing was allocated");
    // They come out earliest first.
    assert_eq!(heap.pop().map(|w| w.frame), Some(5));
}

#[test]
fn which_channels_notes_may_wait_goes_down_the_layers_as_far_as_notes_do() {
    // A chain of nine channels, each layered under the one before (and the last back under the
    // first); only the last is mono with portamento. A tenth layers two channels that share it.
    let mut channels: Vec<Channel> = (1..=10).map(|id| Channel { id, ..Channel::default() }).collect();
    for i in 0..9 {
        channels[i].settings.layer = vec![if i == 8 { 1 } else { i as u32 + 2 }];
    }
    assert!(channels[8].settings.set("mono", 1.0) && channels[8].settings.set("porta", 5.0));
    channels[9].settings.layer = vec![8, 8, 9];
    let mut out = Vec::with_capacity(16);
    deferring(&channels, &mut out);
    // Seven layers down at most, as far as a note's layers are played; the first is eight away.
    assert_eq!(out, [NEVER, 7, 6, 5, 4, 3, 2, 1, 0, 1]);
    assert_eq!(out.capacity(), 16, "nothing was allocated");
    // A muted channel is not played as a layer, so what lies under it is not reached through it.
    channels[7].muted = true;
    deferring(&channels, &mut out);
    assert_eq!(out, [NEVER, NEVER, NEVER, NEVER, NEVER, NEVER, NEVER, 1, 0, 1]);
    // With no channel that waits, none may.
    channels[8].settings.set("porta", 0.0);
    deferring(&channels, &mut out);
    assert!(out.iter().all(|d| *d == NEVER));
}

#[test]
fn a_full_handoff_queue_lets_the_latest_go_for_an_earlier_one() {
    let h = |at: u64| Handoff { voice: 1, channel: 0, slide: 0, slide_lane: 0, at, shift: Some((0.0, 0.0)), glide: None, note: None };
    let mut queue = Vec::with_capacity(2);
    for at in [30, 10] {
        queue_handoff(&mut queue, 2, h(at));
    }
    queue_handoff(&mut queue, 2, h(20));
    assert_eq!(queue.iter().map(|h| h.at).collect::<Vec<_>>(), [10, 20], "the one due last made way");
    queue_handoff(&mut queue, 2, h(40));
    assert_eq!(queue.iter().map(|h| h.at).collect::<Vec<_>>(), [10, 20], "a later one waits its turn elsewhere or not at all");
}

#[test]
fn each_tone_of_an_arpeggiated_chord_plays_with_its_own_notes_filter() {
    // A two-note chord arpeggiated a tone every four steps (half a second): the low tone first.
    let arp = [("arp", 1.0), ("arp_rate", 8.0)];
    let chord =
        |high: f32| vec![Note { key: 48, start: 0, len: 192, ..Note::default() }, Note { key: 55, start: 0, len: 192, cutoff: high, ..Note::default() }];
    let (open, dull) = (render_notes(PluginKind::TripleOsc, &[], &arp, chord(0.0)), render_notes(PluginKind::TripleOsc, &[], &arp, chord(-0.6)));
    assert_eq!(open[..SR as usize / 2], dull[..SR as usize / 2], "the low tone keeps its own filter");
    let (bright, shut) = (brightness_in(&open, 0.6, 0.85), brightness_in(&dull, 0.6, 0.85));
    assert!(shut > 0.0 && shut < 0.7 * bright, "the high tone plays with its note's lower cutoff: {shut} {bright}");
}

#[test]
fn instruments_without_a_filter_ignore_the_notes_filter() {
    for kind in [PluginKind::Fm, PluginKind::Pluck, PluginKind::DrumSynth] {
        assert_eq!(render(kind, &[], 0.0, 0.0), render(kind, &[], -1.0, 1.0), "{kind:?}");
    }
}
