//! End-to-end editing, including presses and releases batched by the window system.
use super::*;
use craft::ui::runtime::windows::WindowHost;
use egui::Modifiers;
use egui_kittest::{Harness, kittest::Queryable};
use loopcraft_engine::{Session, View};

fn focus(h: &mut Harness<'_, LoopcraftApp>, key: &str) {
    use egui::accesskit::{Action, ActionRequest, TreeId};
    let tree = WindowHost::of(&h.ctx).access_tree_view(egui::ViewportId::ROOT).unwrap();
    let target_node = (*tree.find_key(key).last().unwrap_or_else(|| panic!("missing {key}"))).into();
    h.event(egui::Event::AccessKitActionRequest(ActionRequest { action: Action::Focus, target_node, target_tree: TreeId::ROOT, data: None }));
    h.run_steps(2);
}

const PHRASE: [(u32, u32, u8); 3] = [(24, 12, 60), (72, 24, 64), (192, 24, 67)];
const STRETCHED: [(u32, u32, u8); 3] = [(24, 24, 60), (120, 48, 64), (192, 24, 67)];
#[test]
fn a_preview_and_a_snapped_midi_key_release_independently() {
    use loopcraft_engine::pianoroll::InputSource;
    for midi_first in [false, true] {
        let mut app = LoopcraftApp::new(Session::default());
        app.exec("channel.add", json!({"kind": "triple-osc", "at": 0}));
        app.exec("channel.select", json!({"channel": 0}));
        app.exec("piano.scale", json!({"scale": "major", "midi": true}));
        app.exec("transport.record", json!({"on": true}));
        app.recording = true;
        app.transport = crate::Transport { playing: true, tick: 0.0 };
        app.record_pass();
        let midi = InputSource::Midi("Keys".into(), 0);
        app.input_key(midi.clone(), 66, true, Some(0.8));
        app.preview(Some((0, 65)), None);
        assert_eq!(app.session.with_renderer(|r| r.voice_count()), 2);
        for release_midi in [midi_first, !midi_first] {
            app.transport.tick += 48.0;
            if release_midi {
                app.input_key(midi.clone(), 66, false, None);
            } else {
                app.preview(None, None);
            }
            let voices = app.session.with_renderer(|r| {
                let mut buffer = vec![0.0; 9600];
                for _ in 0..20 {
                    r.render(&mut buffer);
                }
                r.voice_count()
            });
            assert_eq!(voices, usize::from(release_midi == midi_first));
        }
        let id = app.session.project.channels[0].id;
        let notes = &app.session.project.patterns[0].notes[&id];
        assert_eq!(notes.len(), 1);
        assert_eq!((notes[0].key, notes[0].len), (65, if midi_first { 48 } else { 96 }));
    }
}

#[test]
fn a_previewed_note_ends_on_its_channel_after_a_rack_move() {
    let mut app = LoopcraftApp::new(Session::default());
    app.exec("channel.add", json!({"kind": "triple-osc", "at": 0}));
    app.exec("transport.play", json!({}));
    app.preview(Some((0, 60)), None);
    assert_eq!(app.session.with_renderer(|r| r.voice_count()), 1);
    app.exec("channel.moveDown", json!({"channel": 0}));
    app.preview(None, None);
    let heard = app.session.with_renderer(|r| {
        for _ in 0..20 {
            r.render(&mut vec![0.0; 9600]);
        }
        (r.playing, r.voice_count())
    });
    assert_eq!(heard, (true, 0));
}

#[test]
fn an_unlocked_ghost_sounds_on_its_channel_until_release_even_if_the_roll_closes() {
    for close in [false, true] {
        let mut h = harness();
        let session = &mut h.state_mut().session;
        session.execute("channel.add", &json!({"kind": "triple-osc", "at": 0})).unwrap();
        session.execute("note.add", &json!({"channel": 0, "key": 64, "start": 96, "len": 96})).unwrap();
        session.execute("channel.select", &json!({"channel": 1})).unwrap();
        h.run_steps(2);
        click(&mut h, "piano.ghosts.lock");
        let at = cell(&h, 144.0, 64);
        hold_through(&mut h, &[at], Modifiers::NONE);
        assert_eq!(h.state().session.channel, 0);
        assert_eq!(h.state().session.with_renderer(|r| r.voice_count()), 1, "the picked note is sounding");
        if close {
            h.state_mut().exec("view.pianoRoll", json!({"open": false}));
            h.run_steps(2);
        } else {
            release(&mut h, at, Modifiers::NONE);
        }
        let sounding = h.state().session.with_renderer(|r| {
            let mut buffer = vec![0.0; 9600];
            for _ in 0..20 {
                r.render(&mut buffer);
            }
            r.voice_count()
        });
        assert_eq!(sounding, 0, "no held ghost after release or close (close: {close})");
    }
}

fn harness() -> Harness<'static, LoopcraftApp> {
    let mut session = Session::default();
    session.view = View { browser: false, channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..View::default() };
    let mut h = *crate::rig::Rig::windows(session, 1.0 / 60.0, |app| app).h;
    h.run_steps(3);
    h
}

fn rect_of(h: &Harness<'_, LoopcraftApp>, id: &str) -> Rect {
    if id == "piano.grid" {
        let keys = rect_of(h, "piano.keys");
        let roll = rect_of(h, "piano");
        return Rect::from_min_max(keys.right_top(), pos2(roll.right(), keys.bottom()));
    }
    let tree = WindowHost::of(&h.ctx).access_tree_view(egui::ViewportId::ROOT).unwrap();
    tree.find_key(id).into_iter().rev().find_map(|node| tree.bounds_of(node)).unwrap_or_else(|| panic!("no control '{id}' on screen"))
}

fn click_at(h: &mut Harness<'_, LoopcraftApp>, at: Pos2, modifiers: Modifiers) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event_modifiers(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers }, modifiers);
    }
    h.run_steps(3);
}

fn click(h: &mut Harness<'_, LoopcraftApp>, id: &str) {
    click_at(h, rect_of(h, id).center(), Modifiers::NONE);
}

fn click_tool(h: &mut Harness<'_, LoopcraftApp>, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn cell(h: &Harness<'_, LoopcraftApp>, tick: f32, key: u8) -> Pos2 {
    let (grid, row) = (rect_of(h, "piano.grid"), h.state().session.view.piano.key_height);
    pos2(grid.left() + tick, grid.top() + (84.5 - f32::from(key)) * row)
}

fn click_cell(h: &mut Harness<'_, LoopcraftApp>, tick: f32, key: u8, modifiers: Modifiers) {
    click_at(h, cell(h, tick, key), modifiers);
}

fn hold_through(h: &mut Harness<'_, LoopcraftApp>, path: &[Pos2], modifiers: Modifiers) {
    let Some((&from, rest)) = path.split_first() else { return };
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers });
    h.run_steps(2);
    for &to in rest {
        h.event(egui::Event::PointerMoved(to));
        h.run_steps(2);
    }
}

fn release(h: &mut Harness<'_, LoopcraftApp>, at: Pos2, modifiers: Modifiers) {
    h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers });
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

fn drag_through(h: &mut Harness<'_, LoopcraftApp>, path: &[Pos2], modifiers: Modifiers) {
    hold_through(h, path, modifiers);
    if let Some(&to) = path.last() {
        release(h, to, modifiers);
    }
}

fn press(h: &mut Harness<'_, LoopcraftApp>, modifiers: Modifiers, key: Key) {
    h.event(egui::Event::PointerMoved(cell(h, 600.0, 70)));
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn notes(h: &Harness<'_, LoopcraftApp>) -> Vec<(u32, u32, u8)> {
    let session = &h.state().session;
    let id = session.project.channels[session.channel].id;
    session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.len, n.key)).collect()
}

fn drag(h: &mut Harness<'_, LoopcraftApp>, from: Pos2, to: Pos2) {
    drag_in(h, from, to, 4);
}

fn drag_in(h: &mut Harness<'_, LoopcraftApp>, from: Pos2, to: Pos2, steps: usize) {
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    for step in 1..=steps {
        h.event(egui::Event::PointerMoved(from + (to - from) * (step as f32 / steps as f32)));
        h.run_steps(1);
    }
    h.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

#[test]
fn a_shift_sweep_across_the_lane_gives_the_notes_it_crosses_one_value_in_one_step() {
    let mut h = harness();
    for (start, vel) in [(96, 0.9), (192, 0.2), (288, 0.7), (384, 0.4)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48, "vel": vel}));
    }
    h.run_steps(2);
    let vels = |h: &Harness<'_, LoopcraftApp>| {
        let session = &h.state().session;
        let id = session.project.channels[session.channel].id;
        session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| n.vel).collect::<Vec<f32>>()
    };
    let history = h.state().session.history().0.len();
    let (grid, lane) = (rect_of(&h, "piano.grid"), rect_of(&h, "piano.lane"));
    let at = |tick: f32, frac: f32| pos2(grid.left() + tick, lane.bottom() - lane.height() * frac);
    let shift = Modifiers::SHIFT;
    // Pressed at 50% between the first and second handles, with Shift held throughout.
    h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(at(144.0, 0.5)), button(at(144.0, 0.5), true, shift)]);
    h.run_steps(2);
    // Across the second handle, then drifting up before the third.
    for to in [at(200.0, 0.5), at(250.0, 0.8)] {
        h.event(egui::Event::PointerMoved(to));
        h.run_steps(2);
    }
    // Down across the third handle and let go between the third and fourth, in one frame.
    let end = at(336.0, 0.3);
    h.input_mut().events.extend([egui::Event::PointerMoved(end), button(end, false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    h.run_steps(3);
    let swept = vels(&h);
    assert_eq!([swept[0], swept[3]], [0.9, 0.4], "the outer notes keep theirs");
    assert!(swept[1] == swept[2] && (swept[1] - 0.5).abs() < 0.01, "the crossed notes take the value where the sweep was pressed: {swept:?}");
    assert_eq!(h.state().session.history().0.len(), history + 1, "one undo step");
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(vels(&h), [0.9, 0.2, 0.7, 0.4]);
    // The pointer's only news after the press is the release, higher up across the second
    // handle: a sweep at 50%, not a click setting the release height as well.
    let history = h.state().session.history().0.len();
    h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(at(150.0, 0.5)), button(at(150.0, 0.5), true, shift)]);
    h.run_steps(2);
    h.input_mut().events.extend([button(at(200.0, 0.9), false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    h.run_steps(3);
    let swept = vels(&h);
    assert!((swept[1] - 0.5).abs() < 0.01 && swept[0] == 0.9 && swept[2] == 0.7, "{swept:?}");
    assert_eq!(h.state().session.history().0.len(), history + 1, "one undo step");
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(vels(&h), [0.9, 0.2, 0.7, 0.4]);
    // Pressed in a gap, straight up into the grid and sideways there over two stems: the
    // stems it passed above the lane keep their values.
    let up = |tick: f32| pos2(grid.left() + tick, grid.center().y);
    h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(at(150.0, 0.5)), button(at(150.0, 0.5), true, shift)]);
    h.run_steps(2);
    for to in [up(150.0), up(250.0)] {
        h.event(egui::Event::PointerMoved(to));
        h.run_steps(2);
    }
    h.input_mut().events.extend([egui::Event::PointerMoved(up(330.0)), button(up(330.0), false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    h.run_steps(3);
    assert_eq!(vels(&h), [0.9, 0.2, 0.7, 0.4], "nothing crossed in the lane");
    // Scrolled so the first stem is behind the keyboard: a sweep let go over the keys changes
    // only the stem the lane shows.
    h.state_mut().piano.view.start = grid::tick(144.0);
    h.run_steps(2);
    let (from, to) = (at(100.0, 0.5), at(-100.0, 0.5));
    h.input_mut().events.extend([egui::Event::ModifiersChanged(shift), egui::Event::PointerMoved(from), button(from, true, shift)]);
    h.run_steps(2);
    h.input_mut().events.extend([egui::Event::PointerMoved(to), button(to, false, shift), egui::Event::ModifiersChanged(Modifiers::NONE)]);
    h.run_steps(3);
    let swept = vels(&h);
    assert!(swept[0] == 0.9 && (swept[1] - 0.5).abs() < 0.01, "{swept:?}");
}

#[test]
fn input_scale_menu_snaps_midi_but_keeps_the_typing_pitch() {
    let mut h = harness();
    let midi = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    h.state_mut().attach_midi_input(Box::new(crate::tests::Queued(midi.clone())));
    h.state_mut().session.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
    h.run_steps(2);
    click(&mut h, "piano.scale.kind");
    click(&mut h, "piano.scale.kind.1");
    let at = rect_of(&h, "piano.scale.snap").center();
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    click(&mut h, "piano.scale.snap.midi");
    h.state_mut().exec("options.typingKeyboard", json!({"on": true}));
    h.state_mut().exec("transport.record", json!({"on": true}));
    h.state_mut().exec("transport.play", json!({}));
    h.run_steps(2);
    for pressed in [true, false] {
        midi.borrow_mut().push(vec![if pressed { 0x90 } else { 0x80 }, 66, 100]);
        h.event(egui::Event::Key { key: Key::G, physical_key: Some(Key::G), pressed, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        let mut pitches: Vec<_> = h
            .state()
            .session
            .log()
            .iter()
            .filter(|entry| entry.command == "record.key")
            .map(|entry| serde_json::from_str::<Value>(&entry.params).unwrap())
            .filter(|p| p["on"] == pressed)
            .map(|p| p["key"].as_u64().unwrap())
            .collect();
        pitches.sort_unstable();
        assert_eq!(pitches, [65, 66], "audition events, pressed={pressed}");
        if pressed {
            h.state().session.with_renderer(|r| {
                assert_eq!(r.voice_count(), 2);
                r.render(&mut vec![0.0; 24000]);
            });
            click(&mut h, "piano.scale.root");
            click(&mut h, "piano.scale.root.2");
            assert_eq!(h.state().session.view.piano.root, 2);
        }
    }
    let mut recorded: Vec<_> = notes(&h).into_iter().map(|(_, _, pitch)| pitch).collect();
    recorded.sort_unstable();
    assert_eq!(recorded, [65, 66]);
    h.state().session.with_renderer(|r| {
        r.render(&mut vec![0.0; 48000]);
        assert_eq!(r.voice_count(), 0);
    });
}

#[test]
fn ctrl_shift_arrows_rotate_the_notes_a_snap_step_round_the_bar() {
    let both = Modifiers::COMMAND | Modifiers::SHIFT;
    let add = |h: &mut Harness<'_, LoopcraftApp>, starts: &[u32]| {
        h.state_mut().exec("note.removeMany", json!({}));
        for (i, start) in starts.iter().enumerate() {
            h.state_mut().exec("note.add", json!({"start": start, "key": 60 + 4 * i, "len": 48}));
        }
        h.state_mut().piano.selected.clear();
        h.run_steps(2);
    };
    let mut h = harness();
    // A half beat in 4/4 is 48 ticks. The picker keeps its original automation ID.
    for (item, snap) in [("piano.snap.3", Snap::Beat), ("piano.snap.6", Snap::HalfBeat)] {
        click(&mut h, "piano.snap");
        click(&mut h, item);
        assert_eq!(h.state().session.view.piano.snap, Some(snap));
    }
    add(&mut h, &[0, 336]);
    press(&mut h, both, Key::ArrowRight);
    assert_eq!(notes(&h), [(48, 48, 60), (0, 48, 64)], "the last half beat comes round to the first");
    press(&mut h, both, Key::ArrowLeft);
    assert_eq!(notes(&h), [(0, 48, 60), (336, 48, 64)]);
    assert_eq!(h.state().session.history().0.last(), Some(&"Rotate notes"));
    // An automatic two-bar length that the first rotation shortens: the second goes round two bars still.
    add(&mut h, &[0, 720]);
    press(&mut h, both, Key::ArrowRight);
    assert_eq!(notes(&h), [(48, 48, 60), (0, 48, 64)]);
    press(&mut h, both, Key::ArrowLeft);
    assert_eq!(notes(&h), [(0, 48, 60), (720, 48, 64)]);
    // Other notes go round the length as it is now: a long note taken to the last half beat
    // makes the pattern two bars, and the next note selected goes on into the second.
    add(&mut h, &[336]);
    h.state_mut().exec("note.add", json!({"start": 0, "key": 72, "len": 96}));
    h.run_steps(2);
    h.state_mut().piano.selected = vec![1];
    press(&mut h, both, Key::ArrowLeft);
    assert_eq!((notes(&h), h.state().session.project.pattern_len(0)), (vec![(336, 48, 60), (336, 96, 72)], 768));
    h.state_mut().piano.selected = vec![0];
    press(&mut h, both, Key::ArrowRight);
    assert_eq!(notes(&h), [(384, 48, 60), (336, 96, 72)]);
    press(&mut h, both, Key::ArrowLeft);
    assert_eq!(notes(&h), [(336, 48, 60), (336, 96, 72)], "the same notes back the same way");
    // A note the time selection gave stays the target once it has come round out of it.
    add(&mut h, &[0, 336]);
    h.state_mut().session.view.piano.range = Some((336, 384));
    press(&mut h, both, Key::ArrowRight);
    assert_eq!((notes(&h), h.state().piano.selected.clone()), (vec![(0, 48, 60), (0, 48, 64)], vec![1]));
    press(&mut h, both, Key::ArrowLeft);
    assert_eq!(notes(&h), [(0, 48, 60), (336, 48, 64)], "the note outside the range is untouched");
    h.state_mut().session.view.piano.range = None;
    // With the keyboard on the grid the same keys rotate, once; plain Ctrl still moves the cursor a bar.
    add(&mut h, &[0, 336]);
    focus(&mut h, "piano");
    h.run_steps(1);
    press(&mut h, both, Key::ArrowRight);
    assert_eq!(notes(&h), [(48, 48, 60), (0, 48, 64)]);
    press(&mut h, both, Key::ArrowLeft);
    assert_eq!(notes(&h), [(0, 48, 60), (336, 48, 64)]);
    let cursor = ticks(h.state().piano.cursor.0);
    press(&mut h, Modifiers::COMMAND, Key::ArrowRight);
    assert_eq!((ticks(h.state().piano.cursor.0), notes(&h)), (cursor + 384, vec![(0, 48, 60), (336, 48, 64)]));
}

fn drag_with(h: &mut Harness<'_, LoopcraftApp>, from: Pos2, to: Pos2, button: PointerButton, steps: u32) {
    let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, true));
    h.run_steps(1);
    for i in 1..=steps {
        h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / steps as f32)));
        h.run_steps(1);
    }
    h.event(button(to, false));
    h.run_steps(3);
}

