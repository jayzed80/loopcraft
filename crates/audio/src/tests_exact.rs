//! Every instrument and every effect bit for bit, and what a block may not cost.
//!
//! The busy song of [`super::tests_realtime`] pins the realtime path; these pin the sound of each
//! plugin on its own, as it comes and with every parameter turned to two other places, and of the
//! stress project of [`super::bench`], which has all of them at once. They were taken before the
//! renderer was made cheaper and held through it: a change that is meant to cost less and sound
//! the same leaves them alone. The counters at the end are what stands in for a clock in CI.

use loopcraft_project::{Plugin, PluginKind};

use super::bench::{bank, busy_input, effects, feed, generators, looping, one_effect, plugin, solo, stress};
use super::*;

const SR: u32 = 44100;
const BLOCK: usize = 256;
/// As a plugin comes, and with every parameter a quarter and four fifths of the way up its range.
const TURNED: [Option<f32>; 3] = [None, Some(0.25), Some(0.8)];
const PINNED: bool = cfg!(all(target_os = "windows", target_arch = "x86_64"));

fn hash(bits: impl Iterator<Item = u32>) -> u64 {
    bits.fold(0xcbf2_9ce4_8422_2325, |hash, s| (hash ^ u64::from(s)).wrapping_mul(0x0100_0000_01b3))
}

/// `secs` of `r` in blocks, as bits.
fn played(r: &mut Renderer, secs: f32) -> Vec<u32> {
    let mut buf = vec![0.0f32; BLOCK * 2];
    let blocks = (secs * SR as f32) as usize / BLOCK;
    (0..blocks)
        .flat_map(|_| {
            r.render(&mut buf);
            buf.iter().map(|s| s.to_bits()).collect::<Vec<_>>()
        })
        .collect()
}

/// A second and a half of an instrument's chord, per turn of its parameters.
fn instrument(kind: PluginKind) -> u64 {
    let kit = bank();
    hash(TURNED.iter().flat_map(|turned| played(&mut looping(&solo(plugin(kind, *turned)), &kit, SR), 1.5)))
}

/// Half a second of sound through an effect, half a second of its tail and a quarter more of
/// sound, per turn of its parameters.
fn effect(kind: PluginKind) -> u64 {
    let input = busy_input(SR);
    let heard = TURNED.iter().flat_map(|turned| {
        let ((mut chain, impulses, slots), mut at) = (one_effect(plugin(kind, *turned), SR), 0);
        let mut bufs: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; BLOCK]);
        let mut out = Vec::new();
        for (blocks, silent) in [(86, false), (86, true), (43, false)] {
            for _ in 0..blocks {
                feed(&mut chain, &slots, &impulses, &input, &mut at, &mut bufs, SR, silent);
                out.extend(bufs[0].iter().chain(&bufs[1]).map(|s| s.to_bits()));
            }
        }
        out
    });
    hash(heard)
}

/// The fingerprints of every instrument, of every effect, and of four seconds of the stress
/// project: pinned where the others are, for the same reason. The effects' was re-taken once,
/// when a tail that has died away under [`fx::FAINT`] began to be let go in silence: with that
/// floor at zero the value before, 0x7a17_656d_2575_265f, still holds (the half second of silence
/// in it is where ten of the effects' last bits, 300 dB down, became zeros). The effects' and the
/// stress project's were re-taken again when the Lo-Fi's hiss and crackle began to follow the
/// transport: they now come in over the first 20 ms the song plays (0x7525_d576_8246_e15b and
/// 0xa31e_6bf0_cbea_c763). And again when the Envelope Controller joined the effects: it is one
/// more in the list, and the stress project hands its tracks their effects by place in that list.
/// With it left out of the list, the Lo-Fi's values still hold. The instruments' was re-taken
/// when the Slicer's mode gained a third choice (Markers): a quarter of the way up its range now
/// cuts at the transients rather than into equal parts (before, 0x1003_0e9d_02fe_bf92). The
/// instruments' and the stress project's were re-taken when the Piano joined the instruments: it is
/// one more in the list, and the stress project hands its channels their instruments by place in
/// that list. With it left out of the list, the instruments' value before, 0x6887_8695_1993_cf36,
/// still holds (the stress project's was 0x4c99_f9e5_a00a_c46f). The effects' and the stress
/// project's were re-taken when the Delay's line grew from 8 s to 16 s for half speed: where it
/// reads between two samples is rounded to a longer line, and only the Delay's own fingerprint
/// moved (with the 8 s line, 0x482f_b354_a8f7_b577 and 0x8334_e89e_fdd4_b288 still hold).
const INSTRUMENTS: u64 = 0x9104_3fab_b770_5392;
const EFFECTS: u64 = 0xab34_69b8_7517_8c9f;
const STRESS: u64 = 0xb47b_49d4_343f_5dfa;

