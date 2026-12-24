//! The Drum Pads: each pad its own file on its own key, what a pad's settings make of a hit, the
//! choke groups, and that a kit neither allocates once it is warm nor puts out anything but
//! finite, bounded sound. Its fingerprint is pinned here, as the other instruments' are in
//! [`super::tests_exact`].

use loopcraft_project::{Channel, Note, Plugin, PluginKind, drum_pads as dp};

use super::bench::looping;
use super::voice::Voice;
use super::*;

const SR: u32 = 16000;

fn mono(frames: Vec<f32>) -> Arc<AudioBuffer> {
    Arc::new(AudioBuffer { sample_rate: SR, channels: vec![frames] })
}

/// A kit with a file on each of its first `loaded` pads (`pad0`, `pad1`…), and `set` of pad `pad`'s settings.
fn kit(loaded: usize, set: &[(usize, usize, f32)]) -> Channel {
    let mut plugin = Plugin::new(PluginKind::DrumPads);
    for pad in 0..loaded {
        assert!(plugin.set_pad(pad, &format!("pad{pad}")));
    }
    for &(pad, param, value) in set {
        assert!(plugin.set(pad * dp::STRIDE + param, value));
    }
    Channel { plugin, ..Channel::default() }
}

/// A bank where pad `n`'s file is `frames` frames of the level `(n + 1) / 20`.
fn levels(frames: usize) -> SampleBank {
    let mut bank = SampleBank::new();
    for pad in 0..dp::PADS {
        bank.insert(format!("pad{pad}"), mono(vec![(pad + 1) as f32 / 20.0; frames]));
    }
    bank
}

/// A bank whose first pad plays a ramp from 0 up to (not including) 1 over `frames`.
fn ramp(frames: usize) -> SampleBank {
    let mut bank = SampleBank::new();
    bank.insert("pad0".into(), mono((0..frames).map(|i| i as f32 / frames as f32).collect()));
    bank
}

fn hit(ch: &Channel, bank: &SampleBank, key: u8, vel: f32) -> Option<Voice> {
    Voice::new(0, ch, bank, None, SR as f32, key, vel, 0.0, 0, 10.0, 0.0)
}

/// The left side of a full hit of the first pad, to its end.
fn first(ch: &Channel, bank: &SampleBank) -> Vec<f32> {
    let mut voice = hit(ch, bank, 60, 1.0).unwrap();
    std::iter::from_fn(|| voice.next()).map(|(l, _)| l).take(100_000).collect()
}

#[test]
fn each_pad_plays_its_own_file_on_its_own_key_and_no_other_key_plays() {
    let (ch, bank) = (kit(dp::PADS, &[]), levels(50));
    for pad in 0..dp::PADS {
        let mut voice = hit(&ch, &bank, 60 + pad as u8, 1.0).unwrap();
        let played: Vec<(f32, f32)> = std::iter::from_fn(|| voice.next()).collect();
        // Once and to its end, whatever the note's length (ten frames here), on both sides.
        assert_eq!(played, vec![((pad + 1) as f32 / 20.0, (pad + 1) as f32 / 20.0); 50], "pad {pad}");
    }
    assert!(hit(&ch, &bank, 59, 1.0).is_none() && hit(&ch, &bank, 76, 1.0).is_none() && hit(&ch, &bank, 0, 1.0).is_none());
    // A pad without a file, one whose file is not there and a muted one are silent.
    assert!(hit(&kit(3, &[]), &bank, 63, 1.0).is_none());
    assert!(hit(&ch, &SampleBank::new(), 60, 1.0).is_none());
    assert!(hit(&kit(dp::PADS, &[(2, dp::MUTE, 1.0)]), &bank, 62, 1.0).is_none());
    assert_eq!(PluginKind::DrumPads.params().len(), dp::COUNT);
}