fn batch_with(h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>, mut between: impl FnMut(&mut Harness<'_, LoopcraftApp>)) {
    h.input_mut().events.extend(events);
    loop {
        h.step();
        if !h.state().input_waits() {
            break;
        }
        between(h);
    }
    // The frames after it take no input, as a window's would.

    h.run_steps(2);
}

#[test]
fn a_batch_of_input_keeps_the_page_it_came_on_and_the_keys_each_press_was_made_with() {
    let mut h = harness();
    for start in [96, 480] {
        h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48}));
    }
    // A bar a page, the playhead near the end of the first, playing.
    let grid = rect_of(&h, "piano.grid");
    h.state_mut().piano.view.points_per_second = f64::from(grid.width() / 384.0) / grid::tick(1.).seconds();
    h.state_mut().session.record.auto_scroll = true;
    h.state_mut().session.song_mode = false;
    h.state_mut().exec("transport.seek", json!({"tick": 370}));
    h.state_mut().exec("transport.play", json!({}));
    h.run_steps(2);
    assert_eq!(h.state().piano.scroll(), 0.0);
    let at = |tick: f32| pos2(grid.left() + tick * grid.width() / 384.0, cell(&h, 0.0, 60).y);
    let (empty, from, to) = (at(300.0), at(60.0), at(180.0));
    let (moved, right) = (egui::Event::PointerMoved, |pos: Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    let left = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // A click on the grid, then a whole sweep, in one batch; the playhead turns the page
    // between the frames that take them. The sweep takes the note it crossed on the page it was
    // made on, not the one in that place on the next page.
    h.state_mut().session.view.piano.tool = Tool::Select;
    let next_page = |h: &mut Harness<'_, LoopcraftApp>| {
        h.state_mut().session.with_renderer(|r| {
            for _ in 0..1000 {
                if r.pos_ticks() >= 400.0 {
                    break;
                }
                r.render(&mut vec![0.0; 1024]);
            }
        });
    };
    let sweep = vec![moved(from), right(from, true), moved(to), right(to, false)];
    batch_with(&mut h, [vec![moved(empty), left(empty, true), left(empty, false)], sweep.clone()].concat(), next_page);
    assert_eq!(notes(&h), [(480, 48, 60)]);
    assert!(h.state().piano.scroll() >= 384.0, "the page turned once the batch was taken");
    // The same with the sweep alone, the playhead past the page before the frame that takes
    // it; and with the page due to turn while the sweep is held.
    let replay = |h: &mut Harness<'_, LoopcraftApp>| {
        h.state_mut().exec("edit.undo", json!({}));
        h.state_mut().exec("transport.seek", json!({"tick": 370}));
        h.state_mut().piano.view.start = grid::tick(0.0);
        h.run_steps(2);
        assert_eq!(h.state().piano.scroll(), 0.0);
    };
    replay(&mut h);
    next_page(&mut h);
    batch_with(&mut h, sweep.clone(), |_| {});
    assert_eq!(notes(&h), [(480, 48, 60)]);
    assert!(h.state().piano.scroll() >= 384.0, "the page turned once the sweep was taken");
    replay(&mut h);
    batch_with(&mut h, sweep[..2].to_vec(), |_| {});
    next_page(&mut h);
    h.run_steps(2);
    assert_eq!(h.state().piano.scroll(), 0.0, "the page holds while the sweep does");
    batch_with(&mut h, sweep[2..].to_vec(), |_| {});
    assert_eq!(notes(&h), [(480, 48, 60)]);
    assert!(h.state().piano.scroll() >= 384.0, "the page turned once the sweep was let go");
    h.state_mut().exec("transport.stop", json!({}));
    h.state_mut().exec("edit.undo", json!({}));
    h.state_mut().piano.view.start = grid::tick(0.0);
    h.run_steps(2);

    // Pressed with Ctrl held, let go of before the button: no sweep, whatever the keys are by
    // the end of the batch. Without, the same sweep takes the note.
    let before = h.state().session.history().0.len();
    let ctrl = egui::Event::PointerButton { pos: from, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::COMMAND };
    batch_with(&mut h, vec![moved(from), ctrl, moved(to), right(to, false)], |_| {});
    assert_eq!((notes(&h), h.state().session.history().0.len()), (vec![(96, 48, 60), (480, 48, 60)], before));
    batch_with(&mut h, vec![moved(from), right(from, true), moved(to), right(to, false)], |_| {});
    assert_eq!((notes(&h), h.state().session.history().0.len()), (vec![(480, 48, 60)], before + 1));
}

#[test]
fn smooth_scrolling_holds_the_playhead_mid_window_where_page_scrolling_turns_pages() {
    let mut h = harness();
    // An eight-bar pattern, zoomed in to two bars a page.
    h.state_mut().exec("note.add", json!({"start": 384 * 7, "key": 60, "len": 384}));
    let grid = rect_of(&h, "piano.grid");
    let page = 768.0;
    h.state_mut().session.song_mode = false;
    // The transport moves on by the same stretch between frames; each frame, where the playhead
    // stands on the grid, in pixels, and where the view is.
    let take = |h: &mut Harness<'_, LoopcraftApp>, smooth: bool| {
        let app = h.state_mut();
        (app.piano.view.points_per_second, app.piano.view.start) = (f64::from(grid.width() / page) / grid::tick(1.).seconds(), Tick::ZERO);
        (app.session.record.auto_scroll, app.session.record.smooth_scroll) = (true, smooth);
        app.exec("transport.seek", json!({"tick": 0}));
        app.exec("transport.play", json!({}));
        let mut frames = Vec::new();
        for _ in 0..120 {
            h.state_mut().session.with_renderer(|r| (0..4).for_each(|_| r.render(&mut vec![0.0; 1024])));
            h.run_steps(1);
            let app = h.state();
            frames.push(((app.transport.tick as f32 - app.piano.scroll()) * app.piano.px_per_tick(), app.piano.scroll()));
        }
        h.state_mut().exec("transport.stop", json!({}));
        frames
    };
    // The harness disables animations to keep snapshots still. The framework
    // respects this even in full-motion mode. Restore normal animation before
    // exercising smooth scrolling, then test the user's reduced-motion setting.
    h.ctx.all_styles_mut(|style| style.animation_time = egui::Style::default().animation_time);
    h.state_mut().exec("options.set", json!({"reduce_motion": false}));
    h.run_steps(1);
    let smooth = take(&mut h, true);
    let held: Vec<_> = smooth.iter().filter(|(_, scroll)| *scroll > 0.0).collect();
    assert!(held.len() > 10, "the view moved on {} frames", held.len());
    for pair in held.windows(2) {
        assert!(pair[1].1 > pair[0].1, "every frame moves the view: {pair:?}");
        assert!((pair[1].0 - grid.width() / 2.0).abs() < 0.5, "the playhead stays mid-window: {pair:?}");
    }
    assert!(smooth.iter().all(|(x, _)| *x <= grid.width() / 2.0 + 0.5), "it gets to the middle before the view moves");

    // Page scrolling moves the view only when the playhead reaches the edge, by a whole page.
    let turns_pages = |paged: Vec<(f32, f32)>| {
        let mut scrolls: Vec<f32> = paged.iter().map(|(_, scroll)| *scroll).collect();
        scrolls.dedup();
        assert!(scrolls.len() > 1 && scrolls.windows(2).all(|w| w[1] - w[0] == page), "{scrolls:?}");
        assert!(paged.iter().all(|(x, _)| (0.0..grid.width()).contains(x)));
    };
    turns_pages(take(&mut h, false));

    // Reduce motion turns pages even with smooth scrolling on.
    h.state_mut().exec("options.set", json!({"reduce_motion": true}));
    h.run_steps(1);
    let reduced = take(&mut h, true);
    h.state_mut().exec("options.set", json!({"reduce_motion": null}));
    h.run_steps(1);
    turns_pages(reduced);
}

#[test]
fn a_right_button_drag_deletes_every_note_it_crosses_in_one_undo_step() {
    let mut h = harness();
    for (start, key, len) in [(0, 60, 48), (96, 60, 48), (192, 60, 48), (384, 62, 48), (600, 64, 6)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
    }
    h.run_steps(2);
    let before = h.state().session.history().0.len();
    // Over nothing, it neither deletes nor draws, whatever the tool in hand.
    let (from, to) = (cell(&h, 10.0, 70), cell(&h, 300.0, 70));
    drag_with(&mut h, from, to, PointerButton::Secondary, 12);
    assert_eq!((notes(&h).len(), h.state().session.history().0.len()), (5, before));
    let tree = WindowHost::of(&h.ctx).access_tree_view(egui::ViewportId::ROOT).unwrap();
    assert!(tree.find_key("piano.menu.quantize").is_empty(), "an eraser drag on empty space opens no menu");
    // Along C5: the three notes there go, the others stay.
    let (from, to) = (cell(&h, 10.0, 60), cell(&h, 300.0, 60));
    drag_with(&mut h, from, to, PointerButton::Secondary, 12);
    assert_eq!(notes(&h), [(384, 48, 62), (600, 6, 64)]);
    assert_eq!(h.state().session.history().0.len(), before + 1, "the whole drag is one undo step");
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h).len(), 5);

    // One quick movement that starts and ends beside a short note still takes it.
    let (from, to) = (cell(&h, 560.0, 64), cell(&h, 660.0, 64));
    drag_with(&mut h, from, to, PointerButton::Secondary, 1);
    assert_eq!(notes(&h).len(), 4);
    assert!(!notes(&h).contains(&(600, 6, 64)));
    h.state_mut().exec("edit.undo", json!({}));

    // Scrolled so that a note lies behind the keyboard, a drag onto the keys leaves it be.
    let (grid, y) = (rect_of(&h, "piano.grid"), cell(&h, 0.0, 62).y);
    h.state_mut().piano.view.start = grid::tick(452.0);
    h.run_steps(2);
    assert_eq!(h.state().piano.scroll(), 452.0, "the note's place, 20 points left of the grid");
    drag_with(&mut h, pos2(grid.left() + 20.0, y), pos2(grid.left() - 40.0, y), PointerButton::Secondary, 12);
    assert_eq!(notes(&h).len(), 5);
    h.state_mut().piano.view.start = grid::tick(0.0);
    h.run_steps(2);

    // The delete tool's own drag, with the left button, still takes what it crosses.
    h.state_mut().session.view.piano.tool = Tool::Delete;
    h.run_steps(1);
    let (from, to) = (cell(&h, 10.0, 60), cell(&h, 300.0, 60));
    drag_with(&mut h, from, to, PointerButton::Primary, 12);
    let view = &h.state().piano;
    assert_eq!(
        notes(&h),
        [(384, 48, 62), (600, 6, 64)],
        "primary sweep at {from:?}..{to:?}, tool {:?}, start {}, top {}, stroke {}, status {}",
        h.state().session.view.piano.tool,
        view.scroll(),
        view.top_key,
        view.stroke,
        h.state().status
    );
}

