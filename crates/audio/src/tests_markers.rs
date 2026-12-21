//! Markers that act on song playback: jump, pause, stop, record and skip, live and in an export.

use super::*;
use loopcraft_project::perform::Quantize;
use loopcraft_project::{Marker, Note};

const SR: u32 = 8000;
/// Frames a tick at 125 BPM, and a bar of 4/4.
const TICK: usize = 40;
const BAR: usize = 384 * TICK;

/// Four bars at 125 BPM: a kick on every step in bars 1, 2 and 4, nothing in bar 3.
fn song(markers: Vec<Marker>) -> Project {
    let mut p = Project { tempo: 125.0, markers, ..Project::default() };
    let kick = p.channels[0].id;
    p.patterns[0].notes.insert(kick, (0..16).map(|i| Note { start: i * STEP, ..Note::default() }).collect());
    let clip = |bar: u32| Clip {
        track: 0,
        start: bar * 384,
        len: 384,
        offset: 0,
        source: ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    };
    p.clips = vec![clip(0), clip(1), clip(3)];
    p
}

fn marker(bar: f64, kind: MarkerKind, to: Tick) -> Marker {
    Marker { tick: (bar * 384.0) as Tick, name: String::new(), kind, to, ..Marker::default() }
}

/// The song exported: the left side.
fn export(p: Project) -> Vec<f32> {
    render_offline(Arc::new(p), Arc::new(SampleBank::new()), SR, PlayMode::Song, 0.0).channels.swap_remove(0)
}

/// Whether there is sound in the second half of bar `bar` (from 0) of `audio`, past what rings on from the first.
fn loud(audio: &[f32], bar: usize) -> bool {
    audio.get(bar * BAR + BAR / 2..(bar + 1) * BAR).is_some_and(|half| half.iter().map(|s| s * s).sum::<f32>() > 1.0)
}

fn bars(audio: &[f32]) -> Vec<bool> {
    (0..audio.len() / BAR).map(|bar| loud(audio, bar)).collect()
}

/// Whether an export is `len` frames: as long as its song, up to the end of the block it ends in.
fn lasts(audio: &[f32], len: usize) -> bool {
    (len..=len + 1024).contains(&audio.len())
}

/// A live renderer of `p`, playing.
fn live(p: Project) -> Renderer {
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), SR as f32);
    r.mode = PlayMode::Song;
    r.play();
    r
}

/// Plays `frames` in blocks of an odd size, so that what happens between two blocks shows.
fn play(r: &mut Renderer, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames);
    let mut block = [0.0f32; 2 * 333];
    while out.len() < frames {
        let n = 333.min(frames - out.len());
        r.render(&mut block[..2 * n]);
        out.extend(block[..2 * n].iter().step_by(2));
    }
    out
}

#[test]
fn an_export_skips_jumps_once_and_stops_where_the_markers_say() {
    assert_eq!(bars(&export(song(Vec::new()))), [true, true, false, true], "the song as it is");
    // A skip passes over bars 2 and 3 to the next marker: bar 4 follows bar 1.
    let skipped = export(song(vec![marker(1.0, MarkerKind::Skip, 0), marker(3.0, MarkerKind::Plain, 0)]));
    assert!(bars(&skipped) == [true, true] && lasts(&skipped, 2 * BAR), "{}", skipped.len());
    // A jump straight on to bar 4 does the same; one back to the start is taken once in an export.
    assert_eq!(export(song(vec![marker(1.0, MarkerKind::Jump, 3 * 384)])), skipped);
    let again = export(song(vec![marker(2.0, MarkerKind::Jump, 0)]));
    assert!(bars(&again) == [true, true, true, true, false, true] && lasts(&again, 6 * BAR), "{}", again.len());
    // A stop ends it there; a pause and a record marker are passed over.
    assert!(lasts(&export(song(vec![marker(1.0, MarkerKind::Stop, 0)])), BAR));
    let passed = export(song(vec![marker(1.0, MarkerKind::Pause, 0), marker(1.5, MarkerKind::Record, 0)]));
    assert_eq!(passed, export(song(Vec::new())));
    // Quantised to the bar, a jump from the middle of bar 2 waits for the end of it.
    let mut held = song(vec![marker(1.5, MarkerKind::Jump, 3 * 384)]);
    assert!(lasts(&export(held.clone()), BAR * 5 / 2), "at once without");
    held.jumps = Quantize::Bar;
    let waited = export(held);
    assert!(bars(&waited) == [true, true, true] && lasts(&waited, 3 * BAR), "{}", waited.len());
}