#[test]
fn a_pads_settings_shape_its_hit() {
    let bank = ramp(8);
    let shot = |set: &[(usize, f32)]| first(&kit(1, &set.iter().map(|(param, value)| (0, *param, *value)).collect::<Vec<_>>()), &bank);
    let whole: Vec<f32> = (0..8).map(|i| i as f32 / 8.0).collect();
    assert_eq!(shot(&[]), whole);
    assert_eq!(shot(&[(dp::REVERSE, 1.0)]), whole.iter().rev().copied().collect::<Vec<_>>());
    assert_eq!(shot(&[(dp::START, 0.25), (dp::END, 0.75)]), whole[2..6]);
    assert_eq!(shot(&[(dp::START, 0.75), (dp::END, 0.25)]), whole[2..6], "a start after the end swaps them");
    assert_eq!(shot(&[(dp::START, 0.5), (dp::END, 0.5)]), [0.0; 0], "an empty region plays nothing");
    assert_eq!(shot(&[(dp::LEVEL, 2.0)]), whole.iter().map(|x| x * 2.0).collect::<Vec<_>>());
    // An octave up is over in half the time; a hundred cents are a semitone.
    assert_eq!(shot(&[(dp::TUNE, 12.0)]), [0.0, 0.25, 0.5, 0.75]);
    assert_eq!(shot(&[(dp::TUNE, 11.0), (dp::FINE, 100.0)]).len(), 4);
    assert_eq!(shot(&[(dp::TUNE, -12.0)]).len(), 16);
    // The pad's pan is the hit's, on top of the note's own.
    let panned = kit(1, &[(0, dp::PAN, -0.75)]);
    assert_eq!(Voice::new(0, &panned, &bank, None, SR as f32, 60, 1.0, 0.5, 0, 10.0, 0.0).unwrap().pan, -0.25);
    // The kit's level is every pad's, and its pitch is the channel's.
    let mut quiet = kit(1, &[]);
    assert!(quiet.plugin.set(dp::MASTER, 0.5));
    assert_eq!(first(&quiet, &bank), whole.iter().map(|x| x * 0.5).collect::<Vec<_>>());
    assert_eq!(first(&Channel { pitch: 12.0, ..kit(1, &[]) }, &bank).len(), 4);
}

#[test]
fn a_hit_comes_up_dies_away_and_takes_as_much_of_its_velocity_as_asked() {
    let mut bank = SampleBank::new();
    bank.insert("pad0".into(), mono(vec![1.0; SR as usize]));
    let shot = |set: &[(usize, f32)]| first(&kit(1, &set.iter().map(|(param, value)| (0, *param, *value)).collect::<Vec<_>>()), &bank);
    let (plain, slow) = (shot(&[]), shot(&[(dp::ATTACK, 0.1)]));
    assert_eq!((plain.len(), plain[0], plain[15999]), (16000, 1.0, 1.0), "as it comes, the file as it is");
    assert!((slow[799] - 0.5).abs() < 0.01 && slow[1600] == 1.0 && slow[15999] == 1.0, "{} after half the attack", slow[799]);
    // What is left after the decay's time is under a hundredth, and the hit ends once nothing is heard.
    let short = shot(&[(dp::DECAY, 0.1)]);
    assert!(short[0] > 0.99 && short[1600] < 0.01 && short.len() < 4000 && short.len() > 1600, "{} frames, {} at the decay", short.len(), short[1600]);
    assert!(short.windows(2).all(|w| w[1] < w[0]));
    // The mixer scales a voice by its velocity: with none of it heeded, the pad makes up for it.
    let at = |heeded: f32, vel: f32| {
        let mut ch = kit(1, &[]);
        assert!(ch.plugin.set(dp::VELOCITY, heeded));
        let mut voice = hit(&ch, &bank, 60, vel).unwrap();
        voice.next().unwrap().0 * voice.vel
    };
    assert_eq!((at(1.0, 0.5), at(0.0, 0.5), at(0.0, 1.0)), (0.5, 1.0, 1.0));
    assert!((at(0.5, 0.5) - 0.75).abs() < 1e-6 && at(0.0, 0.0) == 0.0);
}

/// Two seconds of pad 1 from the start and pad 2 (which `set` may silence, to hear only what it does to the other) a beat in, at 120 BPM.
fn two_hits(second: u8, set: &[(usize, usize, f32)]) -> AudioBuffer {
    let mut bank = SampleBank::new();
    bank.insert("pad0".into(), mono(vec![0.5; SR as usize * 2]));
    bank.insert("pad1".into(), mono(vec![0.25; 160]));
    let mut p = Project { tempo: 120.0, channels: Vec::new(), ..Project::default() };
    let ch = p.add_channel(Channel { volume: 1.0, ..kit(2, set) }).unwrap();
    let notes = vec![Note { key: 60, start: 0, len: 6, vel: 1.0, ..Note::default() }, Note { key: second, start: PPQ, len: 6, vel: 1.0, ..Note::default() }];
    p.patterns[0].notes.insert(p.channels[ch].id, notes);
    render_offline(Arc::new(p), Arc::new(bank), SR, PlayMode::Pattern(0), 0.0)
}

/// The level of the left side `secs` in.
fn level(out: &AudioBuffer, secs: f32) -> f32 {
    out.channels[0][(secs * SR as f32) as usize].abs()
}