#[test]
fn a_sweep_follows_every_pointer_sample_from_the_press_to_the_release_unless_escape_calls_it_off() {
    let mut h = harness();
    for (start, key, len) in [(200, 60, 48), (115, 62, 20), (350, 60, 10)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
    }
    h.run_steps(2);
    let before = h.state().session.history().0.len();
    // The events of a frame go in together.
    let frame = |h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>| {
        h.input_mut().events.extend(events);
        h.step();
    };
    let right = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    let (c5, row) = (cell(&h, 0.0, 60), h.state().session.view.piano.key_height);
    let at = |tick: f32, key: u8| egui::Event::PointerMoved(c5 + vec2(tick, (60.0 - f32::from(key)) * row));
    let (start, end) = (cell(&h, 100.0, 60), cell(&h, 420.0, 60));
    let press = |h: &mut Harness<'_, LoopcraftApp>| frame(h, vec![egui::Event::PointerMoved(start), right(start, true)]);
    press(&mut h);
    // In the first frame after the press, before any drag can have been seen: up over the
    // short note on D, along E and down again, around the note on C, which the straight line
    // from the press to the frame's last point would cross.
    frame(&mut h, vec![at(110.0, 60), at(150.0, 64), at(300.0, 64), at(300.0, 60)]);
    // On along C to the release, in one frame with the last move.
    frame(&mut h, vec![egui::Event::PointerMoved(end), right(end, false)]);
    h.run_steps(2);
    assert_eq!(notes(&h), [(200, 48, 60)]);
    assert_eq!(h.state().session.history().0.len(), before + 1, "the whole drag is one undo step");
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h).len(), 3);

    // The press, then its only move and the release in one frame: still a sweep, along C.
    press(&mut h);
    frame(&mut h, vec![egui::Event::PointerMoved(end), right(end, false)]);
    h.run_steps(2);
    assert_eq!(notes(&h), [(115, 20, 62)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h).len(), 3);

    // Pressed, moved and let go all in one frame: a sweep all the same.
    frame(&mut h, vec![egui::Event::PointerMoved(start), right(start, true), at(260.0, 60), egui::Event::PointerMoved(end), right(end, false)]);
    h.run_steps(2);
    assert_eq!(notes(&h), [(115, 20, 62)]);
    h.state_mut().exec("edit.undo", json!({}));

    // Let go on a note, further than a click may go and with no move before: that is the
    // sweep's, not a right-click on the note as well (which would take a note that moved into
    // the deleted ones' places).
    for (start, key) in [(600, 66), (700, 66)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 48}));
    }
    h.run_steps(2);
    let on_short = cell(&h, 355.0, 60);
    press(&mut h);
    frame(&mut h, vec![right(on_short, false)]);
    h.run_steps(2);
    let mut left = notes(&h);
    left.sort_unstable();
    assert_eq!(left, [(115, 20, 62), (600, 48, 66), (700, 48, 66)]);
    for _ in 0..3 {
        h.state_mut().exec("edit.undo", json!({}));
    }
    assert_eq!(notes(&h).len(), 3);

    // The press decides, where it was: pressed on the keyboard and moved onto the grid in the
    // same frame, nothing is swept; pressed on the grid and moved onto the keyboard in the
    // same frame, the sweep goes on from there.
    let keys = pos2(rect_of(&h, "piano.grid").left() - 30.0, start.y);
    let (back, on_c) = (cell(&h, 150.0, 60), cell(&h, 260.0, 60));
    let before = h.state().session.history().0.len();
    frame(&mut h, vec![egui::Event::PointerMoved(keys), right(keys, true), egui::Event::PointerMoved(end)]);
    frame(&mut h, vec![right(end, false)]);
    h.run_steps(2);
    assert_eq!((notes(&h).len(), h.state().session.history().0.len()), (3, before));
    frame(&mut h, vec![egui::Event::PointerMoved(back), right(back, true), egui::Event::PointerMoved(keys)]);
    frame(&mut h, vec![egui::Event::PointerMoved(on_c)]);
    frame(&mut h, vec![right(on_c, false)]);
    h.run_steps(2);
    let mut left = notes(&h);
    left.sort_unstable();
    assert_eq!(left, [(115, 20, 62), (350, 10, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h).len(), 3);

    // Escape calls the sweep off: what the pointer crosses after it, with the button still held, stays.
    let before = h.state().session.history().0.len();
    press(&mut h);
    frame(&mut h, vec![at(160.0, 60)]);
    let escape = egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    frame(&mut h, vec![escape]);
    frame(&mut h, vec![egui::Event::PointerMoved(end)]);
    assert!(rect_of(&h, "piano.grid").is_positive(), "the piano roll is still open");
    frame(&mut h, vec![right(end, false)]);
    h.run_steps(2);
    assert_eq!((notes(&h).len(), h.state().session.history().0.len()), (3, before));
}

#[test]
fn a_sweep_takes_the_note_on_top_and_only_the_path_its_own_press_and_the_pointer_saw() {
    let mut h = harness();
    // The second note on C lies over the end of the first.
    let all = [(0, 192, 60), (96, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)];
    for (start, len, key) in all {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
    }
    h.run_steps(2);
    assert_eq!(notes(&h), all);
    let frame = |h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>| {
        h.input_mut().events.extend(events);
        h.step();
    };
    let right = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    let moved = egui::Event::PointerMoved;

    // A movement within the overlap: the note on top goes, the one under it, out of sight
    // there, stays. (Once the one on top is gone, the one under it shows, and a further
    // movement over it would take it.)
    let (from, to) = (cell(&h, 100.0, 60), cell(&h, 188.0, 60));
    drag_with(&mut h, from, to, PointerButton::Secondary, 1);
    assert_eq!(notes(&h), [(0, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)]);
    h.state_mut().exec("edit.undo", json!({}));

    // Pressed on a selected note and called off by Escape before it is a drag: letting go
    // where it was pressed is no right-click, which would have taken the selection.
    h.state_mut().piano.selected = vec![2, 3];
    h.run_steps(1);
    let on = cell(&h, 310.0, 62);
    let escape = egui::Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    frame(&mut h, vec![moved(on), right(on, true)]);
    frame(&mut h, vec![escape.clone()]);
    frame(&mut h, vec![right(on, false)]);
    h.run_steps(2);
    assert_eq!(notes(&h), all);
    h.state_mut().piano.selected.clear();

    // Pressed beside the note on D and drifted onto it, not as far as a drag, then called off:
    // going on to a drag after that takes nothing, not even what it drifted over before.
    let before = h.state().session.history().0.len();
    let (beside, onto, far) = (cell(&h, 297.0, 62), cell(&h, 301.0, 62), cell(&h, 380.0, 62));
    frame(&mut h, vec![moved(beside), right(beside, true)]);
    frame(&mut h, vec![moved(onto)]);
    frame(&mut h, vec![escape]);
    frame(&mut h, vec![moved(far)]);
    frame(&mut h, vec![right(far, false)]);
    h.run_steps(2);
    assert_eq!((notes(&h), h.state().session.history().0.len()), (all.to_vec(), before));

    // One sweep let go and the next pressed and moved in the same frame: the first takes what
    // its last stretch crosses (the note on D), the second the note it crosses, not the one
    // that note's place passes to; each is an undo step of its own.
    let (start, end) = (cell(&h, 280.0, 62), cell(&h, 360.0, 62));
    let (next, last) = (cell(&h, 480.0, 60), cell(&h, 560.0, 60));
    frame(&mut h, vec![moved(start), right(start, true)]);
    frame(&mut h, vec![moved(end), right(end, false), moved(next), right(next, true), moved(last)]);
    frame(&mut h, vec![right(last, false)]);
    h.run_steps(2);
    assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (700, 48, 60)]);
    assert_eq!(h.state().session.history().0.len(), before + 2);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60), (700, 48, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), all);

    let batch = |h: &mut Harness<'_, LoopcraftApp>, events| batch_with(h, events, |_| {});
    // Both sweeps whole in one frame, press to release: the same, an undo step each.
    batch(&mut h, vec![moved(start), right(start, true), moved(end), right(end, false), moved(next), right(next, true), moved(last), right(last, false)]);
    assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (700, 48, 60)]);
    assert_eq!(h.state().session.history().0.len(), before + 2);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60), (700, 48, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), all);

    // A sweep let go and a right-click on another note in the same frame, the pointer then
    // moving on over a third: the sweep takes the note on D, the right-click the note it was
    // let go on, and the third stays.
    let (on_last, over_third) = (cell(&h, 720.0, 60), cell(&h, 520.0, 60));
    frame(&mut h, vec![moved(start), right(start, true)]);
    batch(&mut h, vec![moved(end), right(end, false), moved(on_last), right(on_last, true), right(on_last, false), moved(over_third)]);
    assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), all);

    // The same, then a right-button drag from the keyboard let go over the third: that release
    // is no click, and the third stays.
    let keys = pos2(rect_of(&h, "piano.grid").left() - 30.0, over_third.y);
    frame(&mut h, vec![moved(start), right(start, true)]);
    batch(
        &mut h,
        vec![
            moved(end),
            right(end, false),
            moved(on_last),
            right(on_last, true),
            right(on_last, false),
            moved(keys),
            right(keys, true),
            moved(over_third),
            right(over_third, false),
        ],
    );
    assert_eq!(notes(&h), [(0, 192, 60), (96, 192, 60), (500, 48, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), all);

    // A right-click between two sweeps that both end in one frame: all three take their notes.
    frame(&mut h, vec![moved(start), right(start, true)]);
    batch(
        &mut h,
        vec![
            moved(end),
            right(end, false),
            moved(on_last),
            right(on_last, true),
            right(on_last, false),
            moved(next),
            right(next, true),
            moved(last),
            right(last, false),
        ],
    );
    assert_eq!(
        notes(&h),
        [(0, 192, 60), (96, 192, 60)],
        "sweep, click, sweep: stroke {}, scroll {}, queued {}, menu visible {}, status {}",
        h.state().piano.stroke,
        h.state().piano.scroll(),
        h.state().input_waits(),
        !WindowHost::of(&h.ctx).access_tree_view(egui::ViewportId::ROOT).unwrap().find_key("piano.menu.quantize").is_empty(),
        h.state().status
    );
    for _ in 0..3 {
        h.state_mut().exec("edit.undo", json!({}));
    }
    assert_eq!(notes(&h), all);

    // A sweep let go while the piano roll is hidden is over: back open, a move across a note
    // with the button up takes nothing.
    let before = h.state().session.history().0.len();
    frame(&mut h, vec![moved(next), right(next, true)]);
    h.state_mut().exec("view.pianoRoll", json!({"open": false}));
    frame(&mut h, vec![right(next, false)]);
    h.state_mut().exec("view.pianoRoll", json!({"open": true}));
    frame(&mut h, vec![moved(last)]);
    h.run_steps(2);
    assert_eq!((notes(&h), h.state().session.history().0.len()), (all.to_vec(), before));

    // Out of the window with the button held and back elsewhere: what lies between where the
    // pointer left and where it came back stays, and the delete cursor is gone while it is out.
    let before = h.state().session.history().0.len();
    let (start, left_at, back, end) = (cell(&h, 620.0, 60), cell(&h, 600.0, 60), cell(&h, 450.0, 60), cell(&h, 440.0, 60));
    frame(&mut h, vec![moved(start), right(start, true)]);
    frame(&mut h, vec![moved(left_at)]);
    assert_eq!(h.state().piano.sweep.at(), Some(left_at));
    frame(&mut h, vec![egui::Event::PointerGone]);
    assert_eq!(h.state().piano.sweep.at(), None);
    frame(&mut h, vec![moved(back)]);
    assert_eq!(h.state().piano.sweep.at(), Some(back));
    frame(&mut h, vec![moved(end), right(end, false)]);
    h.run_steps(2);
    assert_eq!((notes(&h), h.state().session.history().0.len()), (all.to_vec(), before));

    let history = |h: &Harness<'_, LoopcraftApp>| h.state().session.history().0.len();
    // A right-click on the overlap, then a sweep across only the end of the note on top, in
    // one batch: the click took that note, so the one under it stays.
    let (overlap, from, to) = (cell(&h, 150.0, 60), cell(&h, 240.0, 60), cell(&h, 330.0, 60));
    let sweep = [moved(from), right(from, true), moved(to), right(to, false)];
    let right_click = [moved(overlap), right(overlap, true), right(overlap, false)];
    batch(&mut h, [right_click.to_vec(), sweep.to_vec()].concat());
    assert_eq!((notes(&h), history(&h)), (vec![(0, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)], before + 1));
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), all);

    // A click elsewhere, the same sweep and then the right-click on the overlap, in one batch:
    // the sweep takes the note on top, then the right-click the one it uncovered, an undo step each.
    h.state_mut().session.view.piano.tool = Tool::Select;
    let elsewhere = cell(&h, 720.0, 60);
    let left = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    batch(&mut h, [vec![moved(elsewhere), left(elsewhere, true), left(elsewhere, false)], sweep.to_vec(), right_click.to_vec()].concat());
    assert_eq!((notes(&h), history(&h)), (vec![(300, 48, 62), (500, 48, 60), (700, 48, 60)], before + 2));
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), [(0, 192, 60), (300, 48, 62), (500, 48, 60), (700, 48, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), all);

    // A sweep and a scroll after its release, in one batch: the sweep takes what it crossed
    // where the notes were, before the scroll moves them.
    let (on_d, past_d, view_top) = (cell(&h, 290.0, 62), cell(&h, 360.0, 62), h.state().piano.top_key);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -200.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    };
    batch(&mut h, vec![moved(on_d), right(on_d, true), moved(past_d), right(past_d, false), wheel]);
    assert_eq!((notes(&h), history(&h)), (vec![(0, 192, 60), (96, 192, 60), (500, 48, 60), (700, 48, 60)], before + 1));
    assert_ne!(h.state().piano.top_key, view_top, "the scroll came after");
    h.state_mut().exec("edit.undo", json!({}));
    // (Once the smooth scroll has played out.)
    h.run_steps(30);
    h.state_mut().piano.top_key = view_top;
    h.run_steps(2);

    // The window losing focus ends a sweep (its release goes elsewhere): back in focus, a move
    // across a note takes nothing.
    let focus = egui::Event::WindowFocused;
    frame(&mut h, vec![moved(next), right(next, true)]);
    frame(&mut h, vec![focus(false)]);
    frame(&mut h, vec![focus(true)]);
    frame(&mut h, vec![moved(last)]);
    h.run_steps(2);
    assert_eq!(h.state().piano.sweep.at(), None);
    frame(&mut h, vec![right(last, false)]);
    h.run_steps(2);
    assert_eq!((notes(&h), history(&h)), (all.to_vec(), before));

    // Nor is the release of a press cut off so a click: pressed on a note, out of focus and
    // back, and let go where it was pressed, the note stays. A fresh right-click takes it.
    let on = cell(&h, 720.0, 60);
    for events in [vec![moved(on), right(on, true)], vec![focus(false)], vec![focus(true)], vec![right(on, false)]] {
        frame(&mut h, events);
    }
    h.run_steps(2);
    assert_eq!((notes(&h), history(&h)), (all.to_vec(), before));
    frame(&mut h, vec![right(on, true), right(on, false)]);
    h.run_steps(2);
    assert_eq!((notes(&h), history(&h)), (vec![(0, 192, 60), (96, 192, 60), (300, 48, 62), (500, 48, 60)], before + 1));
}