#[test]
fn every_instrument_and_effect_is_what_it_was_bit_for_bit() {
    let each = |kinds: Vec<PluginKind>, of: fn(PluginKind) -> u64| kinds.into_iter().map(|kind| (kind, of(kind))).collect::<Vec<_>>();
    let (instruments, effects) = (each(generators().collect(), instrument), each(effects().collect(), effect));
    let all = |each: &[(PluginKind, u64)]| hash(each.iter().flat_map(|(_, hash)| [*hash as u32, (*hash >> 32) as u32]));
    let stress = hash(played(&mut looping(&stress(), &bank(), SR), 4.0).into_iter());
    // Which one it was is in the output of a failed run.
    for (kind, hash) in instruments.iter().chain(&effects) {
        println!("{kind:?} {hash:#018x}");
    }
    let now = (all(&instruments), all(&effects), stress);
    assert!(!PINNED || now == (INSTRUMENTS, EFFECTS, STRESS), "instruments {:#018x}, effects {:#018x}, stress {:#018x}", now.0, now.1, now.2);
}

/// What an effect makes of sound, `secs` of nothing at all and sound again, twice over: the
/// output as a fingerprint, and how many frames it was handed to work on.
fn through_silence(kind: PluginKind, turned: Option<f32>, secs: usize) -> (u64, u64) {
    let (input, before) = (busy_input(SR), cost::counted().1);
    let ((mut chain, impulses, slots), mut at) = (one_effect(turned.map_or_else(|| short(kind), |_| plugin(kind, turned)), SR), 0);
    let mut bufs: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; BLOCK]);
    let mut out = Vec::new();
    for (blocks, silent) in [(43, false), (secs * 172, true), (43, false), (172, true), (43, false)] {
        for _ in 0..blocks {
            feed(&mut chain, &slots, &impulses, &input, &mut at, &mut bufs, SR, silent);
            out.extend(bufs[0].iter().chain(&bufs[1]).map(|s| s.to_bits()));
        }
    }
    (hash(out.into_iter()), cost::counted().1 - before)
}

/// An effect as it comes, but with the reverb at its smallest and the delay without feedback:
/// as they come, their tails take longer to die away than a test has.
fn short(kind: PluginKind) -> Plugin {
    let mut plugin = plugin(kind, None);
    match kind {
        PluginKind::Reverb => plugin.set(0, 0.0),
        PluginKind::Delay => plugin.set(1, 0.0),
        _ => false,
    };
    plugin
}

/// The effects that are passed by once nothing comes in and nothing is left in them, but for the
/// Delay, whose line is longer than the silence here, and the Transient Shaper, whose slowest
/// follower takes ten seconds to get there.
const RESTFUL: [PluginKind; 9] = {
    use PluginKind::*;
    [Reverb, Eq, Compressor, Filter, Distortion, Limiter, Widener, ParametricEq, Multiband]
};

#[test]
fn an_effect_at_rest_sounds_as_if_it_had_run() {
    for kind in effects() {
        for turned in TURNED {
            let rested = through_silence(kind, turned, 8);
            cost::no_rest(true);
            let run = through_silence(kind, turned, 8);
            cost::no_rest(false);
            assert_eq!(rested.0, run.0, "{kind:?} turned {turned:?}");
            // And as it comes, each of these did rest: much of the silence cost it nothing.
            assert!(turned.is_some() || !RESTFUL.contains(&kind) || rested.1 < run.1 * 3 / 4, "{kind:?} worked on {} of {} frames", rested.1, run.1);
        }
    }
}

