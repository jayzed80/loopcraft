//! The channel functions: what [`channel::expand`] makes of a note, and how it sounds.

use super::channel::{Event, MAX_EVENTS, Played, Tone, cuts, expand, start};
use super::*;
use loopcraft_project::{Channel, ChannelSettings, EffectSlot, Note, Plugin, PluginKind, STEP, drum, sampler as sm};

const SR: u32 = 24000;

fn settings(set: &[(&str, f32)]) -> ChannelSettings {
    let mut s = ChannelSettings::default();
    for (id, value) in set {
        assert!(s.set(id, *value), "{id}");
    }
    s
}

fn channel(set: &[(&str, f32)]) -> Channel {
    Channel { settings: settings(set), ..Channel::default() }
}

fn note(key: u8, len: f64) -> Played {
    Played { key, vel: 0.8, pan: 0.0, fine: 0.0, cutoff: 0.0, resonance: 0.0, release: 0.0, len, seed: 7, porta: false }
}

fn expanded(channels: &[Channel], note: &Played, chord: &[u8]) -> Vec<Event> {
    let chord: Vec<Tone> = chord.iter().map(|key| Tone::of(*key)).collect();
    expanded_tones(channels, note, &chord)
}

fn expanded_tones(channels: &[Channel], note: &Played, chord: &[Tone]) -> Vec<Event> {
    let mut out = Vec::with_capacity(MAX_EVENTS);
    expand(channels, 0, note, chord, &mut out);
    assert_eq!(out.capacity(), MAX_EVENTS, "nothing is allocated");
    out
}

fn keys(set: &[(&str, f32)], note: &Played, chord: &[u8]) -> Vec<u8> {
    expanded(&[channel(set)], note, chord).iter().map(|e| e.key).collect()
}

// ---- the pure function ----

#[test]
fn a_plain_channel_plays_the_note_as_written() {
    let played = Played { key: 62, vel: 0.5, pan: -0.25, fine: 0.3, cutoff: -0.5, resonance: 0.25, release: 0.0, len: 48.0, seed: 0, porta: false };
    assert_eq!(
        expanded(&[channel(&[])], &played, &[]),
        [Event { channel: 0, at: 0.0, key: 62, vel: 0.5, pan: -0.25, fine: 0.3, cutoff: -0.5, resonance: 0.25, release: 0.0, len: 48.0, porta: false }]
    );
    assert!(expanded(&[], &played, &[]).is_empty(), "a channel that is not there plays nothing");
}

#[test]
fn the_arpeggiator_walks_the_chord_in_its_direction_at_its_rate() {
    let (chord, bar) = ([60, 64, 67], note(60, 8.0 * f64::from(STEP)));
    assert_eq!(keys(&[("arp", 1.0)], &bar, &chord), [60, 64, 67, 60, 64, 67, 60, 64]);
    assert_eq!(keys(&[("arp", 2.0)], &bar, &chord), [67, 64, 60, 67, 64, 60, 67, 64]);
    assert_eq!(keys(&[("arp", 3.0)], &bar, &chord), [60, 64, 67, 64, 60, 64, 67, 64], "up and down, the ends once");
    assert_eq!(keys(&[("arp", 1.0), ("arp_range", 2.0)], &bar, &chord), [60, 64, 67, 72, 76, 79, 60, 64]);
    assert_eq!(keys(&[("arp", 2.0), ("arp_range", 2.0)], &bar, &chord), [79, 76, 72, 67, 64, 60, 79, 76]);
    assert_eq!(keys(&[("arp", 1.0), ("arp_repeat", 2.0)], &bar, &chord), [60, 60, 64, 64, 67, 67, 60, 60]);
    // A note alone runs over its octaves; one tone up and down is that tone.
    assert_eq!(keys(&[("arp", 3.0), ("arp_range", 3.0)], &bar, &[]), [60, 72, 84, 72, 60, 72, 84, 72]);
    assert_eq!(keys(&[("arp", 3.0)], &note(60, 72.0), &[]), [60, 60, 60]);
    // Tones above the keyboard are rests.
    assert_eq!(keys(&[("arp", 1.0), ("arp_range", 2.0)], &bar, &[120]), [120, 120, 120, 120]);

    // A step every division, held for the gate; the last one ends with the note.
    let steps = expanded(&[channel(&[("arp", 1.0), ("arp_rate", 6.0), ("arp_gate", 0.5)])], &note(60, 120.0), &chord);
    assert_eq!(steps.iter().map(|e| (e.at, e.len, e.key)).collect::<Vec<_>>(), [(0.0, 24.0, 60), (48.0, 24.0, 64), (96.0, 24.0, 67)]);
    let cut = expanded(&[channel(&[("arp", 1.0)])], &note(60, 30.0), &[]);
    assert_eq!(cut.iter().map(|e| (e.at, e.len)).collect::<Vec<_>>(), [(0.0, 24.0 * 0.8f32 as f64), (24.0, 6.0)]);
    // The channel's length scale is the arpeggio's too.
    assert_eq!(keys(&[("arp", 1.0), ("gate", 0.5)], &bar, &chord), [60, 64, 67, 60]);
}

#[test]
fn a_key_let_go_leaves_the_arpeggio() {
    let chord = [Tone { held: f64::from(STEP), ..Tone::of(60) }, Tone::of(64)];
    let played = expanded_tones(&[channel(&[("arp", 1.0)])], &note(60, 4.0 * f64::from(STEP)), &chord);
    assert_eq!(played.iter().map(|e| e.key).collect::<Vec<_>>(), [60, 64, 64, 64], "the held key goes on alone");
}

#[test]
fn each_arpeggiated_tone_keeps_its_own_notes_filter_through_octaves_and_echoes() {
    let chord = [Tone { cutoff: -0.5, resonance: 0.25, ..Tone::of(60) }, Tone { cutoff: 0.5, resonance: -0.25, porta: true, ..Tone::of(64) }];
    let set = [("arp", 1.0), ("arp_range", 2.0), ("echoes", 1.0)];
    let bar = Played { cutoff: -0.5, resonance: 0.25, ..note(60, 4.0 * f64::from(STEP)) };
    let played: Vec<(u8, f32, f32, bool)> = expanded_tones(&[channel(&set)], &bar, &chord).iter().map(|e| (e.key, e.cutoff, e.resonance, e.porta)).collect();
    // And its own portamento flag: only the tones of the flagged note glide in, whatever the first note is.
    let (low, high) = ((-0.5, 0.25, false), (0.5, -0.25, true));
    let tone = |key: u8, (cutoff, resonance, porta): (f32, f32, bool)| [(key, cutoff, resonance, porta); 2];
    assert_eq!(played, [tone(60, low), tone(64, high), tone(72, low), tone(76, high)].concat());
    // A chord with filters sorted into order, one tone a key.
    let mut messy = vec![chord[1], chord[0], Tone::of(64)];
    Tone::order(&mut messy);
    assert_eq!(messy, [chord[0], Tone::of(64)]);
}

#[test]
fn a_random_arpeggio_is_the_same_for_the_same_note() {
    let (chord, random) = ([60, 64, 67], [("arp", 4.0), ("arp_rate", 0.0)]);
    let run = |seed: u32| keys(&random, &Played { seed, ..note(60, 96.0) }, &chord);
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8), "another note, another arpeggio");
    assert!(run(7).len() == 16 && run(7).iter().all(|k| chord.contains(k)));
    assert!(chord.iter().all(|k| run(7).contains(k)), "{:?}", run(7));
}

#[test]
fn echoes_repeat_the_note_softer_shifted_and_from_side_to_side() {
    let set = [("echoes", 3.0), ("echo_time", 6.0), ("echo_feedback", 0.5), ("echo_pitch", 12.0), ("echo_pan", 1.0)];
    let out = expanded(&[channel(&set)], &note(60, 24.0), &[]);
    assert_eq!(
        out.iter().map(|e| (e.at, e.key, e.pan, e.len)).collect::<Vec<_>>(),
        [(0.0, 60, 0.0, 24.0), (48.0, 72, 1.0, 24.0), (96.0, 84, -1.0, 24.0), (144.0, 96, 1.0, 24.0)]
    );
    assert_eq!(out.iter().map(|e| e.vel).collect::<Vec<_>>(), [0.8, 0.4, 0.2, 0.1]);
    // Echoes that leave the keyboard are dropped, the ones before them stay.
    assert_eq!(keys(&[("echoes", 4.0), ("echo_pitch", 24.0)], &note(100, 24.0), &[]), [100, 124]);
    assert_eq!(keys(&[("echoes", 2.0), ("echo_pitch", -24.0)], &note(30, 24.0), &[]), [30, 6]);
    // Every step of an arpeggio echoes, and a note never becomes more than the cap.
    assert_eq!(keys(&[("arp", 1.0), ("echoes", 1.0), ("echo_pitch", 1.0)], &note(60, 48.0), &[60, 64]), [60, 61, 64, 65]);
    let many = expanded(&[channel(&[("arp", 1.0), ("arp_rate", 0.0), ("echoes", 16.0)])], &note(60, 9600.0), &[]);
    assert_eq!(many.len(), MAX_EVENTS);
}

#[test]
fn range_transpose_and_velocity_are_the_channels() {
    let range = [("key_low", 48.0), ("key_high", 72.0)];
    assert_eq!((keys(&range, &note(47, 24.0), &[]), keys(&range, &note(48, 24.0), &[]), keys(&range, &note(73, 24.0), &[])), (vec![], vec![48], vec![]));
    assert!(keys(&[("key_low", 80.0), ("key_high", 20.0)], &note(60, 24.0), &[]).is_empty(), "an empty range plays nothing");
    assert_eq!(keys(&[("coarse", -12.0)], &note(60, 24.0), &[]), [48]);
    assert!(keys(&[("coarse", 48.0)], &note(100, 24.0), &[]).is_empty() && keys(&[("coarse", -48.0)], &note(10, 24.0), &[]).is_empty());
    let one = |set: &[(&str, f32)]| expanded(&[channel(set)], &Played { fine: 0.25, ..note(60, 24.0) }, &[])[0];
    assert_eq!((one(&[("fine", 50.0)]).fine, one(&[("gate", 2.0)]).len, one(&[("gate", 0.5)]).len), (0.75, 48.0, 12.0));
    assert_eq!((one(&[]).vel, one(&[("vel_amount", 0.0)]).vel, one(&[("fixed_vel", 0.25)]).vel), (0.8, 1.0, 0.25));
    assert!((one(&[("vel_amount", 0.5)]).vel - 0.9).abs() < 1e-6 && (one(&[("vel_amount", 0.5), ("fixed_vel", 0.5)]).vel - 0.75).abs() < 1e-6);
    // A held key keeps its length; its arpeggio runs until the key comes up.
    assert_eq!(one(&[]).len, 24.0);
    assert!(expanded(&[channel(&[("gate", 0.5)])], &note(60, f64::INFINITY), &[])[0].len.is_infinite());
    let held = expanded(&[channel(&[("arp", 1.0)])], &note(60, f64::INFINITY), &[]);
    assert!(held.len() == MAX_EVENTS && held.iter().all(|e| e.at.is_finite() && e.len == 24.0 * 0.8f32 as f64));
}

#[test]
fn a_layer_forwards_the_note_to_its_children_once() {
    let mut channels: Vec<Channel> =
        [&[][..], &[("coarse", 12.0), ("echoes", 1.0)], &[("key_low", 61.0)], &[]].iter().zip(1..).map(|(set, id)| Channel { id, ..channel(set) }).collect();
    channels[0].settings.layer = vec![2, 3, 99, 4];
    // Layers nest; one that comes back to a channel already playing ends there.
    channels[3].settings.layer = vec![1, 4, 2];
    let play = |channels: &[Channel], key: u8| expanded(channels, &note(key, 24.0), &[]).iter().map(|e| (e.channel, e.key, e.at)).collect::<Vec<_>>();
    assert_eq!(play(&channels, 60), [(0, 60, 0.0), (1, 72, 0.0), (1, 72, 48.0), (3, 60, 0.0), (1, 72, 0.0), (1, 72, 48.0)]);
    assert_eq!(play(&channels, 61).iter().filter(|e| e.0 == 2).count(), 1, "each child with its own settings");
    channels[1].muted = true;
    assert_eq!(play(&channels, 60), [(0, 60, 0.0), (3, 60, 0.0)], "a muted child is silent");
    channels[0].settings.layer = vec![1];
    assert_eq!(play(&channels, 60), [(0, 60, 0.0)], "a channel layered under itself plays once");
    // A chain deeper than layers go ends, it does not overflow.
    let chain: Vec<Channel> =
        (1..=40).map(|id| Channel { id, settings: ChannelSettings { layer: vec![id + 1], ..Default::default() }, ..Channel::default() }).collect();
    assert_eq!(play(&chain, 60).len(), 8);
}