#[test]
fn tools_insert_and_remove_the_beat_selected_on_the_ruler() {
    let mut h = harness();
    for (start, len, key) in [(0, 192, 60), (192, 24, 64)] {
        h.state_mut().exec("note.add", json!({"start": start, "len": len, "key": key}));
    }
    let before = notes(&h);
    let ruler = rect_of(&h, "piano.ruler");
    let at = |tick| pos2(ruler.left() + tick, ruler.center().y);
    drag(&mut h, at(96.0), at(192.0));
    assert_eq!(h.state().session.view.piano.range, Some((96, 192)));
    click(&mut h, "piano.tools");
    click(&mut h, "piano.menu.sliceAndInsertSpace");
    let inserted = notes(&h);
    assert_eq!(inserted, [(0, 96, 60), (288, 24, 64), (192, 96, 60)]);
    click(&mut h, "piano.tools");
    click(&mut h, "piano.menu.deleteSpace");
    assert_eq!(notes(&h), [(0, 96, 60), (192, 24, 64), (96, 96, 60)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), inserted);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), before);
    drag(&mut h, at(96.0), at(192.0));
    click(&mut h, "piano.tools");
    click(&mut h, "piano.menu.insertSpace");
    assert_eq!(notes(&h), [(0, 192, 60), (288, 24, 64)]);
}

#[test]
fn duplicate_repeats_the_notes_at_the_width_of_the_ruler_selection() {
    let mut h = harness();
    for start in [480, 528] {
        h.state_mut().exec("note.add", json!({"start": start, "len": 24, "key": 60}));
    }
    // With nothing selected, both notes repeat even though the ruler range is empty of notes.
    h.state_mut().session.view.piano.range = Some((0, 384));
    h.state_mut().invoke("note.duplicate");
    assert_eq!(notes(&h)[2..], [(864, 24, 60), (912, 24, 60)]);
    assert_eq!(h.state().piano.selected, [2, 3]);
    // Repeat again with just the new copies selected.
    h.state_mut().invoke("note.duplicate");
    assert_eq!(notes(&h)[4..], [(1248, 24, 60), (1296, 24, 60)]);
    assert_eq!(h.state().piano.selected, [4, 5]);
    // No time selection: the notes' own span, on the step grid.
    h.state_mut().session.view.piano.range = None;
    h.state_mut().piano.selected = vec![0, 1];
    h.state_mut().invoke("note.duplicate");
    assert_eq!(notes(&h)[6..], [(552, 24, 60), (600, 24, 60)]);
    // Behind the playlist tab, Ctrl+D ignores the hidden ruler and keeps the phrase span.
    h.state_mut().session.view.piano.range = Some((0, 384));
    h.state_mut().show_window(crate::Panel::Playlist);
    h.run_steps(3);
    h.state_mut().piano.selected = vec![0, 1];
    h.key_press_modifiers(Modifiers::COMMAND, Key::D);
    h.run_steps(3);
    assert_eq!(notes(&h)[8..], [(552, 24, 60), (600, 24, 60)]);
    // Back in sight, Ctrl+D repeats at the ruler's width again.
    h.state_mut().show_window(crate::Panel::PianoRoll);
    h.run_steps(3);
    h.state_mut().piano.selected = vec![0, 1];
    h.key_press_modifiers(Modifiers::COMMAND, Key::D);
    h.run_steps(3);
    assert_eq!(notes(&h)[10..], [(864, 24, 60), (912, 24, 60)]);
}

#[test]
fn deleting_space_clears_selection_when_a_note_takes_a_removed_index() {
    let mut h = harness();
    for start in [96, 192] {
        h.state_mut().exec("note.add", json!({"start": start, "len": 24, "key": 72}));
    }
    h.run_steps(2);
    click_cell(&mut h, 100.0, 72, Modifiers::NONE);
    let ruler = rect_of(&h, "piano.ruler");
    let at = |tick| pos2(ruler.left() + tick, ruler.center().y);
    drag(&mut h, at(96.0), at(192.0));
    assert_eq!(h.state().piano.selected, [0]);
    click(&mut h, "piano.tools");
    click(&mut h, "piano.menu.deleteSpace");
    assert!(h.state().piano.selected.is_empty());
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(notes(&h), [(96, 24, 72)]);
}

#[test]
fn stacked_duplicates_select_all_but_one_of_each_exact_stack() {
    let mut h = harness();
    for (len, key) in [(96, 60), (96, 60), (48, 60), (96, 64), (96, 60)] {
        h.state_mut().exec("note.add", json!({"start": 96, "len": len, "key": key}));
    }
    let before = notes(&h);
    h.run_steps(2);
    click(&mut h, "piano.tools");
    click_tool(&mut h, "Select stacked duplicates");
    assert_eq!(h.state().piano.selected, [1, 4]);
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(notes(&h), [(96, 96, 60), (96, 48, 60), (96, 96, 64)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), before);
}

#[test]
fn a_large_stack_selected_still_draws_and_deletes() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 96, "len": 96, "key": 60}));
    // Doubled in place eleven times: one stack of 2048 notes in sight.
    for _ in 0..11 {
        h.state_mut().exec("note.duplicate", json!({"offset": 0}));
    }
    h.run_steps(2);
    click(&mut h, "piano.tools");
    click_tool(&mut h, "Select stacked duplicates");
    assert_eq!(h.state().piano.selected, (1..2048).collect::<Vec<_>>());
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert_eq!(notes(&h), [(96, 96, 60)]);
}

#[test]
fn tools_keyboard_navigation_follows_the_visible_order_at_both_window_heights() {
    for height in [900.0, 600.0] {
        let mut h = harness();
        h.set_size(vec2(1024.0, height));
        h.run_steps(3);
        focus(&mut h, "piano.tools");
        h.key_press(Key::Enter);
        h.run_steps(4);
        for (key, item) in [(Key::G, "glue"), (Key::ArrowDown, "chord"), (Key::ArrowDown, "flip"), (Key::End, "invertSelection"), (Key::F, "flip")] {
            h.key_press(key);
            h.run_steps(3);
            let focused = h.ctx.memory(|m| m.focused()).and_then(|id| h.ctx.read_response(id)).expect("a menu entry has focus");
            let rect = rect_of(&h, &format!("piano.menu.{item}"));
            assert_eq!(focused.rect, rect, "{key:?} should focus {item} at height {height}");
            assert!(h.ctx.content_rect().contains(rect.center()), "{item} should be in view");
        }
    }
}

#[test]
fn short_windows_can_scroll_from_the_first_tool_to_the_last() {
    for (height, context_menu) in [(800.0, false), (600.0, true)] {
        let mut h = harness();
        h.set_size(vec2(1024.0, height));

        h.state_mut().exec("note.add", json!({"start": 96, "len": 24, "key": 72}));
        h.state_mut().session.view.piano.range = Some((0, 96));
        h.run_steps(3);
        if context_menu {
            let pos = rect_of(&h, "piano.grid").center();
            h.event(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            }
            h.run_steps(3);
        } else {
            click(&mut h, "piano.tools");
        }
        let first = rect_of(&h, "piano.menu.insertSpace").center();
        let screen = h.ctx.content_rect();
        assert!(screen.contains(first));
        h.event(egui::Event::PointerMoved(first));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -1000.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(12);
        assert!(screen.contains(rect_of(&h, "piano.menu.invertSelection").center()));
        click(&mut h, "piano.menu.invertSelection");
        assert_eq!(h.state().piano.selected, [0]);
    }
}

#[test]
fn a_ctrl_shift_band_adds_to_the_selection_and_a_ctrl_band_replaces_it() {
    let mut h = harness();
    // A chord, a note between, and a later chord.
    for (start, key) in [(0, 72), (0, 76), (96, 74), (192, 72), (192, 76)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 48}));
    }
    h.run_steps(2);
    // A band from empty space around each chord in turn, held with `modifiers` throughout.
    let band = |h: &mut Harness<'_, LoopcraftApp>, from: f32, modifiers: Modifiers| {
        let path = [cell(h, from, 79), cell(h, from + 70.0, 70)];
        drag_through(h, &path, modifiers);
    };
    band(&mut h, 2.0, Modifiers::COMMAND);
    assert_eq!(h.state().piano.selected, [0, 1]);
    band(&mut h, 180.0, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(h.state().piano.selected, [0, 1, 3, 4], "the second band adds its chord");
    // Both chords go up a semitone; the note between stays where it was.
    assert!(h.state_mut().note_tool("note.transpose", json!({"semitones": 1})));
    h.run_steps(2);
    assert_eq!(notes(&h), [(0, 48, 73), (0, 48, 77), (96, 48, 74), (192, 48, 73), (192, 48, 77)]);
    // Without Shift a band selects just what it covers.
    band(&mut h, 180.0, Modifiers::COMMAND);
    assert_eq!(h.state().piano.selected, [3, 4]);
    h.state_mut().session.view.piano.tool = Tool::Select;
    band(&mut h, 2.0, Modifiers::NONE);
    assert_eq!(h.state().piano.selected, [0, 1]);
}

