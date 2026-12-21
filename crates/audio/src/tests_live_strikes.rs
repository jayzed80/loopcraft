//! A step written where a key was struck live ([`Renderer::struck_live`]): the key sounds it, so
//! the playhead's first arrival at the step does not start it a second time, wherever the
//! channel's timing puts it; another note in the cell plays as written, and the next lap, or a
//! seek, plays the step again.

use super::*;
use loopcraft_project::{Channel, Note, Plugin, PluginKind, STEP};

/// A pattern-mode renderer at `tempo` with one Triple Osc channel `set` as given: the renderer,
/// the project, the channel's index and its id.
fn rig(tempo: f32, set: &[(&str, f32)]) -> (Renderer, Project, usize, u32) {
    let mut p = Project { tempo, ..Project::default() };
    p.patterns[0].notes.clear();
    let mut channel = Channel { plugin: Plugin::new(PluginKind::TripleOsc), ..Channel::default() };
    for (id, value) in set {
        assert!(channel.settings.set(id, *value), "{id}");
    }
    let ch = p.add_channel(channel).unwrap();
    let id = p.channels[ch].id;
    p.patterns[0].bars = 1;
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 48000.0);
    r.play();
    (r, p, ch, id)
}

/// Renders short blocks until the playhead is at `tick` (in the next lap when it is past it):
/// the voices started on the way, and the energy played.
fn run_to(r: &mut Renderer, tick: f64) -> (usize, f32) {
    let mut block = vec![0.0f32; 512];
    let (mut started, mut energy, mut wrapped, mut voices) = (0, 0.0, r.pos_ticks() <= tick, r.voice_count());
    while !(wrapped && r.pos_ticks() >= tick) {
        let last = r.pos_ticks();
        r.render(&mut block);
        wrapped |= r.pos_ticks() < last;
        started += r.voice_count().saturating_sub(voices);
        voices = r.voice_count();
        energy += block.iter().map(|s| s * s).sum::<f32>();
    }
    (started, energy)
}

/// The key struck two ticks before the third step: it sounds, and `notes` (the step written for it among them) are written.
fn strike(r: &mut Renderer, p: &mut Project, (ch, id): (usize, u32), notes: Vec<Note>) {
    run_to(r, 2.0 * f64::from(STEP) - 2.0);
    r.note_on(ch, 60, 1.0);
    let struck = r.pos_ticks();
    p.patterns[0].notes.insert(id, notes);
    r.set_project(Arc::new(p.clone()));
    r.struck_live(0, id, 2 * STEP, 60, struck, false);
}

#[test]
fn a_strike_rounded_into_the_next_lap_sounds_once_across_the_wrap() {
    // Two ticks before the end of the one-bar pattern: its step is the next lap's first.
    let (mut r, mut p, ch, id) = rig(120.0, &[]);
    run_to(&mut r, 382.0);
    r.note_on(ch, 60, 1.0);
    let struck = r.pos_ticks();
    p.patterns[0].notes.insert(id, vec![Note { start: 0, key: 60, ..Note::default() }]);
    r.set_project(Arc::new(p));
    r.struck_live(0, id, 0, 60, struck, true);
    assert_eq!(run_to(&mut r, f64::from(STEP)).0, 0, "the wrap and the step after it start no second voice");
    r.note_off(ch, 60);
    assert_eq!(run_to(&mut r, f64::from(STEP)).0, 1, "a lap later it plays");

    // Told only after the playhead wrapped (the frontend a frame behind): a step still ahead is let be once.
    let (mut r, mut p, ch, id) = rig(120.0, &[("offset", 50.0)]);
    run_to(&mut r, 382.0);
    r.note_on(ch, 60, 1.0);
    run_to(&mut r, 2.0);
    p.patterns[0].notes.insert(id, vec![Note { start: 0, key: 60, ..Note::default() }]);
    r.set_project(Arc::new(p));
    r.struck_live(0, id, 0, 60, 382.0, true);
    assert_eq!(run_to(&mut r, f64::from(STEP)).0, 0);
    assert_eq!(run_to(&mut r, f64::from(STEP)).0, 1);
}