#[test]
fn a_layer_that_cannot_play_the_note_keeps_no_room_from_the_others() {
    // Eight layers out of the chord's range, each with as many echoes as there are: their first
    // strikes alone would take more than a note's events.
    let mut channels: Vec<Channel> = (1..=10).map(|id| Channel { id, ..channel(if id > 2 { &[("echoes", 16.0), ("key_low", 72.0)] } else { &[] }) }).collect();
    channels[0].settings.layer = (2..=10).collect();
    let notes = [at(0, 1, 60), at(0, 1, 64)];
    let (mut chord, mut out, mut played) = (Vec::with_capacity(16), Vec::with_capacity(MAX_EVENTS), Vec::new());
    for n in &notes {
        out.clear();
        channel::written(
            &channels,
            0,
            (notes.iter(), n),
            0.0,
            &mut chord,
            |m| Tone::of(m.key),
            |index, instrument, chord, len, room| {
                channel::own_within(instrument, index, &note(n.key, f64::from(n.len)), chord, len, &mut out, room);
            },
        );
        played.extend(out.iter().map(|e| (e.channel, e.key)));
    }
    assert_eq!(played, [(0, 60), (1, 60), (0, 64), (1, 64)], "written");
    let live = expanded(&channels, &note(60, 24.0), &[]).iter().map(|e| (e.channel, e.key)).collect::<Vec<_>>();
    assert_eq!(live, [(0, 60), (1, 60)], "live");
}

#[test]
fn a_key_written_many_times_over_leaves_room_in_the_chord_for_the_others() {
    // Sixteen copies of one key and another key, struck together: two keys, both arpeggiated.
    let channels = [channel(&[("arp", 1.0)])];
    let mut notes = vec![at(0, 1, 60); 16];
    notes.push(at(0, 1, 64));
    let mut chord = Vec::with_capacity(16);
    let mut keys = Vec::new();
    channel::written(
        &channels,
        0,
        (notes.iter(), &notes[0]),
        0.0,
        &mut chord,
        |m| Tone::of(m.key),
        |_, _, chord, _, _| {
            keys = chord.iter().map(|t| t.key).collect();
        },
    );
    assert_eq!(keys, [60, 64]);
    assert!(chord.capacity() == 16, "nothing is allocated");
}

#[test]
fn a_key_written_again_in_a_full_chord_keeps_the_longer_hold() {
    // Sixteen keys a step long, and the first of them again, held eight times as long: the
    // arpeggio lasts as long as that longer one.
    let channels = [channel(&[("arp", 1.0)])];
    let mut notes: Vec<Note> = (60..76).map(|key| at(0, 1, key)).collect();
    notes.push(at(0, 8, 60));
    let mut chord = Vec::with_capacity(16);
    let mut held = Vec::new();
    channel::written(
        &channels,
        0,
        (notes.iter(), &notes[0]),
        0.0,
        &mut chord,
        |m| Tone::of(m.key),
        |_, _, chord, _, _| {
            held = chord.iter().map(|t| (t.key, t.held)).collect();
        },
    );
    assert_eq!(held.len(), 16);
    assert!(held.iter().any(|&(key, h)| key == 60 && h >= f64::from(8 * STEP) - 1.0), "{held:?}");
}

#[test]
fn echoes_pitched_past_the_last_key_keep_no_room_from_the_other_layers() {
    // Eight layers after the first with as many echoes as there are, each an octave pair higher:
    // of the 17 a strike could be, only the note and two echoes land on a key (60, 84, 108; 64,
    // 88, 112). The 26 events each key makes fit, so the parent and first layer play both keys.
    let mut channels: Vec<Channel> =
        (1..=10).map(|id| Channel { id, ..channel(if id > 2 { &[("echoes", 16.0), ("echo_pitch", 24.0)] } else { &[] }) }).collect();
    channels[0].settings.layer = (2..=10).collect();
    let notes = [at(0, 1, 60), at(0, 1, 64)];
    let starts = |events: &[(usize, u8)], key: u8| [0, 1].map(|ch| events.contains(&(ch, key)));
    // Written, from the start of the note and from a tick into it (a clip sliced through it).
    for into in [0.0, 1.0] {
        let (mut chord, mut out) = (Vec::with_capacity(16), Vec::with_capacity(MAX_EVENTS));
        for n in &notes {
            out.clear();
            channel::written(
                &channels,
                0,
                (notes.iter(), n),
                into,
                &mut chord,
                |m| Tone::of(m.key),
                |index, instrument, chord, len, room| {
                    channel::own_within(instrument, index, &note(n.key, len), chord, len, &mut out, room);
                },
            );
            let played: Vec<_> = out.iter().map(|e| (e.channel, e.key)).collect();
            assert_eq!(played.len(), 26, "into {into}, key {}: {played:?}", n.key);
            assert_eq!(starts(&played, n.key), [true, true], "into {into}: the parent or first layer lost {}", n.key);
        }
    }
    // Played live.
    for key in [60, 64] {
        let live: Vec<_> = expanded(&channels, &note(key, 24.0), &[]).iter().map(|e| (e.channel, e.key)).collect();
        assert_eq!((live.len(), starts(&live, key)), (26, [true, true]), "live {key}: {live:?}");
    }
}

#[test]
fn arpeggiating_layers_keep_room_only_for_the_echoes_that_can_land_on_a_key() {
    // An Arp-off parent and first layer, then eight layers that arpeggiate with as many echoes as
    // there are, each an octave pair higher: from any first key at most six of a strike's 17 land
    // on a key, so the eight keep room for 48 events and the parent and first layer still play.
    let mut channels: Vec<Channel> =
        (1..=10).map(|id| Channel { id, ..channel(if id > 2 { &[("arp", 1.0), ("echoes", 16.0), ("echo_pitch", 24.0)] } else { &[] }) }).collect();
    channels[0].settings.layer = (2..=10).collect();
    let notes = [at(0, 1, 60)];
    let n = &notes[0];
    let starts = |events: &[(usize, u8)]| (0..10).map(|ch| events.contains(&(ch, 60))).collect::<Vec<_>>();
    // Written, from the start of the note and from a tick into it (a clip sliced through it).
    for into in [0.0, 1.0] {
        let (mut chord, mut out) = (Vec::with_capacity(16), Vec::with_capacity(MAX_EVENTS));
        channel::written(
            &channels,
            0,
            (notes.iter(), n),
            into,
            &mut chord,
            |m| Tone::of(m.key),
            |index, instrument, chord, len, room| {
                channel::own_within(instrument, index, &note(n.key, len), chord, len, &mut out, room);
            },
        );
        let played: Vec<_> = out.iter().map(|e| (e.channel, e.key)).collect();
        assert_eq!(starts(&played), [true; 10], "into {into}: {played:?}");
    }
    // Played live.
    let live: Vec<_> = expanded(&channels, &note(60, 24.0), &[]).iter().map(|e| (e.channel, e.key)).collect();
    assert_eq!(starts(&live), [true; 10], "live: {live:?}");
}

#[test]
fn a_notes_chord_is_looked_up_among_the_notes_that_start_with_it() {
    let notes = vec![at(4, 1, 67), at(0, 1, 60), at(4, 1, 64), at(2, 1, 62), at(4, 2, 60)];
    let p = project(vec![(tone(&[]), notes.clone())]);
    let id = p.channels[0].id;
    let onsets = channel::Onsets::of(&p);
    let with = |notes: &[Note], n: &Note| onsets.with(0, id, notes, n).map(|m| (m.start, m.key)).collect::<Vec<_>>();
    assert_eq!(with(&notes, &notes[2]), [(4 * STEP, 67), (4 * STEP, 64), (4 * STEP, 60)], "in the order written");
    assert_eq!(with(&notes, &notes[1]), [(0, 60)]);
    // Notes it was not made from are looked through whole.
    assert_eq!(with(&notes[..2], &notes[0]).len(), 2);
}

#[test]
fn cut_groups_and_mono_say_which_notes_end() {
    let channels = [channel(&[("cut", 2.0)]), channel(&[("cut_by", 2.0)]), channel(&[("mono", 1.0)]), channel(&[("cut", 3.0), ("cut_by", 3.0)]), channel(&[])];
    let table: Vec<Vec<usize>> = (0..5).map(|by| (0..5).filter(|&of| cuts(&channels, by, of)).collect()).collect();
    assert_eq!(table, [vec![1], vec![], vec![2], vec![3], vec![]], "group 0 is no group");
    assert!(!cuts(&channels, 0, 9) && !cuts(&channels, 9, 0));
}

#[test]
fn swing_and_shift_move_where_a_note_starts() {
    let at = |set: &[(&str, f32)], tick: u32| start(&channel(set), tick, 8.0, 0.5);
    assert_eq!((at(&[], 0), at(&[], 24), at(&[], 48), at(&[], 30)), (0.0, 32.0, 48.0, 30.0), "every second sixteenth is late");
    assert_eq!((at(&[("swing", 0.0)], 24), at(&[("swing", 0.5)], 24)), (24.0, 28.0));
    assert_eq!((at(&[("offset", 20.0)], 24), at(&[("offset", -20.0)], 48), at(&[("offset", -100.0)], 0)), (42.0, 38.0, 0.0), "never before the start");
}

// ---- how it sounds ----

fn bank() -> Arc<SampleBank> {
    Arc::new(SampleBank::new())
}

/// A pure tone (FM with no modulation) at full volume.
fn tone(set: &[(&str, f32)]) -> Channel {
    let mut plugin = Plugin::new(PluginKind::Fm);
    assert!(plugin.set(1, 0.0));
    Channel { plugin, volume: 1.0, settings: settings(set), ..Channel::default() }
}

fn hat(open: bool, set: &[(&str, f32)]) -> Channel {
    let mut plugin = Plugin::new(PluginKind::DrumSynth);
    assert!(plugin.set(drum::KIND, if open { 4.0 } else { 3.0 }));
    Channel { plugin, volume: 1.0, settings: settings(set), ..Channel::default() }
}

/// An empty project at 120 BPM (a step is an eighth of a second) with `channels`, each playing its notes.
fn project(channels: Vec<(Channel, Vec<Note>)>) -> Project {
    let mut p = Project { tempo: 120.0, channels: Vec::new(), ..Project::default() };
    for (channel, notes) in channels {
        let ch = p.add_channel(channel).unwrap();
        p.patterns[0].notes.insert(p.channels[ch].id, notes);
    }
    p
}

fn render(p: &Project) -> AudioBuffer {
    let out = render_offline(Arc::new(p.clone()), bank(), SR, PlayMode::Pattern(0), 2.0);
    assert!(out.channels.iter().flatten().all(|s| s.is_finite()) && out.peak() <= 1.0);
    out
}

fn at(step: u32, len: u32, key: u8) -> Note {
    Note { start: step * STEP, len: len * STEP, key, vel: 1.0, ..Note::default() }
}

fn energy(buf: &AudioBuffer, from: f64, to: f64) -> f32 {
    let sr = f64::from(buf.sample_rate);
    buf.channels[0][(from * sr) as usize..((to * sr) as usize).min(buf.frames())].iter().map(|s| s * s).sum()
}

/// The pitch between two times, from the first to the last upward zero crossing.
fn hz(buf: &AudioBuffer, from: f64, to: f64) -> f64 {
    let (sr, x) = (f64::from(buf.sample_rate), &buf.channels[0]);
    let crossings: Vec<f64> = ((from * sr) as usize..(to * sr) as usize)
        .filter(|&i| x[i] <= 0.0 && x[i + 1] > 0.0)
        .map(|i| i as f64 + f64::from(x[i]) / f64::from(x[i] - x[i + 1]))
        .collect();
    match (crossings.first(), crossings.last()) {
        (Some(a), Some(b)) if b > a => (crossings.len() - 1) as f64 * sr / (b - a),
        _ => 0.0,
    }
}

