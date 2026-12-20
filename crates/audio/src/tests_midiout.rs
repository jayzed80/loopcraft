//! The MIDI output timed to the frame: what the renderer hands the output port, and at which
//! frame, for a song at a set tempo rendered in blocks of any size.

use super::*;
use loopcraft_project::{Channel, Note};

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
    // Stopped: stop goes at the start of the next block.
    assert_eq!(out.last(), Some(&(30_208, vec![0xFC])));
    // In order, and the same frames whatever the block size.
    assert!(out.windows(2).all(|w| w[0].0 <= w[1].0));
    let (other, _) = sent(100, 30_000);
    let same = |list: &[(usize, Vec<u8>)]| list.iter().filter(|(at, m)| *at < 30_000 && m[0] != 0xFC).cloned().collect::<Vec<_>>();
    // (To the frame the renderer starts the note's own sound at, which may round either way.)
    let (out, other) = (same(&out), same(&other));
    assert_eq!(out.len(), other.len());
    assert!(out.iter().zip(&other).all(|(a, b)| a.1 == b.1 && a.0.abs_diff(b.0) <= 1), "{out:?}\n{other:?}");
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