#[test]
fn a_hit_cuts_off_the_pads_of_its_choke_group_and_no_others() {
    let heard = |set: &[(usize, usize, f32)]| {
        let out = two_hits(61, &[&[(1, dp::LEVEL, 0.0)], set].concat());
        (level(&out, 0.25), level(&out, 0.504), level(&out, 0.53), super::tests::biggest_step(&out.channels[0][7990..8200]))
    };
    let free = heard(&[]);
    assert!(free.0 > 0.1 && free.2 == free.0, "ungrouped, the long pad rings on under the short one: {free:?}");
    let choked = heard(&[(0, dp::CHOKE, 3.0), (1, dp::CHOKE, 3.0)]);
    assert!(choked.0 == free.0 && choked.2 == 0.0, "the group's next hit cuts it off: {choked:?}");
    // Over five milliseconds, not at once: part of it is still there four in, and nothing jumps.
    assert!(choked.1 > 0.0 && choked.1 < choked.0 && choked.3 < choked.0 / 50.0, "{choked:?}");
    let apart = heard(&[(0, dp::CHOKE, 3.0), (1, dp::CHOKE, 4.0)]);
    assert_eq!(apart, free, "another group leaves it alone");
}

#[test]
fn a_pad_in_a_choke_group_cuts_its_own_ring_when_it_is_struck_again() {
    let (free, choked) = (two_hits(60, &[]), two_hits(60, &[(0, dp::CHOKE, 1.0)]));
    assert!(level(&free, 0.6) > level(&free, 0.4) * 1.9, "ungrouped, the two hits ring together");
    assert_eq!(level(&choked, 0.6), level(&choked, 0.4), "grouped, only the later one is left");
    assert!(level(&choked, 0.502) > level(&choked, 0.4) && level(&choked, 0.506) == level(&choked, 0.4), "five milliseconds after it struck");
}

/// A kit of sixteen tuned, panned, enveloped and grouped pads, every one struck on every beat.
fn busy() -> (Arc<Project>, Arc<SampleBank>) {
    let mut bank = SampleBank::new();
    for pad in 0..dp::PADS {
        let hz = 110.0 * (pad + 1) as f32;
        let tone = |i: usize| (i as f32 * hz * std::f32::consts::TAU / 44100.0).sin() * 0.5 * (1.0 - i as f32 / 22050.0);
        let sides = if pad % 2 == 0 { vec![(0..22050).map(tone).collect()] } else { vec![(0..22050).map(tone).collect(), vec![0.1; 22050]] };
        bank.insert(format!("pad{pad}"), Arc::new(AudioBuffer { sample_rate: if pad % 3 == 0 { 44100 } else { 32000 }, channels: sides }));
    }
    let mut ch = Channel { volume: 0.2, insert: 1, ..kit(dp::PADS, &[]) };
    for pad in 0..dp::PADS {
        let turn = pad as f32 / 15.0;
        let set = [
            (dp::LEVEL, 0.5 + turn),
            (dp::PAN, turn * 2.0 - 1.0),
            (dp::TUNE, (pad as f32 - 8.0) * 1.5),
            (dp::FINE, turn * 50.0),
            (dp::START, turn * 0.2),
            (dp::END, 1.0 - turn * 0.2),
            (dp::ATTACK, turn * 0.02),
            (dp::DECAY, if pad % 4 == 0 { dp::RINGS } else { 0.05 + turn }),
            (dp::REVERSE, (pad % 5 == 0).into()),
            (dp::CHOKE, (pad % 4) as f32),
        ];
        for (param, value) in set {
            assert!(ch.plugin.set(pad * dp::STRIDE + param, value));
        }
    }
    assert!(ch.plugin.set(dp::VELOCITY, 0.6));
    let mut p = Project { channels: Vec::new(), ..Project::default() };
    let at = p.add_channel(ch).unwrap();
    let notes = (0..8u32).flat_map(|half| (0..dp::PADS as u32).map(move |pad| (half, pad))).map(|(half, pad)| Note {
        key: 60 + pad as u8,
        start: half * PPQ / 2 + pad * 3,
        len: 6,
        vel: 0.4 + (pad % 4) as f32 * 0.2,
        pan: if pad % 2 == 0 { -0.3 } else { 0.3 },
        fine: (pad % 3) as f32 * 0.1,
        cutoff: 0.0,
        resonance: 0.0,
        release: 0.0,
        slide: false,
        muted: false,
        porta: false,
        color: 0,
    });
    p.patterns[0].notes.insert(p.channels[at].id, notes.collect());
    (Arc::new(p), Arc::new(bank))
}