fn near(hz: f64, key: u8) -> bool {
    (hz / f64::from(loopcraft_dsp::note_hz(f32::from(key))) - 1.0).abs() < 0.01
}

#[test]
fn an_arpeggio_plays_the_chord_tones_in_order_at_its_rate() {
    let chord = vec![at(0, 8, 67), at(0, 8, 60), at(0, 8, 64)];
    let out = render(&project(vec![(tone(&[("arp", 1.0)]), chord.clone())]));
    for (step, key) in [60, 64, 67, 60, 64, 67, 60, 64].into_iter().enumerate() {
        let t = step as f64 * 0.125;
        assert!(near(hz(&out, t + 0.02, t + 0.09), key), "step {step}: {}", hz(&out, t + 0.02, t + 0.09));
    }
    assert!(energy(&out, 1.2, 2.0) < 1e-3, "the arpeggio ends with its chord");
    // Twice the rate over two octaves, downwards.
    let fast = render(&project(vec![(tone(&[("arp", 2.0), ("arp_rate", 6.0), ("arp_range", 2.0)]), chord)]));
    for (step, key) in [79, 76, 72, 67].into_iter().enumerate() {
        let t = step as f64 * 0.25;
        assert!(near(hz(&fast, t + 0.02, t + 0.18), key), "step {step}: {}", hz(&fast, t + 0.02, t + 0.18));
    }
}

#[test]
fn echoes_come_at_their_time_and_decay() {
    let echoed = |set: &[(&str, f32)]| render(&project(vec![(hat(false, set), vec![at(0, 1, 60)])]));
    let (dry, out) = (echoed(&[]), echoed(&[("echoes", 3.0), ("echo_time", 6.0), ("echo_feedback", 0.5)]));
    let hits: Vec<f32> = (0..5).map(|n| energy(&out, f64::from(n) * 0.25, f64::from(n) * 0.25 + 0.2)).collect();
    assert_eq!(hits[0], energy(&dry, 0.0, 0.2), "the note itself is untouched");
    assert!(energy(&dry, 0.25, 2.0) == 0.0 && hits[4] == 0.0, "three echoes, no more: {hits:?}");
    for pair in hits[..4].windows(2) {
        assert!((pair[1] / pair[0] - 0.25).abs() < 0.01, "each echo at half the velocity: {hits:?}");
    }
    // Ping-pong: the first echo is on the right, the second on the left.
    let wide = echoed(&[("echoes", 2.0), ("echo_time", 6.0), ("echo_feedback", 1.0), ("echo_pan", 1.0)]);
    let side = |c: usize, from: usize| wide.channels[c][from..from + 4000].iter().map(|s| s * s).sum::<f32>();
    assert!(side(0, 6000) == 0.0 && side(1, 6000) > 0.0 && side(0, 12000) > 0.0 && side(1, 12000) == 0.0);
}

#[test]
fn a_cut_group_chokes_the_open_hat_between_channels() {
    // The closed hat is silent here, so what is heard is the open one.
    let closed = |set: &[(&str, f32)]| Channel { volume: 0.0, ..hat(false, set) };
    let play = |open: &[(&str, f32)], shut: &[(&str, f32)]| render(&project(vec![(hat(true, open), vec![at(0, 1, 60)]), (closed(shut), vec![at(2, 1, 60)])]));
    let (ringing, choked) = (play(&[], &[("cut", 1.0)]), play(&[("cut_by", 1.0)], &[("cut", 1.0)]));
    assert!(energy(&ringing, 0.27, 0.6) > 0.1, "{}", energy(&ringing, 0.27, 0.6));
    assert_eq!(ringing.channels[0][..5900], choked.channels[0][..5900], "untouched until the closed hat plays");
    assert!(energy(&choked, 0.25, 0.257) > 0.0 && energy(&choked, 0.257, 2.0) == 0.0, "gone within a few milliseconds, not with a click");
    assert_eq!(play(&[("cut_by", 2.0)], &[("cut", 1.0)]), ringing, "another group is another matter");
    // A channel that cuts itself: each hit ends the one before.
    let itself = render(&project(vec![(hat(true, &[("cut", 5.0), ("cut_by", 5.0)]), vec![at(0, 1, 60), at(2, 1, 60)])]));
    let once = render(&project(vec![(hat(true, &[]), vec![at(2, 1, 60)])]));
    assert_eq!(itself.channels[0][6200..], once.channels[0][6200..]);
}

#[test]
fn a_mono_channel_plays_one_note_and_glides_with_portamento() {
    // A3 for two beats; A4 starts on the second beat, while it is held.
    let notes = vec![at(0, 8, 57), at(4, 8, 69)];
    let play = |set: &[(&str, f32)]| render(&project(vec![(tone(set), notes.clone())]));
    let (poly, mono, glide) = (play(&[]), play(&[("mono", 1.0)]), play(&[("mono", 1.0), ("porta", 250.0)]));
    let alone = render(&project(vec![(tone(&[]), vec![at(4, 8, 69)])]));
    let level = |out: &AudioBuffer| energy(out, 0.7, 0.9) / energy(&alone, 0.7, 0.9);
    assert!(level(&poly) > 1.5, "without mono both notes sound: {}", level(&poly));
    for out in [&mono, &glide] {
        assert!(near(hz(out, 0.1, 0.45), 57) && near(hz(out, 0.8, 1.4), 69), "{} {}", hz(out, 0.1, 0.45), hz(out, 0.8, 1.4));
        assert!((level(out) - 1.0).abs() < 0.05, "one note's level: {}", level(out));
        assert!(energy(out, 1.9, 3.0) < 1e-3, "it ends with the second note");
    }
    assert!(near(hz(&mono, 0.52, 0.7), 69), "without portamento the new note starts at its key: {}", hz(&mono, 0.52, 0.7));
    let rising = [hz(&glide, 0.5, 0.6), hz(&glide, 0.62, 0.72)];
    assert!(225.0 < rising[0] && rising[0] < rising[1] && rising[1] < 435.0, "the held note glides up: {rising:?}");
    // Notes that do not overlap start afresh, portamento or not.
    let apart = render(&project(vec![(tone(&[("mono", 1.0), ("porta", 250.0)]), vec![at(0, 2, 57), at(4, 4, 69)])]));
    assert!(near(hz(&apart, 0.52, 0.7), 69), "{}", hz(&apart, 0.52, 0.7));
}

#[test]
fn a_portamento_note_glides_in_from_the_note_before_it_over_the_porta_time() {
    // A3 for a step and a half; A4 starts on the second beat, after A3 has let go, flagged or not.
    let play = |set: &[(&str, f32)], porta: bool| render(&project(vec![(tone(set), vec![at(0, 2, 57), Note { porta, ..at(4, 8, 69) }])]));
    let (plain, flagged) = (play(&[("porta", 250.0)], false), play(&[("porta", 250.0)], true));
    assert!(near(hz(&plain, 0.52, 0.7), 69), "unflagged it starts at its key: {}", hz(&plain, 0.52, 0.7));
    let rising = [hz(&flagged, 0.5, 0.6), hz(&flagged, 0.62, 0.72)];
    assert!(225.0 < rising[0] && rising[0] < rising[1] && rising[1] < 435.0, "flagged it glides up from A3: {rising:?}");
    assert!(near(hz(&flagged, 0.8, 1.4), 69), "and arrives at its key in the porta time: {}", hz(&flagged, 0.8, 1.4));
    assert_eq!(plain.channels[0][..11900], flagged.channels[0][..11900], "the note before it is untouched");
    // Without a porta time there is nothing to glide over; a flagged note with no note before it starts at its key.
    assert_eq!(play(&[], true), play(&[], false));
    let alone = render(&project(vec![(tone(&[("porta", 250.0)]), vec![Note { porta: true, ..at(4, 8, 69) }])]));
    assert!(near(hz(&alone, 0.52, 0.7), 69), "{}", hz(&alone, 0.52, 0.7));
    // Its own fine pitch is where it glides to; another channel's notes are not the one before it.
    let fine = render(&project(vec![(tone(&[("porta", 250.0)]), vec![at(0, 2, 57), Note { porta: true, fine: 100.0, ..at(4, 8, 68) }])]));
    assert!(near(hz(&fine, 0.8, 1.4), 69), "{}", hz(&fine, 0.8, 1.4));
    let apart = render(&project(vec![(tone(&[]), vec![at(0, 2, 57)]), (tone(&[("porta", 250.0)]), vec![Note { porta: true, ..at(4, 8, 69) }])]));
    assert!(near(hz(&apart, 0.52, 0.7), 69), "{}", hz(&apart, 0.52, 0.7));
}

/// `p` played live from the start for `secs`, in blocks of `frames`: the left channel.
fn live(r: &mut Renderer, frames: usize, secs: f64) -> AudioBuffer {
    let mut block = vec![0.0f32; frames * 2];
    let mut heard = Vec::new();
    while (heard.len() as f64) < secs * f64::from(SR) {
        r.render(&mut block);
        heard.extend(block.iter().step_by(2).copied());
    }
    AudioBuffer { sample_rate: SR, channels: vec![heard] }
}

#[test]
fn a_portamento_note_glides_from_the_note_sounding_before_it_not_from_one_scheduled_before_it() {
    // A3's echo, two octaves up, is scheduled with A3 and comes a second later: after A4 starts.
    let set = [("porta", 250.0), ("echoes", 1.0), ("echo_time", 10.0), ("echo_pitch", 24.0)];
    let out = render(&project(vec![(tone(&set), vec![at(0, 2, 57), Note { porta: true, ..at(4, 8, 69) }])]));
    let rising = [hz(&out, 0.5, 0.6), hz(&out, 0.62, 0.72)];
    assert!(225.0 < rising[0] && rising[0] < rising[1] && rising[1] < 435.0, "up from A3, not down from the echo: {rising:?}");
    // Played from the other end of the keyboard, it starts all the way down there.
    let wide = render(&project(vec![(tone(&[("porta", 250.0)]), vec![at(0, 2, 36), Note { porta: true, ..at(4, 8, 96) }])]));
    let start = hz(&wide, 0.5, 0.54);
    assert!(60.0 < start && start < 110.0, "from C2, not four octaves under C7: {start}");
    assert!(near(hz(&wide, 0.9, 1.4), 96), "{}", hz(&wide, 0.9, 1.4));
}

#[test]
fn starting_again_a_portamento_note_has_nothing_to_glide_from() {
    // The flagged note is the first; the pass before ended on A3.
    let p = project(vec![(tone(&[("porta", 250.0)]), vec![Note { porta: true, ..at(0, 4, 69) }, at(8, 4, 57)])]);
    let mut r = Renderer::new(Arc::new(p), bank(), SR as f32);
    r.play();
    let first = live(&mut r, 1200, 1.9);
    r.stop();
    r.play();
    let again = live(&mut r, 1200, 1.9);
    assert!(near(hz(&first, 0.02, 0.2), 69) && near(hz(&first, 1.1, 1.4), 57), "{} {}", hz(&first, 0.02, 0.2), hz(&first, 1.1, 1.4));
    assert!(near(hz(&again, 0.02, 0.2), 69), "as from fresh, not from A3: {}", hz(&again, 0.02, 0.2));
}

