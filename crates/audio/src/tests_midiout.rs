//! The MIDI output timed to the frame: what the renderer hands the output port, and at which
//! frame, for a song at a set tempo rendered in blocks of any size.

use super::*;
use loopcraft_project::{Channel, EffectSlot, Marker, Note, Plugin, maximizer};

const SR: u32 = 48_000;

/// A pattern at 120 BPM (250 frames a tick at 48 kHz): a note at tick 3 held a step (24 ticks),
/// and one at tick 97 held a tick. Played from the top with the notes and the sync switched on and
/// rendered `blocks` frames at a time, what goes out in the first `frames`, as (frame, message):
/// drained after each block, as an audio callback does. And the MIDI channel the notes go on.
fn sent(blocks: usize, frames: usize) -> (Vec<(usize, Vec<u8>)>, u8) {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let ch = p.add_channel(Channel::default()).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0]
        .notes
        .insert(id, vec![Note { key: 60, start: 3, len: 24, vel: 1.0, ..Note::default() }, Note { key: 64, start: 97, len: 1, vel: 0.5, ..Note::default() }]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.set_midi_out(true, true);
    r.play();
    let (mut out, mut done) = (Vec::new(), 0);
    let mut block = vec![0.0; blocks * 2];
    while done < frames {
        r.render(&mut block);
        r.drain_midi(|o| out.push((done + o.at as usize, o.message().to_vec())));
        done += blocks;
    }
    // Stopped between blocks: what sounds ends, and the devices stop, at the start of the next.
    r.stop();
    r.render(&mut block);
    r.drain_midi(|o| out.push((done + o.at as usize, o.message().to_vec())));
    (out, (ch % 16) as u8)
}

#[test]
fn notes_and_clock_go_out_at_their_frame_not_the_blocks() {
    let (out, ch) = sent(256, 30_000);
    // Each where the renderer starts and ends the note on its instrument: the frame the tick falls
    // in (a tick's float frame may land a hair before it, and the frame before is the one it starts in).
    let notes: Vec<_> = out.iter().filter(|(_, m)| m[0] & 0xE0 == 0x80).cloned().collect();
    let expected = [
        // Tick 3 is frame 750: inside the third block of 256, not at its start (512).
        (750, vec![0x90 | ch, 60, 127]),
        (750 + 24 * 250, vec![0x80 | ch, 60, 0]),
        (97 * 250, vec![0x90 | ch, 64, 64]),
        (98 * 250, vec![0x80 | ch, 64, 0]),
    ];
    assert_eq!(notes.len(), expected.len(), "{notes:?}");
    for ((at, message), (want, wanted)) in notes.iter().zip(&expected) {
        assert!(message == wanted && want - at <= 1, "{notes:?}");
    }
    // Start and the first clock with the song's first frame, then a clock every 4 ticks (1000 frames).
    assert_eq!(out[..2], [(0, vec![0xFA]), (0, vec![0xF8])]);
    let clocks: Vec<_> = out.iter().filter(|(at, m)| m[0] == 0xF8 && *at < 30_000).map(|(at, _)| *at).collect();
    assert_eq!(clocks, (0..30).map(|i| i * 1000).collect::<Vec<_>>());
    // Stopped: stop goes at the start of the next block, then the song position it goes back to.
    assert_eq!(out[out.len() - 2..], [(30_208, vec![0xFC]), (30_208, vec![0xF2, 0, 0])]);
    // In order, and the same frames whatever the block size.
    assert!(out.windows(2).all(|w| w[0].0 <= w[1].0));
    let (other, _) = sent(100, 30_000);
    let same = |list: &[(usize, Vec<u8>)]| list.iter().filter(|(at, m)| *at < 30_000 && m[0] != 0xFC).cloned().collect::<Vec<_>>();
    // (To the frame the renderer starts the note's own sound at, which may round either way.)
    let (out, other) = (same(&out), same(&other));
    assert_eq!(out.len(), other.len());
    assert!(out.iter().zip(&other).all(|(a, b)| a.1 == b.1 && a.0.abs_diff(b.0) <= 1), "{out:?}\n{other:?}");
}