#[test]
fn a_forward_marker_keeps_the_scheduled_hit_without_restarting_it() {
    for kind in [MarkerKind::Skip, MarkerKind::Jump] {
        let mut p = song(vec![Marker { tick: 376, kind, to: 384, ..Marker::default() }, marker(1.0, MarkerKind::Plain, 0)]);
        assert!(p.channels[0].settings.set("offset", 100.0));
        p.patterns[0].notes.insert(p.channels[0].id, vec![Note { start: 372, len: 4, ..Note::default() }]);
        // The eight skipped ticks don't consume any of the 800-frame wait.
        let due = 372 * TICK + 800;
        for pieces in [&[(0, 480)][..], &[(0, 376), (376, 8), (384, 96)], &[(0, 376), (376, 4), (380, 8), (388, 92)]] {
            let mut p = p.clone();
            p.clips = pieces.iter().map(|&(start, len)| Clip { start, offset: start, len, ..p.clips[0].clone() }).collect();
            for out in [play(&mut live(p.clone()), due + 256), export(p)] {
                let first = out.iter().position(|s| s.abs() > 1e-4).unwrap();
                assert!((due - 1..due + 256).contains(&first), "{kind:?} {pieces:?} first sounded at frame {first}");
            }
        }
    }
}

#[test]
fn live_playback_jumps_to_the_frame_pauses_stops_and_starts_recording() {
    // The jump is made on the frame the marker falls on, whatever block that is in.
    let mut r = live(song(vec![marker(1.0, MarkerKind::Jump, 3 * 384)]));
    play(&mut r, BAR + 4000);
    assert!((r.pos_ticks() - (3.0 * 384.0 + 100.0)).abs() < 1.0, "{}", r.pos_ticks());
    // Live, a jump back goes round each time it is reached.
    let mut r = live(song(vec![marker(1.0, MarkerKind::Jump, 0)]));
    play(&mut r, 3 * BAR + 4000);
    assert!((r.pos_ticks() - 100.0).abs() < 1.0, "{}", r.pos_ticks());
    // A pause holds the song on the marker, and Play goes on from there: the silent bar 3, then bar 4.
    let mut r = live(song(vec![marker(2.0, MarkerKind::Pause, 0)]));
    let before = play(&mut r, 3 * BAR);
    assert_eq!((r.playing, r.pos_ticks(), bars(&before)), (false, 768.0, vec![true, true, false]));
    r.play();
    let after = play(&mut r, 2 * BAR);
    assert_eq!(bars(&after), [false, true], "the pause marker it starts on does not pause it again");
    // A stop goes back to the start; a record marker tells the interface once.
    let mut r = live(song(vec![marker(0.5, MarkerKind::Record, 0), marker(1.0, MarkerKind::Stop, 0)]));
    assert!(!r.take_record());
    play(&mut r, BAR * 3 / 4);
    assert!(r.take_record() && !r.take_record());
    play(&mut r, BAR);
    assert_eq!((r.playing, r.pos_ticks()), (false, 0.0));
}

#[test]
fn a_jump_asked_for_while_the_song_plays_waits_for_its_line() {
    let mut p = song(Vec::new());
    p.jumps = Quantize::Bar;
    let mut r = live(p);
    play(&mut r, 4000);
    r.jump(3.0 * 384.0);
    // The song plays on to the end of the bar, then goes on from bar 4.
    play(&mut r, BAR - 4000 - TICK);
    assert!(r.pos_ticks() < 384.0, "{}", r.pos_ticks());
    play(&mut r, 2 * TICK);
    assert!((r.pos_ticks() - (3.0 * 384.0 + 1.0)).abs() < 1.0, "{}", r.pos_ticks());
    // Stopped, it is at once; a seek drops a jump that waits.
    r.pause();
    r.jump(10.0);
    assert_eq!(r.pos_ticks(), 10.0);
    r.play();
    r.jump(0.0);
    r.seek(200.0);
    play(&mut r, BAR);
    assert!((r.pos_ticks() - 584.0).abs() < 1.0, "{}", r.pos_ticks());
}
