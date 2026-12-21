//! Performance mode ([`crate::perform`]): a performance is held to the arrangement that plays the
//! same clips at the same lines, sample for sample, so that "in time" and "exactly at the bar
//! line" mean what they say.

use loopcraft_project::perform::{LaunchMode, Quantize};
use loopcraft_project::{Clip, Note, PPQ, STEP};

use super::perform::{MAX_PASSES, Pass};
use super::tests_realtime::busy;
use super::*;

const SR: f32 = 24000.0;
/// A block that does not divide a bar: the lines fall inside blocks.
const BLOCK: usize = 333;
const BAR: u32 = 4 * PPQ;
/// Frames a bar lasts at 120 BPM.
const BAR_FRAMES: usize = 48000;

fn clip(track: usize, start: u32, pattern: usize) -> Clip {
    Clip { track, start, len: BAR, offset: 0, source: ClipSource::Pattern { index: pattern }, muted: false, group: 0, audio: Default::default() }
}

/// Three one-bar patterns: the kick on each beat's first sixteenth and on the third beat, the
/// kick on the second beat, the hat on every beat. The playlist holds one clip of each: A and B
/// on track 0, C on track 1.
fn song() -> Project {
    let mut p = Project { tempo: 120.0, ..Project::default() };
    let (kick, hat) = (p.channels[0].id, p.channels[2].id);
    let notes = |at: &[u32]| at.iter().map(|&start| Note { start, len: STEP, ..Note::default() }).collect::<Vec<_>>();
    p.patterns = vec![Default::default(), Default::default(), Default::default()];
    p.patterns[0].notes.insert(kick, notes(&[0, 2 * PPQ]));
    p.patterns[1].notes.insert(kick, notes(&[PPQ]));
    p.patterns[2].notes.insert(hat, notes(&[0, PPQ, 2 * PPQ, 3 * PPQ]));
    p.clips = vec![clip(0, 0, 0), clip(0, BAR, 1), clip(1, 0, 2)];
    p
}

/// The next `frames` of `r`, in blocks of [`BLOCK`].
fn render(r: &mut Renderer, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    let mut buf = vec![0.0f32; BLOCK * 2];
    for _ in 0..frames / BLOCK {
        r.render(&mut buf);
        out.extend_from_slice(&buf);
    }
    out
}

/// A renderer performing `project` from its start.
fn performing(project: Project) -> Renderer {
    let mut r = Renderer::new(Arc::new(project), Arc::new(SampleBank::new()), SR);
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    r
}

/// The arrangement of `clips` (what `song` has) played as a song for `frames`.
fn arranged(clips: Vec<Clip>, frames: usize) -> Vec<f32> {
    let mut r = Renderer::new(Arc::new(Project { clips, ..song() }), Arc::new(SampleBank::new()), SR);
    (r.mode, r.looping) = (PlayMode::Song, false);
    r.play();
    render(&mut r, frames)
}

fn same(performed: &[f32], arranged: &[f32]) {
    let peak = arranged.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let off = performed.iter().zip(arranged).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(peak > 0.05 && performed.len() == arranged.len() && off <= 1e-6, "{off} off at a peak of {peak}");
}

/// Whole blocks short of `bars` bars: the arrangement never reaches its end and goes round.
fn frames(bars: usize) -> usize {
    (bars * BAR_FRAMES - 1) / BLOCK * BLOCK
}

#[test]
fn a_launched_clip_loops_in_time() {
    let mut r = performing(song());
    assert_eq!(r.launch(0, Some(0), LaunchMode::Loop, Quantize::Bar), Some(0.0));
    r.play();
    let played = render(&mut r, frames(3));
    same(&played, &arranged(vec![clip(0, 0, 0), clip(0, BAR, 0), clip(0, 2 * BAR, 0)], frames(3)));
    // It plays on past the song's end, where the song would have gone round.
    assert!(r.pos_ticks() > f64::from(r.project.song_len()) && r.lanes()[0].playing.is_some_and(|p| p.clip == 0 && p.origin == 0.0));
}