/// What a pattern of `notes` on one channel (set up by `set`) sends in its first beat, in one
/// block, as (frame, message), and the MIDI channel.
fn beat(notes: Vec<Note>, set: impl Fn(&mut Channel)) -> (Vec<(u32, Vec<u8>)>, u8) {
    beat_with(SampleBank::new(), notes, set)
}

/// [`beat`], with the samples of `bank`.
fn beat_with(bank: SampleBank, notes: Vec<Note>, set: impl Fn(&mut Channel)) -> (Vec<(u32, Vec<u8>)>, u8) {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let mut channel = Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
    set(&mut channel);
    let ch = p.add_channel(channel).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].notes.insert(id, notes);
    let mut r = Renderer::new(Arc::new(p), Arc::new(bank), SR as f32);
    r.set_midi_out(true, false);
    r.play();
    r.render(&mut vec![0.0; 2 * 96 * 250]);
    let mut out = Vec::new();
    r.drain_midi(|o| out.push((o.at, o.message().to_vec())));
    (out, (ch % 16) as u8)
}

#[test]
fn a_key_struck_again_is_let_go_first_and_a_cut_note_ends_where_its_voice_does() {
    let note = |key, start, len| Note { key, start, len, vel: 1.0, ..Note::default() };
    let (out, ch) = beat(vec![note(60, 0, 24), note(60, 24, 24)], |_| {});
    let at = |m: Vec<u8>| out.iter().position(|(_, sent)| *sent == m);
    let (off, on) = (at(vec![0x80 | ch, 60, 0]), out.iter().rposition(|(_, m)| *m == vec![0x90 | ch, 60, 127]));
    assert!(off.is_some() && on.is_some() && off < on && out[off.unwrap()].0 == out[on.unwrap()].0, "{out:?}");
    // On a mono channel the next note cuts the long one off at its own frame (tick 24), not at its end.
    let (out, ch) = beat(vec![note(60, 0, 96), note(64, 24, 24)], |c| {
        c.settings.set("mono", 1.0);
    });
    let off = out.iter().find(|(_, m)| *m == vec![0x80 | ch, 60, 0]).map(|(at, _)| *at);
    let on = out.iter().find(|(_, m)| *m == vec![0x90 | ch, 64, 127]).map(|(at, _)| *at);
    assert!(off.is_some() && off == on, "{out:?}");
}

#[test]
fn of_two_notes_at_one_frame_that_share_a_voice_only_the_one_heard_goes_out() {
    let note = |key, start, len| Note { key, start, len, vel: 1.0, ..Note::default() };
    let ends = |out: &[(u32, Vec<u8>)], ch: u8| {
        let mut left: Vec<u8> = Vec::new();
        for (_, m) in out {
            match m[0] {
                on if on == 0x90 | ch => left.push(m[1]),
                off if off == 0x80 | ch => left.retain(|key| *key != m[1]),
                _ => {}
            }
        }
        left
    };
    // Mono with portamento: the second takes the voice over on the first's own frame, and ends at tick 48.
    let (out, ch) = beat(vec![note(60, 24, 72), note(67, 24, 24)], |c| {
        c.settings.set("mono", 1.0);
        c.settings.set("porta", 80.0);
    });
    let ons: Vec<_> = out.iter().filter(|(_, m)| m[0] == 0x90 | ch).map(|(_, m)| m[1]).collect();
    assert_eq!((ons, ends(&out, ch)), (vec![67], vec![]), "{out:?}");
    // One after the other the first still goes out, up to the second.
    let (out, ch) = beat(vec![note(60, 0, 72), note(67, 24, 24)], |c| {
        c.settings.set("mono", 1.0);
        c.settings.set("porta", 80.0);
    });
    let ons: Vec<_> = out.iter().filter(|(_, m)| m[0] == 0x90 | ch).map(|(_, m)| m[1]).collect();
    assert_eq!((ons, ends(&out, ch)), (vec![60, 67], vec![]), "{out:?}");
}