#[test]
fn a_portamento_glide_slides_and_legato_notes_each_take_over_at_their_frame_in_any_size_of_block() {
    // In blocks of 1000 frames each starts in a block of its own; in blocks of 12000, all in one.
    let heard = |p: &Project| {
        [1000, 12000].map(|frames| {
            let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
            r.play();
            live(&mut r, frames, 1.5)
        })
    };
    let alike = |heard: &[AudioBuffer; 2], from: f64, to: f64| {
        let [small, large] = [&heard[0], &heard[1]].map(|out| hz(out, from, to));
        assert!((small / large - 1.0).abs() < 0.01, "{from}–{to} s: {small} {large}");
        small
    };
    // A4 glides in from A3 from 0.5 s to 0.75 s; a slide to C5 starts halfway, at 0.625 s, and
    // one to D5 after it has arrived, at 0.875 s: all in one block of 12000 frames.
    let slides = heard(&project(vec![(
        tone(&[("porta", 250.0)]),
        vec![at(0, 2, 57), Note { porta: true, ..at(4, 8, 69) }, Note { slide: true, ..at(5, 1, 72) }, Note { slide: true, ..at(7, 1, 74) }],
    )]));
    let before = alike(&slides, 0.55, 0.62);
    assert!(240.0 < before && before < 435.0, "gliding before the first slide starts: {before}");
    assert!(near(alike(&slides, 0.77, 0.87), 72), "the first slide is heard: {}", hz(&slides[1], 0.77, 0.87));
    assert!(near(alike(&slides, 1.05, 1.3), 74), "and then the second: {}", hz(&slides[1], 1.05, 1.3));
    // On a mono channel a legato note takes over the glide in, at its frame.
    let legato = heard(&project(vec![(tone(&[("mono", 1.0), ("porta", 250.0)]), vec![at(0, 2, 57), Note { porta: true, ..at(4, 2, 69) }, at(5, 6, 72)])]));
    let before = alike(&legato, 0.55, 0.62);
    assert!(240.0 < before && before < 435.0, "gliding in before the legato note: {before}");
    assert!(near(alike(&legato, 1.0, 1.3), 72), "{}", hz(&legato[1], 1.0, 1.3));
}

#[test]
fn a_delayed_echo_of_a_portamento_note_glides_in_from_the_note_sounding_before_it() {
    // E4 (flagged) at once, its echo a second later; C5 in between, at 0.5 s.
    let set = [("porta", 250.0), ("echoes", 1.0), ("echo_time", 10.0)];
    let out = render(&project(vec![(tone(&set), vec![Note { porta: true, ..at(0, 2, 64) }, at(4, 2, 72)])]));
    assert!(near(hz(&out, 0.02, 0.2), 64), "nothing before the first: {}", hz(&out, 0.02, 0.2));
    let falling = [hz(&out, 1.02, 1.1), hz(&out, 1.12, 1.2)];
    assert!(515.0 > falling[0] && falling[0] > falling[1] && falling[1] > 335.0, "down from C5: {falling:?}");
    assert!(near(hz(&out, 1.3, 1.45), 64), "{}", hz(&out, 1.3, 1.45));
}

#[test]
fn the_polyphony_limit_holds_for_portamento_notes_in_any_size_of_block() {
    // A flagged note and a plain one a step later, with room for one: the second ends the first.
    let p = project(vec![(tone(&[("porta", 50.0), ("max_voices", 1.0)]), vec![Note { porta: true, ..at(4, 8, 57) }, at(5, 8, 69)])]);
    let alone = render(&project(vec![(tone(&[]), vec![at(5, 8, 69)])]));
    for frames in [1000, 12000] {
        let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
        r.play();
        let out = live(&mut r, frames, 1.5);
        let level = energy(&out, 0.8, 1.0) / energy(&alone, 0.8, 1.0);
        assert!((level - 1.0).abs() < 0.05, "in blocks of {frames}, one note sounds: {level}");
        assert!(near(hz(&out, 0.8, 1.0), 69), "{}", hz(&out, 0.8, 1.0));
    }
}

#[test]
fn what_a_channel_played_last_is_remembered_by_channel_and_by_chord() {
    // Voices that have ended: what was kept in mind of them stands.
    let gone = |_: u64| None;
    let mut struck = Vec::with_capacity(2);
    assert!(glided_from(&struck, 7, 0, gone).is_nan(), "nothing before the first note");
    remember(&mut struck, 7, 0, (1, 57.0), gone);
    assert!(glided_from(&struck, 7, 0, gone).is_nan(), "nor for a note of its chord");
    remember(&mut struck, 7, 100, (2, 60.0), gone);
    remember(&mut struck, 7, 100, (3, 64.0), gone);
    assert_eq!(glided_from(&struck, 7, 100, gone), 57.0, "a tone of a chord glides from the note before the chord");
    assert_eq!(glided_from(&struck, 7, 200, gone), 64.0, "the next from its last tone");
    // While its voice sounds, the pitch it is at now; and the pitch it was at when the next came.
    let at_62 = |id: u64| (id == 3).then_some(62.0);
    assert_eq!(glided_from(&struck, 7, 200, at_62), 62.0);
    // A note that started before the last one kept in mind changes nothing.
    remember(&mut struck, 7, 50, (4, 40.0), gone);
    assert_eq!(glided_from(&struck, 7, 200, gone), 64.0);
    remember(&mut struck, 7, 300, (5, 48.0), at_62);
    assert_eq!(glided_from(&struck, 7, 300, gone), 62.0);
    assert!(glided_from(&struck, 8, 200, gone).is_nan(), "each channel its own");
    remember(&mut struck, 8, 300, (6, 40.0), gone);
    // Past the room made, the channel that played longest ago makes way, and nothing grows.
    remember(&mut struck, 9, 400, (7, 50.0), gone);
    assert_eq!((struck.len(), struck.capacity()), (2, 2));
    assert!(glided_from(&struck, 7, 500, gone).is_nan());
    assert_eq!((glided_from(&struck, 8, 500, gone), glided_from(&struck, 9, 500, gone)), (40.0, 50.0));
}

#[test]
fn many_slides_in_one_block_each_take_over_at_their_frame() {
    // A4 glides in from A3 from 0.5 s; from 0.55 s ten slides follow 8 ticks apart, the last to E5.
    let slides = (0..10u32).map(|n| Note { start: 4 * STEP + 10 + 8 * n, len: 8, slide: true, ..at(0, 1, if n == 9 { 76 } else { 72 + 2 * (n as u8 % 2) }) });
    let notes = [at(0, 2, 57), Note { porta: true, ..at(4, 12, 69) }].into_iter().chain(slides).collect();
    let p = project(vec![(tone(&[("porta", 250.0)]), notes)]);
    // In blocks of 12000 frames all of them fall in one; in blocks of 1000, a few in each.
    let [small, large] = [1000, 12000].map(|frames| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
        r.play();
        live(&mut r, frames, 1.5)
    });
    for (from, to) in [(0.6, 0.7), (0.75, 0.85), (1.0, 1.4)] {
        let (a, b) = (hz(&small, from, to), hz(&large, from, to));
        assert!((a / b - 1.0).abs() < 0.01, "{from}–{to} s: {a} {b}");
    }
    assert!(near(hz(&large, 1.0, 1.4), 76), "the last slide is heard: {}", hz(&large, 1.0, 1.4));
}

#[test]
fn a_note_played_while_porta_was_off_is_glided_from_when_it_sounds() {
    // C5 echoes at 0.75 s, its voice made while the channel has no porta time; the porta time is
    // set at 0.2 s, before A3 (flagged, at 0.625 s), which glides in from C5, not from the echo
    // still to come. In blocks of 4800 frames A3 and the echo start in one, in blocks of 1000 in two.
    let off = project(vec![(tone(&[("echoes", 1.0), ("echo_time", 9.0)]), vec![at(0, 2, 72), Note { porta: true, ..at(5, 1, 57) }])]);
    let mut on = off.clone();
    assert!(on.channels[0].settings.set("porta", 100.0));
    let heard = [4800, 1000].map(|frames| {
        let mut r = Renderer::new(Arc::new(off.clone()), bank(), SR as f32);
        r.play();
        let mut heard = live(&mut r, frames, 0.2);
        drop(r.install(r.basis().stage(Arc::new(on.clone()))));
        heard.channels[0].extend(live(&mut r, frames, 0.6).channels[0].iter());
        heard
    });
    for out in &heard {
        let falling = [hz(out, 0.63, 0.67), hz(out, 0.68, 0.72)];
        assert!(520.0 > falling[0] && falling[0] > falling[1] && falling[1] > 225.0, "down from C5: {falling:?}");
    }
    let [one, two] = [&heard[0], &heard[1]].map(|out| hz(out, 0.63, 0.67));
    assert!((one / two - 1.0).abs() < 0.01, "{one} {two}");
}

#[test]
fn a_plucked_string_glides_in_from_the_whole_keyboard_away_at_a_bounded_cost() {
    // Eight strings, each G9 then a flagged C-1 at 0.25 s: started ten octaves up, a string
    // would take a thousand steps a frame.
    let strings = |porta: bool| {
        let mut plucked = tone(&[("porta", 250.0)]);
        plucked.plugin = Plugin::new(PluginKind::Pluck);
        let mut r = Renderer::new(
            Arc::new(project((0..8).map(|_| (plucked.clone(), vec![at(0, 1, 127), Note { porta, ..at(2, 8, 0) }])).collect())),
            bank(),
            SR as f32,
        );
        r.play();
        live(&mut r, 1200, 0.25);
        r
    };
    let mut r = strings(true);
    // 50 ms into its glide down from G9 itself, a fifth of the way.
    let heard = live(&mut r, 1200, 0.05);
    let low = r.voices.iter().find(|v| v.key == 0).map(|v| v.pitch());
    assert!(low.is_some_and(|pitch| 95.0 < pitch && pitch < 110.0), "from G9: {low:?}");
    assert!(heard.channels[0].iter().all(|s| s.is_finite() && s.abs() <= 1.0) && energy(&heard, 0.0, 0.05) > 0.0, "and heard");
    // Over the first 50 ms of the glide, the steepest, its work stays within a few times a
    // string played at its own pitch (the quickest of five tries of each).
    let time = |porta: bool| {
        let tries = (0..5).map(|_| {
            let mut r = strings(porta);
            let started = std::time::Instant::now();
            live(&mut r, 1200, 0.05);
            started.elapsed().as_secs_f64()
        });
        tries.fold(f64::INFINITY, f64::min)
    };
    let (gliding, plain) = (time(true), time(false));
    assert!(gliding < plain * 20.0, "{gliding} s against {plain} s");
}

#[test]
fn a_plucked_string_under_its_lowest_pitch_glides_in_from_the_pitch_heard_before_it() {
    // C7, then a flagged C-1 at 0.25 s: the string has no length for C-1 and is tuned to its
    // lowest pitch, but it starts at C7 all the same. Its pitch is how far round its loop the
    // string goes in a frame.
    let mut plucked = tone(&[("porta", 2000.0)]);
    plucked.plugin = Plugin::new(PluginKind::Pluck);
    let p = project(vec![(plucked, vec![at(0, 1, 96), Note { porta: true, ..at(2, 8, 0) }])]);
    let mut r = Renderer::new(Arc::new(p), bank(), SR as f32);
    r.play();
    live(&mut r, 100, 0.25);
    let heard = live(&mut r, 1, 0.002);
    let string = |r: &Renderer| r.voices.iter().find(|v| v.key == 0).and_then(|v| v.string());
    let mut went = 0.0;
    for _ in 0..10 {
        let before = string(&r).unwrap();
        r.render(&mut [0.0; 2]);
        went += (string(&r).unwrap().0 - before.0).rem_euclid(before.1);
    }
    let start = went / 10.0 * SR as f32 / string(&r).unwrap().2;
    assert!((start / loopcraft_dsp::note_hz(96.0) - 1.0).abs() < 0.01, "at C7: {start} Hz");
    assert!(heard.channels[0].iter().any(|s| *s != 0.0), "and heard");
}

#[test]
fn a_block_crowded_with_onsets_and_slides_sounds_as_small_blocks_of_it_do() {
    // Sixteen channels, each with a held note, four flagged notes and ninety-six slides, a tick
    // or two apart within half a second, and sixteen held notes nothing takes over: dozens of
    // onsets and over a thousand slides of their voices in one block of 12000 frames, or a few
    // in each of 48 blocks of 250.
    let notes = |c: u32| {
        let flagged = (0..4).map(move |k| Note { porta: true, start: 1 + 4 * c + 64 * k, ..at(0, 16, 55 + k as u8) });
        let slides = (0..96).map(move |n| Note { start: 2 + c % 4 + n, len: 1, slide: true, ..at(0, 1, 50 + (n % 5) as u8) });
        [at(0, 16, 48)].into_iter().chain(flagged).chain(slides).collect()
    };
    let held = (0..16).map(|_| (tone(&[]), vec![at(0, 16, 60)]));
    let p = project((0..16).map(|c| (Channel { volume: 0.03, ..tone(&[("porta", 50.0)]) }, notes(c))).chain(held).collect());
    let [one, many] = [12000, 250].map(|frames| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
        r.play();
        live(&mut r, frames, 0.5)
    });
    for from in (0..10).map(|n| f64::from(n) * 0.05) {
        let (a, b) = (energy(&one, from, from + 0.05), energy(&many, from, from + 0.05));
        assert!(a > 0.0 && (a / b - 1.0).abs() < 0.01, "{from} s: {a} {b}");
    }
}