#[test]
fn an_additive_band_discards_indexes_after_a_note_is_removed() {
    let mut h = harness();
    for start in [0, 96, 192] {
        h.state_mut().exec("note.add", json!({"start": start, "key": 72, "len": 48}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0];
    let path = [cell(&h, 180.0, 79), cell(&h, 250.0, 70)];
    let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
    hold_through(&mut h, &path, modifiers);
    assert_eq!(h.state().piano.selected, [0, 2]);
    h.state_mut().exec("note.remove", json!({"index": 0}));
    h.run_steps(2);
    release(&mut h, path[1], modifiers);
    assert!(h.state_mut().note_tool("note.transpose", json!({"semitones": 1})));
    assert_eq!(notes(&h), [(96, 48, 72), (192, 48, 73)]);
}

#[test]
fn a_band_released_after_keyboard_deletion_leaves_surviving_notes_unselected() {
    let mut h = harness();
    for start in [0, 96, 192, 288, 384] {
        h.state_mut().exec("note.add", json!({"start": start, "key": 72, "len": 48}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0];
    let path = [cell(&h, 180.0, 79), cell(&h, 250.0, 70)];
    hold_through(&mut h, &path, Modifiers::COMMAND | Modifiers::SHIFT);
    focus(&mut h, "piano");
    h.run_steps(1);
    assert_eq!(h.state().piano.selected, [0, 2]);

    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.key_down(Key::Delete);
    h.run_steps(1);
    release(&mut h, path[1], Modifiers::NONE);
    assert_eq!(notes(&h), [(96, 48, 72), (288, 48, 72), (384, 48, 72)]);
    assert!(h.state().piano.selected.is_empty());
}

#[test]
fn shortening_a_selection_leaves_its_notes_shorter_than_a_cell_as_they_are() {
    let mut h = harness();
    for (start, len, key) in [(0, 6, 60), (24, 6, 62), (96, 96, 64)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0, 1, 2];
    h.run_steps(2);
    let steps = h.state().session.history().0.len();
    let (from, to) = (cell(&h, 191.0, 64), cell(&h, 143.0, 64));
    drag_in(&mut h, from, to, 6);
    assert_eq!(notes(&h), [(0, 6, 60), (24, 6, 62), (96, 48, 64)], "the short notes do not grow");
    assert_eq!(h.state().session.history().0.len(), steps + 1);
    let (from, to) = (cell(&h, 143.0, 64), cell(&h, 167.0, 64));
    drag_in(&mut h, from, to, 6);
    assert_eq!(notes(&h), [(0, 30, 60), (24, 30, 62), (96, 72, 64)], "a lengthening adds as much to every note");
}

fn phrase(h: &mut Harness<'_, LoopcraftApp>) -> Pos2 {
    for (start, len, key) in PHRASE {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0, 1];
    h.run_steps(2);
    let from = rect_of(h, "piano.stretch").center();
    assert_eq!(from.x, cell(h, 96.0, 60).x, "the handle sits where the selection ends");
    from
}

fn stretching_phrase(h: &mut Harness<'_, LoopcraftApp>, to: f32) {
    let from = phrase(h);
    hold_through(h, &[from, from + vec2(10.0, 0.0), pos2(cell(h, to, 60).x, from.y)], Modifiers::NONE);
}

#[test]
fn a_whole_stretch_in_one_frame_lands_as_one_step() {
    let mut h = harness();
    let from = phrase(&mut h);
    let (steps, revision) = (h.state().session.history().0.len(), h.state().session.revision);
    let to = pos2(cell(&h, 168.0, 60).x, from.y);
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.event(egui::Event::PointerMoved(to));
    h.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert_eq!(notes(&h), STRETCHED);
    let session = &h.state().session;
    assert_eq!((session.history().0.len() - steps, session.revision - revision), (1, 1), "one undo step, one update");
}

#[test]
fn the_keyboard_moves_the_phrase_end_a_grid_step_or_a_bar() {
    let mut h = harness();
    phrase(&mut h);
    focus(&mut h, "piano.stretch");
    h.run_steps(2);
    let steps = h.state().session.history().0.len();
    // Three grid steps (a step is 24 ticks) take the end from 96 to 168.
    for _ in 0..3 {
        h.key_press(Key::ArrowRight);
        h.run_steps(2);
    }
    assert_eq!(notes(&h), STRETCHED);
    assert_eq!(h.state().session.history().0.len() - steps, 3, "a step each");
    // With Ctrl a bar: from 168 back to the shortest the phrase may be, a grid cell. The
    // roll's own Ctrl+Left (a move by a bar) leaves the notes alone meanwhile.
    h.event(egui::Event::PointerMoved(cell(&h, 600.0, 70)));
    h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    h.run_steps(2);
    assert_eq!(notes(&h), [(24, 4, 60), (40, 8, 64), (192, 24, 67)]);
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), STRETCHED, "one undo takes back one press");
}

fn focus_handle(h: &mut Harness<'_, LoopcraftApp>) {
    focus(h, "piano.stretch");
    h.run_steps(2);
}

fn phrase_end_of(h: &Harness<'_, LoopcraftApp>) -> u32 {
    notes(h)[..2].iter().map(|(start, len, _)| start + len).max().unwrap_or(0)
}

#[test]
fn with_bar_snap_in_the_longest_time_signature_a_stretch_lands_by_drag_and_by_key() {
    let mut h = harness();
    h.state_mut().exec("pattern.timeSignature", json!({"name": "32/1"}));
    h.state_mut().exec("piano.snap", json!({"snap": "bar"}));
    let bar = h.state().session.project.bar_ticks();
    assert_eq!(bar, 12_288);
    h.state_mut().piano.view.points_per_second = 0.05 / grid::tick(1.).seconds();
    for (start, len, key) in PHRASE {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": len}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0, 1];
    h.run_steps(2);
    // Dragged out to the first bar line, the phrase (24..96) is a bar long from 24.
    let (from, left) = (rect_of(&h, "piano.stretch").center(), rect_of(&h, "piano.grid").left());
    let steps = h.state().session.history().0.len();
    drag_through(&mut h, &[from, from + vec2(10.0, 0.0), pos2(left + bar as f32 * 0.05, from.y)], Modifiers::NONE);
    assert_eq!(notes(&h)[..2], [(24, 2048, 60), (8216, 4096, 64)]);
    assert_eq!(h.state().session.history().0.len() - steps, 1);
    // A key takes the end a bar further: the phrase is twice as long.
    focus_handle(&mut h);
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(notes(&h)[..2], [(24, 4096, 60), (16408, 8192, 64)]);
    assert_eq!(h.state().session.history().0.len() - steps, 2);
}

#[test]
fn the_keyboard_takes_the_phrase_end_out_of_sight_and_back_with_the_handle_in_view() {
    let mut h = harness();
    phrase(&mut h);
    // Playing with Auto scrolling on, the playhead stays on the first page meanwhile.
    h.state_mut().session.record.auto_scroll = true;
    h.state_mut().session.song_mode = false;
    h.state_mut().exec("transport.play", json!({}));
    focus_handle(&mut h);
    assert!(h.state().transport.playing);
    let steps = h.state().session.history().0.len();
    for end in [480, 864, 1248, 1632, 2016] {
        h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowRight);
        h.run_steps(2);
        assert_eq!(phrase_end_of(&h), end);
        assert!(rect_of(&h, "piano.stretch").intersects(rect_of(&h, "piano.ruler")), "the handle stays in sight");
    }
    assert!(h.state().piano.scroll() > 0.0, "the roll followed the end");
    for end in [1632, 1248, 864, 480, 96] {
        h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
        h.run_steps(2);
        assert_eq!(phrase_end_of(&h), end);
    }
    assert_eq!(h.state().session.history().0.len() - steps, 10, "a step each");
}

#[test]
fn the_stretch_handle_scales_the_selected_phrase_in_one_undo_step() {
    let mut h = harness();
    stretching_phrase(&mut h, 168.0);
    let before = h.state().session.history().0.len();
    assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)], "held, it only previews");
    let at = pos2(cell(&h, 168.0, 60).x, rect_of(&h, "piano.stretch").center().y);
    release(&mut h, at, Modifiers::NONE);
    assert_eq!(notes(&h), [(24, 24, 60), (120, 48, 64), (192, 24, 67)], "spacing and lengths doubled; the note left out stays");
    assert_eq!(h.state().session.history().0.len() - before, 1, "one undo step");
    assert_eq!(h.state().piano.selected, [0, 1], "the phrase stays selected");
    h.state_mut().exec("edit.undo", json!({}));
    assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)]);
}

#[test]
fn escape_or_a_release_where_it_began_lets_go_of_a_stretch() {
    let mut h = harness();
    stretching_phrase(&mut h, 168.0);
    key(&mut h, Key::Escape);
    let at = pos2(cell(&h, 168.0, 60).x, rect_of(&h, "piano.stretch").center().y);
    release(&mut h, at, Modifiers::NONE);
    assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)]);
    assert!(h.state().piano.stretching.is_none());
    h.state_mut().exec("note.clear", json!({}));
    stretching_phrase(&mut h, 96.0);
    let at = rect_of(&h, "piano.stretch").center();
    release(&mut h, at, Modifiers::NONE);
    assert_eq!(notes(&h), [(24, 12, 60), (72, 24, 64), (192, 24, 67)], "let go where it began");
}

fn key(h: &mut Harness<'_, LoopcraftApp>, key: Key) {
    for pressed in [true, false] {
        h.event(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run_steps(2);
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> egui::Event {
    egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
}

fn drag_rest(h: &mut Harness<'_, LoopcraftApp>, path: &[Pos2]) {
    for &to in path {
        h.event(egui::Event::PointerMoved(to));
        h.run_steps(1);
    }
    if let Some(&to) = path.last() {
        release(h, to, Modifiers::NONE);
    }
}

#[test]
fn a_press_on_an_edge_lets_go_when_the_window_loses_the_keyboard_before_it_resizes() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.run_steps(2);
    // Held on the edge, not yet across a grid line (nor long enough to be a drag): no resize yet.
    let from = cell(&h, 93.0, 60);
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, true, Modifiers::NONE));
    h.run_steps(1);
    assert!(h.state().piano.drag.is_none() && h.state().piano.edge_press.is_some(), "a press waiting on the edge");
    // One frame without the keyboard.
    h.input_mut().focused = false;
    h.run_steps(1);
    h.input_mut().focused = true;
    let to = cell(&h, 192.0, 60);
    drag_rest(&mut h, &[to]);
    assert_eq!(notes(&h), [(0, 96, 60)], "the rest of the press resizes nothing");
}

#[test]
fn escape_or_a_lost_keyboard_lets_go_of_an_edge_press_that_came_with_a_release() {
    for lose_keyboard in [false, true] {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let path = [cell(&h, 93.0, 60), cell(&h, 144.0, 60)];
        hold_through(&mut h, &path, Modifiers::NONE);
        assert!(matches!(h.state().piano.drag, Some(Drag::Resize)), "the first resize is under way");
        // Its release and a press on the second note's edge in one frame, and in it Escape, or
        // the window losing the keyboard, while that press is still held.
        let b = cell(&h, 285.0, 64);
        let escape = |pressed| egui::Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([button(path[1], false, Modifiers::NONE), egui::Event::PointerMoved(b), button(b, true, Modifiers::NONE)]);
        if lose_keyboard {
            h.input_mut().focused = false;
        } else {
            h.input_mut().events.extend([escape(true), escape(false)]);
        }
        h.run_steps(1);
        h.input_mut().focused = true;
        let to = cell(&h, 384.0, 64);
        drag_rest(&mut h, &[to]);
        assert_eq!(notes(&h)[1], (192, 96, 64), "the second press resizes nothing (lost keyboard: {lose_keyboard})");
    }
}

#[test]
fn a_press_that_closes_the_menu_does_not_resize() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.run_steps(2);
    let pos = rect_of(&h, "piano.grid").center();
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    assert!(rect_of(&h, "piano.menu.quantize").is_positive(), "the menu is open");
    let path = [cell(&h, 93.0, 60), cell(&h, 192.0, 60)];
    drag_through(&mut h, &path, Modifiers::NONE);
    assert_eq!(notes(&h), [(0, 96, 60)], "the press only closes the menu");
}

#[test]
fn alt_let_go_after_the_button_in_one_frame_still_opens_the_properties() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    // Alt+click on the first note's edge, with Alt let go in the same frame as the button.
    let from = cell(&h, 88.0, 60);
    let alt_click = [
        egui::Event::ModifiersChanged(Modifiers::ALT),
        egui::Event::PointerMoved(from),
        button(from, true, Modifiers::ALT),
        button(from, false, Modifiers::ALT),
        egui::Event::ModifiersChanged(Modifiers::NONE),
    ];
    h.input_mut().events.extend(alt_click.clone());
    h.run_steps(3);
    let dialog = |h: &Harness<'_, LoopcraftApp>| h.state().session.view.piano.dialog.as_ref().map(|d| d.tool.clone());
    assert_eq!(dialog(&h).as_deref(), Some(PROPS), "made with Alt, the click asks about the note");
    h.state_mut().session.view.piano.dialog = None;
    h.run_steps(1);
    // The same click coming in the frame a resize of the second note is let go.
    let path = [cell(&h, 285.0, 64), cell(&h, 336.0, 64)];
    hold_through(&mut h, &path, Modifiers::NONE);
    h.input_mut().events.push(button(path[1], false, Modifiers::NONE));
    h.input_mut().events.extend(alt_click);
    h.run_steps(3);
    assert_eq!(notes(&h), [(0, 90, 60), (192, 144, 64)], "the resize lands, the click resizes nothing");
    assert_eq!(dialog(&h).as_deref(), Some(PROPS), "and the click still asks about its note");
    assert_eq!(h.state().piano.selected, [0]);
}

#[test]
fn a_release_on_the_line_it_began_on_changes_nothing_after_a_scroll() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
    h.run_steps(2);
    // Pressed at 88 on the edge of a note ending at 90 (the line at 96), and dragged out.
    let path = [cell(&h, 88.0, 60), cell(&h, 160.0, 60)];
    hold_through(&mut h, &path, Modifiers::NONE);
    assert!(matches!(h.state().piano.drag, Some(Drag::Resize)), "the resize is under way");
    // The view scrolls half a bar on, and the pointer goes back to the line at 96.
    h.state_mut().piano.view.start = grid::tick(48.0);
    h.run_steps(1);
    let back = cell(&h, 96.0 - 48.0, 60);
    drag_rest(&mut h, &[back]);
    assert_eq!(notes(&h), [(0, 90, 60)], "let go on the line it began on, at any scroll");
}

fn props_dialog(h: &Harness<'_, LoopcraftApp>) -> Option<(String, Option<u64>)> {
    h.state().session.view.piano.dialog.as_ref().map(|d| (d.tool.clone(), d.params.get("len").and_then(Value::as_u64)))
}

#[test]
fn an_edge_click_goes_by_the_shift_and_ctrl_its_release_was_made_with() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 90}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    let from = cell(&h, 88.0, 60);
    // Alt+click on the edge, and Shift or Ctrl going down after the release in the same frame.
    for after in [Modifiers::SHIFT, Modifiers::COMMAND] {
        h.state_mut().session.view.piano.dialog = None;
        h.state_mut().piano.selected.clear();
        h.run_steps(1);
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            egui::Event::PointerMoved(from),
            button(from, true, Modifiers::ALT),
            button(from, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(after),
        ]);
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
        assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS), "{after:?} after the release");
    }
    // With both notes selected: Shift held at the press and let go before the release, Alt
    // throughout. The release says Alt alone: the properties of the whole selection.
    let resize_second = |h: &mut Harness<'_, LoopcraftApp>| {
        let path = [cell(h, 285.0, 64), cell(h, 285.0, 64)];
        hold_through(h, &path, Modifiers::NONE);
    };
    for deferred in [false, true] {
        h.state_mut().session.view.piano.dialog = None;
        h.state_mut().piano.selected = vec![0, 1];
        h.run_steps(1);
        if deferred {
            // In the frame a press on the second note is let go.
            resize_second(&mut h);
            let at = cell(&h, 285.0, 64);
            h.input_mut().events.push(button(at, false, Modifiers::NONE));
        }
        let shift_alt = Modifiers::SHIFT | Modifiers::ALT;
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(shift_alt),
            egui::Event::PointerMoved(from),
            button(from, true, shift_alt),
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(from, false, Modifiers::ALT),
        ]);
        h.run_steps(1);
        h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
        assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS_MANY), "the selection's properties (deferred: {deferred})");
        assert_eq!(h.state().piano.selected, [0, 1], "the selection kept (deferred: {deferred})");
    }
}

