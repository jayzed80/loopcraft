//! What an agent can do to the running app through the control channel, end to end in the
//! headless harness: the gestures the hints promise, the menus and lists by id, the keys that
//! close and confirm, the view state `engine.inspect` shows, and recording against the harness clock.

use craft::host::Picked;
use egui::pos2;
use loopcraft_engine::Session;
use loopcraft_project::STEP;
use serde_json::json;

use crate::browser::Tab;
use crate::rig::{Rig, sandbox};
use crate::{LoopcraftApp, PluginTarget, mixer};

/// The harness's own pace: a quarter of a second from one frame to the next.
const PACE: f32 = 0.25;

fn rig(session: Session) -> Rig {
    Rig::with(session, PACE)
}

/// A new project with the browser away, so the editors have the room.
fn bare() -> Session {
    crate::rig::scratch_data();
    let mut session = Session::default();
    session.view.browser = false;
    session
}

/// (start, key, len) of the first channel's notes in the first pattern, in order.
fn notes(rig: &Rig) -> Vec<(u32, u8, u32)> {
    let project = &rig.app().session.project;
    let mut notes: Vec<_> = project.patterns[0].notes.get(&project.channels[0].id).into_iter().flatten().map(|n| (n.start, n.key, n.len)).collect();
    notes.sort_unstable();
    notes
}

/// The key of the `n`th time marker on the playlist, in the order the tree lists them.
fn marker_key(rig: &Rig, n: usize) -> String {
    rig.keys("playlist.marker.").into_iter().filter(|key| !key.contains(".menu")).nth(n).unwrap_or_else(|| panic!("no marker {n} on the playlist"))
}

/// Posts `method` and runs frames one by one, telling whether the root window was asked to close in any of them.
fn closes(rig: &mut Rig, method: &str, params: serde_json::Value) -> bool {
    let replies = rig.post(method, params);
    let mut closed = false;
    for _ in 0..24 {
        rig.frames(1);
        let commands = rig.h.output().viewport_output.get(&egui::ViewportId::ROOT).map(|out| out.commands.clone()).unwrap_or_default();
        closed |= commands.contains(&egui::ViewportCommand::Close);
    }
    assert_eq!(replies.try_recv().unwrap()["ok"], true, "{method}");
    closed
}

#[test]
fn the_metronome_menu_changes_the_sound_without_toggling_playback_clicks() {
    use loopcraft_audio::ClickSound;
    let mut rig = rig(bare());
    for (enabled, sound) in [(false, ClickSound::Wood), (true, ClickSound::Tick)] {
        rig.send("ui.click", json!({"id": "options.metronome", "button": "secondary"}));
        rig.click(&format!("options.metronome.menu.{sound:?}"));
        assert_eq!(rig.app().session.with_renderer(|r| (r.metronome, r.click_sound)), (enabled, sound));
        rig.click("options.metronome");
        assert_eq!(rig.app().session.metronome, !enabled);
    }
}