#[test]
fn a_delayed_hit_follows_each_launched_pass_unless_the_lane_is_cut() {
    let mut p = Project { tempo: 140.0, clips: vec![clip(0, 0, 0)], ..Project::default() };
    assert!(p.channels[2].settings.set("offset", 60.0));
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { start: 372, len: 12, ..Note::default() }]);
    // A silent pad on the same lane to switch to.
    p.patterns.push(Default::default());
    p.clips.push(clip(0, BAR, 1));
    let bar = (f64::from(SR) * 240.0 / 140.0).ceil() as usize;
    let launch = |mode| {
        let mut r = performing(p.clone());
        r.launch(0, Some(0), mode, Quantize::None);
        r.play();
        r
    };
    for mode in [LaunchMode::Trigger, LaunchMode::Loop] {
        let mut r = launch(mode);
        let played = render(&mut r, 2 * bar + 3000);
        assert!(played[..2 * bar].iter().all(|s| *s == 0.0));
        assert!(played[2 * bar..4 * bar].iter().any(|s| s.abs() > 1e-4));
        assert_eq!(played[4 * bar..].iter().any(|s| s.abs() > 1e-4), mode.loops());

        let mut placed = p.clone();
        if mode.loops() {
            placed.clips.push(clip(0, BAR, 0));
        }
        let mut reference = Renderer::new(Arc::new(placed), Arc::new(SampleBank::new()), SR);
        (reference.mode, reference.looping) = (PlayMode::Song, false);
        reference.play();
        same(&played, &render(&mut reference, played.len() / 2));
    }

    for (mode, next) in [(LaunchMode::Loop, None), (LaunchMode::Trigger, None), (LaunchMode::Trigger, Some(1))] {
        let mut r = launch(mode);
        let _ = render(&mut r, bar / 2);
        assert_eq!(r.launch(0, next, mode, Quantize::Bar), Some(f64::from(BAR)));
        assert!(render(&mut r, bar).iter().all(|s| *s == 0.0), "a stop or switch at the line cancels the pending hit: {mode:?}, {next:?}");
    }

    // The pass ends at 380, the switch is at 384, and the hit is due at 394.4.
    p.clips[0].len = 380;
    assert!(p.channels[2].settings.set("offset", 100.0));
    for switch in [false, true] {
        let mut r = performing(p.clone());
        r.launch(0, Some(0), LaunchMode::Trigger, Quantize::None);
        r.play();
        let _ = render(&mut r, bar / 2);
        if switch {
            assert_eq!(r.launch(0, Some(1), LaunchMode::Trigger, Quantize::Bar), Some(f64::from(BAR)));
        }
        let heard = render(&mut r, bar).iter().any(|s| s.abs() > 1e-4);
        assert_eq!(heard, !switch);
    }
}

#[test]
fn a_trimmed_pad_plays_only_delayed_hits_that_reach_its_pass() {
    let mut p = Project { tempo: 140.0, clips: vec![Clip { offset: BAR, ..clip(0, 0, 0) }], ..Project::default() };
    assert!(p.channels[2].settings.set("offset", 60.0));
    p.patterns[0].notes.insert(p.channels[2].id, vec![Note { start: 372, len: 12, ..Note::default() }]);
    for mode in [LaunchMode::Trigger, LaunchMode::Loop] {
        for resume in [false, true] {
            p.play_cut_notes = resume;
            let launch = |len| {
                let mut pad = p.clone();
                pad.clips[0].len = len;
                let mut r = performing(pad);
                r.launch(0, Some(0), mode, Quantize::None);
                r.play();
                render(&mut r, 18000)
            };
            // Tick 385.44 is 1.44 ticks into the pass, about 154 frames.
            let heard = launch(96);
            let first = heard.iter().step_by(2).position(|s| s.abs() > 1e-4).unwrap();
            assert!(first.abs_diff(154) < 4, "first hit at {first}");
            assert_eq!(heard[2 * 10400..].iter().any(|s| s.abs() > 1e-4), mode.loops());
            assert!(launch(1).iter().all(|s| *s == 0.0), "neither start belongs to a one-tick pass");
        }
    }
}

#[test]
fn a_queued_switch_happens_exactly_at_the_bar_line() {
    let mut r = performing(song());
    let _ = r.take(true, Vec::with_capacity(MAX_PASSES));
    r.launch(0, Some(0), LaunchMode::Loop, Quantize::Bar);
    r.play();
    // A bar and a third in, B is launched: it waits for the bar line after the next.
    let mut played = render(&mut r, BAR_FRAMES * 4 / 3 / BLOCK * BLOCK);
    assert_eq!(r.launch(0, Some(1), LaunchMode::Loop, Quantize::Bar), Some(f64::from(2 * BAR)));
    assert!(r.lanes()[0].queued.is_some_and(|q| q.clip == Some(1)) && r.lanes()[0].playing.is_some_and(|p| p.clip == 0));
    played.extend(render(&mut r, frames(4) - played.len() / 2));
    same(&played, &arranged(vec![clip(0, 0, 0), clip(0, BAR, 0), clip(0, 2 * BAR, 1), clip(0, 3 * BAR, 1)], frames(4)));
    assert_eq!(r.lanes()[0].playing.map(|p| (p.clip, p.origin)), Some((1, f64::from(2 * BAR))));
    // The take has the pass that ended.
    assert_eq!(r.take(false, Vec::new()), [Pass { track: 0, clip: 0, origin: 0.0, to: f64::from(2 * BAR) }]);
}