#[test]
fn an_alt_click_on_a_note_just_resized_shows_its_new_length() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.run_steps(2);
    let path = [cell(&h, 93.0, 60), cell(&h, 144.0, 60)];
    hold_through(&mut h, &path, Modifiers::NONE);
    assert!(matches!(h.state().piano.drag, Some(Drag::Resize)), "the resize is under way");
    // Its release, and an Alt+click on the note's new edge, in one frame.
    let edge = cell(&h, 141.0, 60);
    h.input_mut().events.extend([
        button(path[1], false, Modifiers::NONE),
        egui::Event::ModifiersChanged(Modifiers::ALT),
        egui::Event::PointerMoved(edge),
        button(edge, true, Modifiers::ALT),
        button(edge, false, Modifiers::ALT),
    ]);
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(notes(&h), [(0, 144, 60)], "the resize lands");
    assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(144))), "the dialog shows the length it has now");
}

#[test]
fn an_edge_click_after_a_short_scroll_stays_on_its_note() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.run_steps(2);
    // Pressed on the edge, 3 ticks short of the end.
    let from = cell(&h, 93.0, 60);
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, true, Modifiers::NONE));
    h.run_steps(1);
    // The view scrolls 4 ticks on: the note is no longer under where the press landed. Let go on
    // the same tick (4 points back: short of a drag).
    h.state_mut().piano.view.start = grid::tick(4.0);
    h.run_steps(1);
    let to = cell(&h, 89.0, 60);
    h.event(egui::Event::PointerMoved(to));
    h.event(button(to, false, Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(notes(&h), [(0, 96, 60)], "a click on the note, not a note drawn where it was");
    assert_eq!(h.state().piano.selected, [0], "the note it pressed is selected");
}

#[test]
fn an_edge_click_pressed_with_ctrl_goes_by_the_alt_it_was_let_go_with() {
    let mut h = harness();
    for (start, key) in [(0, 60), (192, 64), (384, 67)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 90}));
    }
    h.run_steps(2);
    let from = cell(&h, 88.0, 60);
    // Ctrl down at the press, let go before the button, which comes up with Alt alone; Alt
    // comes up right after it, in the same frame.
    let ctrl_then_alt = [
        egui::Event::ModifiersChanged(Modifiers::COMMAND),
        egui::Event::PointerMoved(from),
        button(from, true, Modifiers::COMMAND),
        egui::Event::ModifiersChanged(Modifiers::ALT),
        button(from, false, Modifiers::ALT),
        egui::Event::ModifiersChanged(Modifiers::NONE),
    ];
    // On its own, on a note in a two-note selection: the selection's properties.
    h.state_mut().piano.selected = vec![0, 1];
    h.run_steps(1);
    h.input_mut().events.extend(ctrl_then_alt.clone());
    h.run_steps(3);
    assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS_MANY), "the selection's properties");
    assert_eq!(h.state().piano.selected, [0, 1]);
    assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 90, 67)], "nothing resized");
    // In the frame a resize of the third note is let go: that note alone is selected then, and
    // the click asks about the note it pressed.
    h.state_mut().session.view.piano.dialog = None;
    h.run_steps(1);
    let path = [cell(&h, 471.0, 67), cell(&h, 528.0, 67)];
    hold_through(&mut h, &path, Modifiers::NONE);
    assert!(matches!(h.state().piano.drag, Some(Drag::Resize)), "the resize is under way");
    h.input_mut().events.push(button(path[1], false, Modifiers::NONE));
    h.input_mut().events.extend(ctrl_then_alt);
    h.run_steps(3);
    assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 144, 67)], "the resize lands");
    assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(90))), "the pressed note's properties");
    assert_eq!(h.state().piano.selected, [0]);
}

#[test]
fn a_ctrl_drag_from_a_note_edge_selects_and_resizes_nothing() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    // Ctrl held from the press on the first note's edge through the whole drag.
    let ctrl = Modifiers::COMMAND;
    let path = [cell(&h, 93.0, 60), cell(&h, 200.0, 62), cell(&h, 300.0, 65)];
    h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
    h.event_modifiers(button(path[0], true, ctrl), ctrl);
    h.run_steps(1);
    for &to in &path[1..] {
        h.event_modifiers(egui::Event::PointerMoved(to), ctrl);
        h.run_steps(1);
    }
    assert!(matches!(h.state().piano.drag, Some(Drag::Select { .. })), "a selection box, not a resize");
    h.event_modifiers(button(path[2], false, ctrl), ctrl);
    h.run_steps(2);
    assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "nothing resized");
    assert!(!h.state().piano.selected.is_empty(), "the box selected what it crossed");
}

#[test]
fn a_drag_pressed_on_an_edge_with_ctrl_selects_even_with_ctrl_let_go() {
    let mut h = harness();
    for (start, key) in [(0, 60), (192, 64), (384, 67)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 90}));
    }
    h.run_steps(2);
    // Pressed on the first note's edge with Ctrl, Ctrl let go, then dragged over the second note.
    let ctrl = Modifiers::COMMAND;
    let path = [cell(&h, 88.0, 60), cell(&h, 200.0, 62), cell(&h, 300.0, 65)];
    h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
    h.event_modifiers(button(path[0], true, ctrl), ctrl);
    h.run_steps(1);
    drag_rest(&mut h, &path[1..]);
    assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 90, 67)], "a selection box, not a resize");
    assert_eq!(h.state().piano.selected, [0, 1], "the box selects what it crossed");

    // The same box, made in one frame with the release of a resize of the third note.
    let resize = [cell(&h, 471.0, 67), cell(&h, 528.0, 67)];
    hold_through(&mut h, &resize, Modifiers::NONE);
    assert!(matches!(h.state().piano.drag, Some(Drag::Resize)), "the resize is under way");
    h.input_mut().events.extend([
        button(resize[1], false, Modifiers::NONE),
        egui::Event::ModifiersChanged(ctrl),
        egui::Event::PointerMoved(path[0]),
        button(path[0], true, ctrl),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        egui::Event::PointerMoved(path[2]),
        button(path[2], false, Modifiers::NONE),
    ]);
    h.run_steps(3);
    assert_eq!(notes(&h), [(0, 90, 60), (192, 90, 64), (384, 144, 67)], "the resize lands, the box resizes nothing");
    assert_eq!(h.state().piano.selected, [0, 1], "and the box selects what it crossed");
}

#[test]
fn a_click_in_the_frame_a_ctrl_box_from_an_edge_is_let_go_draws_its_note() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    // A box from the first note's edge, Ctrl held throughout.
    let ctrl = Modifiers::COMMAND;
    let path = [cell(&h, 93.0, 60), cell(&h, 200.0, 62), cell(&h, 300.0, 65)];
    h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
    h.event_modifiers(button(path[0], true, ctrl), ctrl);
    h.run_steps(1);
    for &to in &path[1..] {
        h.event_modifiers(egui::Event::PointerMoved(to), ctrl);
        h.run_steps(1);
    }
    assert!(matches!(h.state().piano.drag, Some(Drag::Select { .. })), "the box is under way");
    // Its release with Ctrl, and a click on empty grid without it, in one frame.
    let empty = cell(&h, 600.0, 70);
    h.input_mut().events.extend([
        button(path[2], false, ctrl),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        egui::Event::PointerMoved(empty),
        button(empty, true, Modifiers::NONE),
        button(empty, false, Modifiers::NONE),
    ]);
    h.run_steps(3);
    assert_eq!(notes(&h).len(), 3, "the click draws a note: {:?}", notes(&h));
    assert_eq!(&notes(&h)[..2], [(0, 96, 60), (192, 96, 64)], "the box resized nothing");
}

#[test]
fn a_ctrl_box_from_an_edge_dragged_and_let_go_in_one_frame_selects_and_lets_the_next_click_draw() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    let ctrl = Modifiers::COMMAND;
    let path = [cell(&h, 93.0, 60), cell(&h, 300.0, 65)];
    let press = |h: &mut Harness<'_, LoopcraftApp>| {
        h.event_modifiers(egui::Event::PointerMoved(path[0]), ctrl);
        h.event_modifiers(button(path[0], true, ctrl), ctrl);
        h.run_steps(1);
    };
    // Pressed on the first note's edge with Ctrl; the first move past the drag threshold and
    // the release come in one frame, so egui starts no drag.
    press(&mut h);
    h.input_mut().events.extend([egui::Event::PointerMoved(path[1]), button(path[1], false, ctrl)]);
    h.run_steps(3);
    assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "nothing resized");
    assert_eq!(h.state().piano.selected, [0, 1], "the box selects what it crossed");

    // The same, with a click on empty grid without Ctrl after it in that frame.
    h.state_mut().piano.selected.clear();
    press(&mut h);
    let empty = cell(&h, 600.0, 70);
    h.input_mut().events.extend([
        egui::Event::PointerMoved(path[1]),
        button(path[1], false, ctrl),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        egui::Event::PointerMoved(empty),
        button(empty, true, Modifiers::NONE),
        button(empty, false, Modifiers::NONE),
    ]);
    h.run_steps(3);
    let drawn = notes(&h);
    assert_eq!(drawn.len(), 3, "the click draws one note: {drawn:?}");
    assert_eq!(&drawn[..2], [(0, 96, 60), (192, 96, 64)], "the box resized nothing");
    assert_eq!((drawn[2].0, drawn[2].2), (600, 70), "the note is drawn at the clicked cell");
}

#[test]
fn a_click_in_the_frame_an_edge_click_is_let_go_draws_its_note() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.run_steps(2);
    // Pressed on the note's edge in one frame; let go on the line it began on, and a click on
    // empty grid, in the next.
    let edge = cell(&h, 93.0, 60);
    h.event(egui::Event::PointerMoved(edge));
    h.event(button(edge, true, Modifiers::NONE));
    h.run_steps(1);
    let empty = cell(&h, 600.0, 70);
    h.input_mut().events.extend([
        button(edge, false, Modifiers::NONE),
        egui::Event::PointerMoved(empty),
        button(empty, true, Modifiers::NONE),
        button(empty, false, Modifiers::NONE),
    ]);
    h.run_steps(3);
    let drawn = notes(&h);
    assert_eq!(drawn.len(), 2, "the click draws one note: {drawn:?}");
    assert_eq!(drawn[0], (0, 96, 60), "the edge click resized nothing");
    assert_eq!((drawn[1].0, drawn[1].2), (600, 70), "the note is drawn at the clicked cell");
}

#[test]
fn an_alt_click_on_an_edge_keeps_its_properties_on_its_note_after_a_click_in_its_frame() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    // Pressed on the first note's edge in one frame; let go with Alt on the line it began on,
    // and a click on empty grid without Alt, in the next.
    let edge = cell(&h, 93.0, 60);
    h.event(egui::Event::PointerMoved(edge));
    h.event(button(edge, true, Modifiers::NONE));
    h.run_steps(1);
    let empty = cell(&h, 600.0, 70);
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(Modifiers::ALT),
        button(edge, false, Modifiers::ALT),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        egui::Event::PointerMoved(empty),
        button(empty, true, Modifiers::NONE),
        button(empty, false, Modifiers::NONE),
    ]);
    h.run_steps(3);
    assert_eq!(notes(&h).len(), 3, "the click draws its note: {:?}", notes(&h));
    assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS), "the Alt-clicked note's properties");
    assert_eq!(h.state().piano.selected, [0], "on the Alt-clicked note");
    // Apply, with the velocity changed: only that note changes.
    let mut params = h.state().session.view.piano.dialog.as_ref().map(|d| d.params.clone()).unwrap_or_default();
    params.insert("velocity".to_string(), json!(0.25));
    assert!(h.state_mut().note_tool("note.props", Value::Object(params)), "{}", h.state().status);
    let session = &h.state().session;
    let id = session.project.channels[session.channel].id;
    let vels: Vec<f32> = session.project.patterns[0].notes[&id].iter().map(|n| n.vel).collect();
    assert_eq!(vels[0], 0.25, "the Alt-clicked note: {vels:?}");
    assert!(vels[1..].iter().all(|&v| v != 0.25), "no other note changes: {vels:?}");
}

#[test]
fn a_ctrl_shift_box_from_an_edge_dragged_and_let_go_in_one_frame_adds_to_the_selection() {
    let mut h = harness();
    for (start, key) in [(0, 60), (192, 64), (384, 67)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 96}));
    }
    h.run_steps(2);
    // The third note selected, outside the box.
    h.state_mut().piano.selected = vec![2];
    h.run_steps(1);
    // A Ctrl+Shift press on the first note's edge, then its first move past the drag threshold
    // and its release in one frame, so egui starts no drag.
    let both = Modifiers::COMMAND | Modifiers::SHIFT;
    let path = [cell(&h, 93.0, 60), cell(&h, 300.0, 65)];
    h.event_modifiers(egui::Event::PointerMoved(path[0]), both);
    h.event_modifiers(button(path[0], true, both), both);
    h.run_steps(1);
    h.input_mut().events.extend([egui::Event::PointerMoved(path[1]), button(path[1], false, both)]);
    h.run_steps(3);
    assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64), (384, 96, 67)], "nothing resized");
    assert_eq!(h.state().piano.selected, [0, 1, 2], "the box adds what it crossed to the selection");
}

fn vels_of(h: &Harness<'_, LoopcraftApp>, channel: usize) -> Vec<f32> {
    let session = &h.state().session;
    let id = session.project.channels[channel].id;
    session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| n.vel).collect()
}

/// Applies the open Properties dialog with the velocity set to `vel`, by its Apply button.
fn apply_velocity(h: &mut Harness<'_, LoopcraftApp>, vel: f32) {
    if let Some(dialog) = &mut h.state_mut().session.view.piano.dialog {
        dialog.params.insert("velocity".to_string(), json!(vel));
    }
    h.run_steps(1);
    click(h, "piano.dialog.go");
    assert!(h.state().session.view.piano.dialog.is_none(), "applied: {}", h.state().status);
}