#[test]
fn a_late_channel_sounds_a_struck_step_once_then_plays_it_on_the_next_lap() {
    // At 180 BPM a step is 83 ms: 100 ms late, the step plays more than a step after the strike.
    let (mut r, mut p, ch, id) = rig(180.0, &[("offset", 100.0)]);
    strike(&mut r, &mut p, (ch, id), vec![Note { start: 2 * STEP, key: 60, ..Note::default() }]);
    assert_eq!(run_to(&mut r, 5.0 * f64::from(STEP)).0, 0, "the playhead passing the late step starts no second voice");
    r.note_off(ch, 60);
    assert_eq!(run_to(&mut r, 5.0 * f64::from(STEP)).0, 1, "the next lap plays it");
}

#[test]
fn half_speed_preserves_a_live_strike_until_the_written_step() {
    let (mut r, mut p, ch, id) = rig(120.0, &[]);
    strike(&mut r, &mut p, (ch, id), vec![Note { start: 2 * STEP, key: 60, ..Note::default() }]);
    r.set_half_speed(true);
    assert_eq!(run_to(&mut r, 3.0 * f64::from(STEP)).0, 0);
    r.note_off(ch, 60);
    assert_eq!(run_to(&mut r, 3.0 * f64::from(STEP)).0, 1);
}

#[test]
fn half_speed_preserves_a_note_across_a_playlist_split() {
    let (mut r, mut p, _, id) = rig(120.0, &[]);
    p.play_cut_notes = true;
    p.patterns[0].notes.insert(id, vec![Note { start: 0, len: 4 * STEP, ..Note::default() }]);
    p.clips = [0, 2 * STEP]
        .map(|start| loopcraft_project::Clip {
            start,
            offset: start,
            len: 2 * STEP,
            track: 0,
            source: loopcraft_project::ClipSource::Pattern { index: 0 },
            muted: false,
            group: 0,
            audio: Default::default(),
        })
        .into();
    r.set_project(Arc::new(p));
    r.mode = PlayMode::Song;
    assert_eq!(run_to(&mut r, f64::from(STEP)).0, 1);
    r.set_half_speed(true);
    assert_eq!(run_to(&mut r, 3.0 * f64::from(STEP)).0, 0);
}

#[test]
fn a_longer_note_in_the_struck_cell_plays_as_written() {
    let long = Note { start: 2 * STEP, len: 4 * STEP, key: 60, ..Note::default() };
    let step = Note { start: 2 * STEP, key: 60, ..Note::default() };
    let window = |r: &mut Renderer| {
        run_to(r, 5.0 * f64::from(STEP));
        run_to(r, 5.8 * f64::from(STEP)).1
    };
    // What the long note alone plays where only it still sounds.
    let (mut alone, mut p, _, id) = rig(120.0, &[]);
    p.patterns[0].notes.insert(id, vec![long.clone()]);
    alone.set_project(Arc::new(p));
    let heard = window(&mut alone);
    assert!(heard > 1.0, "{heard}");

    // The same pitch struck live: the long note starts at the step, the step written for the strike does not.
    let (mut r, mut p, ch, id) = rig(120.0, &[]);
    strike(&mut r, &mut p, (ch, id), vec![long, step]);
    assert_eq!(run_to(&mut r, 2.5 * f64::from(STEP)).0, 1);
    r.note_off(ch, 60);
    let kept = window(&mut r);
    assert!(kept > heard * 0.5, "the long note rings as long as it is written: {kept} {heard}");
    assert_eq!(run_to(&mut r, 2.5 * f64::from(STEP)).0, 2, "the next lap plays both");

    // A strike waited for and not reached before a stop is let go: played again from the start, both sound.
    r.struck_live(0, id, 2 * STEP, 60, 0.0, false);
    r.stop();
    r.play();
    assert_eq!(run_to(&mut r, 2.5 * f64::from(STEP)).0, 2);
}