#[test]
fn a_note_ends_where_a_legato_note_or_a_choke_ends_its_sound() {
    use loopcraft_project::drum_pads as dp;
    let note = |key, start, len| Note { key, start, len, vel: 1.0, ..Note::default() };
    // Where the long note's off and the short note's on go out.
    let ends = |(out, ch): (Vec<(u32, Vec<u8>)>, u8), long: u8, short: u8| {
        let off = out.iter().find(|(_, m)| *m == vec![0x80 | ch, long, 0]).map(|(at, _)| *at);
        let on = out.iter().find(|(_, m)| m[0] == 0x90 | ch && m[1] == short).map(|(at, _)| *at);
        (off, on, out)
    };
    // Mono with a glide: the voice goes on, legato, to the note at tick 24 (frame 6000).
    let (off, on, out) = ends(
        beat(vec![note(60, 0, 96), note(64, 24, 24)], |c| {
            c.settings.set("mono", 1.0);
            c.settings.set("porta", 50.0);
        }),
        60,
        64,
    );
    assert!(on == Some(6000) && off == on, "legato: {out:?}");
    // The Drum Machine's closed hat cuts off its open hat.
    let (off, on, out) = ends(beat(vec![note(63, 0, 96), note(62, 24, 24)], |c| c.plugin = Plugin::new(PluginKind::DrumMachine)), 63, 62);
    assert!(on == Some(6000) && off == on, "hats: {out:?}");
    // A Drum Pads hit cuts off the pads of its choke group.
    let mut bank = SampleBank::new();
    for pad in ["pad0", "pad1"] {
        bank.insert(pad.into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![vec![0.5; SR as usize * 2]] }));
    }
    let pads = |c: &mut Channel| {
        let mut plugin = Plugin::new(PluginKind::DrumPads);
        for pad in 0..2 {
            assert!(plugin.set_pad(pad, &format!("pad{pad}")) && plugin.set(pad * dp::STRIDE + dp::CHOKE, 3.0));
        }
        c.plugin = plugin;
    };
    let (off, on, out) = ends(beat_with(bank.clone(), vec![note(60, 0, 96), note(61, 24, 24)], pads), 60, 61);
    assert!(on == Some(6000) && off == on, "choke group: {out:?}");
    // Struck together, the later hit chokes the earlier before it is heard: only the later goes out.
    let (out, ch) = beat_with(bank, vec![note(60, 24, 48), note(61, 24, 24)], pads);
    let sent: Vec<_> = out.iter().map(|(at, m)| (*at, m[0], m[1])).collect();
    assert_eq!(sent, [(6000, 0x90 | ch, 61), (12000, 0x80 | ch, 61)], "choked at its own frame");
}

#[test]
fn a_choke_after_a_legato_hand_off_ends_the_note_the_voice_plays_now() {
    // Mono with a glide, 60 then 64 legato at tick 24; another channel's cut group chokes it at 48.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let mut held = Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
    for (k, v) in [("mono", 1.0), ("porta", 50.0), ("cut_by", 1.0)] {
        held.settings.set(k, v);
    }
    let mut choker = Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
    choker.settings.set("cut", 1.0);
    let (a, b) = (p.add_channel(held).unwrap(), p.add_channel(choker).unwrap());
    let (ida, idb) = (p.channels[a].id, p.channels[b].id);
    let note = |key, start, len| Note { key, start, len, vel: 1.0, ..Note::default() };
    p.patterns[0].notes.insert(ida, vec![note(60, 0, 96), note(64, 24, 72)]);
    p.patterns[0].notes.insert(idb, vec![note(72, 48, 24)]);
    // In one block the choke is known as the first note starts; in small ones only as it comes.
    let p = Arc::new(p);
    for block in [96 * 250, 256] {
        let mut r = Renderer::new(p.clone(), Arc::new(SampleBank::new()), SR as f32);
        r.set_midi_out(true, false);
        r.play();
        let (mut out, mut done, mut buf) = (Vec::new(), 0, vec![0.0; 2 * block]);
        while done < 96 * 250 {
            r.render(&mut buf);
            r.drain_midi(|o| out.push((done + o.at as usize, o.message().to_vec())));
            done += block;
        }
        let ch = (a % 16) as u8;
        let off = out.iter().find(|(_, m)| *m == vec![0x80 | ch, 64, 0]).map(|(at, _)| *at);
        // (To the frame, as the other note starts there: a playhead added up in small blocks can be a frame short.)
        let on = out.iter().find(|(_, m)| m[0] & 0xF0 == 0x90 && m[1] == 72).map(|(at, _)| *at);
        assert!(off.is_some() && off == on && off.is_some_and(|at| at.abs_diff(48 * 250) <= 1), "blocks of {block}: {out:?}");
    }
}