#[test]
fn a_legato_note_whose_voice_has_run_out_starts_its_own_and_glides_in_from_the_last_heard() {
    // A sample played as it was recorded, its note held a step and a half; C6 (flagged) comes
    // at 0.25 s, legato, but the voice has ended by then: C6 starts a voice of its own and glides
    // in from C5. A tenth of a second of sample ends before C6, a quarter of a second right
    // there (its last frame the one before C6's); in one block, or in blocks of 1000.
    let heard = [(SR / 10, 12000), (SR / 10, 1000), (SR / 4, 12000), (SR / 4, 1000)].map(|(len, frames)| {
        let mut bank = SampleBank::new();
        bank.insert("short".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![(0..len).map(|i| (i as f32 * 0.1).sin() * 0.5).collect()] }));
        let mut sampler = Plugin::new(PluginKind::Sampler);
        sampler.sample = "short".into();
        let channel = Channel { plugin: sampler, volume: 1.0, ..channel(&[("mono", 1.0), ("porta", 250.0)]) };
        let p = project(vec![(channel, vec![at(0, 3, 60), Note { porta: true, ..at(2, 2, 72) }])]);
        let mut r = Renderer::new(Arc::new(p), Arc::new(bank), SR as f32);
        r.play();
        let heard = live(&mut r, frames, 0.5);
        let x = &heard.channels[0];
        if len == SR / 4 {
            assert!(x[len as usize - 1] != 0.0, "the sample's last frame is heard");
        }
        let c5 = hz(&heard, 0.01, 0.09);
        let rising = [hz(&heard, 0.252, 0.28), hz(&heard, 0.30, 0.33)];
        assert!(x[SR as usize / 4] == 0.0 && x[SR as usize / 4 + 1] != 0.0, "C6 starts at its own frame");
        assert!(
            c5 * 0.99 < rising[0] && rising[0] < c5 * 1.1 && rising[0] < rising[1],
            "{len} frames of sample in blocks of {frames}: from {c5} Hz, {rising:?}"
        );
        rising
    });
    for [a, b] in &heard {
        assert!((a / heard[0][0] - 1.0).abs() < 0.01 && (b / heard[0][1] - 1.0).abs() < 0.01, "{heard:?}");
    }
}

/// A mono sampler channel with a sine of `len` frames, played as recorded on C5, and porta `ms`.
fn short_sample(len: u32, ms: f32, notes: Vec<Note>) -> (Project, Arc<SampleBank>) {
    let mut bank = SampleBank::new();
    bank.insert("short".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![(0..len).map(|i| (i as f32 * 0.1).sin() * 0.5).collect()] }));
    let mut sampler = Plugin::new(PluginKind::Sampler);
    sampler.sample = "short".into();
    let channel = Channel { plugin: sampler, volume: 1.0, ..channel(&[("mono", 1.0), ("porta", ms)]) };
    (project(vec![(channel, notes)]), Arc::new(bank))
}

#[test]
fn legato_notes_after_a_voice_that_ran_out_take_over_the_one_that_started_in_its_place() {
    // A fifth of a second of sample under a note held half a second; E5 at 0.25 s and G5 at
    // 0.375 s, legato. The sample has run out by E5, which starts a voice of its own; G5 glides
    // that one on. One attack, then one glide, whatever the size of the blocks.
    let (p, bank) = short_sample(SR / 5, 50.0, vec![at(0, 4, 60), at(2, 2, 64), at(3, 1, 67)]);
    let heard = [12000, 1000, 250].map(|frames| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
        r.play();
        live(&mut r, frames, 0.5).channels.swap_remove(0)
    });
    for other in &heard[1..] {
        let far = heard[0].iter().zip(other).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(far < 1e-4, "{far}");
    }
    // G5 is heard on E5's voice: a sample started at 0.375 s would still sound at 0.5 s.
    let (e5, g5) = (hz_of(&heard[0], 0.27, 0.36), hz_of(&heard[0], 0.39, 0.4));
    assert!(e5 > 0.0 && g5 > e5, "{e5} {g5}");
    assert!(heard[0][(0.44 * f64::from(SR)) as usize..].iter().all(|s| *s == 0.0), "one sample's length from E5, nothing");
}

/// Renders `p` with `bank` for `secs` in blocks of 24000, 1000 and 250 frames, and asserts all
/// three play the same left channel.
fn same_in_any_blocks(p: &Project, bank: &Arc<SampleBank>, secs: f64) -> Vec<f32> {
    let heard = [24000, 1000, 250].map(|frames| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
        r.play();
        live(&mut r, frames, secs).channels.swap_remove(0)
    });
    for (n, other) in heard.iter().enumerate().skip(1) {
        let far = heard[0].iter().zip(other).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(far < 1e-4, "blocks #{n}: {far}");
    }
    heard[0].clone()
}

#[test]
fn a_legato_note_in_the_amp_delay_of_a_voice_started_in_place_of_one_that_ran_out_starts_its_own() {
    // A tenth of a second of sample a tenth of a second into its note, and a glide of a tenth
    // of a second; E5 (flagged) at 0.25 s, legato, after the sample has run out: E5 starts a
    // voice of its own, sounding from 0.35 s. G5 (flagged) at 0.3 s comes before that voice
    // sounds, so starts one of its own too, from 0.4 s, gliding in from where E5 got to by then.
    // C6 at 0.375 s, legato, takes E5's voice over, the one held there.
    let notes = vec![at(0, 4, 60), Note { porta: true, ..at(2, 2, 64) }, Note { start: 58, len: 24, porta: true, ..at(0, 1, 67) }, at(3, 1, 72)];
    let (mut p, bank) = short_sample(SR / 10, 100.0, notes);
    if let Some(ch) = p.channels.first_mut() {
        assert!(ch.plugin.set(sm::ENV_DELAY, 0.1));
    }
    let heard = same_in_any_blocks(&p, &bank, 0.6);
    // E5's sample has ended by 0.45 s; G5's sounds on.
    let g5 = energy(&AudioBuffer { sample_rate: SR, channels: vec![heard] }, 0.46, 0.5);
    assert!(g5 > 0.0, "{g5}");
    // At 0.41 s, in one block or in blocks of 240 frames: E5's voice glides on to C6 (to E5,
    // a quarter of the way from C5 to E5 at 0.375 s, it would be at E♭5), and G5 has glided in
    // from where it had got to at 0.4 s.
    let [one, many] = [SR as usize * 41 / 100, 240].map(|frames| {
        let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
        r.play();
        live(&mut r, frames, 0.41);
        [64, 67].map(|key| r.voices.iter().find(|v| v.key == key).map_or(0.0, Voice::heard_pitch))
    });
    assert!(one[0] > 64.0 && one[1] > 62.0 && one[1] < 66.0, "{one:?}");
    assert!((one[0] - many[0]).abs() < 0.01 && (one[1] - many[1]).abs() < 0.01, "{one:?} {many:?}");
}

#[test]
fn a_legato_note_that_starts_in_place_of_a_voice_that_ran_out_cuts_off_its_cut_group() {
    // A fifth of a second of sample under a note held half a second, on a channel whose notes
    // cut a held tone off, which an Envelope Controller follows; E5 at 0.25 s (the first frame
    // of a block of 1000 or 250 frames) or just after, legato, after the sample has run out,
    // starts a voice of its own, and cuts the tone off there, whatever the size of the blocks.
    // The controller lets go of the tone there too.
    use loopcraft_project::envelope_controller as ev;
    for start in [48, 49] {
        let (p, bank) = short_sample(SR / 5, 50.0, vec![]);
        let mut sampled = Channel { volume: 0.0, ..p.channels.into_iter().next().unwrap_or_default() };
        assert!(sampled.settings.set("cut", 1.0));
        let held = tone(&[("cut_by", 1.0)]);
        let e5 = Note { start, len: 47, ..at(0, 1, 64) };
        let mut p = project(vec![(sampled, vec![at(0, 4, 60), e5]), (held, vec![at(0, 4, 57)])]);
        let mut envelope = Plugin::new(PluginKind::EnvelopeController);
        for (param, value) in [(ev::ATTACK, 1.0), (ev::DECAY, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0), (ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0)] {
            assert!(envelope.set(param, value));
        }
        p.mixer[1].effects = vec![EffectSlot { plugin: envelope, ..EffectSlot::default() }];
        let heard = same_in_any_blocks(&p, &bank, 0.5);
        let x = AudioBuffer { sample_rate: SR, channels: vec![heard] };
        let (before, after) = (energy(&x, 0.1, 0.24), energy(&x, 0.27, 0.5));
        assert!(before > 0.0 && after == 0.0, "tick {start}: {before} {after}");
        // Where the controller is at 0.24 s and at 0.5 s, in one block to there or in blocks of 240 frames.
        let levels = [(0.24, 5760), (0.24, 240), (0.5, 12000), (0.5, 240)].map(|(secs, frames)| {
            let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
            r.play();
            live(&mut r, frames, secs);
            r.fx.get(1).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN)
        });
        assert!(levels[0] > 0.5 && (levels[0] - levels[1]).abs() < 1e-3, "tick {start}: {levels:?}");
        assert!(levels[2] < 0.01 && (levels[2] - levels[3]).abs() < 1e-3, "tick {start}: {levels:?}");
    }
}

#[test]
fn a_legato_note_whose_voice_a_restarted_note_cut_off_starts_its_own() {
    // A tone held under a note half a second long, which an Envelope Controller follows, and
    // which a restarted note of another channel cuts off just after 0.25 s (its sample ran out):
    // a legato note of the tone's at that frame (its voice fading out), or a few milliseconds
    // later, finds no voice held and starts one of its own, in any size of block. The controller
    // holds on through that note.
    use loopcraft_project::envelope_controller as ev;
    for start in [49, 50] {
        let (p, bank) = short_sample(SR / 5, 50.0, vec![]);
        let mut sampled = Channel { volume: 0.0, ..p.channels.into_iter().next().unwrap_or_default() };
        assert!(sampled.settings.set("cut", 1.0));
        let held = tone(&[("cut_by", 1.0), ("mono", 1.0), ("porta", 50.0)]);
        let (e5, d5) = (Note { start: 49, len: 47, ..at(0, 1, 64) }, Note { start, len: 47, ..at(0, 1, 62) });
        let mut p = project(vec![(sampled, vec![at(0, 4, 60), e5]), (held, vec![at(0, 4, 57), d5])]);
        let mut envelope = Plugin::new(PluginKind::EnvelopeController);
        for (param, value) in [(ev::ATTACK, 1.0), (ev::DECAY, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0), (ev::TRIGGER, 1.0), (ev::CHANNEL, 2.0)] {
            assert!(envelope.set(param, value));
        }
        p.mixer[1].effects = vec![EffectSlot { plugin: envelope, ..EffectSlot::default() }];
        let heard = same_in_any_blocks(&p, &bank, 0.5);
        // D5 from its first frame on, not A4 gliding there.
        let d5 = hz_of(&heard, 0.28, 0.31);
        assert!((d5 / 293.66 - 1.0).abs() < 0.01, "tick {start}: {d5} Hz");
        // Where the controller is at 0.3 s, in one block to there or in blocks of 240 frames.
        let levels = [7200, 240].map(|frames| {
            let mut r = Renderer::new(Arc::new(p.clone()), bank.clone(), SR as f32);
            r.play();
            live(&mut r, frames, 0.3);
            r.fx.get(1).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN)
        });
        assert!(levels[0] > 0.5 && (levels[0] - levels[1]).abs() < 1e-3, "tick {start}: {levels:?}");
    }
}