#[test]
fn an_alt_click_on_an_edge_opens_its_properties_when_a_drag_begins_after_it_in_its_frame() {
    // The drag that follows stays in the grid, or leaves it. egui starts no drag in a frame
    // with a press, so this holds without the press's own crossing rule too: it guards the
    // Alt-click against a drag start that is not its own.
    for leave in [false, true] {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let (first, second) = (cell(&h, 93.0, 60), cell(&h, 285.0, 64));
        let to = if leave { pos2(cell(&h, 330.0, 64).x, rect_of(&h, "piano.grid").top() - 40.0) } else { cell(&h, 330.0, 64) };
        // Pressed on the first note's edge; then, in one frame, let go with Alt where it was
        // pressed, and a press on the second note's edge moved past the drag threshold.
        h.event(egui::Event::PointerMoved(first));
        h.event(button(first, true, Modifiers::NONE));
        h.run_steps(1);
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(first, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(second),
            button(second, true, Modifiers::NONE),
            egui::Event::PointerMoved(to),
        ]);
        h.run_steps(1);
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the first note's properties (leaving the grid: {leave})");
        release(&mut h, to, Modifiers::NONE);
        h.run_steps(2);
        assert_eq!(notes(&h)[0], (0, 96, 60), "the first note is not resized (leaving the grid: {leave})");
        apply_velocity(&mut h, 0.25);
        let vels = vels_of(&h, 0);
        assert!(vels[0] == 0.25 && vels[1] != 0.25, "Apply edits the first note alone (leaving the grid: {leave}): {vels:?}");
    }
}

#[test]
fn an_alt_click_on_an_edge_keeps_its_properties_on_its_channel_after_a_ghost_click_in_its_frame() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().exec("note.add", json!({"channel": 2, "start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    click(&mut h, "piano.ghosts.lock");
    assert!(!h.state().session.view.piano.ghost_lock, "ghosts unlocked");
    // Pressed on channel 0's note's edge; then, in one frame, let go with Alt where it was
    // pressed, and a click on channel 2's ghost.
    let (edge, ghost) = (cell(&h, 93.0, 60), cell(&h, 240.0, 64));
    h.event(egui::Event::PointerMoved(edge));
    h.event(button(edge, true, Modifiers::NONE));
    h.run_steps(1);
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(Modifiers::ALT),
        button(edge, false, Modifiers::ALT),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        egui::Event::PointerMoved(ghost),
        button(ghost, true, Modifiers::NONE),
        button(ghost, false, Modifiers::NONE),
    ]);
    h.run_steps(3);
    assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the Alt-clicked note's properties");
    apply_velocity(&mut h, 0.25);
    let (asked, other) = (vels_of(&h, 0), vels_of(&h, 2));
    assert!(asked == [0.25] && other.iter().all(|&v| v != 0.25), "Apply edits the Alt-clicked note alone: {asked:?} {other:?}");
}

#[test]
fn an_alt_click_on_an_edge_asks_about_nothing_when_its_note_is_deleted_in_its_frame() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
    h.run_steps(2);
    // Pressed on the first note's edge; then, in one frame, let go with Alt where it was
    // pressed, and Delete, which takes the selection the Alt-click made.
    let edge = cell(&h, 93.0, 60);
    h.event(egui::Event::PointerMoved(edge));
    h.event(button(edge, true, Modifiers::NONE));
    h.run_steps(1);
    let key = |pressed| egui::Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(Modifiers::ALT),
        button(edge, false, Modifiers::ALT),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        key(true),
    ]);
    h.run_steps(1);
    h.event(key(false));
    h.run_steps(2);
    assert_eq!(notes(&h), [(192, 96, 64)], "the Alt-clicked note is deleted");
    assert_eq!(props_dialog(&h), None, "no Properties for notes that are gone (its Apply would edit every note)");
}

#[test]
fn a_paint_press_after_an_edge_click_in_its_frame_paints_when_dragged() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.state_mut().session.view.piano.tool = Tool::Paint;
    h.run_steps(2);
    // Pressed on the note's edge; then, in one frame, let go where it was pressed, and a press
    // on empty grid that stays down.
    let (edge, from) = (cell(&h, 93.0, 60), cell(&h, 600.0, 70));
    h.event(egui::Event::PointerMoved(edge));
    h.event(button(edge, true, Modifiers::NONE));
    h.run_steps(1);
    h.input_mut().events.extend([button(edge, false, Modifiers::NONE), egui::Event::PointerMoved(from), button(from, true, Modifiers::NONE)]);
    h.run_steps(1);
    assert_eq!(notes(&h).len(), 1, "the press is not a click while it is held: {:?}", notes(&h));
    // Dragged along the row, it paints.
    let path = [cell(&h, 700.0, 70), cell(&h, 800.0, 70), cell(&h, 900.0, 70)];
    drag_rest(&mut h, &path);
    let painted: Vec<_> = notes(&h).into_iter().filter(|n| n.2 == 70).collect();
    assert!(painted.len() > 2, "a painted run: {painted:?}");
}

#[test]
fn a_double_click_on_a_note_edge_asks_about_the_note_in_one_frame_as_over_frames() {
    for batched in [false, true] {
        let mut h = harness();
        // The harness steps a quarter second a frame; egui's double-click window is 0.3 s.
        h.ctx.options_mut(|o| o.input_options.max_double_click_delay = 5.0);
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Pressed on the first note's edge; let go, and pressed and let go there again: over
        // frames, or with the second click in the frame of the first's release.
        let edge = cell(&h, 93.0, 60);
        h.event(egui::Event::PointerMoved(edge));
        h.event(button(edge, true, Modifiers::NONE));
        h.run_steps(1);
        if batched {
            h.input_mut().events.extend([button(edge, false, Modifiers::NONE), button(edge, true, Modifiers::NONE), button(edge, false, Modifiers::NONE)]);
        } else {
            h.event(button(edge, false, Modifiers::NONE));
            h.run_steps(1);
            h.input_mut().events.extend([button(edge, true, Modifiers::NONE), button(edge, false, Modifiers::NONE)]);
        }
        h.run_steps(3);
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the double-click asks about the note (batched: {batched})");
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "nothing resized (batched: {batched})");
    }
}

#[test]
fn an_alt_click_deleted_in_its_frame_does_not_pass_to_an_identical_note() {
    let mut h = harness();
    // Two identical notes stacked at indexes 0 and 1, and another at 2.
    for (start, key) in [(0, 60), (0, 60), (192, 64)] {
        h.state_mut().exec("note.add", json!({"start": start, "key": key, "len": 96}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0, 2];
    h.run_steps(1);
    // Pressed on the third note's edge; then, in one frame, let go with Alt where it was
    // pressed (asking about the selection, 0 and 2), and Delete, which takes both.
    let edge = cell(&h, 285.0, 64);
    h.event(egui::Event::PointerMoved(edge));
    h.event(button(edge, true, Modifiers::NONE));
    h.run_steps(1);
    let key = |pressed| egui::Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([
        egui::Event::ModifiersChanged(Modifiers::ALT),
        button(edge, false, Modifiers::ALT),
        egui::Event::ModifiersChanged(Modifiers::NONE),
        key(true),
    ]);
    h.run_steps(1);
    h.event(key(false));
    h.run_steps(2);
    assert_eq!(notes(&h), [(0, 96, 60)], "both asked-about notes are deleted; the other stacked note is left");
    assert_eq!(props_dialog(&h), None, "Properties does not pass to the note left in a deleted one's place");
}

#[test]
fn a_press_held_after_an_alt_click_in_its_frame_does_not_move_its_properties() {
    // The later press is on the second note's edge (a resize once it crosses a line) or on its
    // body (a move once it drags).
    for at in [285.0, 230.0] {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        let (first, second) = (cell(&h, 93.0, 60), cell(&h, at, 64));
        // Pressed on the first note's edge; then, in one frame, let go with Alt where it was
        // pressed, and a press on the second note that stays down.
        h.event(egui::Event::PointerMoved(first));
        h.event(button(first, true, Modifiers::NONE));
        h.run_steps(1);
        h.input_mut().events.extend([
            egui::Event::ModifiersChanged(Modifiers::ALT),
            button(first, false, Modifiers::ALT),
            egui::Event::ModifiersChanged(Modifiers::NONE),
            egui::Event::PointerMoved(second),
            button(second, true, Modifiers::NONE),
        ]);
        h.run_steps(1);
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the first note's properties (pressed at {at})");
        // Dragged across grid lines in the frames after, and let go.
        let path = [cell(&h, at + 100.0, 64), cell(&h, at + 150.0, 64)];
        drag_rest(&mut h, &path);
        h.run_steps(2);
        assert_eq!(notes(&h), [(0, 96, 60), (192, 96, 64)], "the held press is given up: nothing resized or moved (pressed at {at})");
        apply_velocity(&mut h, 0.25);
        let vels = vels_of(&h, 0);
        assert!(vels[0] == 0.25 && vels[1] != 0.25, "Apply edits the Alt-clicked note alone (pressed at {at}): {vels:?}");
    }
}

/// Feeds `events` one a frame, as slow hands make them, or as one batch of input, which
/// [`LoopcraftApp::pace_input`] hands over one button transition per frame; then lets the frames after run.
fn feed(h: &mut Harness<'_, LoopcraftApp>, events: Vec<egui::Event>, batched: bool) {
    if batched {
        batch_with(h, events, |_| {});
        return;
    }
    for event in events {
        h.event(event);
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// An Alt+click at `at`: pressed and let go with Alt held.
fn alt_click(at: Pos2) -> Vec<egui::Event> {
    let alt = Modifiers::ALT;
    vec![
        egui::Event::PointerMoved(at),
        egui::Event::ModifiersChanged(alt),
        button(at, true, alt),
        button(at, false, alt),
        egui::Event::ModifiersChanged(Modifiers::NONE),
    ]
}

/// A press at the first point of `path`, moved through the rest and let go at its end.
fn drag_events(path: &[Pos2]) -> Vec<egui::Event> {
    let (Some(&from), Some(&to)) = (path.first(), path.last()) else { return Vec::new() };
    let moves = path.iter().skip(1).map(|&at| egui::Event::PointerMoved(at));
    [egui::Event::PointerMoved(from), button(from, true, Modifiers::NONE)].into_iter().chain(moves).chain([button(to, false, Modifiers::NONE)]).collect()
}

#[test]
fn properties_writes_nothing_onto_another_note_resized_while_it_is_open() {
    for batched in [false, true] {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Alt+click the first note for its properties, then drag the second note's end across
        // grid lines, which selects that note.
        let mut events = alt_click(cell(&h, 40.0, 60));
        events.extend(drag_events(&[cell(&h, 285.0, 64), cell(&h, 360.0, 64), cell(&h, 430.0, 64)]));
        feed(&mut h, events, batched);
        let resized = notes(&h);
        assert_eq!((resized[0], resized[1].0), ((0, 96, 60), 192), "the second note is resized (batched: {batched}): {resized:?}");
        assert!(resized[1].1 > 96 && h.state().piano.selected == [1], "and selected (batched: {batched}): {resized:?}");
        let vels = vels_of(&h, 0);
        // Where it stayed open, its Apply wrote the first note's values onto the second.
        if props_dialog(&h).is_some() {
            apply_velocity(&mut h, 0.25);
        }
        assert_eq!((notes(&h), vels_of(&h, 0)), (resized, vels), "no note changes (batched: {batched})");
        assert_eq!(props_dialog(&h), None, "Properties closes: its row changed (batched: {batched})");
        assert!(h.state().status.contains("closed"), "and says why (batched: {batched}): {}", h.state().status);
    }
}

#[test]
fn properties_closes_once_a_rack_fill_replaces_its_note() {
    // Properties on the first note, then Fill each 4 steps: over the first four rack steps,
    // the four notes go and four come, the first just like it; over a row filled each 4 steps
    // already, they go and come back just as they were, which leaves the project as it was.
    for filled in [false, true] {
        let mut h = harness();
        if filled {
            h.state_mut().exec("channel.fillSteps", json!({"every": 4}));
        } else {
            for step in 0..4 {
                h.state_mut().exec("channel.step", json!({"step": step, "on": true}));
            }
        }
        h.run_steps(2);
        let events = alt_click(cell(&h, 10.0, 60));
        feed(&mut h, events, false);
        assert_eq!(props_dialog(&h).map(|d| d.0), Some(PROPS.to_string()), "the first note's properties (filled: {filled})");
        h.state_mut().exec("channel.fillSteps", json!({"every": 4}));
        h.run_steps(2);
        let refilled = notes(&h);
        assert_eq!(refilled.iter().map(|n| n.0).collect::<Vec<_>>(), [0, 96, 192, 288], "filled each 4 steps (filled: {filled})");
        let vels = vels_of(&h, 0);
        if props_dialog(&h).is_some() {
            apply_velocity(&mut h, 0.25);
        }
        assert_eq!((notes(&h), vels_of(&h, 0)), (refilled, vels), "the new notes keep their values (filled: {filled})");
        assert_eq!(props_dialog(&h), None, "Properties closes (filled: {filled})");
        assert!(h.state().status.contains("closed"), "and says why (filled: {filled}): {}", h.state().status);
    }
}

#[test]
fn properties_applies_to_its_note_on_its_channel_after_another_channel_is_selected() {
    // Another channel selected from the rack (as its command), or by a click on one of its
    // ghost notes: by hand, or in the batch of input the Alt+click came in.
    for (ghost, batched) in [(false, false), (true, false), (true, true)] {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        for (start, key) in [(192, 64), (384, 67)] {
            h.state_mut().exec("note.add", json!({"channel": 2, "start": start, "key": key, "len": 48}));
        }
        h.run_steps(2);
        let mut events = alt_click(cell(&h, 40.0, 60));
        if ghost {
            click(&mut h, "piano.ghosts.lock");
            let at = cell(&h, 210.0, 64);
            events.extend([egui::Event::PointerMoved(at), button(at, true, Modifiers::NONE), button(at, false, Modifiers::NONE)]);
        }
        feed(&mut h, events, batched);
        if !ghost {
            h.state_mut().exec("channel.select", json!({"channel": 2}));
            h.run_steps(2);
        }
        let case = format!("ghost: {ghost}, batched: {batched}");
        assert_eq!(h.state().session.channel, 2, "the other channel is selected ({case})");
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "the first note's properties stay open ({case})");
        let theirs = notes(&h);
        apply_velocity(&mut h, 0.25);
        assert_eq!(notes(&h), theirs, "the other channel's notes keep their places ({case})");
        assert!(vels_of(&h, 2).iter().all(|&v| v != 0.25), "and their velocities ({case})");
        assert_eq!(vels_of(&h, 0), [0.25], "Apply edits the Alt-clicked note, on its channel ({case})");
    }
}

#[test]
fn properties_closes_once_its_note_is_resized_or_deleted() {
    let key = |pressed| egui::Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    for (delete, batched) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut h = harness();
        h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        h.state_mut().exec("note.add", json!({"start": 192, "key": 64, "len": 96}));
        h.run_steps(2);
        // Alt+click the first note, then drag its own end across grid lines, or press Delete
        // (which takes the selection the Alt+click made) with the pointer on the grid.
        let mut events = alt_click(cell(&h, 40.0, 60));
        if delete {
            events.extend([egui::Event::PointerMoved(cell(&h, 20.0, 82)), key(true), key(false)]);
        } else {
            events.extend(drag_events(&[cell(&h, 93.0, 60), cell(&h, 120.0, 60), cell(&h, 141.0, 60)]));
        }
        feed(&mut h, events, batched);
        let case = format!("delete: {delete}, batched: {batched}");
        let left = notes(&h);
        if delete {
            assert_eq!(left, [(192, 96, 64)], "the Alt-clicked note is deleted ({case})");
        } else {
            assert!(left[0].1 > 96 && left[1] == (192, 96, 64), "the Alt-clicked note is resized ({case}): {left:?}");
        }
        assert_eq!(props_dialog(&h), None, "Properties closes: its Apply would write the old values onto other notes ({case})");
        assert!(h.state().status.contains("closed"), "and says why ({case}): {}", h.state().status);
        assert_eq!(notes(&h), left, "nothing else changes ({case})");
    }
}

#[test]
fn properties_closes_once_a_note_alike_may_have_taken_its_place() {
    let key = |key, pressed, modifiers| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
    // Two notes alike, stacked. Properties opens on the first (selected, from the tools menu),
    // which is then deleted with Delete, and the other slides into its place. Or the first is
    // deleted before Properties opens on the other, and Ctrl+Z brings the first back into its
    // place. Either way the note in its place is not the one it was opened on.
    for (undo, batched) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut h = harness();
        for _ in 0..2 {
            h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
        }
        if undo {
            h.state_mut().exec("note.remove", json!({"index": 0}));
        }
        h.run_steps(2);
        h.state_mut().piano.selected = vec![0];
        h.run_steps(1);
        click(&mut h, "piano.tools");
        click_tool(&mut h, "Properties…");
        let case = format!("undo: {undo}, batched: {batched}");
        assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "its properties ({case})");
        let events = if undo {
            let ctrl = Modifiers::COMMAND;
            vec![egui::Event::ModifiersChanged(ctrl), key(Key::Z, true, ctrl), key(Key::Z, false, ctrl), egui::Event::ModifiersChanged(Modifiers::NONE)]
        } else {
            vec![egui::Event::PointerMoved(cell(&h, 20.0, 82)), key(Key::Delete, true, Modifiers::NONE), key(Key::Delete, false, Modifiers::NONE)]
        };
        feed(&mut h, events, batched);
        let left = notes(&h);
        assert_eq!(left, if undo { vec![(0, 96, 60); 2] } else { vec![(0, 96, 60)] }, "the note is deleted or back ({case})");
        let vels = vels_of(&h, 0);
        // Where it stayed open, its Apply wrote onto the note in its place.
        if props_dialog(&h).is_some() {
            apply_velocity(&mut h, 0.25);
        }
        assert_eq!(vels_of(&h, 0), vels, "every note keeps its values ({case})");
        assert_eq!(props_dialog(&h), None, "Properties closes ({case})");
        assert!(h.state().status.contains("closed"), "and says why ({case}): {}", h.state().status);
    }
}