#[test]
fn a_warm_kit_allocates_nothing() {
    let (project, bank) = busy();
    for block in [64, 1024] {
        let (mut r, mut buf) = (looping(&project, &bank, 44100), vec![0.0f32; block * 2]);
        let mut play = |r: &mut Renderer, secs: usize| (0..secs * 44100 / block).map(|_| r.render(&mut buf)).count();
        play(&mut r, 6);
        let warm = (r.load.allocations, r.held());
        play(&mut r, 6);
        assert_eq!((r.load.allocations, r.held()), warm, "{block} frames a block");
        assert!(r.voice_count() > 0);
    }
}

/// What the busy kit sounds like, bit for bit: pinned where and why the fingerprints of
/// [`super::tests_exact`] are.
const KIT: u64 = 0x0ccb_374f_0e6c_6754;

#[test]
fn the_kit_is_what_it_was_bit_for_bit() {
    let (project, bank) = busy();
    let (mut r, mut buf) = (looping(&project, &bank, 44100), vec![0.0f32; 512]);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut loudest = 0.0f32;
    for _ in 0..(3 * 44100 / 256) {
        r.render(&mut buf);
        for s in &buf {
            hash = (hash ^ u64::from(s.to_bits())).wrapping_mul(0x0100_0000_01b3);
            loudest = loudest.max(s.abs());
        }
    }
    assert!(loudest > 0.05 && loudest <= 1.0, "{loudest}");
    assert!(!cfg!(all(target_os = "windows", target_arch = "x86_64")) || hash == KIT, "the kit {hash:#018x}");
}

#[test]
fn no_setting_makes_a_pad_anything_but_finite_and_bounded() {
    let mut bank = SampleBank::new();
    let tone = |hz: f32| (0..SR as usize).map(|i| (i as f32 * hz / SR as f32 * std::f32::consts::TAU).sin()).collect::<Vec<f32>>();
    bank.insert("pad0".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: vec![tone(220.0), tone(3100.0)] }));
    // Hostile audio too: nothing in it, a rate of nothing, sides of different lengths.
    bank.insert("pad1".into(), Arc::new(AudioBuffer { sample_rate: SR, channels: Vec::new() }));
    bank.insert("pad2".into(), Arc::new(AudioBuffer { sample_rate: 0, channels: vec![tone(100.0)] }));
    bank.insert("pad3".into(), Arc::new(AudioBuffer { sample_rate: u32::MAX, channels: vec![tone(100.0), vec![1.0; 3]] }));
    let params = PluginKind::DrumPads.params();
    let mut turns = vec![kit(4, &[])];
    for (index, d) in params.iter().enumerate().take(dp::STRIDE).chain(params.iter().enumerate().skip(dp::MASTER)) {
        for end in [d.min, d.max] {
            let mut ch = kit(4, &[]);
            // (Of each of the four pads at once.)
            for pad in 0..if index < dp::STRIDE { 4 } else { 1 } {
                assert!(ch.plugin.set(pad * dp::STRIDE + index, end));
            }
            turns.push(ch);
        }
    }
    for end in [0.0, 1.0] {
        let mut ch = kit(4, &[]);
        for (index, d) in params.iter().enumerate() {
            ch.plugin.set(index, d.min + (d.max - d.min) * end);
        }
        turns.push(Channel { pitch: 48.0 * (end * 2.0 - 1.0), ..ch });
    }
    // A file from elsewhere: no parameters at all, and more files than pads.
    let mut bare = kit(4, &[]);
    bare.plugin.params.clear();
    bare.plugin.samples = vec!["pad0".into(); 40];
    turns.push(bare);
    for ch in turns {
        for (key, vel) in [(60, 1.0), (61, 0.0), (62, 1.5), (63, 0.3), (99, 1.0)] {
            let Some(mut voice) = Voice::new(0, &ch, &bank, None, SR as f32, key, vel, 0.0, 0, 10.0, 0.0) else { continue };
            voice.tune(60.0);
            voice.seed(u32::MAX);
            let (frames, peak) = std::iter::from_fn(|| voice.next())
                .take(400_000)
                .fold((0, 0.0f32), |(n, peak), (l, r)| (n + 1, if l.is_finite() && r.is_finite() { peak.max(l.abs()).max(r.abs()) } else { f32::INFINITY }));
            // Every hit ends (the longest: a second, two octaves down at a quarter of the rate), and none is louder than its levels allow.
            assert!(frames < 400_000 && peak <= 2.0 * 2.0 * 1.5 * 1.6, "key {key} at {vel}: {frames} frames, peak {peak}, {:?}", ch.plugin.params);
        }
    }
}