#[test]
fn a_slide_on_the_frame_of_a_legato_note_that_starts_its_own_voice_bends_it() {
    // A fifth of a second of sample under a note held half a second; at 0.25 s E5, legato,
    // after the sample has run out, starts a voice of its own, and a slide to G5 there bends
    // it, in any size of block: also with a silent channel after it in the rack cutting the
    // sampler's group off there, which cuts the voice that has run out, not E5's. (Its porta time
    // has its note wait as the sampler's do, so it is played after them.)
    let slide = Note { start: 48, len: 6, slide: true, ..at(0, 1, 67) };
    let notes = vec![at(0, 4, 60), Note { start: 48, len: 24, ..at(0, 1, 64) }, slide];
    for cut in [false, true] {
        let (p, bank) = short_sample(SR / 5, 20.0, vec![]);
        let mut sampled = p.channels.into_iter().next().unwrap_or_default();
        assert!(sampled.settings.set("cut_by", 1.0));
        let hit = (Channel { volume: 0.0, ..tone(&[("cut", 1.0), ("porta", 1.0)]) }, if cut { vec![at(2, 1, 60)] } else { vec![] });
        let p = project(vec![(sampled, notes.clone()), hit]);
        let heard = same_in_any_blocks(&p, &bank, 0.5);
        let (c5, g5) = (hz_of(&heard, 0.01, 0.09), hz_of(&heard, 0.3, 0.33));
        assert!((g5 / c5 / 2f64.powf(7.0 / 12.0) - 1.0).abs() < 0.02, "cut {cut}: {c5} Hz, then {g5} Hz");
    }
}

#[test]
fn a_replacement_voice_applies_same_tick_slides_in_order_even_when_a_target_repeats() {
    // The slides to G5 and C6 start with E5's replacement voice. A third slide back to G5
    // has the same destination and duration as the first. The last slide sets the pitch.
    for (keys, expected) in [(&[67, 72][..], 12.0), (&[67, 72, 67][..], 7.0)] {
        let slides = keys.iter().map(|&key| Note { start: 48, len: 6, slide: true, ..at(0, 1, key) });
        let notes = [at(0, 4, 60), Note { start: 48, len: 24, ..at(0, 1, 64) }].into_iter().chain(slides).collect();
        let (p, bank) = short_sample(SR / 5, 20.0, notes);
        let heard = same_in_any_blocks(&p, &bank, 0.5);
        let (c5, to) = (hz_of(&heard, 0.01, 0.09), hz_of(&heard, 0.3, 0.33));
        let semis = 12.0 * (to / c5).log2();
        assert!((semis - expected).abs() < 0.3, "{keys:?}: {c5} Hz, then {to} Hz");
    }
}

#[test]
fn a_note_that_starts_with_a_legato_note_whose_sample_runs_out_there_is_not_cut_by_it() {
    // A quarter of a second of sample under a held C5, its last frame the one before C6's
    // (legato) at 0.25 s, on a channel whose notes cut a tone off; the tone starts at 0.25 s too.
    // C6 starts a voice of its own there, which does not cut the tone off: they start together.
    let (p, bank) = short_sample(SR / 4, 20.0, vec![]);
    let mut sampled = Channel { volume: 0.0, ..p.channels.into_iter().next().unwrap_or_default() };
    assert!(sampled.settings.set("cut", 1.0));
    let tone = tone(&[("cut_by", 1.0)]);
    let p = project(vec![(sampled, vec![at(0, 3, 60), at(2, 2, 72)]), (tone, vec![at(2, 2, 57)])]);
    let heard = same_in_any_blocks(&p, &bank, 0.5);
    let x = AudioBuffer { sample_rate: SR, channels: vec![heard] };
    assert!(energy(&x, 0.3, 0.45) > 0.0, "the tone sounds on");
}

#[test]
fn a_legato_key_let_go_before_it_was_played_is_not_held() {
    // On a mono channel with portamento, C5 is held; between two blocks E5 is pressed and let
    // go. The voice that was to glide to E5 is let go, and nothing holds E5 after it.
    let p = project(vec![(tone(&[("mono", 1.0), ("porta", 50.0)]), vec![])]);
    let mut r = Renderer::new(Arc::new(p), bank(), SR as f32);
    let mut out = vec![0.0f32; 2 * 256];
    r.note_on(0, 60, 0.8);
    r.render(&mut out);
    r.note_on(0, 64, 0.8);
    r.note_off(0, 64);
    for _ in 0..SR as usize / 256 {
        r.render(&mut out);
    }
    let held: Vec<u8> = r.voices.iter().filter(|v| v.held_at(0)).map(|v| v.key).collect();
    assert!(!held.contains(&64), "{held:?}");
}

#[test]
fn releasing_a_pending_legato_key_does_not_retrigger_a_one_shot_sample() {
    let (mut p, bank) = short_sample(SR / 2, 50.0, vec![]);
    assert!(p.channels[0].plugin.set(sm::ONE_SHOT, 1.0));
    let p = Arc::new(p);
    let [release, tapped] = [false, true].map(|tap| {
        let mut r = Renderer::new(p.clone(), bank.clone(), SR as f32);
        let mut out = [0.0; 2 * 256];
        r.note_on(0, 60, 0.8);
        r.render(&mut out);
        assert!(out.iter().any(|s| *s != 0.0), "C5 sounds before release");
        if tap {
            r.note_on(0, 64, 0.8);
            r.note_off(0, 64);
        } else {
            r.note_off(0, 60);
        }
        live(&mut r, 256, 0.5).channels.swap_remove(0)
    });
    assert!(release == tapped, "tapping E5 between blocks should leave only C5's release");
}

#[test]
fn a_slide_on_the_frame_a_sample_runs_out_at_bends_the_voice_its_legato_note_starts() {
    // A quarter of a second of sample under a held C5, its last frame the one before C6's
    // (legato) at 0.25 s, where a slide to E6 is too: C6 starts a voice of its own there, which
    // the slide bends, in any size of block.
    let slide = Note { start: 48, len: 6, slide: true, ..at(0, 1, 76) };
    let (p, bank) = short_sample(SR / 4, 20.0, vec![at(0, 3, 60), at(2, 2, 72), slide]);
    let heard = same_in_any_blocks(&p, &bank, 0.5);
    let (c5, e6) = (hz_of(&heard, 0.01, 0.09), hz_of(&heard, 0.29, 0.32));
    assert!((e6 / c5 / 2f64.powf(16.0 / 12.0) - 1.0).abs() < 0.02, "{c5} Hz, then {e6} Hz");
}

#[test]
fn a_restarted_sampler_voice_starts_its_song_synced_lfo_where_the_song_is() {
    // A sampler whose LFO, a beat long, runs with the song and shakes its volume: a legato note
    // after the sample ran out starts a voice of its own in the middle of a block, with the LFO
    // at its rate and where the song has it, as in blocks of any size.
    let notes = vec![at(0, 4, 60), Note { start: 49, len: 47, ..at(0, 1, 64) }];
    let (mut p, bank) = short_sample(SR / 5, 50.0, notes);
    if let Some(ch) = p.channels.first_mut() {
        for (param, value) in [(sm::LFO_VOLUME, 1.0), (sm::LFO_SYNC, 5.0), (sm::LFO_RUN, 1.0)] {
            assert!(ch.plugin.set(param, value));
        }
    }
    let heard = same_in_any_blocks(&p, &bank, 0.5);
    assert!(energy(&AudioBuffer { sample_rate: SR, channels: vec![heard] }, 0.26, 0.4) > 0.0);
}

#[test]
fn a_slide_bends_the_voice_a_legato_note_held_on_past_it() {
    // A fifth of a second of sample under a note held half a second; E5 at 0.25 s, legato and
    // short, after the sample has run out, starts a voice of its own; G5 takes it over before it
    // ends and holds it on past a slide to C6 at 0.3125 s, which bends it, in any size of block.
    let slide = Note { start: 60, len: 6, slide: true, ..at(0, 1, 72) };
    let notes = vec![at(0, 4, 60), Note { start: 48, len: 6, ..at(0, 1, 64) }, Note { start: 52, len: 30, ..at(0, 1, 67) }, slide];
    let (p, bank) = short_sample(SR / 5, 20.0, notes);
    let heard = same_in_any_blocks(&p, &bank, 0.5);
    let (g5, c6) = (hz_of(&heard, 0.285, 0.31), hz_of(&heard, 0.34, 0.36));
    assert!(c6 > g5 * 1.2, "{g5} Hz, then {c6} Hz");
}

#[test]
fn a_cut_meant_for_a_voice_that_ran_out_cuts_the_one_started_in_its_place() {
    // A fifth of a second of sample under a note held half a second; E5 at 0.25 s, legato,
    // after it has run out, starts a voice of its own. A silent channel cuts the group off at
    // 0.37 s, before that sample ends (by 0.41 s): E5 is cut off there, whatever the size of
    // the blocks.
    let (p, bank) = short_sample(SR / 5, 50.0, vec![]);
    let mut sampled = p.channels.into_iter().next().unwrap_or_default();
    assert!(sampled.settings.set("cut_by", 1.0));
    let cutter = Channel { volume: 0.0, ..tone(&[("cut", 1.0)]) };
    let p = project(vec![(sampled, vec![at(0, 4, 60), at(2, 2, 64)]), (cutter, vec![Note { start: 71, ..at(0, 1, 60) }])]);
    let heard = same_in_any_blocks(&p, &bank, 0.5);
    let x = AudioBuffer { sample_rate: SR, channels: vec![heard] };
    let (before, after) = (energy(&x, 0.3, 0.36), energy(&x, 0.38, 0.5));
    assert!(before > 0.0 && after == 0.0, "{before} {after}");
}

/// [`hz`] of a left channel at [`SR`].
fn hz_of(x: &[f32], from: f64, to: f64) -> f64 {
    hz(&AudioBuffer { sample_rate: SR, channels: vec![x.to_vec()] }, from, to)
}

#[test]
fn a_frame_a_voice_does_not_play_is_no_pitch_it_was_heard_at() {
    // A quarter of a second of sample under a held C5; at 0.25 s, as the sample ends, C9
    // (flagged) takes over, legato, with a glide of a millisecond. The voice ends at that frame
    // without playing it: C9 starts a voice of its own, gliding up from C5, not from a glide
    // step the old voice never played.
    let (p, bank) = short_sample(SR / 4, 1.0, vec![at(0, 3, 60), Note { porta: true, ..at(2, 2, 108) }]);
    let mut r = Renderer::new(Arc::new(p), bank, SR as f32);
    r.play();
    live(&mut r, SR as usize / 4, 0.25);
    r.render(&mut [0.0; 2]);
    // One frame of 24 into its 48-semitone glide.
    let up = r.voices.iter().find(|v| v.key == 108).map(Voice::heard_pitch);
    assert!(up.is_some_and(|pitch| (pitch - 62.0).abs() < 0.01), "{up:?}");
}

#[test]
fn a_portamento_note_glides_in_from_where_the_note_before_it_got_to() {
    // A3, then A4 at 0.25 s gliding in from it over 400 ms, but cut off on the way by A2 at 0.5 s:
    // A4 got about five eighths of the way up, and A2 glides down from there, not from A4.
    let p = project(vec![(
        tone(&[("mono", 1.0), ("porta", 400.0)]),
        vec![at(0, 1, 57), Note { porta: true, ..at(2, 1, 69) }, Note { porta: true, ..at(4, 4, 45) }],
    )]);
    let out = render(&p);
    let start = hz(&out, 0.502, 0.53);
    let (low, high) = (loopcraft_dsp::note_hz(62.0), loopcraft_dsp::note_hz(66.0));
    assert!(f64::from(low) < start && start < f64::from(high), "from where A4 was: {start} Hz");
}

