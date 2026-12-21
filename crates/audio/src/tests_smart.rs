use super::*;
use loopcraft_project::{EffectSlot, Note, Plugin, PluginKind};

/// A kick on the first beat into `effect` on its mixer track, at 8 kHz. The pattern does not loop.
fn renderer(effect: Plugin, smart_disable: bool) -> Renderer {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Note::default()]);
    p.mixer[1].effects = vec![EffectSlot { plugin: effect, smart_disable, ..EffectSlot::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.looping = false;
    r.play();
    r
}

fn render(r: &mut Renderer, seconds: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let mut block = vec![0.0f32; 1000];
    for _ in 0..seconds * 16 {
        r.render(&mut block);
        out.extend_from_slice(&block);
    }
    out
}

#[test]
fn a_smart_disabled_effect_sounds_the_same_and_sleeps_through_silence() {
    // A large, bright room: the tail lasts for seconds.
    let reverb = || {
        let mut reverb = Plugin::new(PluginKind::Reverb);
        for (param, value) in [("size", 1.0), ("damp", 0.0), ("wet", 1.0)] {
            assert!(reverb.set_by_id(param, value), "{param}");
        }
        reverb
    };
    let (mut plain, mut smart) = (renderer(reverb(), false), renderer(reverb(), true));
    // The note and the reverb's tail: not a sample differs.
    let (a, b) = (render(&mut plain, 3), render(&mut smart, 3));
    assert!(a.iter().any(|s| s.abs() > 0.05) && a[16000 * 2..].iter().any(|s| s.abs() > 1e-4), "a note with a tail two seconds later");
    assert!(a == b, "smart disable changes nothing that can be heard");
    assert_eq!((plain.effects_asleep(), smart.effects_asleep()), (0, 0), "the tail keeps the effect awake");

    // Long after the tail has gone the effect is left out, and what is left is silence.
    let rest = render(&mut smart, 60);
    render(&mut plain, 60);
    assert_eq!((plain.effects_asleep(), smart.effects_asleep()), (0, 1));
    assert!(rest[rest.len() - 16000..].iter().all(|s| s.abs() <= fx::SILENT));

    // The first sound to reach it wakes it within the block: the two play alike again.
    for r in [&mut plain, &mut smart] {
        r.note_on(0, 60, 0.8);
    }
    let (a, b) = (render(&mut plain, 1), render(&mut smart, 1));
    assert_eq!(smart.effects_asleep(), 0);
    let apart = a.iter().zip(&b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(a.iter().any(|s| s.abs() > 0.05) && apart < 1e-4, "{apart}");
}

#[test]
fn a_delay_is_not_put_to_sleep_before_its_echo() {
    // One echo four beats (two seconds) after the kick, and nothing fed back.
    let mut delay = Plugin::new(PluginKind::Delay);
    for (param, value) in [("time", 4.0), ("feedback", 0.0), ("wet", 1.0)] {
        assert!(delay.set_by_id(param, value), "{param}");
    }
    let out = render(&mut renderer(delay, true), 3);
    assert!(out[..16000 * 2].iter().rev().take(8000).all(|s| s.abs() <= fx::SILENT), "silence for half a second before the echo");
    assert!(out[16000 * 2..].iter().any(|s| s.abs() > 0.05), "and the echo still plays");
}

#[test]
fn a_peak_controller_lets_its_target_back_up_while_its_track_is_quiet() {
    use loopcraft_project::{Channel, STEP, Target};
    // One kick that a Peak Controller with a slow release hears, ducking a pad held on track 2.
    let ducked = |smart_disable: bool| {
        let mut p = Project { tempo: 120.0, ..Project::default() };
        let kick = p.channels[0].id;
        p.patterns[0].notes.insert(kick, vec![Note::default()]);
        let pad = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
        p.patterns[0].notes.insert(p.channels[pad].id, vec![Note { len: 64 * STEP, ..Note::default() }]);
        let mut follower = Plugin::new(PluginKind::PeakController);
        for (param, value) in [("release", 1000.0), ("amount", -1.0), ("mute", 1.0)] {
            assert!(follower.set_by_id(param, value), "{param}");
        }
        let link = Some(Target::InsertVolume { insert: 2 });
        p.mixer[1].effects = vec![EffectSlot { plugin: follower, link, smart_disable, ..EffectSlot::default() }];
        let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
        r.looping = false;
        r.play();
        (render(&mut r, 6), r.effects_asleep())
    };
    let ((plain, _), (smart, asleep)) = (ducked(false), ducked(true));
    assert_eq!(asleep, 0, "a controller still letting go is not asleep");
    let energy = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>();
    assert!(energy(&plain[8000 * 5..]) > energy(&plain[..4000]) * 2.0, "the pad comes back up as the kick's level is let go");
    let apart = plain.iter().zip(&smart).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(apart < 1e-4, "smart disable leaves the pad ducked as the kick's track goes quiet: {apart}");
}

#[test]
fn a_peak_controller_leaves_its_target_at_base_once_asleep() {
    // A kick heard by a Peak Controller with a slow release: long after, smart disable leaves it
    // out, and what is left of its level must not hold its target a hair off Base (with Base 0.5
    // and Amount -1 on a switch, that hair keeps the switch off).
    let mut follower = Plugin::new(PluginKind::PeakController);
    for (param, value) in [("release", 1000.0), ("amount", -1.0), ("mute", 1.0)] {
        assert!(follower.set_by_id(param, value), "{param}");
    }
    let mut r = renderer(follower, true);
    render(&mut r, 40);
    assert_eq!(r.effects_asleep(), 1, "the controller sleeps once its level is let go");
    let level = r.fx.get(1).and_then(|chain| chain.level(0));
    assert_eq!(level, Some(0.0), "asleep, the controller leaves its target at Base");
}