#[test]
fn properties_closes_once_its_pattern_is_deleted_and_a_clone_takes_its_place() {
    let mut h = harness();
    h.state_mut().exec("note.add", json!({"start": 0, "key": 60, "len": 96}));
    h.run_steps(2);
    let events = alt_click(cell(&h, 40.0, 60));
    feed(&mut h, events, false);
    assert_eq!(props_dialog(&h), Some((PROPS.to_string(), Some(96))), "its properties");
    // The pattern cloned (the clone after it, and in hand), then the pattern deleted, from the
    // Patterns menu: the clone, and its note alike, take its place.
    h.state_mut().exec("pattern.clone", json!({}));
    h.run_steps(1);
    let said = h.state().status.clone();
    h.state_mut().exec("pattern.remove", json!({"pattern": 0}));
    h.run_steps(2);
    assert_eq!((h.state().session.project.patterns.len(), notes(&h)), (1, vec![(0, 96, 60)]), "the clone is the pattern now");
    let vels = vels_of(&h, 0);
    if props_dialog(&h).is_some() {
        apply_velocity(&mut h, 0.25);
    }
    assert_eq!(vels_of(&h, 0), vels, "the clone's note keeps its values");
    assert_eq!(props_dialog(&h), None, "Properties closes");
    assert!(said.contains("closed"), "and says why, once the clone is made: {said}");
}

#[test]
fn properties_of_several_notes_applies_to_those_after_the_selection_changes() {
    let mut h = harness();
    for start in [0, 96, 192] {
        h.state_mut().exec("note.add", json!({"start": start, "key": 60, "len": 48}));
    }
    h.run_steps(2);
    h.state_mut().piano.selected = vec![0, 1];
    h.run_steps(1);
    click(&mut h, "piano.tools");
    click_tool(&mut h, "Properties…");
    assert_eq!(props_dialog(&h).map(|d| d.0).as_deref(), Some(PROPS_MANY), "the selection's properties");
    assert_eq!(h.state().piano.selected, [0, 1], "opened on the two notes");
    // Another note selected while the dialog is open; then a change by a step, applied.
    h.state_mut().piano.selected = vec![2];
    h.run_steps(1);
    // The shared form exposes the stepper as one number field.
    click(&mut h, "piano.dialog.start");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("6".into()));
    h.key_press(Key::Tab);
    h.run_steps(3);
    click(&mut h, "piano.dialog.go");
    assert_eq!(h.state().session.view.piano.dialog, None, "applied: {}", h.state().status);
    assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [6, 102, 192], "the notes it was opened on move, the one selected since stays");
}

#[test]
fn notes_drawn_in_a_color_group_keep_its_tint_and_are_selected_by_it() {
    let mut h = harness();
    h.state_mut().session.view.piano.velocity_shade = false;
    let colors = |h: &Harness<'_, LoopcraftApp>| {
        let session = &h.state().session;
        session.project.patterns[0].notes[&session.project.channels[session.channel].id].iter().map(|n| n.color).collect::<Vec<_>>()
    };
    for (index, tick) in [0.0, 100.0, 200.0].into_iter().enumerate() {
        click_cell(&mut h, tick, 70, Modifiers::NONE);
        assert_eq!(notes(&h).len(), index + 1, "tick {tick} at {:?}, bounds {:?}", cell(&h, tick, 70), h.state().piano.grid_bounds);
    }
    for _ in 0..3 {
        click(&mut h, "piano.color");
    }
    assert_eq!(h.state().session.view.piano.color, 3);
    for tick in [300.0, 400.0] {
        click_cell(&mut h, tick, 70, Modifiers::NONE);
    }
    assert_eq!(colors(&h), [0, 0, 0, 3, 3]);
    // Saved and opened again.
    let dir = std::env::temp_dir().join(format!("loopcraft-note-colors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("colors.loopproj");
    h.state_mut().exec("file.save", json!({"path": path})).unwrap();
    h.state_mut().exec("file.open", json!({"path": path})).unwrap();
    h.run_steps(3);
    std::fs::remove_dir_all(dir).unwrap();
    press(&mut h, Modifiers::SHIFT, Key::C);
    assert_eq!(h.state().piano.selected, [3, 4]);
    // They wear the group's tint (on the grid: the strip's swatch wears it too).
    let grid = rect_of(&h, "piano.grid");
    let tinted = h
        .output()
        .shapes
        .iter()
        .filter(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == egui::Color32::from(Srgba::from(NOTE_GROUPS[2])) && grid.contains_rect(r.rect)))
        .count();
    assert_eq!(tinted, 2);
    // Alt+C gives the selection the current group, as one undo step; with nothing selected, every note.
    h.state_mut().piano.selected = vec![0];
    press(&mut h, Modifiers::ALT, Key::C);
    assert_eq!(colors(&h), [3, 0, 0, 3, 3]);
    press(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(colors(&h), [0, 0, 0, 3, 3]);
    // An extra modifier cannot turn an unbound combination into a recolor.
    h.state_mut().piano.selected.clear();
    let history = h.state().session.history().0.len();
    let both = Modifiers::SHIFT | Modifiers::ALT;
    press(&mut h, both, Key::C);
    assert!(h.state().piano.selected.is_empty());
    h.state_mut().exec("options.shortcut", json!({"command": "note.selectColor", "shortcut": "Shift+Alt+C"})).unwrap();
    press(&mut h, both, Key::C);
    assert_eq!(h.state().piano.selected, [3, 4]);
    assert_eq!(colors(&h), [0, 0, 0, 3, 3]);
    assert_eq!(h.state().session.history().0.len(), history);
    // The roll takes a shared local or global shortcut only while the pointer is over it.
    let metronome = h.state().session.metronome;
    for (binding, key) in [("Ctrl+A", Key::A), ("Ctrl+M", Key::M)] {
        h.state_mut().exec("options.shortcut", json!({"command": "note.selectColor", "shortcut": binding})).unwrap();
        h.state_mut().piano.selected.clear();
        press(&mut h, Modifiers::COMMAND, key);
        assert_eq!(h.state().piano.selected, [3, 4]);
    }
    assert_eq!(h.state().session.metronome, metronome);
    h.event(egui::Event::PointerMoved(pos2(1.0, 1.0)));
    h.key_press_modifiers(Modifiers::COMMAND, Key::M);
    h.run_steps(3);
    assert_ne!(h.state().session.metronome, metronome);
    h.state_mut().piano.selected.clear();
    press(&mut h, Modifiers::ALT, Key::C);
    assert_eq!(colors(&h), [3; 5]);
    // Both default shortcuts also work immediately after picking a swatch.
    h.state_mut().exec("options.shortcut", json!({"command": "note.selectColor"})).unwrap();
    h.state_mut().piano.selected = vec![0];
    click(&mut h, "piano.color");
    h.key_press_modifiers(Modifiers::ALT, Key::C);
    h.run_steps(3);
    assert_eq!(colors(&h), [4, 3, 3, 3, 3]);
    h.state_mut().piano.selected.clear();
    h.key_press_modifiers(Modifiers::SHIFT, Key::C);
    h.run_steps(3);
    assert_eq!(h.state().piano.selected, [0]);
    // Rebound, the keys follow; the menu shows the binding.
    h.state_mut().exec("options.shortcut", json!({"command": "note.selectColor", "shortcut": "Ctrl+Alt+K"})).unwrap();
    h.state_mut().piano.selected.clear();
    press(&mut h, Modifiers::SHIFT, Key::C);
    assert!(h.state().piano.selected.is_empty());
    press(&mut h, Modifiers::COMMAND | Modifiers::ALT, Key::K);
    assert_eq!(h.state().piano.selected, [0]);
    click(&mut h, "piano.tools");
    h.get_by_label("Select by color (Ctrl+Alt+K)");
    h.state_mut().exec("options.shortcut", json!({"command": "note.selectColor"})).unwrap();
}

#[test]
fn the_last_color_shortcut_in_a_batch_decides_whether_to_edit_the_notes() {
    let mut h = harness();
    for color in [0, 1] {
        h.state_mut().exec("note.add", json!({"start": color * 96, "key": 70, "color": color})).unwrap();
    }
    h.run_steps(3);
    let history = h.state().session.history().0.len();
    let over = cell(&h, 200.0, 70);
    let presses = |keys: [Modifiers; 2]| {
        let mut events = vec![egui::Event::PointerMoved(over)];
        for modifiers in keys {
            for pressed in [true, false] {
                events.push(egui::Event::Key { key: Key::C, physical_key: Some(Key::C), pressed, repeat: false, modifiers });
            }
        }
        events
    };
    batch_with(&mut h, presses([Modifiers::ALT, Modifiers::SHIFT]), |_| {});
    assert_eq!(h.state().session.history().0.len(), history, "selection must not change the notes");
    assert_eq!(h.state().piano.selected, [0]);

    h.state_mut().piano.selected.clear();
    batch_with(&mut h, presses([Modifiers::SHIFT, Modifiers::ALT]), |_| {});
    assert_eq!(h.state().session.history().0.len(), history + 1);
    assert!(h.state().piano.selected.is_empty(), "the earlier pick must not select notes");
    press(&mut h, Modifiers::SHIFT, Key::C);
    assert_eq!(h.state().piano.selected, [0, 1]);
}

#[test]
fn a_shared_shortcut_selects_by_color_over_the_roll_before_quantizing_the_focused_playlist() {
    let mut session = Session::default();
    session.view = View { browser: false, channel_rack: false, mixer: false, playlist: true, piano_roll: true, ..View::default() };
    session.view.floating.piano_roll = true;
    let mut rig = crate::rig::Rig::windows(session, 1.0 / 60.0, |app| app);
    rig.run("note.add", json!({"start": 0, "key": 72}));
    rig.run("playlist.addClip", json!({"track": 0, "start": 22}));
    rig.run("playlist.snap", json!({"snap": "step"}));
    rig.run("options.shortcut", json!({"command": crate::playlist::QUANTIZE, "shortcut": "Shift+C"}));
    rig.send("ui.focus", json!({"id": "playlist.tracks"}));
    let over = rig.rect("piano").center();
    rig.send("ui.move", json!({"x": over.x, "y": over.y}));
    assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"));
    rig.h.state_mut().playlist.selected = vec![0];
    let before = rig.app().session.project.clips[0].start;
    rig.h.key_press_modifiers(Modifiers::SHIFT, Key::C);
    rig.frames(5);
    assert_eq!(rig.app().session.project.clips[0].start, before);
    assert_eq!(rig.app().piano.selected, [0]);
    assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"));

    // The focused playlist takes the same chord as soon as the pointer leaves the roll.
    rig.send("ui.move", json!({"x": 1.0, "y": 1.0}));
    rig.h.key_press_modifiers(Modifiers::SHIFT, Key::C);
    rig.frames(5);
    assert_ne!(rig.app().session.project.clips[0].start, before);
}