#[test]
fn a_legato_note_further_than_a_glide_goes_is_glided_from_where_its_glide_arrives() {
    // C#1, then B6 seventy semitones up at 0.25 s, legato: the glide stops four octaves up, at
    // C#5. A flagged note after it glides in from there.
    let p = project(vec![(tone(&[("mono", 1.0), ("porta", 50.0)]), vec![at(0, 4, 25), at(2, 2, 95), Note { porta: true, ..at(6, 2, 60) }])]);
    let id = p.channels[0].id;
    let mut r = Renderer::new(Arc::new(p), bank(), SR as f32);
    r.play();
    let heard = live(&mut r, 1000, 0.7);
    assert!(near(hz(&heard, 0.3, 0.45), 73), "{}", hz(&heard, 0.3, 0.45));
    assert_eq!(glided_from(&r.struck, id, u64::MAX, sounding(&r.voices)), 73.0);
}

#[test]
fn a_note_that_never_sounds_is_never_glided_from() {
    // A Sampler with no sample makes no voice: nothing is kept in mind.
    let mut r = Renderer::new(Arc::new(project(vec![(Channel { plugin: Plugin::new(PluginKind::Sampler), ..channel(&[]) }, vec![])])), bank(), SR as f32);
    r.note_on(0, 57, 1.0);
    live(&mut r, 1000, 0.1);
    assert_eq!((r.voice_count(), r.struck.len()), (0, 0));
}

#[test]
fn the_pitch_memory_has_room_for_the_rack_made_when_the_project_is_staged() {
    let p = |channels: usize| project((0..channels).map(|_| (tone(&[]), vec![])).collect());
    let mut r = Renderer::new(Arc::new(p(3)), bank(), SR as f32);
    assert_eq!(r.struck.capacity(), 4);
    r.note_on(0, 57, 1.0);
    live(&mut r, 1000, 0.05);
    drop(r.install(r.basis().stage(Arc::new(p(300)))));
    assert_eq!((r.struck.capacity(), r.struck.len()), (512, 1), "grown, and what was remembered moved over");
    drop(r.install(r.basis().stage(Arc::new(p(2)))));
    assert_eq!((r.struck.capacity(), r.struck.len()), (512, 1), "never shrunk under the renderer");
    // A channel taken out of the rack is forgotten with it.
    let mut fewer = p(3);
    fewer.channels.remove(0);
    drop(r.install(r.basis().stage(Arc::new(fewer))));
    assert!(r.struck.is_empty());
}

#[test]
fn the_polyphony_limit_ends_the_oldest_held_note() {
    let play = |set: &[(&str, f32)]| render(&project(vec![(tone(set), vec![at(0, 8, 57), at(2, 6, 64), at(4, 4, 69)])]));
    let (all, two, one) = (play(&[]), play(&[("max_voices", 2.0)]), play(&[("max_voices", 1.0)]));
    assert_eq!(all.channels[0][..11900], two.channels[0][..11900], "two notes fit");
    let level = |out: &AudioBuffer| energy(out, 0.7, 0.95);
    assert!(level(&all) > level(&two) * 1.2 && level(&two) > level(&one) * 1.2, "{} {} {}", level(&all), level(&two), level(&one));
    assert!(near(hz(&one, 0.3, 0.45), 64) && near(hz(&one, 0.6, 0.95), 69), "the newest note is the one heard");
}

#[test]
fn a_delayed_hit_applies_the_voice_limit_when_it_sounds() {
    let note = |start, key| Note { start, key, len: PPQ, ..Note::default() };
    let mut p = project(vec![(tone(&[("max_voices", 1.0), ("offset", 100.0)]), vec![note(92, 69)])]);
    p.patterns.push(Default::default());
    p.patterns[1].notes.insert(p.channels[0].id, vec![note(84, 57)]);
    let clip =
        |track, len| Clip { track, start: 0, len, offset: 0, source: ClipSource::Pattern { index: track }, muted: false, group: 0, audio: Default::default() };
    // The first clip queues A4 at the beat. A3 from the other placement starts after
    // that beat but before A4 sounds, so A4 must still take its one voice.
    let hear = |len, frames| {
        let clips = vec![clip(0, len), clip(1, 2 * PPQ)];
        let mut r = Renderer::new(Arc::new(Project { clips, ..p.clone() }), bank(), SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        live(&mut r, frames, 0.95)
    };
    for frames in [128, 4096] {
        let (short, long) = (hear(PPQ, frames), hear(2 * PPQ, frames));
        assert!(near(hz(&short, 0.54, 0.575), 57));
        assert!(near(hz(&short, 0.7, 0.9), 69));
        let ratio = energy(&short, 0.7, 0.9) / energy(&long, 0.7, 0.9);
        assert!((ratio - 1.0).abs() < 0.01, "one voice with either clip length in blocks of {frames}: {ratio}");
    }
}

#[test]
fn a_late_hat_rings_past_the_pattern_wrap_and_each_placement() {
    let mut p = Project { tempo: 140.0, ..Project::default() };
    let hit = Note { start: 372, len: 12, key: 60, ..Note::default() };
    p.patterns[0].notes.insert(p.channels[2].id, vec![hit]);
    let clip =
        |start| Clip { track: 0, start, len: 384, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() };
    p.clips = vec![clip(0), clip(384)];
    let hear = |p: &Project, mode| render_offline(Arc::new(p.clone()), bank(), 8000, mode, 0.5);
    let bar = 4.0 * 60.0 / 140.0;
    let check = |out: &AudioBuffer, end: f64, offset: f64| {
        let expected = end - bar * 12.0 / 384.0 + offset;
        assert_eq!(energy(out, end - 0.1, expected - 0.001), 0.0);
        assert!(energy(out, expected, expected + 0.03) > 0.0, "missing hit at {expected}");
    };
    for offset in [40.0, 60.0] {
        assert!(p.channels[2].settings.set("offset", offset));
        let seconds = f64::from(offset) / 1000.0;
        check(&hear(&p, PlayMode::Pattern(0)), bar, seconds);
        let song = hear(&p, PlayMode::Song);
        check(&song, bar, seconds);
        check(&song, bar * 2.0, seconds);
    }

    // Across a live wrap, even when the last block is shorter than the delay.
    let mut r = Renderer::new(Arc::new(p), bank(), 8000.0);
    r.play();
    let mut out = vec![0.0; 2 * 15000];
    for block in out.chunks_mut(128) {
        r.render(block);
    }
    let wrap = (bar * 8000.0).ceil() as usize;
    assert!(out[..2 * wrap].iter().all(|s| *s == 0.0));
    assert!(out[2 * wrap..].iter().any(|s| s.abs() > 1e-4));
}

#[test]
fn a_range_ending_on_a_whole_frame_keeps_the_delayed_hit_in_its_tail() {
    let mut p = Project { tempo: 140.0, ..Project::default() };
    assert!(p.channels[2].settings.set("offset", 60.0));
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { start: 372, len: 12, ..Note::default() }]);
    p.clips.push(Clip { track: 0, start: 0, len: 768, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() });
    // The first bar is exactly 75600 frames. Adding up blocks in ticks can fall just short.
    let render = |end| render_span(Arc::new(p.clone()), bank(), 44100, PlayMode::Song, Some((0, end)), 0.5);
    let (short, body) = render(384);
    let (whole, _) = render(768);
    assert_eq!(body, 75600);
    assert!(short.channels[0][..body].iter().all(|s| *s == 0.0));
    assert!(short.channels[0][body..].iter().any(|s| s.abs() > 1e-4));
    assert!(short.channels[0] == whole.channels[0][..short.frames()], "the tail plays the same single hit as the longer range");

    // Neither tick 372 nor its delayed onset at 385.44 lies in this window. In a live
    // loop the missing membership check would schedule a new hit on every lap.
    let range = Some((380, 384));
    let p = Arc::new(p);
    let (empty, _) = render_span(p.clone(), bank(), 44100, PlayMode::Song, range, 0.5);
    assert_eq!(empty.peak(), 0.0);
    let mut r = Renderer::new(p, bank(), 44100.0);
    r.mode = PlayMode::Song;
    r.set_loop(range);
    r.seek(380.0);
    r.play();
    let mut out = vec![0.0; 2 * 4096];
    for block in out.chunks_mut(256) {
        r.render(block);
    }
    assert!(out.iter().all(|s| *s == 0.0));
}

#[test]
fn stopping_a_pad_cancels_only_its_own_delayed_slide() {
    use loopcraft_project::perform::{LaunchMode, Quantize};

    // Both pads use one synth. The second holds A3 and slides to E4 after the beat.
    // The first pad slides it on to A4 a little later, unless stopped at that beat.
    let slide = |start, key| Note { start, key, len: 4, slide: true, ..Note::default() };
    let pad =
        |track| Clip { track, start: 0, len: PPQ, offset: 0, source: ClipSource::Pattern { index: track }, muted: false, group: 0, audio: Default::default() };
    let mut p = project(vec![(tone(&[("offset", 100.0)]), vec![slide(92, 69)])]);
    p.patterns.push(Default::default());
    p.patterns[1].notes.insert(p.channels[0].id, vec![at(0, 8, 57), slide(80, 64)]);
    p.clips = vec![pad(0), pad(1)];
    for (mode, stop, expected) in [(LaunchMode::Trigger, false, 69), (LaunchMode::Trigger, true, 64), (LaunchMode::Loop, true, 64)] {
        let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
        r.mode = PlayMode::Song;
        r.perform(true, 0.0);
        r.launch(0, Some(0), mode, Quantize::None);
        r.launch(1, Some(1), LaunchMode::Trigger, Quantize::None);
        r.play();
        r.render(&mut [0.0; 256]);
        if stop {
            assert_eq!(r.launch(0, None, mode, Quantize::Beat), Some(f64::from(PPQ)));
        }
        let out = live(&mut r, 128, 0.9);
        assert!(near(hz(&out, 0.2, 0.4), 57));
        assert!(near(hz(&out, 0.7, 0.85), expected), "{mode:?}, stop {stop}");
    }
}

#[test]
fn a_slice_between_the_written_and_delayed_start_does_not_repeat_the_hit() {
    let mut p = project(vec![(hat(false, &[("offset", 60.0)]), vec![at(4, 1, 60)])]);
    let whole = Clip { track: 0, start: 0, len: 384, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() };
    p.clips.push(whole.clone());
    let hear = |p: &Project| render_offline(Arc::new(p.clone()), bank(), 8000, PlayMode::Song, 0.5);
    let once = hear(&p);
    assert!(energy(&once, 0.56, 0.6) > 0.0);
    p.clips = vec![Clip { len: 100, ..whole.clone() }, Clip { start: 100, offset: 100, len: 284, ..whole }];
    for resume in [false, true] {
        p.play_cut_notes = resume;
        assert!(hear(&p).channels == once.channels, "resume {resume}");
    }
    p.clips[0].muted = true;
    assert!(hear(&p).channels == once.channels, "the right piece alone can resume the pending hit");
    p.play_cut_notes = false;
    assert!(hear(&p).channels == once.channels, "the hit has not started at the cut");
    // At 120 BPM the hit written at 96 sounds at 107.52. A trim after it
    // really does cut the note and must not restart it with the option off.
    p.clips[1].start = 110;
    p.clips[1].offset = 110;
    assert_eq!(hear(&p).peak(), 0.0);
}

// At 140 BPM and 14336 Hz a tick takes exactly 64 frames. Compare both a range
// export and a live seek with the same samples from uninterrupted playback.
fn seek_range(p: &Project, from: Tick) -> AudioBuffer {
    render_span(Arc::new(p.clone()), bank(), 14336, PlayMode::Song, Some((from, 480)), 0.0).0
}

fn check_seek(p: &Project, from: Tick, through: &AudioBuffer, looping: bool) {
    let expected = &through.channels[0][(from - 368) as usize * 64..];
    assert!(expected.iter().any(|s| s.abs() > 1e-4));
    assert!(seek_range(p, from).channels[0] == expected);
    let mut r = Renderer::new(Arc::new(p.clone()), bank(), 14336.0);
    r.mode = PlayMode::Song;
    if looping {
        r.set_loop(Some((from, 480)));
    }
    r.seek(f64::from(from));
    r.play();
    let mut out = vec![0.0; 2 * expected.len()];
    for block in out.chunks_mut(if looping { 2 * expected.len() } else { 2 * 64 }) {
        r.render(block);
    }
    assert!(out.iter().step_by(2).eq(expected));
}