#[test]
fn a_metronome_sound_that_cannot_be_saved_still_plays_and_says_so() {
    use loopcraft_audio::ClickSound;
    let dir = sandbox("unsaved-click");
    let mut rig = rig(bare());
    // A directory where the preferences file goes makes every save fail.
    std::fs::create_dir_all(dir.join("prefs.json")).unwrap();
    rig.send("ui.click", json!({"id": "options.metronome", "button": "secondary"}));
    rig.click("options.metronome.menu.Wood");
    assert_eq!(rig.app().session.with_renderer(|r| r.click_sound), ClickSound::Wood);
    assert!(rig.app().status.contains("not saved"), "the toolbar: {}", rig.app().status);
    rig.run("options.general", json!({}));
    rig.click("settings.general.metronomeSound");
    rig.click("settings.general.metronomeSound.2");
    assert_eq!(rig.app().session.with_renderer(|r| r.click_sound), ClickSound::Cowbell);
    assert!(rig.app().status.contains("not saved"), "Settings: {}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_double_click_does_what_the_hints_promise() {
    let mut session = bare();
    session.execute("mixer.set", &json!({"insert": 1, "volume": 0.3})).unwrap();
    session.execute("marker.add", &json!({"tick": 768, "name": "Drop"})).unwrap();
    session.execute("automation.add", &json!({"target": {"type": "tempo"}, "place": true, "points": [[0, 0.2], [384, 0.8], [768, 0.4]]})).unwrap();
    let mut rig = rig(session);

    // The fader goes to 0 dB.
    rig.double_click("mixer.1.volume.thumb");
    let volume = rig.app().session.project.mixer[1].volume;
    assert!((volume - mixer::fader_to_gain(0.8)).abs() < 1e-6 && (volume - 1.0).abs() < 1e-6, "{volume}");

    // A strip's head asks for its name; the prompt opens with the old one selected, so typing replaces it.
    rig.double_click("mixer.1.select");
    assert!(rig.has("prompt.text"), "the rename prompt is open");
    rig.text("Drums");
    rig.key("Enter");
    assert_eq!((rig.app().session.project.mixer[1].name.as_str(), rig.has("prompt.text")), ("Drums", false));

    // So do a playlist track's name and a time marker's menu. Escape leaves them as they were.
    let marker = marker_key(&rig, 0);
    for id in ["playlist.track1.name", marker.as_str()] {
        if id == marker {
            rig.pick(rig.rect(id).center(), "playlist.marker.menu", "rename");
        } else {
            rig.double_click(id);
        }
        assert!(rig.has("prompt.text"), "{id}");
        rig.text("Other");
        rig.key("Escape");
        assert!(!rig.has("prompt.text"), "{id}");
    }
    let project = rig.app().session.project.clone();
    assert_eq!((project.tracks[1].name.as_str(), project.markers[0].name.as_str()), ("", "Drop"));

    // An automation clip opens in its editor, and the point the first click added is taken back.
    let clip = rig.rect("playlist.clip.0");
    let empty = pos2(clip.left() + clip.width() * 0.25, clip.bottom() - 6.0);
    rig.click_at(empty, json!({"double": true}));
    let app = rig.app();
    assert_eq!((app.session.view.automation.clip, app.session.project.automation[0].points.len()), (Some(0), 3));
    rig.key("Escape");
    assert_eq!(rig.app().session.view.automation.clip, None, "Escape closes the window in front");

    // A knob goes back to its default.
    let channel = project.channels[0].clone();
    let (at, param) = channel.plugin.kind.params().iter().enumerate().find(|(_, d)| d.choices.is_empty()).unwrap();
    let off = if param.default > (param.min + param.max) / 2.0 { param.min } else { param.max };
    rig.run("channel.param", json!({"channel": 0, "param": param.id, "value": off}));
    rig.h.state_mut().open_plugin(PluginTarget::Channel(channel.id));
    rig.frames(3);
    rig.double_click(&format!("plugin.Channel(0).{}", param.id));
    let now = rig.app().session.project.channels[0].plugin.get(at);
    assert!((now - param.default).abs() <= (param.max - param.min).abs() * 1e-4, "{}: {now}, not {}", param.id, param.default);
}

/// Guards the pitch a click and a drag find once the rows are scrolled part of a row: both halves
/// of a row that shows a note's pitch are that pitch, as the eye reads it.
#[test]
fn drawing_and_dragging_follow_the_visible_pitch_after_a_partial_row_scroll() {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    session.execute("note.add", &json!({"start": 96, "len": 48, "key": 72})).unwrap();
    session.view.floating.piano_roll = true;
    let mut rig = Rig::windows(session, PACE, |app| app);
    let before = rig.rect("piano.note0");
    let row = before.height();
    rig.send("ui.scroll", json!({"id": "piano", "dy": row / 2.0}));

    // The drawn note is the reference for both halves of its row.
    let note = rig.rect("piano.note0");
    let shift = note.top() - before.top();
    assert!(shift > 0.0 && shift < row, "scrolled part of a row: {shift} of {row}");
    let lower = note.center() + egui::vec2(0.0, note.height() / 4.0);
    let upper = note.center() - egui::vec2(0.0, note.height() / 4.0);
    rig.click_at(upper + egui::vec2(note.width() * 3.0, 0.0), json!({}));
    rig.click_at(lower + egui::vec2(note.width() * 5.0, 0.0), json!({}));
    assert_eq!(notes(&rig).iter().map(|n| n.1).collect::<Vec<_>>(), [72, 72, 72]);

    rig.drag(lower, lower + egui::vec2(note.width() * 2.0, 0.0));
    let moved = notes(&rig);
    assert!(moved[0].0 > 96 && moved.iter().all(|n| n.1 == 72), "a level drag keeps the pitch: {moved:?}");
}

#[test]
fn a_double_click_opens_a_notes_properties() {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    session.execute("note.add", &json!({"start": 96, "len": 96, "key": 72})).unwrap();
    let mut rig = rig(session);

    // The note is a node of the roll's grid, keyed by its place in the pattern.
    rig.double_click("piano.note0");
    let app = rig.app();
    assert_eq!(app.session.view.piano.dialog.as_ref().map(|dialog| dialog.tool.as_str()), Some(crate::pianotools::PROPS), "{}", app.status);
    assert_eq!(notes(&rig), [(96, 72, 96)], "and the note is as it was");
    rig.key("Escape");
    assert!(rig.app().session.view.piano.dialog.is_none());
}

#[test]
fn escape_closes_the_window_in_front_and_enter_is_its_primary_button() {
    let session = bare();
    let mut rig = rig(session);
    let channels = rig.app().session.project.channels.clone();
    // The key of a plugin window's first plain knob names the window on screen: a channel's window
    // is keyed by the channel's row in the rack.
    let key = |row: usize| {
        let param = channels[row].plugin.kind.params().iter().find(|d| d.choices.is_empty()).expect("a knob");
        format!("plugin.Channel({row}).{}", param.id)
    };
    let targets = [PluginTarget::Channel(channels[0].id), PluginTarget::Channel(channels[1].id)];
    for target in targets {
        rig.h.state_mut().open_plugin(target);
    }
    rig.frames(3);
    assert!(rig.has(&key(0)) && rig.has(&key(1)), "both windows are open");

    // Escape closes the window `Desk::front` reports and leaves the other.
    let Some(crate::Panel::Plugin(front)) = rig.app().desk.front() else { panic!("a plugin window is in front") };
    let (front_at, other_at) = if front == targets[0] { (0, 1) } else { (1, 0) };
    rig.key("Escape");
    rig.frames(3);
    assert!(!rig.has(&key(front_at)), "the window in front closed");
    assert!(rig.has(&key(other_at)), "the other stays open");
}

#[test]
fn the_menus_the_pattern_picker_and_long_lists_are_reached_by_id() {
    let mut session = bare();
    session.execute("pattern.add", &json!({})).unwrap();
    session.execute("pattern.select", &json!({"pattern": 0})).unwrap();
    let mut rig = rig(session);

    // The bar's entries, and the commands in them by their own ids.
    for menu in ["file", "edit", "add", "patterns", "view", "options", "tools", "help"] {
        assert!(rig.has(&format!("menu.{menu}")), "{menu}");
    }
    rig.click("menu.view");
    assert!(rig.has("menu.view.playlist") && !rig.has("menu.edit.undo"));
    rig.click("menu.view.mixer");
    assert!(!rig.app().session.view.mixer && !rig.has("menu.view.mixer"), "the item ran and the menu closed");
    rig.run("view.mixer", json!({"open": true}));
    // A submenu opens from its own entry; the Add menu lists the instruments, Help the links.
    rig.click("menu.file");
    rig.click("menu.file.sub.export");
    assert!(rig.has("menu.file.export") && rig.has("menu.file.exportMidi"));
    rig.key("Escape");
    rig.click("menu.help");
    assert!(rig.has("menu.help.about") && rig.has("menu.help.discord"));
    rig.key("Escape");
    let channels = rig.app().session.project.channels.len();
    rig.click("menu.add");
    rig.click("menu.add.pluck");
    let project = rig.app().session.project.clone();
    assert_eq!((project.channels.len(), project.channels[channels].plugin.kind.id()), (channels + 1, "pluck"));
    assert_eq!(rig.app().plugin_windows, [PluginTarget::Channel(project.channels[channels].id)], "an instrument added by hand shows its editor");
    rig.key("Escape");
    assert!(rig.app().plugin_windows.is_empty());

    rig.click("pattern.picker");
    rig.click("pattern.picker.1");
    assert_eq!(rig.app().session.pattern, 1);

    // A row far down a list is scrolled to before it is clicked. The effect lands in the slot
    // and, added by hand, opens its editor; one added by a command does not.
    rig.run("mixer.select", json!({"insert": 2}));
    rig.click("mixer.slot0");
    let last = mixer::effect_kinds().last().expect("effects are offered").id();
    // The far row's key comes from the model; `ui.click` brings it into view before it presses it.
    let row = format!("mixer.slot0.menu.{last}");
    rig.click(&row);
    let effects = |rig: &Rig| rig.app().session.project.mixer[2].effects.iter().map(|fx| fx.plugin.kind.id()).collect::<Vec<_>>();
    assert_eq!((effects(&rig), rig.app().plugin_windows.as_slice()), (vec![last], &[PluginTarget::Effect(2, 0)][..]));
    rig.run("mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
    assert_eq!((effects(&rig), rig.app().plugin_windows.len()), (vec![last, "delay"], 1));
}

#[test]
fn exit_run_as_a_command_closes_the_window_after_the_question_about_unsaved_work() {
    let exit = json!({"command": "file.exit", "params": {}});
    // Nothing to lose: the window closes.
    let mut rig = rig(bare());
    assert!(closes(&mut rig, "engine.execute", exit.clone()));

    // Unsaved work: the question comes first. Escape is Cancel.
    let mut rig = self::rig(bare());
    rig.run("transport.tempo", json!({"bpm": 90}));
    assert!(!closes(&mut rig, "engine.execute", exit.clone()) && rig.has("confirm.cancel"));
    rig.key("Escape");
    assert!(!rig.has("confirm.cancel") && rig.app().session.dirty);
    assert!(!closes(&mut rig, "engine.execute", exit.clone()), "Cancel kept the window");
    assert!(closes(&mut rig, "ui.click", json!({"id": "confirm.dontSave"})), "Don't save closes it");
}

/// Answers File ▸ Exit's question with Don't Save, which asks the window to close.
fn answer_dont_save(rig: &mut Rig) {
    assert!(!closes(rig, "engine.execute", json!({"command": "file.exit", "params": {}})));
    assert!(closes(rig, "ui.click", json!({"id": "confirm.dontSave"})));
}

/// The close the app asked for, as the window reports it: it is let through.
fn let_window_close(rig: &mut Rig) {
    assert!(matches!(crate::dialogs::close_requested(rig.h.state_mut()), craft::ui::shell::embed::CloseDecision::Close));
}

/// Leaves through File ▸ Exit and Don't Save.
fn leave_without_saving(rig: &mut Rig) {
    answer_dont_save(rig);
    let_window_close(rig);
}

#[test]
fn work_to_recover_stays_until_it_is_recovered_or_discarded() {
    use egui_kittest::kittest::Queryable as _;
    use loopcraft_engine::autosave;
    for (name, edits) in [("recovery-dismissed", false), ("recovery-dismissed-edits", true)] {
        let dir = crate::rig::sandbox(name);
        let mut crashed = bare();
        crashed.execute("transport.tempo", &json!({"bpm": 133})).unwrap();
        assert!(crashed.autosave().unwrap());
        drop(crashed);
        let start = || Rig::hosted(bare(), 1.0 / 60.0, |app| app.with_recovery());

        // Escape answers nothing, whatever is worked on and autosaved after it.
        let mut rig = start();
        assert!(rig.app().dialogs.shows_modal());
        rig.key("Escape");
        assert!(!rig.app().dialogs.shows_modal());
        if edits {
            rig.run("transport.tempo", json!({"bpm": 99}));
            assert!(rig.h.state_mut().session.autosave().unwrap());
            leave_without_saving(&mut rig);
        }
        eframe::App::on_exit(rig.h.state_mut());
        assert_eq!(autosave::recovery().map(|project| project.tempo), Some(133.0), "edits: {edits}");

        // The next start asks again, and Discard deletes the copy.
        let mut rig = start();
        let discard = rig.h.get_by_label("Discard").rect().center();
        rig.click_at(discard, json!({}));
        assert!(!rig.app().dialogs.shows_modal() && autosave::recovery().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn two_windows_that_recover_the_same_work_both_keep_their_changes_when_macos_quits_them() {
    use egui_kittest::kittest::Queryable as _;
    use loopcraft_engine::autosave;
    let dir = crate::rig::sandbox("recovered-twice");
    let start = || Rig::hosted(bare(), 1.0 / 60.0, |app| app.with_recovery());
    let mut left = start();
    left.run("transport.tempo", json!({"bpm": 133}));
    eframe::App::on_exit(left.h.state_mut());
    drop(left);

    // Both were asked before either answered.
    let mut windows = [start(), start()];
    for (rig, bpm) in windows.iter_mut().zip([140, 150]) {
        let recover = rig.h.get_by_label("Recover").rect().center();
        rig.click_at(recover, json!({}));
        assert_eq!(rig.app().session.project.tempo, 133.0);
        rig.run("transport.tempo", json!({"bpm": bpm}));
    }
    // No timed copy in between.
    for rig in &mut windows {
        eframe::App::on_exit(rig.h.state_mut());
    }
    drop(windows);

    let mut kept = Vec::new();
    while let Some(project) = autosave::recovery() {
        kept.push(project.tempo);
        start().run("file.discardRecovery", json!({}));
    }
    kept.sort_by(f32::total_cmp);
    assert_eq!(kept, [140.0, 150.0]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A quit by macOS (⌘Q, the Dock, logging out) only reaches `on_exit`.
#[test]
fn an_exit_the_user_was_not_asked_about_keeps_the_unsaved_work() {
    use loopcraft_engine::autosave;
    let dir = crate::rig::sandbox("quit-from-outside");
    std::fs::create_dir_all(&dir).unwrap();
    let song = dir.join("song.loopproj").to_string_lossy().into_owned();
    // A project changed twice: the timed recovery copy holds the first change only.
    let changed = || {
        let mut session = bare();
        // A render in the background goes on a slice a frame, and this song is a long one.
        session.jobs.sliced = true;
        session.execute("playlist.addClip", &json!({"track": 0, "start": 384 * 200, "len": 384})).unwrap();
        let mut rig = Rig::hosted(session, 1.0 / 60.0, |app| app.with_recovery());
        rig.run("transport.tempo", json!({"bpm": 133}));
        assert!(rig.h.state_mut().session.autosave().unwrap());
        rig.run("transport.tempo", json!({"bpm": 134}));
        rig
    };
    type Steps<'a> = &'a dyn Fn(&mut Rig);
    let cases: [(&str, Steps, Option<f32>); 8] = [
        ("never asked", &|_| {}, Some(134.0)),
        (
            "asked, and cancelled",
            &|rig| {
                assert!(!closes(rig, "engine.execute", json!({"command": "file.exit", "params": {}})));
                rig.key("Escape");
            },
            Some(134.0),
        ),
        (
            "let go, but kept working for a render",
            &|rig| {
                let exit = json!({"command": "file.exit", "params": {}});
                assert!(!closes(rig, "engine.execute", exit));
                rig.run("file.export", json!({"path": dir.join("song.wav"), "mode": "song", "background": true}));
                rig.click("confirm.dontSave");
                rig.click("confirm.keepworking");
                assert!(rig.app().session.jobs.busy());
            },
            Some(134.0),
        ),
        (
            "let go, then changed before the window closed",
            &|rig| {
                answer_dont_save(rig);
                rig.run("transport.tempo", json!({"bpm": 135}));
                let_window_close(rig);
            },
            Some(135.0),
        ),
        (
            "let go, then changed again",
            &|rig| {
                leave_without_saving(rig);
                rig.run("transport.tempo", json!({"bpm": 135}));
            },
            Some(135.0),
        ),
        (
            "its copy removed by another window",
            &|rig| {
                assert!(rig.h.state_mut().session.autosave().unwrap());
                bare().execute("file.discardRecovery", &json!({})).unwrap();
                assert!(autosave::recovery().is_none());
            },
            Some(134.0),
        ),
        ("let go", &leave_without_saving, None),
        ("saved", &|rig| _ = rig.run("file.save", json!({"path": song})), None),
    ];
    for (name, steps, kept) in cases {
        let mut rig = changed();
        steps(&mut rig);
        eframe::App::on_exit(rig.h.state_mut());
        assert_eq!(autosave::recovery().map(|project| project.tempo), kept, "{name}");
        rig.run("file.discardRecovery", json!({}));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inspect_shows_the_snap_the_floating_windows_and_the_piano_rolls_switches() {
    let mut session = bare();
    session.view.piano_roll = true;
    let mut rig = rig(session);
    let view = |rig: &mut Rig| rig.send("engine.inspect", json!({}))["view"].clone();
    let before = view(&mut rig);
    assert_eq!((&before["snap"], &before["floating"]["mixer"], &before["piano"]["tool"]), (&json!("auto"), &json!(false), &json!("draw")));
    assert_eq!((&before["piano"]["scale"], &before["piano"]["root"], &before["piano"]["ghosts"]), (&json!(""), &json!(0), &json!(true)));

    // The scale and its root are lists (by decision, where production cycled them a click at a time): the
    // first scale and the root after C are picked from them.
    let ids = [
        "snap",
        "piano.tool.select",
        "piano.scale.kind",
        "piano.scale.kind.1",
        "piano.scale.root",
        "piano.scale.root.1",
        "piano.ghosts",
        "panel.mixer.menu",
        "panel.mixer.undock",
    ];
    for id in ids {
        rig.click(id);
    }
    let after = view(&mut rig);
    assert_eq!((&after["snap"], &after["floating"]["mixer"], &after["floating"]["playlist"]), (&json!("step"), &json!(true), &json!(false)));
    let (piano, scale) = (&after["piano"], loopcraft_engine::pianoroll::SCALES[0].0);
    assert_eq!((&piano["tool"], &piano["scale"], &piano["root"], &piano["ghosts"]), (&json!("select"), &json!(scale), &json!(1), &json!(false)));
    // Dock all windows puts the mixer back; what the editors are set to stays.
    rig.run("view.arrange", json!({}));
    let docked = view(&mut rig);
    assert_eq!((&docked["floating"]["mixer"], &docked["snap"], &docked["piano"]["tool"]), (&json!(false), &json!("step"), &json!("select")));

    // The playlist's tool is view state as well, and a new project leaves it in hand.
    assert_eq!(docked["arrange"]["tool"], "draw");
    rig.click("panel.playlist.tab");
    rig.click("playlist.tool.slice");
    assert_eq!(view(&mut rig)["arrange"]["tool"], "slice");
    rig.run("file.new", json!({}));
    assert_eq!(view(&mut rig)["arrange"]["tool"], "slice");
}

#[test]
fn a_browser_item_dropped_on_a_track_header_lands_on_that_track_at_the_playhead() {
    let mut session = Session::default();
    session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
    session.execute("transport.seek", &json!({"tick": 768})).unwrap();
    let mut rig = rig(session);
    rig.frames(2);
    rig.send("ui.drag", json!({"from": "browser.pattern0", "to": "playlist.track2.name"}));
    let project = rig.app().session.project.clone();
    let placed: Vec<_> = project.clips.iter().map(|clip| (clip.track, clip.start, clip.source.clone())).collect();
    assert_eq!(placed, [(2, 768, loopcraft_project::ClipSource::Pattern { index: 0 })], "{}", rig.app().status);
}

#[test]
fn a_browser_drop_on_a_song_track_header_uses_the_playheads_grid_cell() {
    for (snap, expected) in [("beat", 768), ("none", 851)] {
        let mut session = Session::default();
        session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        session.execute("transport.seek", &json!({"tick": 851})).unwrap();
        session.execute("playlist.snap", &json!({"snap": snap})).unwrap();
        let mut rig = rig(session);
        rig.frames(2);
        rig.send("ui.drag", json!({"from": "browser.pattern0", "to": "playlist.track2.name"}));
        let placed: Vec<_> = rig.app().session.project.clips.iter().map(|clip| (clip.track, clip.start)).collect();
        assert_eq!(placed, [(2, expected)], "{snap}");
        rig.run("edit.undo", json!({}));
        assert!(rig.app().session.project.clips.is_empty());
    }
}

#[test]
fn a_pattern_or_a_midi_file_dropped_on_the_piano_roll_lands_on_the_grid_line_in_one_undo_step() {
    let dir = sandbox("pianodrop");
    std::fs::create_dir_all(&dir).unwrap();
    let mut session = Session::default();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    for start in [0, 96] {
        session.execute("note.add", &json!({"start": start, "key": 60 + start / 24, "len": 48})).unwrap();
    }
    let file = dir.join("riff.mid").to_string_lossy().into_owned();
    session.execute("file.exportMidi", &json!({"path": file, "what": "pattern"})).unwrap();
    // The roll shows a new, empty pattern for the first channel.
    session.execute("pattern.add", &json!({})).unwrap();
    let mut rig = rig(session);
    rig.frames(2);
    let shown = |rig: &Rig| {
        let project = &rig.app().session.project;
        project.patterns[1].notes.get(&project.channels[0].id).into_iter().flatten().map(|n| (n.start, n.key)).collect::<Vec<_>>()
    };
    // The point of `tick` on the grid, whose time starts at the keys' right edge: the pointer at
    // tick 400 lands on the step line at 384.
    let at = |rig: &Rig, tick: f32| {
        let (keys, piano) = (rig.rect("piano.keys"), &rig.app().piano);
        json!([keys.right() + (tick - piano.scroll()) * piano.px_per_tick(), keys.center().y])
    };

    // A pattern pastes its notes for this channel, its start on the line dropped on.
    rig.send("ui.drag", json!({"from": "browser.pattern0", "to": at(&rig, 400.0)}));
    assert_eq!(shown(&rig), [(384, 60), (480, 64)], "{}", rig.app().status);
    rig.run("edit.undo", json!({}));
    assert_eq!(shown(&rig), [], "one undo step takes it back");
    rig.run("edit.redo", json!({}));

    // A MIDI file's notes go in the same way.
    let folder = dir.to_string_lossy().into_owned();
    rig.run("browser.addFolder", json!({"path": folder}));
    rig.h.state_mut().browser.tab = Tab::Files;
    rig.frames(3);
    rig.click(&format!("browser.dir.{folder}"));
    let riff = rig.keys("browser.").into_iter().find(|key| key.ends_with("riff.mid")).expect("the file is listed");
    rig.send("ui.drag", json!({"from": riff, "to": at(&rig, 200.0)}));
    // (The kick's channel takes them on its drum key, as any import into it does.)
    let starts: Vec<u32> = shown(&rig).iter().map(|(start, _)| *start).collect();
    assert_eq!(starts, [384, 480, 192, 288], "{}", rig.app().status);
    assert!(rig.app().session.view.midi_import.is_none());
    rig.run("edit.undo", json!({}));
    assert_eq!(shown(&rig), [(384, 60), (480, 64)], "one undo step takes it back");

    // A pattern that holds nothing for the channel shown is nothing to the roll.
    rig.h.state_mut().browser.tab = Tab::All;
    rig.run("channel.select", json!({"channel": 1}));
    rig.frames(3);
    let before = rig.app().session.project.clone();
    rig.send("ui.drag", json!({"from": "browser.pattern0", "to": at(&rig, 400.0)}));
    assert!(*rig.app().session.project == *before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn what_the_piano_roll_turns_down_does_not_fall_through_to_a_mixer_behind_it() {
    crate::rig::scratch_data();
    let mut session = Session::default();
    session.view = loopcraft_engine::View { channel_rack: false, playlist: false, mixer: true, piano_roll: true, ..session.view.clone() };
    let mut rig = rig(session);
    // Windows: the mixer maximised, the piano roll floating in front of it.
    rig.run("view.layout", json!({"tiled": false}));
    rig.h.state_mut().session.view.floating = loopcraft_engine::views::Floating { piano_roll: true, ..loopcraft_engine::views::Floating::default() };
    rig.frames(2);
    rig.run("view.pianoRoll", json!({"open": true}));
    // The effects at the top of the Plugins tab, whatever else the plugin database lists.
    rig.h.state_mut().browser.tab = Tab::Plugins;
    rig.h.state_mut().browser.closed.extend(["generators", "presets"]);
    rig.frames(3);
    // Points of the piano roll (its grid), its keyboard and its ruler, each with a mixer strip's controls behind it.
    let strip = |id: &str| id.strip_prefix("mixer.")?.split('.').next()?.parse::<usize>().ok();
    let controls = rig.keys("mixer.");
    let points: Vec<(&str, usize, serde_json::Value)> = ["piano", "piano.keys", "piano.ruler"]
        .into_iter()
        .map(|part| {
            let over = rig.rect(part);
            let (insert, behind) = controls
                .iter()
                .find_map(|id| Some((strip(id)?, rig.rect(id).intersect(over))).filter(|(_, both)| both.is_positive()))
                .unwrap_or_else(|| panic!("{part} covers no mixer strip"));
            (part, insert, json!([behind.center().x, behind.center().y]))
        })
        .collect();
    let before = rig.app().session.project.clone();
    for (part, _, to) in &points {
        rig.send("ui.drag", json!({"from": "browser.plugin.reverb", "to": to}));
        assert!(*rig.app().session.project == *before, "the effect let go over {part} went to the covered mixer");
    }

    // With the piano roll gone, the same drops are the strips'.
    rig.run("view.pianoRoll", json!({"open": false}));
    rig.frames(3);
    for (part, insert, to) in &points {
        let had = rig.app().session.project.mixer[*insert].effects.len();
        rig.send("ui.drag", json!({"from": "browser.plugin.reverb", "to": to}));
        let effects = &rig.app().session.project.mixer[*insert].effects;
        assert_eq!(
            (effects.len(), effects.last().map(|fx| fx.plugin.kind)),
            (had + 1, Some(loopcraft_project::PluginKind::Reverb)),
            "under {part}: {}",
            rig.app().status
        );
    }
}

/// The transport's lead-in and place (to a thousandth of a tick), and whether Record is armed, as
/// the app last saw them.
fn transport(rig: &Rig) -> (bool, f64, loopcraft_engine::recopts::LeadIn, bool) {
    let app = rig.app();
    (app.transport.playing, (app.transport.tick * 1000.0).round() / 1000.0, app.lead, app.recording)
}

/// Plays `seconds` of the song on the harness clock: at 120 BPM a beat is half a second. Returns
/// where that leaves the playhead, to a thousandth of a tick.
fn advance(rig: &mut Rig, seconds: f64) -> f64 {
    (rig.send("harness.advance", json!({"seconds": seconds}))["tick"].as_f64().unwrap() * 1000.0).round() / 1000.0
}

/// A key of the typing keyboard held for `seconds`.
fn hold(rig: &mut Rig, key: &str, seconds: f64) {
    rig.send("ui.key", json!({"key": key, "action": "down"}));
    advance(rig, seconds);
    rig.send("ui.key", json!({"key": key, "action": "up"}));
}

#[test]
fn the_harness_clock_moves_the_playhead_and_notes_are_recorded_against_it() {
    let mut session = bare();
    session.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
    let mut rig = rig(session);
    assert!(rig.request("harness.advance", json!({}))["error"].as_str().unwrap().contains("seconds"));
    assert_eq!(advance(&mut rig, 1.0), 0.0, "nothing plays: nothing moves");

    // Without a clock the song stands still; with it, a second is two beats.
    rig.run("transport.play", json!({}));
    assert_eq!(transport(&rig), (true, 0.0, loopcraft_engine::recopts::LeadIn::None, false));
    assert_eq!(advance(&mut rig, 1.0), 192.0);
    assert_eq!(transport(&rig).1, 192.0, "and the app follows");
    rig.run("transport.stop", json!({}));

    // Record and Play: Z (C5) held for a beat from the second beat on is a note there, on the grid.
    rig.run("transport.record", json!({}));
    rig.run("transport.play", json!({}));
    advance(&mut rig, 0.5);
    hold(&mut rig, "Z", 0.5);
    assert_eq!(notes(&rig), [(96, 60, 96)], "{}", rig.app().status);
    rig.run("transport.stop", json!({}));
    rig.run("edit.undo", json!({}));
    assert!(notes(&rig).is_empty(), "the take is an undo step");
}

#[test]
fn a_count_in_comes_before_the_take_and_loop_record_replaces_lap_by_lap() {
    let mut session = bare();
    session.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
    session.execute("note.add", &json!({"start": 0, "key": 59})).unwrap();
    session.execute("options.blendNotes", &json!({"on": false})).unwrap();
    session.execute("options.precount", &json!({"on": true})).unwrap();
    let mut rig = rig(session);
    use loopcraft_engine::recopts::LeadIn;

    // One bar (two seconds) is counted in: the song waits at its start, and what is played is not kept.
    rig.run("transport.record", json!({}));
    rig.run("transport.play", json!({}));
    advance(&mut rig, 1.0);
    assert_eq!(transport(&rig), (true, 0.0, LeadIn::Count, true));
    hold(&mut rig, "X", 0.25);
    assert_eq!(notes(&rig), [(0, 59, STEP)]);
    advance(&mut rig, 1.0);
    assert_eq!(transport(&rig), (true, 48.0, LeadIn::None, true), "the bar is over: the song has been playing for a quarter of a second");

    // Lap one: a note held for a beat. What was there stays until the pass is over it.
    hold(&mut rig, "Z", 0.5);
    assert_eq!(notes(&rig), [(0, 59, STEP), (48, 60, 96)]);
    // The bar wraps after two seconds: the lap is closed, and what it played has replaced what it passed over.
    assert_eq!(advance(&mut rig, 1.5), 48.0);
    assert_eq!(notes(&rig), [(0, 59, STEP), (48, 60, 96)], "the first lap began after the old note");
    // Lap two is a whole one: only what is played in it is left.
    hold(&mut rig, "C", 0.25);
    assert_eq!(advance(&mut rig, 1.75), 48.0);
    assert_eq!(notes(&rig), [(48, 64, 48)]);
    rig.run("transport.stop", json!({}));
    rig.run("edit.undo", json!({}));
    assert_eq!(notes(&rig), [(0, 59, STEP)], "the whole take is one undo step");
}

#[test]
fn a_count_in_of_two_bars_in_three_four_waits_six_beats_and_keeps_nothing_played_in_it() {
    let mut session = bare();
    session.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
    session.execute("pattern.timeSignature", &json!({"name": "3/4"})).unwrap();
    let mut rig = rig(session);
    use loopcraft_engine::recopts::LeadIn;

    // The count-in switch's right-click menu chooses the bars, and turns it on.
    let switch = rig.rect("options.precount").center();
    rig.click_at(switch, json!({"button": "secondary"}));
    rig.click("options.precount.menu.2Bars");
    assert_eq!((rig.app().session.record.precount, rig.app().session.record.precount_bars), (true, 2), "{}", rig.app().status);

    // Two bars of three beats are three seconds: a note played and let go in them is not kept.
    let start = 96;
    rig.run("transport.seek", json!({"tick": start}));
    rig.run("transport.record", json!({}));
    rig.run("transport.play", json!({}));
    advance(&mut rig, 1.0);
    hold(&mut rig, "X", 0.5);
    rig.run("options.precount", json!({"bars": 1}));
    advance(&mut rig, 1.25);
    assert_eq!(transport(&rig), (true, f64::from(start), LeadIn::Count, true), "changing the choice leaves the current count running");
    let hint_visible = rig.painted().iter().any(|s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text() == "Counting in before recording"));
    assert!(hint_visible, "the hint describes the running count after the choice changes");
    assert!(notes(&rig).is_empty());
    advance(&mut rig, 0.25);
    assert_eq!(transport(&rig), (true, f64::from(start), LeadIn::None, true), "the six beats end at the chosen start tick");
    hold(&mut rig, "Z", 0.5);
    assert_eq!(notes(&rig), [(start, 60, 96)], "{}", rig.app().status);
}

#[test]
fn step_entry_writes_typed_notes_at_the_cursor_while_the_song_stands() {
    let mut rig = rig(bare());
    rig.run("options.stepEdit", json!({"on": true}));
    for _ in 0..3 {
        rig.click("snap");
    }
    assert_eq!(rig.app().session.view.snap, loopcraft_engine::views::Snap::Beat);
    rig.key("Z");
    assert!(notes(&rig).is_empty(), "only with Record armed");
    rig.run("transport.record", json!({}));
    for key in ["Z", "C", "B"] {
        rig.key(key);
    }
    assert_eq!(notes(&rig), [(0, 60, 96), (96, 64, 96), (192, 67, 96)]);
    assert_eq!((rig.app().session.live.step, transport(&rig).0), (288, false));
}

/// Clicks through a menu: the control that opens it, then each entry on the way to the last.
fn choose(rig: &mut Rig, path: &[&str]) {
    for id in path {
        rig.click(id);
    }
}

#[test]
fn a_submenu_entry_is_read_as_a_menu_item_with_a_popup_and_whether_it_is_open() {
    use egui::accesskit::{HasPopup, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let told = |rig: &Rig| {
        let node = rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node();
        (node.role(), node.data().has_popup(), node.data().is_expanded())
    };
    rig.click("menu.file");
    assert_eq!(told(&rig), (Role::MenuItem, Some(HasPopup::Menu), Some(false)), "File ▸ Export, closed");
    rig.click("menu.file.sub.export");
    assert!(rig.has("menu.file.export"));
    assert_eq!(told(&rig), (Role::MenuItem, Some(HasPopup::Menu), Some(true)), "File ▸ Export, open");
}

#[test]
fn assistive_technology_opens_a_submenu_by_expanding_its_entry_and_closes_it_by_collapsing_it() {
    use egui::accesskit::{Action, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let expanded = |rig: &Rig| rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node().data().is_expanded();
    let act = |rig: &mut Rig, action: Action| {
        let (target_node, target_tree) = rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node().locate();
        rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: None }));
        rig.frames(3);
    };
    rig.click("menu.file");
    assert!(!rig.has("menu.file.export"));
    act(&mut rig, Action::Expand);
    assert!(rig.has("menu.file.export"), "expanding File ▸ Export opens it");
    assert_eq!(expanded(&rig), Some(true));
    act(&mut rig, Action::Collapse);
    assert!(!rig.has("menu.file.export"), "collapsing File ▸ Export closes it");
    assert_eq!(expanded(&rig), Some(false));
}

#[test]
fn collapsing_a_submenus_entry_closes_it_when_the_entry_has_focus_or_the_pointer_rests_on_it() {
    use egui::accesskit::{Action, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let expanded = |rig: &Rig| rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node().data().is_expanded();
    let act = |rig: &mut Rig, action: Action| {
        let (target_node, target_tree) = rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node().locate();
        rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: None }));
        rig.frames(3);
    };
    // Focused: a click there would enter the submenu instead of closing it.
    rig.click("menu.file");
    act(&mut rig, Action::Expand);
    assert!(rig.has("menu.file.export"));
    rig.h.get_by_role_and_label(Role::MenuItem, "Export").focus();
    rig.frames(3);
    assert!(rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node().is_focused(), "Export has focus");
    act(&mut rig, Action::Collapse);
    assert!(!rig.has("menu.file.export"), "collapsing a focused File ▸ Export closes it");
    assert_eq!(expanded(&rig), Some(false));
    // Under a resting pointer: hovering would open it again on the next frame.
    let at = rig.h.get_by_role_and_label(Role::MenuItem, "Export").rect().center();
    rig.h.hover_at(at);
    rig.frames(3);
    assert!(rig.has("menu.file.export"), "the pointer on File ▸ Export opens it");
    act(&mut rig, Action::Collapse);
    rig.frames(3);
    assert!(!rig.has("menu.file.export"), "File ▸ Export stays shut under a pointer that rests on it");
    assert_eq!(expanded(&rig), Some(false));
    rig.h.hover_at(at + egui::vec2(1.0, 0.0));
    rig.frames(3);
    assert!(rig.has("menu.file.export"), "moving the pointer on File ▸ Export opens it again");
}

#[test]
fn collapsing_a_submenus_entry_from_a_command_inside_it_gives_the_keyboard_back_to_the_entry() {
    use egui::accesskit::{Action, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let export = |rig: &Rig| {
        let node = rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node();
        (node.data().is_expanded(), node.is_focused())
    };
    let act = |rig: &mut Rig, action: Action| {
        let (target_node, target_tree) = rig.h.get_by_role_and_label(Role::MenuItem, "Export").accesskit_node().locate();
        rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: None }));
        rig.frames(3);
    };
    rig.click("menu.file");
    act(&mut rig, Action::Expand);
    rig.h.get_by_role_and_label(Role::MenuItem, "WAV file…").focus();
    rig.frames(3);
    assert!(rig.h.get_by_role_and_label(Role::MenuItem, "WAV file…").accesskit_node().is_focused(), "a command inside File ▸ Export has focus");
    act(&mut rig, Action::Collapse);
    assert!(!rig.has("menu.file.export"), "collapsing File ▸ Export closes it");
    assert_eq!(export(&rig), (Some(false), true), "File ▸ Export is collapsed and has the keyboard");
    // The arrows go on in File.
    rig.key("ArrowDown");
    rig.frames(3);
    let at = rig.h.query_by(|node| node.is_focused()).map(|node| node.accesskit_node().label());
    assert!(at.as_ref().is_some_and(|label| label.as_deref() != Some("Export")), "the arrow moved on in File: {at:?}");
    assert!(rig.has("menu.file.sub.export"), "File stays open");
}

#[test]
fn presets_of_ones_own_are_saved_asked_about_loaded_renamed_and_deleted_in_the_plugin_window() {
    use loopcraft_engine::userpresets;
    use loopcraft_project::PluginKind;
    let dir = sandbox("presets");
    let mut session = bare();
    session.execute("channel.add", &json!({"kind": "pluck"})).unwrap();
    let (row, id) = (session.channel, session.project.channels[session.channel].id);
    let mut rig = rig(session);
    rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
    rig.frames(3);
    let (bar, own) = (format!("plugin.Channel({row}).presets"), || userpresets::of(PluginKind::Pluck, None));
    let item = |item: &str| format!("plugin.Channel({row}).presets.menu.{item}");
    let decay = |rig: &Rig| rig.app().session.project.channels[row].plugin.get(PluginKind::Pluck.param_index("decay").unwrap());
    let set = |rig: &mut Rig, value: f32| rig.run("channel.param", json!({"channel": row, "param": "decay", "value": value}));
    // Save preset… asks for the name, and the preset is on disk under it.
    let save = |rig: &mut Rig, name: &str| {
        rig.click(&bar);
        rig.click(&item("save"));
        assert!(rig.has("prompt.text"), "the name is asked for");
        rig.text(name);
        rig.key("Enter");
    };
    set(&mut rig, 0.25);
    save(&mut rig, "Mine");
    assert_eq!((own(), rig.has("confirm.replace")), (vec!["Mine".to_string()], false), "{}", rig.app().status);

    // The name again: the question comes first. Cancel keeps the old one, Replace writes the new.
    set(&mut rig, 0.5);
    save(&mut rig, "mine");
    assert!(rig.has("confirm.replace") && rig.has("confirm.cancel"));
    rig.key("Escape");
    set(&mut rig, 0.9);
    choose(&mut rig, &[&bar, &item("own0"), &item("own0.load")]);
    assert_eq!((decay(&rig), own()), (0.25, vec!["Mine".to_string()]), "Cancel kept the first");
    set(&mut rig, 0.5);
    save(&mut rig, "mine");
    rig.click("confirm.replace");
    set(&mut rig, 0.9);
    choose(&mut rig, &[&bar, &item("own0"), &item("own0.load")]);
    assert_eq!((decay(&rig), own()), (0.5, vec!["mine".to_string()]));

    // The effect slot's menu lists it too, and saves from there; the browser shows both.
    rig.run("mixer.addEffect", json!({"insert": 1, "kind": "tuner"}));
    rig.run("mixer.select", json!({"insert": 1}));
    let slot = rig.rect("mixer.slot0").center();
    rig.click_at(slot, json!({"button": "secondary"}));
    choose(&mut rig, &["mixer.slot0.menu.presets", "mixer.slot0.menu.preset.save"]);
    rig.text("Baroque");
    rig.key("Enter");
    assert_eq!(userpresets::of(PluginKind::Tuner, None), ["Baroque"], "{}", rig.app().status);
    rig.run("mixer.effect", json!({"insert": 1, "slot": 0, "param": "reference", "value": 415}));
    rig.click_at(slot, json!({"button": "secondary"}));
    choose(&mut rig, &["mixer.slot0.menu.presets", "mixer.slot0.menu.preset.own0"]);
    assert_eq!(rig.app().session.project.mixer[1].effects[0].plugin.get(0), 440.0, "{}", rig.app().status);
    // (The search field is clicked into: what Tools > Browser find asks for is one per process.)
    rig.run("view.browser", json!({"open": true}));
    rig.click("browser.search");
    rig.text("yours");
    assert!(rig.has("browser.preset.pluck.mine") && rig.has("browser.preset.tuner.Baroque"), "{}", rig.app().status);

    // Renamed and deleted from its row's menu.
    choose(&mut rig, &[&bar, &item("own0"), &item("own0.rename")]);
    rig.text("Other");
    rig.key("Enter");
    assert_eq!(own(), ["Other"]);
    choose(&mut rig, &[&bar, &item("own0"), &item("own0.delete")]);
    assert!(own().is_empty() && !rig.has(&item("own0")));
    rig.frames(3);
    assert!(!rig.has("browser.preset.pluck.Other"), "and the browser follows");
    let _ = std::fs::remove_dir_all(dir);
}

/// Guards File ▸ Save as template… asking before it replaces a template of the user's, as Save
/// preset… does: a name that makes the same file (whatever its case) asks first, Cancel keeps the
/// old one and Replace writes the new.
#[test]
fn a_template_name_in_use_is_asked_about_before_it_is_replaced() {
    use loopcraft_engine::bounce;
    let mut rig = rig(bare());
    let tempo = |name: &str| bounce::template_taken(name, None).and_then(|own| bounce::own_template(&own, None).unwrap()).map(|project| project.tempo);
    let save = |rig: &mut Rig, name: &str| {
        choose(rig, &["menu.file", "menu.file.saveAsTemplate"]);
        assert!(rig.has("prompt.text"), "the name is asked for");
        rig.text(name);
        rig.key("Enter");
    };
    rig.run("transport.tempo", json!({"bpm": 87}));
    save(&mut rig, "Jam");
    assert_eq!((bounce::templates(None), rig.has("confirm.replace")), (vec!["Jam".to_string()], false), "{}", rig.app().status);

    rig.run("transport.tempo", json!({"bpm": 120}));
    save(&mut rig, "jam");
    assert!(rig.has("confirm.replace") && rig.has("confirm.cancel"));
    rig.key("Escape");
    assert_eq!((bounce::templates(None).len(), tempo("Jam")), (1, Some(87.0)), "Cancel kept the first");
    save(&mut rig, "jam");
    rig.click("confirm.replace");
    assert_eq!((bounce::templates(None).len(), tempo("Jam")), (1, Some(120.0)), "{}", rig.app().status);
}

/// Guards the Replace template? question naming the template it replaces and replacing only that
/// one, with the project that was open when it asked.
#[test]
fn the_template_replace_asks_about_is_the_one_named_and_the_project_is_the_one_asked_with() {
    use loopcraft_engine::bounce;
    let dir = sandbox("template-shown");
    let mut rig = rig(bare());
    let tempo = |name: &str| bounce::own_template(name, None).unwrap().map(|project| project.tempo);
    let ask = |rig: &mut Rig, name: &str| {
        choose(rig, &["menu.file", "menu.file.saveAsTemplate"]);
        rig.text(name);
        rig.key("Enter");
        assert!(rig.has("confirm.replace"), "{}", rig.app().status);
    };
    rig.run("transport.tempo", json!({"bpm": 87}));
    rig.run("file.saveAsTemplate", json!({"name": "A_B"}));
    // A name that makes the same file is asked about by the name of the template it replaces.
    ask(&mut rig, "A/B");
    assert!(
        egui_kittest::kittest::Queryable::query_by_label_contains(&*rig.h, "a template called \"A_B\"").is_some(),
        "the question names the template it replaces"
    );
    rig.key("Escape");

    // The project changed while it asked: Replace saves nothing.
    rig.run("transport.tempo", json!({"bpm": 120}));
    ask(&mut rig, "a_b");
    rig.run("transport.tempo", json!({"bpm": 140}));
    rig.click("confirm.replace");
    assert_eq!((bounce::templates(None), tempo("A_B")), (vec!["A_B".to_string()], Some(87.0)), "{}", rig.app().status);
    assert!(rig.app().status.contains("not saved"), "{}", rig.app().status);

    // Replace replaces the template it named, though one spelled as typed came while it asked
    // (where the folder tells case apart).
    ask(&mut rig, "a_b");
    let (named, other) = (
        dir.join("templates").join(format!("A_B.{}", loopcraft_engine::PROJECT_EXTENSION)),
        dir.join("templates").join(format!("a_b.{}", loopcraft_engine::PROJECT_EXTENSION)),
    );
    // Only where it is another file: where case is ignored the two names are one file.
    if !other.exists() {
        std::fs::copy(&named, &other).unwrap();
    }
    rig.click("confirm.replace");
    assert_eq!(tempo("A_B"), Some(140.0), "{}", rig.app().status);
    if bounce::templates(None).len() == 2 {
        assert_eq!(tempo("a_b"), Some(87.0), "the other one is left alone");
        std::fs::remove_file(&other).unwrap();
    }

    // The template it named went while it asked, and one spelled otherwise is there: that one
    // is not the one asked about, and is left alone.
    rig.run("transport.tempo", json!({"bpm": 160}));
    ask(&mut rig, "a_b");
    std::fs::rename(&named, &other).unwrap();
    rig.click("confirm.replace");
    assert_eq!((bounce::templates(None), tempo("a_b")), (vec!["a_b".to_string()], Some(140.0)), "{}", rig.app().status);
    assert!(rig.app().status.contains("not saved"), "{}", rig.app().status);

    // The only one went while it asked: Replace makes no new one.
    ask(&mut rig, "a_b");
    std::fs::remove_file(&other).unwrap();
    rig.click("confirm.replace");
    assert!(bounce::templates(None).is_empty(), "{:?}: {}", bounce::templates(None), rig.app().status);
    assert!(rig.app().status.contains("not saved"), "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

/// Guards Replace carrying the template's own spelling through: a name the folder spells with a
/// decomposed accent (HFS+) is asked about and replaced in that file, though typed composed.
#[test]
fn replace_writes_a_template_spelled_with_a_decomposed_accent_in_its_own_file() {
    use loopcraft_engine::bounce;
    let dir = sandbox("template-accent");
    let mut rig = rig(bare());
    let templates = dir.join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    let decomposed = "Cafe\u{301}";
    let file = templates.join(format!("{decomposed}.{}", loopcraft_engine::PROJECT_EXTENSION));
    rig.run("transport.tempo", json!({"bpm": 87}));
    rig.run("file.saveAsTemplate", json!({"name": "first"}));
    std::fs::rename(templates.join(format!("first.{}", loopcraft_engine::PROJECT_EXTENSION)), &file).unwrap();
    // `Cafe_`, what the decomposed name becomes once cleaned as it is typed, is another template.
    let cleaned = templates.join(format!("Cafe_.{}", loopcraft_engine::PROJECT_EXTENSION));
    std::fs::write(&cleaned, b"mine").unwrap();
    rig.run("transport.tempo", json!({"bpm": 120}));
    choose(&mut rig, &["menu.file", "menu.file.saveAsTemplate"]);
    rig.text("caf\u{e9}");
    rig.key("Enter");
    assert!(rig.has("confirm.replace"), "{}", rig.app().status);
    rig.click("confirm.replace");
    let tempo = bounce::own_template(decomposed, None).unwrap().map(|project| project.tempo);
    let mut expected = vec![decomposed.to_string(), "Cafe_".to_string()];
    expected.sort_by_key(|n| n.to_lowercase());
    assert_eq!((bounce::templates(None), tempo), (expected, Some(120.0)), "{}", rig.app().status);
    assert_eq!(std::fs::read(&cleaned).unwrap(), b"mine");
    let _ = std::fs::remove_dir_all(dir);
}

/// Guards a template an earlier version saved for a decomposed `Café` as `Cafe_` being asked about,
/// and replaced in its own file, when the same name is typed again.
#[test]
fn replace_asks_about_a_template_an_earlier_version_saved_under_the_cleaned_name() {
    use loopcraft_engine::{PROJECT_EXTENSION, bounce};
    let dir = sandbox("template-legacy");
    let mut rig = rig(bare());
    let templates = dir.join("templates");
    rig.run("transport.tempo", json!({"bpm": 87}));
    rig.run("file.saveAsTemplate", json!({"name": "Cafe_"}));
    let file = templates.join(format!("Cafe_.{PROJECT_EXTENSION}"));
    rig.run("transport.tempo", json!({"bpm": 120}));
    choose(&mut rig, &["menu.file", "menu.file.saveAsTemplate"]);
    rig.text("Cafe\u{301}");
    rig.key("Enter");
    assert!(rig.has("confirm.replace"), "{}", rig.app().status);
    rig.click("confirm.replace");
    let tempo = bounce::own_template("Cafe_", None).unwrap().map(|project| project.tempo);
    assert_eq!((bounce::templates(None), tempo), (vec!["Cafe_".to_string()], Some(120.0)), "{}", rig.app().status);
    assert!(file.exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// Guards Replace being bound to the file it asked about, extension and all: where case is ignored
/// (NTFS, APFS), `Mixing.LOOPPROJ` going and another project coming at `Mixing.loopproj` while it
/// asks is not that file, and is left alone.
#[test]
fn replace_leaves_alone_a_file_that_came_under_another_extension_case_while_it_asked() {
    use loopcraft_engine::{PROJECT_EXTENSION, bounce};
    let dir = sandbox("template-extension");
    let mut rig = rig(bare());
    let templates = dir.join("templates");
    let (upper, lower) = (templates.join(format!("Mixing.{}", PROJECT_EXTENSION.to_uppercase())), templates.join(format!("Mixing.{PROJECT_EXTENSION}")));
    rig.run("transport.tempo", json!({"bpm": 87}));
    rig.run("file.saveAsTemplate", json!({"name": "Mixing"}));
    std::fs::rename(&lower, &upper).unwrap();
    // Only where the two spellings are one file: elsewhere `Mixing.LOOPPROJ` is no template.
    if lower.exists() {
        rig.run("transport.tempo", json!({"bpm": 120}));
        choose(&mut rig, &["menu.file", "menu.file.saveAsTemplate"]);
        rig.text("mixing");
        rig.key("Enter");
        assert!(rig.has("confirm.replace"), "{}", rig.app().status);
        std::fs::remove_file(&upper).unwrap();
        let arrived = serde_json::to_vec(&loopcraft_project::Project { tempo: 140.0, ..Default::default() }).unwrap();
        std::fs::write(&lower, &arrived).unwrap();
        rig.click("confirm.replace");
        assert_eq!(std::fs::read(&lower).unwrap(), arrived, "{}", rig.app().status);
        assert!(rig.app().status.contains("not saved"), "{}", rig.app().status);
        assert_eq!(bounce::templates(None), vec!["Mixing".to_string()]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The names a screen reader reads for the controls keyed `key`.
fn names(rig: &Rig, key: &str) -> Vec<String> {
    let tree = rig.tree();
    tree.find_key(key).into_iter().filter_map(|node| tree.name_of(node).map(str::to_owned)).collect()
}

/// Guards File ▸ New from template's list of the user's own templates (`menus::templates`): listed
/// under the starters, each named, opened by its exact name (not the built-in project of that
/// name), and through the unsaved-work question.
#[test]
fn ones_own_templates_are_listed_under_the_starters_and_ask_about_unsaved_work_first() {
    let mut rig = rig(bare());
    let tempo = |rig: &Rig| rig.app().session.project.tempo;
    // Two of the user's: one named as the built-in empty project, which it must not open.
    for (bpm, name) in [(64, "empty"), (93, "Slow jam")] {
        rig.run("transport.tempo", json!({"bpm": bpm}));
        rig.run("file.saveAsTemplate", json!({"name": name}));
    }
    let sub = format!("menu.file.sub.{}", crate::widgets::menu_id("New from template"));
    choose(&mut rig, &["menu.file", &sub]);
    assert!(rig.has("menu.file.newFromTemplate.mixing"), "the starters stay");
    assert!(rig.has("menu.file.template.0") && rig.has("menu.file.template.1") && !rig.has("menu.file.template.2"));
    assert!(rig.rect("menu.file.template.0").top() > rig.rect("menu.file.newFromTemplate.mixing").top(), "under the starters");
    let mut named: Vec<String> = ["menu.file.template.0", "menu.file.template.1"].into_iter().flat_map(|key| names(&rig, key)).collect();
    named.sort_unstable();
    assert_eq!(named, ["Slow jam", "empty"], "each is named for a screen reader");
    // The open project has unsaved work: choosing one asks first, and Cancel keeps it.
    rig.click("menu.file.template.0");
    assert!(rig.has("confirm.dontSave") && tempo(&rig) == 93.0);
    rig.key("Escape");
    assert!(tempo(&rig) == 93.0 && rig.app().session.dirty);
    // Don't save opens the user's template of that name, not the built-in empty project, untitled.
    choose(&mut rig, &["menu.file", &sub, "menu.file.template.0"]);
    rig.click("confirm.dontSave");
    let session = &rig.app().session;
    assert_eq!((session.project.tempo, session.path.is_none(), session.dirty), (64.0, true, false), "{}", rig.app().status);
    // With nothing to lose the other opens at once.
    choose(&mut rig, &["menu.file", &sub, "menu.file.template.1"]);
    assert!(!rig.has("confirm.cancel") && tempo(&rig) == 93.0, "{}", rig.app().status);
}

/// Guards that every template of a long list stays reachable in a short window: the list is in the
/// submenu (`menus::templates`), whose popup scrolls, and the last opens its own file. (The scroll
/// bar's click keeping the menu open is the framework popup's trial.)
#[test]
fn a_long_list_of_ones_own_templates_scrolls_inside_a_short_window() {
    let mut rig = Rig::sized(bare(), PACE, egui::vec2(1000.0, 420.0), 1.0, |app| app);
    for n in 0..30 {
        rig.run("transport.tempo", json!({"bpm": 60 + n}));
        rig.run("file.saveAsTemplate", json!({"name": format!("Take {n:02}")}));
    }
    let sub = format!("menu.file.sub.{}", crate::widgets::menu_id("New from template"));
    choose(&mut rig, &["menu.file", &sub]);
    let window = rig.h.ctx.content_rect();
    let first = rig.rect("menu.file.template.0");
    assert!(window.contains(first.center()), "{first:?} in {window:?}");
    let tree = rig.tree();
    assert!(tree.find_key("menu.file.template.29").into_iter().all(|node| tree.clipped(node)), "the last is below the fold");
    // The last is scrolled to and opened, from a project at a tempo of its own.
    rig.run("transport.tempo", json!({"bpm": 140}));
    rig.click("menu.file.template.29");
    if rig.has("confirm.dontSave") {
        rig.click("confirm.dontSave");
    }
    assert_eq!(rig.app().session.project.tempo, 89.0, "{}", rig.app().status);
}

#[test]
fn a_dropped_project_a_backup_and_a_recent_project_ask_about_unsaved_work_first() {
    let dir = sandbox("unsaved");
    let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
    std::fs::create_dir_all(&dir).unwrap();
    let mut session = bare();
    session.keep_recent = true;
    // Two projects on disk, the second saved twice: the save that replaced it left a backup.
    session.execute("transport.tempo", &json!({"bpm": 100})).unwrap();
    session.execute("file.save", &json!({"path": at("first")})).unwrap();
    session.execute("file.save", &json!({"path": at("second")})).unwrap();
    session.execute("transport.tempo", &json!({"bpm": 111})).unwrap();
    session.execute("file.save", &json!({})).unwrap();
    let mut rig = rig(session);
    let tempo = |rig: &Rig| rig.app().session.project.tempo;
    let dirty = |rig: &mut Rig| {
        rig.run("transport.tempo", json!({"bpm": 77}));
    };

    // A project dropped on the window: Cancel leaves everything, Don't save opens it.
    dirty(&mut rig);
    crate::payload::open_file(rig.h.state_mut(), &at("first.loopproj"), "project");
    rig.frames(3);
    assert!(rig.has("confirm.save") && rig.has("confirm.dontSave") && tempo(&rig) == 77.0);
    rig.key("Escape");
    assert!(!rig.has("confirm.cancel") && tempo(&rig) == 77.0 && rig.app().session.dirty);
    crate::payload::open_file(rig.h.state_mut(), &at("first.loopproj"), "project");
    rig.frames(3);
    rig.click("confirm.dontSave");
    assert_eq!((tempo(&rig), rig.app().session.path.clone(), rig.app().session.dirty), (100.0, Some(at("first.loopproj")), false), "{}", rig.app().status);
    // With nothing to lose it opens at once.
    crate::payload::open_file(rig.h.state_mut(), &at("second.loopproj"), "project");
    rig.frames(3);
    assert!(!rig.has("confirm.cancel") && tempo(&rig) == 111.0);

    // File > Recent lists them, newest first; choosing one asks, then opens.
    dirty(&mut rig);
    choose(&mut rig, &["menu.file", "menu.file.sub.recent"]);
    assert!(rig.has("menu.file.recent.0") && rig.has("menu.file.recent.1") && !rig.has("menu.file.recent.2") && rig.has("menu.file.recent.clear"));
    rig.click("menu.file.recent.1");
    assert!(rig.has("confirm.dontSave") && tempo(&rig) == 77.0);
    rig.click("confirm.dontSave");
    assert_eq!((tempo(&rig), loopcraft_engine::prefs::recent_projects()), (100.0, vec![at("first.loopproj"), at("second.loopproj")]));
    // Save writes the open project first: the one chosen opens over saved work.
    dirty(&mut rig);
    choose(&mut rig, &["menu.file", "menu.file.sub.recent", "menu.file.recent.1"]);
    rig.click("confirm.save");
    assert!(tempo(&rig) == 111.0 && !rig.app().session.dirty, "{}", rig.app().status);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(at("first.loopproj")).unwrap()).unwrap();
    assert_eq!(saved["tempo"], 77.0);

    // A backup, from Options > File settings: the same question. It opens untitled.
    dirty(&mut rig);
    rig.run("options.files", json!({"open": true}));
    rig.click("files.backup0");
    assert!(rig.has("confirm.dontSave") && tempo(&rig) == 77.0, "{}", rig.app().status);
    rig.click("confirm.dontSave");
    assert!(tempo(&rig) != 77.0 && rig.app().session.path.is_none() && rig.app().session.dirty, "{}", rig.app().status);
    rig.run("options.files", json!({"open": false}));

    // A recent project whose file is gone is taken off the list, and the hint bar says so.
    std::fs::remove_file(at("first.loopproj")).unwrap();
    choose(&mut rig, &["menu.file", "menu.file.sub.recent", "menu.file.recent.1"]);
    assert!(rig.app().status.contains("taken off the list") && !rig.has("confirm.cancel"), "{}", rig.app().status);
    assert_eq!(loopcraft_engine::prefs::recent_projects(), [at("second.loopproj")]);

    // Settings > General has the switch that reopens the newest on start.
    assert_eq!(loopcraft_engine::prefs::reopen(), None);
    rig.run("options.general", json!({}));
    rig.click("settings.general.reopen");
    assert_eq!(loopcraft_engine::prefs::reopen(), Some(at("second.loopproj")));
    // And the drop-down that picks what the metronome clicks with.
    rig.click("settings.general.metronomeSound");
    rig.click("settings.general.metronomeSound.2");
    assert_eq!(rig.app().session.with_renderer(|r| r.click_sound), loopcraft_audio::ClickSound::Cowbell);
    rig.run("options.reset", json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

/// Save in the question about unsaved work does not go on to close the project when it warns (a
/// plugin whose settings are too large to keep), after the pick of a path or with one: the warning
/// is read first. New chosen again goes on.
#[test]
fn a_save_that_warns_keeps_the_project_open_for_its_warning_to_be_read() {
    crate::rig::load_plugins();
    crate::pickers::tests::installed();
    let dir = sandbox("save-warns");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rig = rig(bare());
    // An installed plugin, once its copy has loaded (by another thread): its state is too large to keep.
    let add = |rig: &mut Rig| {
        let uid = rig.run("plugin.addInstalled", json!({"plugin": 0}))["uid"].as_u64().unwrap();
        let loaded = (0..500).any(|_| {
            rig.frames(1);
            let loaded = rig.app().session.with_renderer(|r| r.hosts().get(uid).is_some());
            if !loaded {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            loaded
        });
        assert!(loaded, "the plugin loads");
    };
    let new = |rig: &mut Rig| {
        rig.h.state_mut().invoke("file.new");
        rig.frames(3);
    };
    let open = |rig: &Rig| rig.app().session.project.hosted().next().is_some();
    let warned = |rig: &Rig| rig.app().status.starts_with("Keys: its settings are too large to keep");

    // Never saved: Save asks where, saves there, and stops.
    add(&mut rig);
    new(&mut rig);
    assert!(rig.has("confirm.save"));
    rig.files().queue(Picked::Saved { path: dir.join("song.loopproj"), file_type: None });
    rig.click("confirm.save");
    rig.frames(5);
    assert!(open(&rig) && warned(&rig) && !rig.app().session.dirty, "{}", rig.app().status);
    // Chosen again, New goes on: nothing is unsaved.
    new(&mut rig);
    assert!(!open(&rig) && !rig.has("confirm.save"), "{}", rig.app().status);

    // Saved before: Save writes it in place, and stops.
    add(&mut rig);
    rig.run("file.save", json!({"path": dir.join("again.loopproj").to_str().unwrap()}));
    rig.run("transport.tempo", json!({"bpm": 77}));
    new(&mut rig);
    rig.click("confirm.save");
    rig.frames(3);
    assert!(open(&rig) && warned(&rig) && !rig.app().session.dirty, "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

/// Shows what `open` sets up, and adds to `gaps` the painted controls on screen that say nothing
/// in the hint bar.
fn hints(rig: &mut Rig, gaps: &mut Vec<String>, what: &str, open: impl FnOnce(&mut LoopcraftApp)) {
    open(rig.h.state_mut());
    rig.frames(3);
    let widgets = rig.send("ui.widgets", json!({}));
    let widgets = widgets.as_array().unwrap();
    assert!(!widgets.is_empty(), "{what}");
    gaps.extend(widgets.iter().filter(|widget| widget["hint"] == false).map(|widget| format!("{what}: {}", widget["id"])));
}

#[test]
fn every_painted_control_in_every_panel_and_tool_window_has_a_hint() {
    use loopcraft_engine::{prefs, views, workspace};
    crate::rig::scratch_data();
    let mut session = Session::default();
    session.execute("file.openDemo", &json!({})).unwrap();
    session.add_sample("tone.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![(0..4000).map(|i| (i as f32 * 0.3).sin() * 0.5).collect()] });
    for kind in ["sampler", "slicer", "granular", "sound-font", "triple-osc", "wavetable"] {
        session.execute("channel.add", &json!({"kind": kind, "sample": if kind == "sound-font" { "none.sf2" } else { "tone.wav" }})).unwrap();
    }
    let channels = session.project.channels.clone();
    let sampler = channels.iter().position(|c| c.plugin.kind == loopcraft_project::PluginKind::Sampler && c.plugin.sample == "tone.wav").unwrap();
    for kind in ["parametric-eq", "analyser", "loudness", "tuner", "reverb", "compressor"] {
        session.execute("mixer.addEffect", &json!({"insert": 1, "kind": kind})).unwrap();
    }
    session.execute("automation.add", &json!({"target": {"type": "tempo"}, "place": true, "points": [[0, 0.2], [384, 0.8]]})).unwrap();
    session.execute("playlist.addClip", &json!({"track": 9, "start": 0, "audio": sampler})).unwrap();
    session.execute("marker.add", &json!({"tick": 384, "name": "Drop"})).unwrap();
    session.execute("mixer.select", &json!({"insert": 1})).unwrap();
    let mut rig = Rig::hosted(session, PACE, LoopcraftApp::with_custom_chrome);
    let mut gaps = Vec::new();
    let run = |app: &mut LoopcraftApp, id: &str, p: serde_json::Value| drop(app.session.execute(id, &p).unwrap());

    // The main view: every browser tab, both modes, the piano roll, each mixer layout.
    for tab in crate::browser::model::Tab::ALL {
        hints(&mut rig, &mut gaps, &format!("browser tab {tab:?}"), |app| app.browser.tab = tab);
    }
    hints(&mut rig, &mut gaps, "song mode", |app| run(app, "transport.mode", json!({"mode": "song"})));
    hints(&mut rig, &mut gaps, "playing", |app| run(app, "transport.play", json!({})));
    hints(&mut rig, &mut gaps, "piano roll", |app| {
        run(app, "transport.stop", json!({}));
        run(app, "view.pianoRoll", json!({"open": true}));
    });
    for layout in [loopcraft_engine::MixerLayout::Compact, loopcraft_engine::MixerLayout::Wide, loopcraft_engine::MixerLayout::Large] {
        hints(&mut rig, &mut gaps, &format!("mixer {layout:?}"), |app| app.session.view.mixer_layout = layout);
    }
    hints(&mut rig, &mut gaps, "floating windows", |app| {
        app.session.view.floating = views::Floating { playlist: true, piano_roll: true, channel_rack: true, mixer: true };
    });
    hints(&mut rig, &mut gaps, "docked again", |app| run(app, "view.arrange", json!({})));

    // Every kind of plugin window, with the channel settings shown.
    hints(&mut rig, &mut gaps, "plugin windows", |app| {
        run(app, "view.channelSettings", json!({"open": true}));
        for channel in &channels {
            app.open_plugin(PluginTarget::Channel(channel.id));
        }
        for slot in 0..6 {
            app.open_plugin(PluginTarget::Effect(1, slot));
        }
    });
    hints(&mut rig, &mut gaps, "no plugin windows", |app| app.plugin_windows.clear());

    // The settings, tab by tab, and the other dialogs and tool windows, one at a time.
    for tab in prefs::Tab::ALL {
        hints(&mut rig, &mut gaps, &format!("settings {}", tab.id()), |app| app.session.view.settings = Some(tab));
    }
    hints(&mut rig, &mut gaps, "export", |app| {
        app.session.view.settings = None;
        app.invoke("file.export");
    });
    for picker in [views::Picker::Plugin, views::Picker::Project] {
        hints(&mut rig, &mut gaps, &format!("{picker:?} picker"), |app| {
            app.session.view.export = None;
            app.session.view.tools.picker = Some(picker);
        });
    }
    hints(&mut rig, &mut gaps, "tool windows", |app| {
        let tools = &mut app.session.view.tools;
        (tools.picker, tools.generators, tools.effects, tools.performance, tools.toolbars, tools.log) = (None, true, true, true, true, true);
    });
    for window in [workspace::Window::Files, workspace::Window::Plugins, workspace::Window::Background] {
        hints(&mut rig, &mut gaps, &format!("{window:?}"), |app| {
            app.session.view.tools = views::Tools::default();
            app.session.view.workspace = Some(window);
        });
    }
    hints(&mut rig, &mut gaps, "controllers", |app| {
        let view = &mut app.session.view;
        (view.workspace, view.remote_control, view.touch_controller) = (None, true, true);
        run(app, "controller.link", json!({"target": {"type": "tempo"}, "channel": 0, "cc": 7}));
    });
    hints(&mut rig, &mut gaps, "riff machine and chords", |app| {
        (app.session.view.remote_control, app.session.view.touch_controller) = (false, false);
        run(app, "tools.riffMachine", json!({}));
        run(app, "tools.chordProgression", json!({}));
    });
    for tool in crate::pianotools::TOOLS {
        hints(&mut rig, &mut gaps, &format!("piano tool {}", tool.id), |app| {
            app.session.view.composer = Default::default();
            crate::pianotools::open(app, tool.id, &json!({}));
        });
    }
    hints(&mut rig, &mut gaps, "audio editor", |app| {
        app.session.view.piano.dialog = None;
        run(app, "audio.edit", json!({"channel": sampler}));
    });
    hints(&mut rig, &mut gaps, "automation editor and properties", |app| {
        app.session.view.audio_editor = Default::default();
        run(app, "automation.edit", json!({"automation": 0}));
        run(app, "automation.props", json!({"automation": 0}));
    });
    hints(&mut rig, &mut gaps, "about", |app| {
        app.session.view.automation = Default::default();
        app.session.view.about = true;
    });
    hints(&mut rig, &mut gaps, "welcome", |app| {
        app.session.view.about = false;
        app.session.view.welcome = true;
    });
    assert!(gaps.is_empty(), "controls without a hint (the `hint` of `widgets::hit`):\n{}", gaps.join("\n"));
}

#[test]
fn the_welcome_window_shows_on_a_start_without_a_project_and_every_column_opens_something() {
    use loopcraft_engine::{prefs, songs};
    let dir = sandbox("welcome");
    std::fs::create_dir_all(&dir).unwrap();
    let mut session = Session::default();
    session.view.browser = false;
    session.keep_recent = true;
    session.execute("transport.tempo", &json!({"bpm": 99})).unwrap();
    session.execute("file.save", &json!({"path": dir.join("song").to_string_lossy()})).unwrap();
    session.execute("file.new", &json!({})).unwrap();
    // On start: not when a project was named or reopened, and reopening comes first when it is asked for.
    assert!(prefs::welcome(false) && !prefs::welcome(true) && prefs::reopen().is_none());
    session.execute("options.set", &json!({"reopen_last": true})).unwrap();
    assert!(!prefs::welcome(prefs::reopen().is_some()));
    session.execute("options.set", &json!({"reopen_last": false})).unwrap();
    session.view.welcome = prefs::welcome(prefs::reopen().is_some());
    let mut rig = rig(session);
    let open = |rig: &Rig| rig.app().session.view.welcome;
    assert!(open(&rig) && rig.has("welcome.start.0") && rig.has("welcome.recent.0") && rig.has("welcome.learn.0"));
    assert_eq!(rig.send("engine.inspect", json!({}))["view"]["welcome"], true);

    // Learn: the first demo song. The window has done its part once a project opens.
    rig.click("welcome.learn.0");
    assert!(*rig.app().session.project == (songs::DEMOS[0].build)() && !open(&rig), "{}", rig.app().status);
    // Recent: the project saved before, by way of Help > Welcome.
    rig.click("menu.help");
    rig.click("menu.help.welcome");
    rig.click("welcome.recent.0");
    let session = &rig.app().session;
    assert!(session.project.tempo == 99.0 && session.path.as_deref().is_some_and(|path| path.ends_with("song.loopproj")) && !open(&rig));
    // Start: a new project, asked about first when there is unsaved work.
    rig.run("transport.tempo", json!({"bpm": 90}));
    rig.run("help.welcome", json!({}));
    rig.click("welcome.start.0");
    assert!(rig.has("confirm.dontSave") && !open(&rig) && rig.app().session.project.tempo == 90.0);
    rig.click("confirm.dontSave");
    let session = &rig.app().session;
    assert!(session.path.is_none() && !session.dirty && session.project.tempo != 90.0);

    // Whether it shows on start is a preference, in the window and in the settings, and it is kept.
    rig.run("help.welcome", json!({}));
    rig.click("welcome.onStart");
    let saved = || std::fs::read_to_string(dir.join("prefs.json")).unwrap().contains("\"show_welcome\": false");
    assert!(!prefs::welcome(false) && saved() && open(&rig));
    rig.run("options.general", json!({}));
    rig.click("settings.general.welcome");
    assert!(prefs::welcome(false) && !saved());
}

#[test]
fn the_pattern_list_reorders_by_drag_and_its_lines_have_a_menu() {
    let mut session = bare();
    session.execute("pattern.set", &json!({"name": "A"})).unwrap();
    for name in ["B", "C"] {
        session.execute("pattern.add", &json!({"name": name})).unwrap();
    }
    session.execute("note.add", &json!({"pattern": 2, "start": 0, "key": 60})).unwrap();
    session.execute("playlist.addClip", &json!({"pattern": 0, "start": 0})).unwrap();
    let mut rig = rig(session);
    let names = |rig: &Rig| rig.app().session.project.patterns.iter().map(|p| p.name.clone()).collect::<String>();
    let line = |rig: &mut Rig, n: usize| {
        rig.click("pattern.picker");
        rig.rect(&format!("pattern.picker.{n}")).center()
    };

    // A dragged line lands in the place of the one it is let go over, its clip with it.
    let (from, to) = (line(&mut rig, 0), rig.rect("pattern.picker.2").center());
    rig.drag(from, to);
    assert_eq!((names(&rig).as_str(), &rig.app().session.project.clips[0].source), ("BCA", &loopcraft_project::ClipSource::Pattern { index: 2 }));
    rig.key("Escape");

    // The menu of a line: colour, move, clone, merge and delete, each on that line's pattern.
    let at = line(&mut rig, 1);
    rig.click_at(at, json!({"button": "secondary"}));
    rig.click("pattern.picker.menu.color");
    // The swatch cells are the members of the row's collection, in palette order.
    let cell = rig.keys("pattern.picker.menu.color").into_iter().find(|key| key != "pattern.picker.menu.color").expect("the swatch cells are listed");
    rig.click(&cell);
    assert_eq!(rig.app().session.project.patterns[1].color, crate::widgets::SWATCHES[0], "{}", rig.app().status);
    let at = line(&mut rig, 1);
    rig.pick(at, "pattern.picker.menu", "moveUp");
    assert_eq!(names(&rig), "CBA");
    let at = line(&mut rig, 0);
    rig.pick(at, "pattern.picker.menu", "mergeWithNext");
    assert_eq!((names(&rig).as_str(), rig.app().session.project.patterns[0].notes.len()), ("CA", 1));
    let at = line(&mut rig, 1);
    rig.pick(at, "pattern.picker.menu", "delete");
    assert_eq!((names(&rig).as_str(), rig.app().session.project.clips.len()), ("C", 0));
    let at = line(&mut rig, 0);
    rig.pick(at, "pattern.picker.menu", "rename");
    rig.text("Verse");
    rig.key("Enter");
    assert_eq!(names(&rig), "Verse");
    // The Patterns menu has the commands for the selected one, and the clear-out.
    rig.click("menu.patterns");
    assert!(rig.has("menu.pattern.merge") && rig.has("menu.pattern.removeUnused") && rig.has("menu.pattern.moveUp") && rig.has("menu.pattern.remove"));
}

#[test]
fn a_marker_takes_its_kind_from_its_menu_and_about_copies_the_diagnostics() {
    let mut session = bare();
    session.execute("marker.add", &json!({"tick": 768, "name": "Turn"})).unwrap();
    let mut rig = rig(session);
    let kind = |rig: &Rig| rig.app().session.project.markers.first().map(|m| m.kind);
    let at = rig.rect(&marker_key(&rig, 0)).center();
    rig.pick(at, "playlist.marker.menu", "loop");
    assert_eq!((kind(&rig), rig.app().session.looped(0.0)), (Some(loopcraft_project::MarkerKind::Loop), Some((0, 768))));
    rig.pick(at, "playlist.marker.menu", "end");
    assert_eq!(kind(&rig), Some(loopcraft_project::MarkerKind::End));
    rig.pick(at, "playlist.marker.menu", "delete");
    assert_eq!(kind(&rig), None);

    // A jump goes to the marker picked in its submenu; the line jumps wait for is the project's.
    rig.run("marker.add", json!({"tick": 384, "name": "A"}));
    rig.run("marker.add", json!({"tick": 1536, "name": "B"}));
    let at = rig.rect(&marker_key(&rig, 1)).center();
    rig.pick(at, "playlist.marker.menu", "jump.0");
    let marker = rig.app().session.project.markers[1].clone();
    assert_eq!((marker.kind, marker.to), (loopcraft_project::MarkerKind::Jump, 384));
    rig.pick(at, "playlist.marker.menu", "quantize.bar");
    assert_eq!(rig.app().session.project.jumps, loopcraft_project::perform::Quantize::Bar);
    rig.pick(at, "playlist.marker.menu", "pause");
    assert_eq!(rig.app().session.project.markers[1].kind, loopcraft_project::MarkerKind::Pause);

    // The arrangement key: a clone becomes the one shown, its name in the playlist's title.
    rig.run("playlist.addClip", json!({"start": 0, "len": 384}));
    rig.click("playlist.arrangement");
    rig.click("playlist.arrangement.clone");
    assert_eq!((rig.app().session.project.arrangement, rig.app().session.project.markers.len()), (1, 2));
    rig.click("playlist.arrangement");
    rig.click("playlist.arrangement.add");
    assert_eq!((rig.app().session.project.arrangement, rig.app().session.project.markers.len()), (2, 0));
    rig.click("playlist.arrangement");
    rig.click("playlist.arrangement.0");
    assert_eq!((rig.app().session.project.arrangement, rig.app().session.project.markers.len()), (0, 2));
    // Layer in: the clone's clips are laid over this one's, which stay.
    let clips = rig.app().session.project.clips.clone();
    choose(&mut rig, &["playlist.arrangement", "playlist.arrangement.layer", "playlist.arrangement.layer.1"]);
    assert_eq!(rig.app().session.project.clips.len(), 2 * clips.len(), "{}", rig.app().status);
    assert_eq!(rig.app().session.project.clips[..clips.len()], clips[..]);

    rig.run("help.about", json!({}));
    // The framework's About dialog keys itself `about`, so its footer action is `about.diagnostics` (L-123).
    rig.click("about.diagnostics");
    assert_eq!(rig.app().notice, "Diagnostics copied");
}

#[test]
fn the_last_arrangement_can_be_layered_from_a_full_menu() {
    let mut session = bare();
    crate::rig::tiled(&mut session);
    for _ in 1..loopcraft_project::MAX_ARRANGEMENTS {
        session.execute("arrangement.add", &json!({})).unwrap();
    }
    session.execute("playlist.addClip", &json!({"start": 384})).unwrap();
    session.execute("arrangement.select", &json!({"arrangement": 0})).unwrap();
    let mut rig = Rig::sized(session, PACE, egui::vec2(1280.0, 720.0), 1.0, |app| app);
    rig.click("playlist.arrangement");
    assert!(!out_of_sight(&rig, "playlist.arrangement.layer"));
    assert!(out_of_sight(&rig, "playlist.arrangement.63"));
    rig.click("playlist.arrangement.layer");
    assert!(out_of_sight(&rig, "playlist.arrangement.layer.63"));
    scroll_submenu(&mut rig, "playlist.arrangement.layer.1", "playlist.arrangement.layer.63");
    rig.click("playlist.arrangement.layer.63");
    let project = &rig.app().session.project;
    assert_eq!(project.arrangement, 0);
    assert_eq!(project.clips.len(), 1);
    assert_eq!(project.clips[0].start, 384);
}

#[test]
fn an_export_renders_in_the_background_with_a_strip_that_tells_and_cancels() {
    let dir = sandbox("jobs");
    std::fs::create_dir_all(&dir).unwrap();
    let mut session = Session::default();
    session.execute("file.openDemo", &json!({})).unwrap();
    // The frames and `harness.advance` are the clock of the render, as in a scripted run.
    session.jobs.sliced = true;
    let mut rig = rig(session);
    let file = |n: u32| dir.join(format!("song {n}.wav"));
    // Each pick is answered with the next `song <n>.wav`, in the order the exports ask.
    let asked = std::cell::Cell::new(0);
    let answer = |rig: &Rig| {
        asked.set(asked.get() + 1);
        rig.files().queue(Picked::Saved { path: file(asked.get()), file_type: None });
    };
    let export = |rig: &mut Rig| {
        answer(rig);
        rig.click("menu.file");
        rig.click("menu.file.sub.export");
        rig.click("menu.file.export");
        rig.click("export.go");
    };
    let finish = |rig: &mut Rig| {
        for _ in 0..40 {
            if !rig.app().session.jobs.busy() {
                break;
            }
            rig.send("harness.advance", json!({"seconds": 5}));
        }
    };

    // Export closes the dialog and starts the job: the strip shows it, and so does `inspect`.
    export(&mut rig);
    assert!(rig.app().session.view.export.is_none() && rig.has("jobs.1") && rig.has("jobs.1.cancel") && !file(1).exists(), "{}", rig.app().status);
    let jobs = rig.send("engine.inspect", json!({}))["jobs"].clone();
    assert!(jobs[0]["label"] == "Export song 1.wav" && jobs[0]["progress"].as_f64().unwrap() < 1.0 && jobs[0]["stage"] == "Rendering", "{jobs}");
    // The project is worked on meanwhile: the job has its own copy.
    rig.run("channel.set", json!({"channel": 0, "muted": true}));
    finish(&mut rig);
    assert!(file(1).is_file() && !rig.has("jobs.1.cancel") && rig.has("jobs.done.1.reveal") && rig.has("jobs.done.1.dismiss"));
    assert_eq!(rig.run("job.list", json!({}))["finished"][0]["result"]["Ok"]["path"], file(1).to_str().unwrap());
    rig.click("jobs.done.1.dismiss");
    assert!(!rig.has("jobs.done.1"));

    // Cancel stops it: no file and nothing to tell.
    export(&mut rig);
    rig.click("jobs.2.cancel");
    assert!(!rig.app().session.jobs.busy() && !rig.has("jobs.2") && !rig.has("jobs.done.2") && !file(2).exists());

    // Leaving the project under a render asks first. Keep working leaves all as it is.
    let demo = rig.app().session.project.clone();
    export(&mut rig);
    rig.h.state_mut().invoke("file.new");
    rig.frames(3);
    assert!(rig.has("confirm.wait") && rig.has("confirm.canceljob"));
    rig.click("confirm.keepworking");
    assert!(rig.app().session.jobs.busy() && rig.app().session.project == demo && !rig.has("confirm.wait"));
    // Cancel job goes on without it, to the question about the unsaved change.
    rig.h.state_mut().invoke("file.new");
    rig.frames(3);
    rig.click("confirm.canceljob");
    assert!(!rig.app().session.jobs.busy() && !file(3).exists() && rig.has("confirm.dontSave"));
    rig.click("confirm.cancel");
    // Wait goes on once the render is done.
    export(&mut rig);
    rig.h.state_mut().invoke("file.new");
    rig.frames(3);
    rig.click("confirm.wait");
    assert!(rig.app().session.jobs.busy() && rig.app().session.project == demo && !rig.has("confirm.dontSave"));
    finish(&mut rig);
    rig.frames(3);
    // The unsaved-work question is modal and hides the desk beneath it from the access view
    // (L-197), so the strip is read once the question is answered; the job outlives the project.
    assert!(file(4).is_file() && rig.has("confirm.dontSave"));
    rig.click("confirm.dontSave");
    assert!(rig.has("jobs.done.4"));
    assert!(rig.app().session.project != demo && !rig.app().session.dirty);

    // A bounce from the clip menu: the clip is audio once the render is done.
    rig.run("channel.step", json!({"channel": 0, "step": 0}));
    rig.run("playlist.addClip", json!({"start": 0}));
    let menu = rig.rect("playlist.clip.0.menu").center();
    rig.click_at(menu, json!({}));
    answer(&rig);
    rig.click("playlist.menu.consolidate");
    // The dialog asks for a tail and whether the effects are in it; as it opens, none and yes.
    assert!(rig.has("piano.dialog.tail") && rig.has("piano.dialog.effects"));
    rig.click("piano.dialog.go");
    finish(&mut rig);
    let clips = rig.app().session.project.clips.clone();
    assert!(clips.len() == 1 && matches!(clips[0].source, loopcraft_project::ClipSource::Audio { .. }), "{} {clips:?}", rig.app().status);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn replace_pattern_from_the_clip_menu_with_or_without_trim() {
    let mut rig = rig(Session::default());
    rig.run("playlist.addClip", json!({"start": 0}));
    rig.run("playlist.setClip", json!({"clip": 0, "offset": 96, "len": 288}));
    rig.run("pattern.add", json!({}));
    for (menu, index, offset, len) in [("preserve", 1, 96, 288), ("replace", 0, 0, 384)] {
        rig.click("playlist.clip.0.menu");
        rig.click(&format!("playlist.menu.{menu}"));
        rig.click(&format!("playlist.menu.pattern{index}"));
        let clip = &rig.app().session.project.clips[0];
        assert_eq!((&clip.source, clip.offset, clip.len), (&loopcraft_project::ClipSource::Pattern { index }, offset, len));
    }
}

#[test]
fn a_long_pattern_chooser_stays_open_when_its_scroll_bar_is_clicked() {
    // Each chooser starts at the top. A reused popup can remember the row just
    // picked, which would leave the final pattern in sight before the scroll.
    for menu in ["replace", "preserve"] {
        let mut session = Session::default();
        session.execute("playlist.addClip", &json!({"start": 0})).unwrap();
        for _ in 0..19 {
            session.execute("pattern.add", &json!({})).unwrap();
        }
        // Twenty of the compact rows fit the full-height window. Keep the last row below the fold.
        let mut rig = Rig::sized(session, PACE, egui::vec2(1280.0, 400.0), 1.0, |app| app);
        rig.run("playlist.setClip", json!({"clip": 0, "pattern": 0}));
        rig.click("playlist.clip.0.menu");
        rig.click(&format!("playlist.menu.{menu}"));
        assert!(out_of_sight(&rig, "playlist.menu.pattern19"), "{menu}: the list runs past the chooser");
        scroll_submenu(&mut rig, "playlist.menu.pattern1", "playlist.menu.pattern19");
        rig.click("playlist.menu.pattern19");
        let clip = &rig.app().session.project.clips[0];
        assert_eq!(clip.source, loopcraft_project::ClipSource::Pattern { index: 19 }, "{menu}");
        assert!(!rig.has("playlist.menu.pattern19"), "{menu}: choosing a pattern closes the menu");
    }
}

/// The piano roll open, floating, on two notes, in the rig, and the middle of its grid.
fn clipboard_rig() -> (Rig, egui::Pos2) {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    session.view.floating.piano_roll = true;
    session.execute("note.add", &json!({"start": 0, "len": 48, "key": 60})).unwrap();
    session.execute("note.add", &json!({"start": 96, "len": 48, "key": 64})).unwrap();
    let rig = Rig::windows(session, PACE, |app| app);
    let grid = rig.rect("piano").center();
    (rig, grid)
}

/// `events` in one batch as the window sends them, the frames that follow run.
fn native(rig: &mut Rig, events: Vec<egui::Event>) {
    rig.h.input_mut().events.extend(events);
    rig.frames(4);
}

/// The window system's letting go of `key` (a key of the keyboard: it has a physical key).
fn released(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers }
}

/// Guards the piano roll's end of the window system's clipboard gestures (Ctrl/Cmd+C, X and V
/// arrive as copy, cut and paste, their presses lost): with the grid focused, a copy and a paste
/// paste the copied notes, a paste with only an image on the clipboard pastes them too, once, and
/// a cut takes the pasted notes, which the paste selected. (That a gesture goes to the focused
/// editor (L-235), and that a key let go of alone stands for nothing, are the framework's.)
#[test]
fn the_window_systems_copy_and_paste_copy_and_paste_notes() {
    use egui::{Event, Key, Modifiers};
    let (mut rig, grid) = clipboard_rig();
    let count = |rig: &Rig| notes(rig).len();
    let cmd = Modifiers::COMMAND;
    rig.send("ui.focus", json!({"id": "piano"}));
    native(&mut rig, vec![Event::PointerMoved(grid)]);
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd)]);
    native(&mut rig, vec![Event::Paste(crate::CLIPBOARD_TEXT.into()), released(Key::V, cmd)]);
    assert_eq!(count(&rig), 4, "the copied notes were pasted");
    let image = Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::WHITE)));
    native(&mut rig, vec![image, released(Key::V, cmd)]);
    assert_eq!(count(&rig), 6, "a paste with an image on the clipboard pastes the notes, once");
    native(&mut rig, vec![Event::Cut, released(Key::X, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(count(&rig), 4, "the pasted notes, selected, were cut");
}

/// A paste into the piano roll lands at the bar at the left edge of its grid: scrolled to bar 3,
/// on its first tick or partway in, notes copied from 0 and 48 come back selected at 768 and 816.
/// With the grid minimised or under a maximised playlist they keep their places; a save keeps
/// them all.
#[test]
fn a_paste_lands_at_the_first_visible_bar() {
    use crate::Panel::{PianoRoll, Playlist, Plugin};
    use crate::tests_journeys::panel_row;
    use egui::{Event, Key, Modifiers, Rect, vec2};
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    session.view.layout = loopcraft_engine::views::Layout::Windows;
    session.view.floating.piano_roll = true;
    session.view.floating.playlist = false;
    session.execute("note.add", &json!({"start": 0, "len": 24, "key": 60})).unwrap();
    session.execute("note.add", &json!({"start": 48, "len": 24, "key": 64})).unwrap();
    let mut rig = Rig::windows(session, PACE, |app| app);
    // The framework routes the native clipboard events to the editor with keyboard focus.
    rig.send("ui.focus", json!({"id": "piano"}));
    let cmd = Modifiers::COMMAND;
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    let selected = |rig: &Rig| {
        let project = &rig.app().session.project;
        let notes = &project.patterns[0].notes[&project.channels[0].id];
        rig.app().piano.selected.iter().map(|&i| notes[i].start).collect::<Vec<u32>>()
    };
    for scroll in [768.0, 800.0] {
        rig.h.state_mut().piano.view.start = crate::grid::tick(scroll);
        rig.frames(3);
        assert_eq!(rig.app().piano.scroll(), scroll);
        native(&mut rig, vec![Event::Paste(crate::CLIPBOARD_TEXT.into()), released(Key::V, cmd)]);
        assert_eq!(selected(&rig), [768, 816], "scrolled to {scroll}: the copies are selected at bar 3");
    }

    // Out of sight, the grid shows no bar: Edit > Paste puts the notes back where they were
    // copied from. In sight again, it places them at the bar at its left edge.
    let paste = |rig: &mut Rig| {
        rig.h.state_mut().invoke("edit.paste");
        rig.frames(3);
        selected(rig)
    };
    panel_row(&mut rig, "pianoRoll", "minimize");
    assert!(rig.app().session.view.frames.piano_roll.minimised);
    assert_eq!(paste(&mut rig), [0, 48], "a minimised grid places nothing");
    rig.h.state_mut().show_window(PianoRoll);
    rig.frames(3);
    assert!(!rig.app().session.view.frames.piano_roll.minimised);
    // Navigating to the already active roll must leave it open.
    rig.h.state_mut().show_window(PianoRoll);
    rig.frames(3);
    assert_eq!(rig.app().desk.front(), Some(PianoRoll));
    assert_eq!(paste(&mut rig), [768, 816], "the restored grid places the paste again");
    // Leave part of the floating grid below the viewport, where no window can cover it.
    let room = rig.app().desk.home().unwrap();
    // The dock keeps a window that fits on screen. Use an oversized roll so its lower
    // rows really lie beyond the bottom of the app.
    let roll = Rect::from_min_size(pos2(room.left() + 20.0, room.top()), vec2(900.0, room.height() + 320.0));
    rig.h.state_mut().desk.place_floating(PianoRoll, roll);
    rig.frames(3);
    let roll = rig.app().desk.floating_bounds(PianoRoll).unwrap();
    let grid = rig.app().piano.grid_bounds.unwrap();
    let bottom = rig.h.ctx.content_rect().bottom();
    assert!(grid.top() < bottom && bottom < grid.bottom(), "{grid:?} in {room:?}");

    // A docked playlist cannot cover a floating window in the Craft dock. Give the playlist
    // the entire workspace in front of the roll, leaving the roll open and drawing behind it.
    rig.h.state_mut().session.view.floating.playlist = true;
    rig.h.state_mut().session.view.frames.playlist.rect = Some([0.0, 0.0, room.width(), room.height()]);
    rig.h.state_mut().show_window(Playlist);
    rig.frames(3);
    assert_eq!(rig.app().desk.front(), Some(Playlist));
    let cover = rig.app().desk.floating_bounds(Playlist).unwrap();
    assert!(cover.contains_rect(rig.app().piano.grid_bounds.unwrap().intersect(room)), "{cover:?} over {grid:?}");
    assert_eq!(paste(&mut rig), [0, 48], "a grid under the maximised playlist places nothing");
    rig.h.state_mut().show_window(PianoRoll);
    rig.frames(3);
    assert_eq!(rig.app().desk.front(), Some(PianoRoll));
    assert_eq!(paste(&mut rig), [768, 816], "the grid brought to the front places the paste again");

    // Float the playlist over the left of the grid, covering bar 3 but only part of bar 4.
    let bar4 = grid.left() + (1152.0 - rig.app().piano.scroll()) * rig.app().piano.px_per_tick();
    let cover = room.with_max_x(bar4 + 0.25 * 384.0 * rig.app().piano.px_per_tick());
    rig.h.state_mut().desk.place_floating(Playlist, cover);
    rig.h.state_mut().show_window(Playlist);
    rig.frames(3);
    let cover = rig.app().desk.floating_bounds(Playlist).unwrap();
    assert!(bar4 < cover.right() && cover.right() < grid.right());
    assert_eq!(paste(&mut rig), [1152, 1200], "a partially exposed bar is the first visible bar");

    let menu_paste = |rig: &mut Rig| {
        rig.click("menu.edit");
        rig.click("menu.edit.paste");
        selected(rig)
    };
    // Craft's resize grips lie inside the frame. Leave two points of bar 3 exposed and
    // verify that the actual topmost layer changes at the playlist's right edge.
    rig.h.state_mut().desk.place_floating(Playlist, cover.with_max_x(bar4 - 2.0));
    rig.frames(3);
    let edge = rig.app().desk.floating_bounds(Playlist).unwrap().right();
    assert!(edge < bar4 && bar4 - edge <= 3.0, "playlist edge {edge}, next bar {bar4}");
    let y = grid.intersect(room).center().y;
    let playlist = rig.h.ctx.layer_id_at(rig.rect("panel.playlist.titlebar").center()).unwrap();
    assert_eq!(rig.h.ctx.layer_id_at(pos2(edge - 1.0, y)), Some(playlist));
    let piano = rig.h.ctx.layer_id_at(pos2(grid.right() - 10.0, y)).unwrap();
    assert_ne!(piano, playlist);
    assert_eq!(rig.h.ctx.layer_id_at(pos2((edge + bar4) / 2.0, y)), Some(piano));
    assert_eq!(menu_paste(&mut rig), [768, 816], "the resize margin leaves the end of bar 3 visible");

    // Place the short grid inside the editor's vertical span, with bar 4 crossing its right edge.
    let target = PluginTarget::Channel(rig.app().session.project.channels[0].id);
    rig.h.state_mut().session.view.playlist = false;
    rig.h.state_mut().open_plugin(target);
    rig.frames(3);
    let editor = rig.app().desk.floating_bounds(Plugin(target)).unwrap();
    rig.h.state_mut().piano.view.points_per_second = 0.5 / crate::grid::tick(1.0).seconds();
    let bar4_offset = (1152.0 - rig.app().piano.scroll()) * rig.app().piano.px_per_tick();
    let top_left = pos2(editor.right() - bar4_offset - 10.0, editor.top() + 10.0) - (grid.min - roll.min);
    rig.h.state_mut().desk.place_floating(PianoRoll, Rect::from_min_size(top_left, vec2(900.0, 220.0)));
    rig.frames(3);
    let grid = rig.app().piano.grid_bounds.unwrap();
    assert!(editor.contains(grid.left_top()) && editor.contains(grid.left_bottom()), "{editor:?} over {grid:?}");
    assert!(grid.left() + bar4_offset < editor.right() && editor.right() < grid.right());
    assert_eq!(menu_paste(&mut rig), [1152, 1200], "the plugin editor covers bar 3");

    // When only the title bar fits on screen, raising the piano roll exposes no grid.
    let title = rig.rect("panel.pianoRoll.titlebar");
    let last_line = Rect::from_min_size(pos2(roll.left(), bottom - title.height()), vec2(roll.width(), title.height()));
    rig.h.state_mut().desk.place_floating(PianoRoll, last_line);
    rig.h.state_mut().show_window(PianoRoll);
    rig.frames(3);
    assert!(room.intersects(rig.rect("panel.pianoRoll.titlebar")));
    assert!(rig.app().piano.grid_bounds.is_none_or(|grid| !grid.intersect(rig.app().piano.grid_clip).intersect(room).is_positive()));
    assert_eq!(paste(&mut rig), [0, 48], "an entirely clipped grid places nothing");
    let (first, second) = ((0, 60, 24), (48, 64, 24));
    let (bar3_first, bar3_second) = ((768, 60, 24), (816, 64, 24));
    let placed = [vec![first; 4], vec![second; 4], vec![bar3_first; 5], vec![bar3_second; 5], vec![(1152, 60, 24); 2], vec![(1200, 64, 24); 2]].concat();
    assert_eq!(notes(&rig), placed);

    let dir = sandbox("paste-bar");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("song.loopproj").to_string_lossy().into_owned();
    rig.run("file.save", json!({"path": path}));
    rig.run("file.new", json!({}));
    assert!(notes(&rig).is_empty());
    rig.run("file.open", json!({"path": path}));
    assert_eq!(notes(&rig), placed, "the originals and the copy were saved");
}

/// Guards the audio editor's end of two gestures in one batch: with the editor focused, a cut and
/// a paste are both done, in that order, each one edit: the selection goes, and comes back at the
/// cursor.
#[test]
fn a_cut_and_a_paste_in_a_batch_both_edit_the_audio() {
    use egui::{Event, Key, Modifiers};
    let mut session = bare();
    session.jobs.sliced = true;
    let wave = (0..8000).map(|i| (i as f32 * 0.02).sin() * 0.5).collect::<Vec<f32>>();
    session.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![wave.clone(), wave] });
    let mut rig = Rig::windows(session, PACE, |app| app);
    let added = rig.h.state_mut().exec("channel.add", json!({"kind": "sampler", "name": "Pad", "sample": "pad.wav"})).unwrap();
    rig.h.state_mut().exec("audio.edit", json!({"channel": added["channel"]})).unwrap();
    rig.frames(3);
    rig.send("ui.focus", json!({"id": "audioedit.play"}));
    rig.h.state_mut().session.view.audio_editor.selection = Some((2000, 6000));
    let wave = rig.rect("audioedit.wave").center();
    native(&mut rig, vec![Event::PointerMoved(wave)]);
    let cmd = Modifiers::COMMAND;
    let batch = vec![
        Event::ModifiersChanged(cmd),
        Event::Cut,
        released(Key::X, cmd),
        Event::Paste(crate::CLIPBOARD_TEXT.into()),
        released(Key::V, cmd),
        Event::ModifiersChanged(Modifiers::NONE),
    ];
    native(&mut rig, batch);
    let app = rig.app();
    let edits = &app.session.view.audio_editor.edits;
    assert_eq!(edits.len(), 2, "{edits:?} ({})", app.status);
    assert_eq!(app.session.editor_audio().map(|a| a.frames()), Some(8000), "{edits:?}");
}

/// A pattern with a note in the floating piano roll and a selected clip in the playlist beside
/// it: the rig, the middle of the clip (clear of the piano roll's window) and the middle of the
/// piano roll.
fn clip_and_notes() -> (Rig, egui::Pos2, egui::Pos2) {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: true, piano_roll: true, ..session.view.clone() };
    session.view.floating.piano_roll = true;
    let mut rig = Rig::windows(session, PACE, |app| app);
    rig.run("channel.step", json!({"channel": 0, "step": 0}));
    rig.run("note.add", json!({"start": 0, "len": 48, "key": 60}));
    // (Right of the piano roll's window, which floats over the start of the song.)
    rig.run("playlist.addClip", json!({"start": 15 * 384}));
    rig.h.state_mut().playlist.selected = vec![0];
    rig.frames(2);
    let (clip, piano) = (rig.rect("playlist.clip.0"), rig.rect("piano"));
    assert!(!piano.contains(clip.center()), "the clip's middle is clear of the piano roll: {clip:?}, {piano:?}");
    (rig, clip.center(), piano.center())
}

/// Guards the playlist's end of a cut gesture: with the playlist's tracks focused, a cut cuts the
/// selected clip, as one undo step, and leaves the piano roll's notes alone, though the pointer
/// moved between editors in the same batch. Exercise both native and browser clipboard events
/// and a release arriving just before the pointer moves onto the clip.
#[test]
fn a_cut_goes_to_the_focused_editor() {
    use egui::{Event, Key, Modifiers, PointerButton};
    let cmd = Modifiers::COMMAND;
    let cut = || [Event::ModifiersChanged(cmd), Event::Cut, released(Key::X, cmd)];
    for case in ["moved away after", "moved away next", "came onto it", "let go first", "let go before it came onto it", "browser", "browser came onto it"] {
        let (mut rig, over, piano) = clip_and_notes();
        let notes = rig.app().session.project.patterns[0].notes.clone();
        rig.send("ui.focus", json!({"id": "playlist.tracks"}));
        let undo = rig.app().session.history().0.len();
        let start = if case.ends_with("came onto it") { piano } else { over };
        native(&mut rig, vec![Event::PointerMoved(start)]);
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let mut batch = match case {
            "came onto it" | "browser came onto it" => vec![Event::PointerMoved(over)],
            // A button let go of (a click would change the selection) is input that may move the keyboard.
            "let go first" => vec![button(over, false)],
            // Let go of over the notes (the batch is taken a release a frame), then onto the clip.
            "let go before it came onto it" => vec![button(piano, false), Event::PointerMoved(over)],
            _ => vec![],
        };
        if case.starts_with("browser") {
            let press = Event::Key { key: Key::X, physical_key: Some(Key::X), pressed: true, repeat: false, modifiers: cmd };
            batch.extend([Event::ModifiersChanged(cmd), press, Event::Cut, released(Key::X, cmd)]);
        } else {
            batch.extend(cut());
        }
        if case != "moved away next" {
            batch.push(Event::PointerMoved(piano));
        }
        rig.h.input_mut().events.extend(batch);
        rig.frames(1);
        native(&mut rig, vec![Event::PointerMoved(piano), Event::ModifiersChanged(Modifiers::NONE)]);
        assert_eq!(rig.app().session.history().0.len(), undo + 1, "{case}: one undo step");
        let project = &rig.app().session.project;
        assert!(project.clips.is_empty(), "{case}: the selected clip was cut");
        assert_eq!(project.patterns[0].notes, notes, "{case}: the notes stay");
    }
}

/// Guards the copy marker (`LoopcraftApp::exec`, [`crate::CLIPBOARD_TEXT`]): only a copy or cut
/// that took something leaves text on the system clipboard, through the installed clipboard, in
/// the frame it ran in, so the next Ctrl+V comes back as a paste; one of an empty pattern leaves
/// what another app put there.
#[test]
fn only_a_copy_that_took_something_leaves_text_on_the_clipboard() {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    let mut rig = Rig::windows(session, PACE, |app| app);
    let marked = |rig: &Rig| {
        let commands = &rig.h.output().platform_output.commands;
        commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(text) if text == crate::CLIPBOARD_TEXT))
    };
    let copies = |rig: &mut Rig, command: &str| {
        rig.h.state_mut().invoke(command);
        rig.frames(1);
        marked(rig)
    };
    assert!(!copies(&mut rig, "edit.copy") && !copies(&mut rig, "edit.cut"), "an empty pattern copies nothing");
    rig.run("note.add", json!({"start": 0, "len": 48, "key": 60}));
    assert!(copies(&mut rig, "edit.copy"), "Edit > Copy took a note");
    rig.frames(1);
    assert!(!marked(&rig), "the frame put the text there and is done");
}

/// The Craft menu uses a strip below the rows. Clicking it must leave the submenu open,
/// and resting there must scroll far enough to activate its last entry.
fn scroll_submenu(rig: &mut Rig, first: &str, last: &str) {
    let row = rig.rect(first);
    let tree = rig.tree();
    let menu = std::iter::successors(tree.find_key(first).into_iter().next(), |node| tree.parent_of_key(*node))
        .find(|node| tree.role_of(*node) == Some(craft::ui::contract::Role::MENU))
        .and_then(|node| tree.bounds_of(node))
        .expect("the row belongs to an open submenu");
    rig.click_at(pos2(row.center().x, menu.bottom() - row.height() * 0.4), json!({}));
    for _ in 0..100 {
        if !out_of_sight(rig, last) {
            break;
        }
        rig.frames(1);
    }
    assert!(rig.has(first) && rig.rect(first).top() < row.top(), "the chooser stayed open and scrolled");
    assert!(!out_of_sight(rig, last), "the last row came into view");
}

fn out_of_sight(rig: &Rig, id: &str) -> bool {
    let tree = rig.tree();
    tree.find_key(id).into_iter().all(|node| tree.clipped(node))
}

#[test]
fn the_song_position_switches_to_real_time_follows_tempo_automation_and_is_remembered() {
    let shown = |rig: &mut Rig| {
        let listed = rig.send("ui.widgets", json!({}));
        listed.as_array().unwrap().iter().find(|w| w["id"] == "transport.position").and_then(|w| w["value"].as_str()).map(str::to_string)
    };
    // At 120 BPM in 4/4, in a song, with the playhead at bar 3.
    let start = || {
        let mut session = bare();
        session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        session.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        session.execute("transport.seek", &json!({"tick": 768})).unwrap();
        rig(session)
    };
    let mut first = start();
    assert_eq!(shown(&mut first).as_deref(), Some("Position in bars: 3:01:00"));

    // A click switches to real time, and the choice is a preference.
    first.click("transport.position");
    assert_eq!(shown(&mut first).as_deref(), Some("Position in time: 0:04:00"));
    assert!(loopcraft_engine::prefs::stored().position_in_time);

    // A new start of the app finds it on disk.
    loopcraft_engine::prefs::reload();
    let mut rig = start();
    assert_eq!(shown(&mut rig).as_deref(), Some("Position in time: 0:04:00"));

    // Bar 1 takes two seconds at 120 BPM. At bar 2 the tempo doubles, so bar 3 starts at three seconds.
    let scale = rig.app().session.project.automation_scale(&loopcraft_project::Target::Tempo).unwrap();
    let (slow, fast) = (scale.level(120.0), scale.level(240.0));
    rig.run("automation.add", json!({"target": {"type": "tempo"}, "place": true, "points": [[0, slow], [384, fast], [768, fast]]}));
    rig.run("automation.shape", json!({"automation": 0, "index": 0, "mode": "hold"}));
    rig.run("transport.seek", json!({"tick": 768}));
    assert_eq!(shown(&mut rig).as_deref(), Some("Position in time: 0:03:00"));
    let painted = |area: egui::Rect, value: &str| {
        rig.painted().iter().any(|s| matches!(&s.shape, egui::Shape::Text(text) if area.contains(text.pos) && text.galley.text() == value))
    };
    let position = rig.rect("transport.position");
    assert!(painted(position, "M:S:CS"));
    assert!(painted(position, "0:03:00"));
    let windows = rig.rect("view.pluginPicker");
    let hint = egui::Rect::from_min_max(windows.right_top(), pos2(rig.h.ctx.content_rect().right(), windows.bottom()));
    assert!(painted(hint, "0:03:00"), "the idle hint bar shows elapsed song time");

    // In a pattern it counts from the pattern's start at the project's tempo.
    rig.run("transport.mode", json!({"mode": "pattern"}));
    rig.run("transport.seek", json!({"tick": 384}));
    let secs = rig.app().session.secs_at(384.0);
    assert_eq!(shown(&mut rig), Some(format!("Position in time: {}", crate::clock_time(secs))));

    // The right-click menu chooses either way.
    let at = rig.rect("transport.position").center();
    rig.pick(at, "transport.position.menu", "barsStepsTicks");
    assert_eq!(shown(&mut rig).as_deref(), Some("Position in bars: 2:01:00"));
    assert!(!loopcraft_engine::prefs::stored().position_in_time);
}

#[test]
fn real_time_reads_as_minutes_seconds_and_centiseconds() {
    assert_eq!(
        [0.0, 4.0, 3.999_999_999, 65.437, 600.0, f64::NAN, -1.0].map(crate::clock_time),
        ["0:00:00", "0:04:00", "0:04:00", "1:05:43", "10:00:00", "0:00:00", "0:00:00"]
    );
}