#[test]
fn a_gate_pad_let_go_ends_the_notes_its_lane_sounds() {
    use loopcraft_project::perform::{LaunchMode, Quantize};
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let ch = p.add_channel(Channel::default()).unwrap();
    let id = p.channels[ch].id;
    // Held three beats (36,000 frames at 48 kHz).
    p.patterns[0].notes.insert(id, vec![Note { key: 60, start: 0, len: 3 * loopcraft_project::PPQ, vel: 1.0, ..Note::default() }]);
    let bar = 4 * loopcraft_project::PPQ;
    p.clips = vec![loopcraft_project::Clip {
        track: 0,
        start: 0,
        len: bar,
        offset: 0,
        source: ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    r.set_midi_out(true, false);
    r.launch(0, Some(0), LaunchMode::Gate, Quantize::None);
    r.play();
    let (mut out, mut done, mut block) = (Vec::new(), 0, vec![0.0; 2 * 256]);
    while done < 40_000 {
        if done == 12_032 {
            r.release(0, 0);
        }
        r.render(&mut block);
        r.drain_midi(|o| out.push((done + o.at as usize, o.message().to_vec())));
        done += 256;
    }
    let ch = (ch % 16) as u8;
    let off = out.iter().find(|(_, m)| *m == vec![0x80 | ch, 60, 0]).map(|(at, _)| *at);
    assert!(out.iter().any(|(at, m)| *at == 0 && m[0] == 0x90 | ch), "{out:?}");
    assert!(off.is_some_and(|at| (12_032..12_300).contains(&at)), "the note ended at {off:?}, not where the pad was let go: {out:?}");
}

#[test]
fn a_key_struck_again_a_few_blocks_on_is_let_go_first() {
    // Rendered in blocks of 256, the playhead adds up a hair short of tick 24, and the next note's
    // frame is worked out one early: its key is still let go before it is struck again.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let ch = p.add_channel(Channel::default()).unwrap();
    let id = p.channels[ch].id;
    let note = |start| Note { key: 60, start, len: 24, vel: 1.0, ..Note::default() };
    p.patterns[0].notes.insert(id, vec![note(0), note(24)]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.set_midi_out(true, false);
    r.play();
    let (mut out, mut done, mut block) = (Vec::new(), 0, vec![0.0; 2 * 256]);
    while done < 10_000 {
        r.render(&mut block);
        r.drain_midi(|o| out.push((done + o.at as usize, o.message().to_vec())));
        done += 256;
    }
    let ch = (ch % 16) as u8;
    let off = out.iter().position(|(_, m)| *m == vec![0x80 | ch, 60, 0]);
    let on = out.iter().rposition(|(_, m)| *m == vec![0x90 | ch, 60, 127]);
    assert!(off.is_some() && on.is_some() && off < on && out[on.unwrap_or(0)].0 > 0, "{out:?}");
}

/// A song of a pattern (with a note held its whole length) and `marker`, playing from the top with
/// the sync on, in one block of `frames`: what goes out, as (frame, message).
fn marked(marker: Marker, frames: usize) -> Vec<(u32, Vec<u8>)> {
    marked_at(120.0, marker, frames)
}

/// [`marked`], at `tempo`.
fn marked_at(tempo: f32, marker: Marker, frames: usize) -> Vec<(u32, Vec<u8>)> {
    let mut p = Project { tempo, markers: vec![marker], ..Project::default() };
    let source = ClipSource::Pattern { index: 0 };
    p.clips = vec![Clip { track: 0, start: 0, len: 4 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.mode = PlayMode::Song;
    r.set_midi_out(false, true);
    r.play();
    r.render(&mut vec![0.0; 2 * frames]);
    let mut out = Vec::new();
    r.drain_midi(|o| out.push((o.at, o.message().to_vec())));
    out
}

#[test]
fn a_marker_stops_or_moves_the_sync_at_its_own_frame() {
    // A stop at tick 48 (frame 12000): every clock before it goes first, and the stop goes there.
    let out = marked(Marker { tick: 48, kind: MarkerKind::Stop, ..Marker::default() }, 16_384);
    let stop = out.iter().position(|(_, m)| *m == vec![0xFC]).unwrap_or(0);
    assert!(stop > 0 && out[stop].0.abs_diff(12_000) <= 1 && out[..stop].iter().all(|(_, m)| *m == vec![0xF8] || *m == vec![0xFA]), "{out:?}");
    // A jump there to tick 192: stopped where it jumps, then the new place (sixteenth 8) and continue.
    let out = marked(Marker { tick: 48, kind: MarkerKind::Jump, to: 192, ..Marker::default() }, 50_000);
    let after: Vec<_> = out.iter().filter(|(_, m)| m[0] != 0xF8).map(|(_, m)| m.clone()).collect();
    assert_eq!(after, [vec![0xFA], vec![0xFC], vec![0xF2, 8, 0], vec![0xFB]], "{out:?}");
}

#[test]
fn no_clock_goes_out_where_the_song_stops_or_jumps() {
    // At 130 BPM a quarter note is 22153.8 frames: the last frame before the marker runs past it.
    for (kind, frames) in [(MarkerKind::Stop, 30_000), (MarkerKind::Jump, 60_000)] {
        let out = marked_at(130.0, Marker { tick: 96, kind, to: 192, ..Marker::default() }, frames);
        let status: Vec<_> = out.iter().map(|(_, m)| m[0]).collect();
        let stop = status.iter().position(|s| *s == 0xFC).unwrap_or(0);
        assert_eq!(status[..stop], [&[0xFA][..], &[0xF8; 24]].concat(), "{kind:?}: {out:?}");
        if kind == MarkerKind::Jump {
            assert_eq!(status[stop + 1..stop + 4], [0xF2, 0xFB, 0xF8], "{out:?}");
        }
    }
}

#[test]
fn the_clock_at_a_loops_end_goes_where_the_loop_comes_round() {
    // A bar of 384 ticks at 130 BPM is 88615.4 frames, played as 88616.
    let mut r = Renderer::new(Arc::new(Project { tempo: 130.0, ..Project::default() }), Arc::new(SampleBank::new()), SR as f32);
    r.set_midi_out(false, true);
    r.play();
    r.render(&mut vec![0.0; 2 * 3 * 88_616]);
    let mut clocks = Vec::new();
    r.drain_midi(|o| clocks.extend((o.message() == [0xF8]).then_some(o.at)));
    assert_eq!(clocks.len(), 3 * 96);
    assert_eq!([clocks[0], clocks[96], clocks[192]], [0, 88_616, 2 * 88_616]);
}

#[test]
fn a_port_opened_again_is_told_where_the_song_is_before_the_next_clock() {
    let mut r = Renderer::new(Arc::new(Project { tempo: 120.0, ..Project::default() }), Arc::new(SampleBank::new()), SR as f32);
    r.set_midi_out(false, true);
    let turn = |r: &mut Renderer, frames: usize| {
        r.render(&mut vec![0.0; 2 * frames]);
        let mut out = Vec::new();
        r.drain_midi(|o| out.push(o.message().to_vec()));
        out
    };
    r.play();
    // Tick 28, past the second sixteenth: it goes on from the third.
    turn(&mut r, 7000);
    r.restart_midi_sync();
    let out = turn(&mut r, 7000);
    assert_eq!(out[..4], [vec![0xFC], vec![0xF2, 2, 0], vec![0xFB], vec![0xF8]], "{out:?}");
    // Stopped, the place it was told before is told again.
    r.stop();
    r.seek(96.0);
    assert_eq!(turn(&mut r, 100).last(), Some(&vec![0xF2, 4, 0]));
    r.seek(96.0);
    assert!(turn(&mut r, 100).is_empty());
    r.restart_midi_sync();
    r.seek(96.0);
    assert_eq!(turn(&mut r, 100), [vec![0xF2, 4, 0]]);
}

#[test]
fn the_sync_starts_on_the_sixteenth_a_marker_it_plays_through_lies_on() {
    // At 130 BPM from tick 90, the stretch that reaches the recording marker at tick 96 runs a hair
    // past it: the song position (sixteenth 4) and continue still go there, not a sixteenth later.
    let mut p = Project { tempo: 130.0, markers: vec![Marker { tick: 96, kind: MarkerKind::Record, ..Marker::default() }], ..Project::default() };
    let source = ClipSource::Pattern { index: 0 };
    p.clips = vec![Clip { track: 0, start: 0, len: 4 * 384, offset: 0, source, muted: false, group: 0, audio: Default::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.mode = PlayMode::Song;
    r.set_midi_out(false, true);
    r.seek(90.0);
    r.play();
    r.render(&mut vec![0.0; 2 * 8192]);
    let mut out = Vec::new();
    r.drain_midi(|o| out.push((o.at, o.message().to_vec())));
    // (The last: the seek with the song stopped told the devices the same place.)
    let position = out.iter().rfind(|(_, m)| m[0] == 0xF2);
    let tick = 96.0 - 90.0;
    let frame = tick / (130.0 / 60.0 * 96.0) * f64::from(SR);
    assert!(position.is_some_and(|(at, m)| *m == vec![0xF2, 4, 0] && (f64::from(*at) - frame).abs() <= 1.0), "{out:?}");
}

#[test]
fn a_note_goes_out_as_late_as_the_mix_that_looks_ahead_plays_it() {
    let first_on = |ahead: bool| {
        let mut p = Project { tempo: 120.0, ..Project::default() };
        p.patterns[0].notes.clear();
        let ch = p.add_channel(Channel::default()).unwrap();
        let id = p.channels[ch].id;
        p.patterns[0].notes.insert(id, vec![Note { key: 60, start: 3, len: 24, vel: 1.0, ..Note::default() }]);
        if ahead {
            let plugin =
                super::tests_more::plugin_with(PluginKind::Maximizer, &[(maximizer::GAIN, 0.0), (maximizer::CEILING, 0.0), (maximizer::LOOKAHEAD, 5.0)]);
            p.mixer[0].effects = vec![EffectSlot { plugin, ..Default::default() }];
        }
        let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
        r.set_midi_out(true, false);
        r.play();
        r.render(&mut vec![0.0; 2 * 2048]);
        let mut on = None;
        r.drain_midi(|o| on = on.or((o.bytes[0] & 0xF0 == 0x90).then_some(o.at as usize)));
        (on, r.latency())
    };
    let ((plain, none), (late, latency)) = (first_on(false), first_on(true));
    assert!(none == 0 && latency > 0, "{latency}");
    assert!(plain.is_some() && late == plain.map(|at| at + latency), "{plain:?} {late:?} {latency}");
}

#[test]
fn a_voice_taken_for_another_note_ends_its_note() {
    // One long note more than there are voices, one a tick (250 frames): the last takes the voice of
    // the first, which ends there. A key a player holds down before them has its voice taken a tick
    // sooner, and that ends no note of the song, not even the one on its own key.
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.patterns[0].notes.clear();
    let channels: Vec<_> = (0..4)
        .map(|_| {
            let ch = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() }).unwrap();
            (ch, p.channels[ch].id)
        })
        .collect();
    let count = MAX_VOICES as u32 + 1;
    for n in 0..count {
        let note = Note { key: (n % 100) as u8, start: n, len: 2 * count, vel: 0.1, ..Note::default() };
        p.patterns[0].notes.entry(channels[n as usize / 100].1).or_default().push(note);
    }
    let p = Arc::new(p);
    for held in [false, true] {
        let mut r = Renderer::new(p.clone(), Arc::new(SampleBank::new()), SR as f32);
        r.set_midi_out(true, false);
        if held {
            r.note_on(channels[0].0, 0, 0.5);
        }
        r.play();
        let (mut offs, mut done, mut block) = (Vec::new(), 0, vec![0.0; 2 * 100]);
        while done < count as usize * 250 {
            r.render(&mut block);
            r.drain_midi(|o| {
                if o.bytes[0] & 0xF0 == 0x80 {
                    offs.push((done + o.at as usize, o.bytes[0] & 0x0F, o.bytes[1]));
                }
            });
            done += 100;
        }
        let ended: Vec<_> = offs.iter().map(|(_, channel, key)| (*channel, *key)).collect();
        assert_eq!(ended, [((channels[0].0 % 16) as u8, 0)], "{held}: {offs:?}");
        // Within the block the last note starts in.
        assert!(offs[0].0.abs_diff((count as usize - 1) * 250) <= 100, "{held}: {offs:?}");
    }
}

#[test]
fn what_is_noted_between_two_audio_callbacks_waits_for_the_next() {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel::default()).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].notes.insert(id, vec![Note { key: 60, start: 0, len: 96, vel: 1.0, ..Note::default() }]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.set_midi_out(true, true);
    r.play();
    // A large buffer: several frames of the frontend come between two audio callbacks.
    let block = vec![0.0; 2 * 4096];
    let call = 4096.0 / SR as f64;
    r.render(&mut block.clone());
    r.drain_midi(|_| {});
    // Stopped between callbacks: none of the frontend's looks before the next callback sends it.
    r.stop();
    let mut now = Vec::new();
    for frame in 1..5 {
        r.drain_midi_unheard(f64::from(frame) / 60.0, |o| now.push(o.message().to_vec()));
    }
    assert!(now.is_empty(), "{now:?}");
    r.render(&mut block.clone());
    let mut timed = Vec::new();
    r.drain_midi(|o| timed.push(o.message().to_vec()));
    assert!(timed.contains(&vec![0x80 | (ch % 16) as u8, 60, 0]) && timed.contains(&vec![0xFC]), "{timed:?}");
    // With no callback since (the device gone), a look a while later sends what is noted.
    r.set_midi_out(true, false);
    r.drain_midi_unheard(call, |_| {});
    r.seek(0.0);
    r.play();
    r.render(&mut block.clone());
    let mut late = Vec::new();
    r.drain_midi_unheard(call + 0.05, |o| late.push(o.message().to_vec()));
    assert!(late.is_empty(), "{late:?}");
    r.drain_midi_unheard(call + 1.0, |o| late.push(o.message().to_vec()));
    assert!(late.contains(&vec![0x90 | (ch % 16) as u8, 60, 127]), "{late:?}");
}

#[test]
fn nothing_goes_out_while_the_midi_output_is_off() {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel::default()).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].notes.insert(id, vec![Note { key: 60, start: 0, len: 24, vel: 1.0, ..Note::default() }]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.play();
    r.render(&mut vec![0.0; 2048]);
    let mut count = 0;
    r.drain_midi(|_| count += 1);
    assert_eq!(count, 0);
    // Switched on mid-song, then off: the note it started ends, and the devices stop, with it.
    r.set_midi_out(true, true);
    r.seek(0.0);
    r.render(&mut vec![0.0; 2048]);
    r.set_midi_out(false, false);
    let mut out = Vec::new();
    r.drain_midi(|o| out.push(o.message().to_vec()));
    assert!(out.contains(&vec![0x80 | (ch % 16) as u8, 60, 0]) && out.last() == Some(&vec![0xFC]), "{out:?}");
}

/// Several render calls with no drain between them, as `harness.advance` makes: a note's end in a
/// later call stays after its start, wherever in their calls the two fall.
#[test]
fn what_no_host_drains_stays_in_order_over_several_calls() {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let ch = p.add_channel(Channel::default()).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].notes.insert(id, vec![Note { key: 60, start: 3, len: 2, vel: 1.0, ..Note::default() }]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 48_000.0);
    r.set_midi_out(true, false);
    r.play();
    for _ in 0..3 {
        r.render(&mut vec![0.0; 2048]);
    }
    let mut out = Vec::new();
    r.drain_midi_unheard(1.0, |o| out.push(o.message().to_vec()));
    let status = (ch % 16) as u8;
    assert_eq!(out, [vec![0x90 | status, 60, 127], vec![0x80 | status, 60, 0]]);
}