#[test]
fn a_seek_recovers_a_delayed_hit_from_the_previous_pattern_placement() {
    let mut p = Project { tempo: 140.0, ..Project::default() };
    assert!(p.channels[2].settings.set("offset", 60.0));
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { start: 372, len: 12, key: 60, ..Note::default() }]);
    let clip =
        |start| Clip { track: 0, start, len: 384, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() };
    p.clips = vec![clip(0), clip(384)];
    let through = seek_range(&p, 368);
    // The first hit plays at tick 385.44.
    for from in [384, 385] {
        check_seek(&p, from, &through, false);
    }
    assert_eq!(seek_range(&p, 386).peak(), 0.0);
    p.clips[0].muted = true;
    assert_eq!(seek_range(&p, 384).peak(), 0.0);
}

#[test]
fn seeking_into_a_slice_before_a_delayed_hit_keeps_its_full_gate_once() {
    let mut p = Project { tempo: 140.0, ..Project::default() };
    assert!(p.channels[2].settings.set("offset", 100.0));
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { start: 372, len: 12, key: 60, ..Note::default() }]);
    let piece =
        |start, len| Clip { track: 0, start, len, offset: start, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() };
    p.clips.push(piece(0, 480));
    let through = seek_range(&p, 368);
    // The hit at 394.4 sounds six ticks into a seek to 388.
    assert_eq!(through.channels[0][20 * 64..].iter().position(|s| s.abs() > 1e-4).unwrap() / 64, 6);
    for resume in [true, false] {
        p.play_cut_notes = resume;
        p.clips = vec![piece(384, 96)];
        for adjacent in [false, true] {
            if adjacent {
                p.clips.push(piece(0, 384));
            }
            assert!(seek_range(&p, 368).channels == through.channels);
            check_seek(&p, 388, &through, false);
            assert_eq!(seek_range(&p, 396).peak(), 0.0, "no restart after the hit");
        }
    }
    // A piece ending at 392 can pass on the hit from the left but cannot start one.
    p.clips[0].len = 8;
    assert!(seek_range(&p, 368).channels == through.channels);
    check_seek(&p, 388, &through, true);
    p.clips[1].muted = true;
    assert_eq!(seek_range(&p, 388).peak(), 0.0);
    p.clips[1].muted = false;
    p.clips.push(piece(392, 88));
    check_seek(&p, 388, &through, true);
}

#[test]
fn timing_tuning_and_levels_reach_the_sound() {
    let kick = |set: &[(&str, f32)], swing: f32| {
        let mut p = project(vec![(Channel { settings: settings(set), volume: 1.0, ..Channel::default() }, vec![at(1, 1, 60)])]);
        p.channels[0].plugin = Plugin::new(PluginKind::DrumSynth);
        p.swing = swing;
        render(&p)
    };
    let onset = |out: &AudioBuffer| out.channels[0].iter().position(|s| s.abs() > 1e-4).unwrap() as i64;
    // The second sixteenth is at 3000 frames; full swing makes it a third of a step (1000 frames) late.
    assert!((onset(&kick(&[], 0.0)) - 3000).abs() <= 2 && (onset(&kick(&[], 1.0)) - 4000).abs() <= 2);
    assert!((onset(&kick(&[("swing", 0.5)], 1.0)) - 3500).abs() <= 2 && (onset(&kick(&[("swing", 0.0)], 1.0)) - 3000).abs() <= 2);
    assert!((onset(&kick(&[("offset", 50.0)], 0.0)) - 4200).abs() <= 2 && (onset(&kick(&[("offset", -50.0)], 0.0)) - 1800).abs() <= 2);

    let play = |set: &[(&str, f32)], note: Note| render(&project(vec![(tone(set), vec![note])]));
    let plain = play(&[], at(0, 4, 57));
    assert!(
        near(hz(&play(&[("coarse", 12.0)], at(0, 4, 57)), 0.1, 0.45), 69)
            && near(hz(&play(&[("coarse", -12.0), ("fine", 100.0)], at(0, 4, 57)), 0.1, 0.45), 46)
    );
    assert_eq!(play(&[("key_low", 58.0)], at(0, 4, 57)).peak(), 0.0, "outside its key range the channel is silent");
    assert_eq!(play(&[("gate", 0.5)], at(0, 8, 57)), plain, "half of twice the length");
    let soft = Note { vel: 0.5, ..at(0, 4, 57) };
    let level = |out: &AudioBuffer| (energy(out, 0.1, 0.4) / energy(&plain, 0.1, 0.4)).sqrt();
    assert!((level(&play(&[], soft.clone())) - 0.5).abs() < 0.01 && (level(&play(&[("vel_amount", 0.0)], soft.clone())) - 1.0).abs() < 0.01);
    assert!((level(&play(&[("fixed_vel", 0.25)], soft)) - 0.25).abs() < 0.01);
}

#[test]
fn a_layer_plays_both_children_from_the_song_and_from_the_keys() {
    let mut p = project(vec![(Channel { volume: 0.0, ..tone(&[]) }, vec![at(0, 4, 60)]), (tone(&[]), vec![]), (tone(&[("coarse", 7.0)]), vec![])]);
    (p.channels[1].insert, p.channels[2].insert) = (1, 2);
    p.channels[0].settings.layer = vec![p.channels[1].id, p.channels[2].id];
    let mut block = vec![0.0f32; 4800];
    let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
    r.play();
    r.render(&mut block);
    assert!(r.voice_count() == 3 && r.peaks[1][0] > 0.1 && r.peaks[2][0] > 0.1, "{:?}", r.peaks);
    let out = AudioBuffer { sample_rate: SR, channels: vec![block.iter().step_by(2).copied().collect()] };
    let alone = render(&project(vec![(tone(&[]), vec![at(0, 4, 60)])]));
    assert!(energy(&out, 0.03, 0.1) > energy(&alone, 0.03, 0.1) * 1.5, "two tones");
    // A muted child stays out.
    p.channels[2].muted = true;
    let mut r = Renderer::new(Arc::new(p.clone()), bank(), SR as f32);
    r.play();
    r.render(&mut block);
    assert!(r.peaks[1][0] > 0.1 && r.peaks[2][0] == 0.0);

    // A key held on the layer holds its children, and letting go lets them go.
    p.channels[2].muted = false;
    let mut r = Renderer::new(Arc::new(p), bank(), SR as f32);
    r.note_on(0, 60, 1.0);
    r.render(&mut block);
    assert!(r.voice_count() == 3 && r.peaks[1][0] > 0.1 && r.peaks[2][0] > 0.1);
    r.note_off(0, 61);
    r.render(&mut block);
    assert_eq!(r.voice_count(), 3, "another key is not this one");
    r.note_off(0, 60);
    for _ in 0..20 {
        r.render(&mut block);
    }
    assert_eq!((r.voice_count(), r.peaks[1][0]), (0, 0.0));

    // The layer removed while its key is held: the children it holds are let go, and the key
    // coming up on what is now the first channel ends nothing else.
    r.note_on(0, 60, 1.0);
    r.render(&mut block);
    let mut rest = (*r.project()).clone();
    rest.channels.remove(0);
    r.set_project(Arc::new(rest));
    r.play();
    r.note_off(0, 60);
    for _ in 0..20 {
        r.render(&mut block);
    }
    assert!(r.playing && r.voice_count() == 0 && block.iter().all(|s| *s == 0.0));
}

#[test]
fn a_held_key_arpeggiates_and_echoes_until_it_comes_up() {
    let p = project(vec![
        (tone(&[("arp", 1.0), ("arp_range", 2.0)]), vec![]),
        (tone(&[("echoes", 4.0)]), vec![]),
        (tone(&[("mono", 1.0), ("porta", 100.0)]), vec![]),
    ]);
    let mut r = Renderer::new(Arc::new(p), bank(), SR as f32);
    let mut block = vec![0.0f32; 6000];
    let mut heard = Vec::new();
    r.note_on(0, 57, 1.0);
    assert_eq!(r.voice_count(), MAX_EVENTS);
    for _ in 0..2 {
        r.render(&mut block);
        heard.extend(block.iter().step_by(2).copied());
    }
    let out = AudioBuffer { sample_rate: SR, channels: vec![heard] };
    assert!(near(hz(&out, 0.02, 0.09), 57) && near(hz(&out, 0.145, 0.215), 69), "{} {}", hz(&out, 0.02, 0.09), hz(&out, 0.145, 0.215));
    r.note_off(0, 57);
    assert!(r.voice_count() <= 5, "the steps to come are gone: {}", r.voice_count());
    for _ in 0..4 {
        r.render(&mut block);
    }
    assert_eq!(r.voice_count(), 0);

    r.note_on(1, 57, 1.0);
    assert_eq!(r.voice_count(), 5);
    r.note_off(1, 57);
    assert_eq!(r.voice_count(), 1, "the echoes of a released key are not played");
    // Stopping drops what waits, whoever asked for it.
    r.note_on(1, 57, 1.0);
    r.stop();
    for _ in 0..4 {
        r.render(&mut block);
    }
    assert_eq!(r.voice_count(), 0);

    // Legato on a mono channel: one voice, which the last key pressed holds.
    r.note_on(2, 57, 1.0);
    r.render(&mut block);
    r.note_on(2, 69, 1.0);
    assert_eq!(r.voice_count(), 1);
    r.note_off(2, 57);
    r.render(&mut block);
    assert_eq!(r.voice_count(), 1, "the first key coming up does not end the note");
    r.note_off(2, 69);
    for _ in 0..8 {
        r.render(&mut block);
    }
    assert_eq!(r.voice_count(), 0);
}

#[test]
fn a_random_arpeggio_renders_the_same_every_time() {
    let song = |set: &[(&str, f32)]| {
        let chords = vec![at(0, 8, 60), at(0, 8, 64), at(0, 8, 67), at(8, 8, 62), at(8, 8, 65), at(8, 8, 69)];
        Arc::new(project(vec![(tone(set), chords), (hat(false, &[("echoes", 2.0)]), vec![at(0, 1, 60), at(6, 1, 60)])]))
    };
    let random = song(&[("arp", 4.0), ("arp_rate", 2.0), ("arp_range", 2.0), ("echoes", 1.0), ("echo_feedback", 0.4)]);
    let offline = render_offline(random.clone(), bank(), SR, PlayMode::Pattern(0), 1.0);
    assert_eq!(offline, render_offline(random.clone(), bank(), SR, PlayMode::Pattern(0), 1.0), "bit for bit");
    assert_ne!(offline, render_offline(song(&[("arp", 1.0), ("arp_rate", 2.0), ("arp_range", 2.0)]), bank(), SR, PlayMode::Pattern(0), 1.0));
    assert!(offline.peak() > 0.05 && offline.peak() <= 1.0);
    // The live renderer, block by block as the export takes them, plays the same samples.
    let mut r = Renderer::new(random, bank(), SR as f32);
    r.looping = false;
    r.play();
    let mut block = [0.0f32; 2048];
    for chunk in offline.channels[0].as_chunks::<1024>().0.iter().take(40) {
        r.render(&mut block);
        assert!(chunk.iter().zip(block.iter().step_by(2)).all(|(a, b)| a == b));
    }
}

#[test]
fn settings_from_a_damaged_file_never_make_noise_or_a_crash() {
    let mut p = project(vec![(tone(&[]), (0..16).map(|step| at(step, 3, 60)).collect()), (hat(true, &[]), vec![at(0, 1, 60)])]);
    for values in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30] {
        for (i, layer) in [vec![1, 2, 2, 77], vec![2, 1]].into_iter().enumerate() {
            let v = values;
            p.channels[i].settings = ChannelSettings {
                layer,
                max_voices: v,
                porta: v,
                cut: v,
                cut_by: v,
                arp_range: v,
                arp_rate: v,
                arp_gate: v,
                arp_repeat: v,
                echoes: v,
                echo_time: v,
                echo_feedback: v,
                echo_pitch: v,
                echo_pan: v,
                swing: v,
                offset: v,
                gate: v,
                coarse: 0.0,
                fine: v,
                vel_amount: v,
                fixed_vel: v,
                bend_range: v,
                arp: 1.0,
                mono: v,
                key_low: 0.0,
                key_high: 127.0,
            };
        }
        let out = render(&p);
        assert!(out.frames() >= SR as usize * 2);
    }
}