#[test]
fn a_scene_launches_together_and_a_stop_waits_for_its_line() {
    let mut r = performing(song());
    // A scene: the clips of one column, one per track, each from the same line.
    for (track, clip, mode) in [(0, 0, LaunchMode::Loop), (1, 2, LaunchMode::Loop)] {
        assert_eq!(r.launch(track, Some(clip), mode, Quantize::Bars2), Some(0.0));
    }
    r.play();
    let mut played = render(&mut r, BAR_FRAMES * 3 / 2 / BLOCK * BLOCK);
    // The kick's track stops at the next two-bar line; the hat's plays on.
    assert_eq!(r.launch(0, None, LaunchMode::Loop, Quantize::Bars2), Some(f64::from(2 * BAR)));
    played.extend(render(&mut r, frames(3) - played.len() / 2));
    same(&played, &arranged(vec![clip(0, 0, 0), clip(1, 0, 2), clip(0, BAR, 0), clip(1, BAR, 2), clip(1, 2 * BAR, 2)], frames(3)));
    assert!(r.lanes()[0] == perform::Lane::default() && r.lanes()[1].playing.is_some());
    // Stopping the transport stops every lane and goes back to where the performance began.
    r.stop();
    assert!(r.lanes().iter().all(|lane| *lane == perform::Lane::default()) && r.pos_ticks() == 0.0);
}

#[test]
fn a_clip_launched_to_play_once_plays_once() {
    let mut r = performing(song());
    r.launch(1, Some(2), LaunchMode::Trigger, Quantize::None);
    r.play();
    let played = render(&mut r, frames(2));
    same(&played, &arranged(vec![clip(1, 0, 2)], frames(2)));
    assert_eq!(r.lanes()[1], perform::Lane::default(), "it has played out");
    // What is not on the track it is launched on is not launched.
    assert_eq!(r.launch(1, Some(0), LaunchMode::Loop, Quantize::Bar), None);
}

#[test]
fn a_gate_clip_let_go_keeps_the_clip_its_track_waits_for() {
    let mut r = performing(song());
    r.launch(0, Some(0), LaunchMode::Gate, Quantize::Bar);
    r.play();
    render(&mut r, BAR_FRAMES * 4 / 3 / BLOCK * BLOCK);
    // B is launched on the gate clip's track while its pad is held, then the gate pad is let go.
    assert_eq!(r.launch(0, Some(1), LaunchMode::Loop, Quantize::Bar), Some(f64::from(2 * BAR)));
    r.release(0, 0);
    render(&mut r, BLOCK);
    let lane = r.lanes()[0];
    assert!(lane.playing.is_none() && lane.queued.is_some_and(|q| q.clip == Some(1)), "the gate clip stops at once, B still waits: {lane:?}");
    render(&mut r, BAR_FRAMES);
    assert_eq!(r.lanes()[0].playing.map(|p| (p.clip, p.origin)), Some((1, f64::from(2 * BAR))));
}

#[test]
fn performance_mode_off_plays_the_song_as_it_did() {
    // Lanes launched while not performing play nothing: the render is the song's to the bit.
    let (project, bank) = busy();
    let plain = |launched: bool| {
        let mut r = Renderer::new(project.clone(), bank.clone(), SR);
        r.mode = PlayMode::Song;
        if launched {
            r.perform(true, 0.0);
            r.launch(0, Some(0), LaunchMode::Loop, Quantize::None);
            r.perform(false, 0.0);
            r.launch(1, Some(1), LaunchMode::Loop, Quantize::None);
        }
        r.play();
        let out = render(&mut r, 2 * SR as usize);
        fingerprint(&AudioBuffer { sample_rate: SR as u32, channels: vec![out] })
    };
    assert_eq!(plain(true), plain(false));
}

#[test]
fn a_warm_performance_allocates_nothing() {
    // The busy song's pattern and its stretched audio clip, launched, switched and stopped.
    let (project, bank) = busy();
    let mut r = Renderer::new(project, bank, SR);
    r.mode = PlayMode::Song;
    r.perform(true, f64::from(2 * BAR));
    r.seek(f64::from(2 * BAR));
    let _ = r.take(true, Vec::with_capacity(MAX_PASSES));
    r.launch(0, Some(0), LaunchMode::Loop, Quantize::Bar);
    r.launch(1, Some(1), LaunchMode::Retrigger, Quantize::Bar);
    r.play();
    let mut buf = vec![0.0f32; 256 * 2];
    let mut blocks = |r: &mut Renderer, n: usize| (0..n).for_each(|_| r.render(&mut buf));
    blocks(&mut r, 600);
    let warm = r.load.allocations;
    for (track, clip) in [(1, Some(1)), (0, None), (0, Some(0)), (1, None)] {
        r.launch(track, clip, LaunchMode::Retrigger, Quantize::Beat);
        blocks(&mut r, 150);
    }
    assert_eq!(r.load.allocations, warm, "launches, switches and stops allocate nothing");
    assert!(r.lanes()[0].playing.is_some_and(|p| p.clip == 0) && r.voice_count() > 0);
}