/// The denormal numbers a tail dies away through are many times slower than any others, so a
/// silent track used to cost more than a loud one. No clock here: twenty seconds after its input
/// stopped, an effect's memory is empty, and arithmetic on zeros is as fast as any.
#[test]
fn a_long_silence_leaves_nothing_dying_away_in_an_effect() {
    let input = busy_input(SR);
    for kind in effects() {
        let ((mut chain, impulses, slots), mut at) = (one_effect(short(kind), SR), 0);
        let mut bufs: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; BLOCK]);
        for (blocks, silent) in [(86, false), (20 * 172, true)] {
            (0..blocks).for_each(|_| feed(&mut chain, &slots, &impulses, &input, &mut at, &mut bufs, SR, silent));
        }
        // The Lo-Fi's hiss never stops and neither does the Vocoder's own carrier, and their
        // filters are fed by those: nothing dies away there.
        assert!(chain.empty() || matches!(kind, PluginKind::LoFi | PluginKind::Vocoder), "{kind:?}");
        assert!(bufs[0].iter().chain(&bufs[1]).all(|s| *s == 0.0) || kind == PluginKind::LoFi, "{kind:?} still sounds");
    }
}

#[test]
fn a_silent_project_hands_its_effects_nothing_to_work_on() {
    // The stress project with nothing playing and, on every mixer track, effects that can rest.
    let mut p = (*stress()).clone();
    p.channels.iter_mut().for_each(|ch| ch.muted = true);
    for (n, slot) in p.mixer.iter_mut().flat_map(|insert| &mut insert.effects).enumerate() {
        slot.plugin = plugin(RESTFUL[n % RESTFUL.len()], None);
    }
    let mut r = looping(&Arc::new(p), &bank(), SR);
    let before = cost::counted().1;
    let out = played(&mut r, 2.0);
    assert_eq!((cost::counted().1 - before, out.iter().all(|s| *s == 0)), (0, true));
    // With a note playing they are handed every frame of what it reaches.
    let mut r = looping(&stress(), &bank(), SR);
    played(&mut r, 0.5);
    assert!(cost::counted().1 > before);
}

#[test]
fn a_song_that_stands_still_works_out_its_coefficients_once() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, EffectSlot, parametric_eq as peq};
    let mut p = (*solo(plugin(PluginKind::SuperSaw, None))).clone();
    p.mixer[1].effects =
        [PluginKind::Eq, PluginKind::ParametricEq, PluginKind::Vocoder].map(|kind| EffectSlot { plugin: plugin(kind, None), ..EffectSlot::default() }).into();
    let kit = bank();
    let mut r = looping(&Arc::new(p.clone()), &kit, SR);
    played(&mut r, 0.25);
    let warm = cost::counted().0;
    assert!(warm > 0, "an equalizer's bands and a vocoder's were worked out as they started");
    played(&mut r, 2.0);
    assert_eq!(cost::counted().0, warm, "and not again");
    // A band that automation moves is worked out again, block by block: that one and no other.
    let len = p.pattern_len(0);
    let clip = |track: usize, source: ClipSource| Clip { track, start: 0, len, offset: 0, source, muted: false, group: 0, audio: Default::default() };
    p.clips.extend([clip(0, ClipSource::Pattern { index: 0 }), clip(1, ClipSource::Automation { index: 0 })]);
    let target = Target::EffectParam { insert: 1, slot: 1, param: peq::GAIN + 2 };
    p.automation.push(AutomationClip { target, points: vec![AutoPoint::at(0, 0.2), AutoPoint::at(len, 0.9)], ..AutomationClip::default() });
    let mut r = looping(&Arc::new(p), &kit, SR);
    played(&mut r, 0.25);
    let (warm, blocks) = (cost::counted().0, (0.5 * SR as f32) as u64 / BLOCK as u64);
    played(&mut r, 0.5);
    assert_eq!(cost::counted().0 - warm, 2 * blocks, "one band a side a block");
}
