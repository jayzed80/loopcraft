//! What an agent can do to the running app through the control channel, end to end in the
//! headless harness: the gestures the hints promise, the menus and lists by id, the keys that
//! close and confirm, the view state `engine.inspect` shows, and recording against the harness clock.

use egui::{Pos2, pos2};
use loopcraft_engine::Session;
use loopcraft_project::STEP;
use serde_json::json;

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
    rig.double_click("mixer.1.volume");
    let volume = rig.app().session.project.mixer[1].volume;
    assert!((volume - mixer::fader_to_gain(0.8)).abs() < 1e-6 && (volume - 1.0).abs() < 1e-6, "{volume}");

    // A strip's head asks for its name; the prompt opens with the old one selected, so typing replaces it.
    rig.double_click("mixer.1.select");
    assert!(rig.has("prompt.text"), "the rename prompt is open");
    rig.text("Drums");
    rig.key("Enter");
    assert_eq!((rig.app().session.project.mixer[1].name.as_str(), rig.has("prompt.text")), ("Drums", false));

    // So do a playlist track's name and a time marker's menu; Escape leaves them as they were.
    for (id, title) in [("playlist.track1.name", "Rename track"), ("playlist.marker0", "Rename marker")] {
        if id == "playlist.marker0" {
            rig.pick(rig.rect(id).center(), "playlist.marker.menu", "rename");
        } else {
            rig.double_click(id);
        }
        assert_eq!(rig.app().prompt.as_ref().map(|prompt| prompt.title.as_str()), Some(title), "{id}");
        rig.text("Other");
        rig.key("Escape");
        assert!(rig.app().prompt.is_none(), "{id}");
    }
    let project = rig.app().session.project.clone();
    assert_eq!((project.tracks[1].name.as_str(), project.markers[0].name.as_str()), ("", "Drop"));

    // An automation clip opens in its editor, and the point the first click added is taken back.
    let clip = rig.rect("playlist.clip0");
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

#[test]
fn drawing_and_dragging_follow_the_visible_pitch_after_a_partial_row_scroll() {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view };
    session.execute("note.add", &json!({"start": 96, "len": 48, "key": 72})).unwrap();
    session.view.floating.piano_roll = true;
    let mut rig = Rig::windows(session, PACE, |app| app);
    let row = rig.app().session.view.piano.key_height;
    let before = rig.rect("piano.note0");
    rig.send("ui.scroll", json!({"id": "piano.grid", "dy": row / 2.0}));

    // Use the drawn note as the reference for both halves of the row.
    let note = rig.rect("piano.note0");
    let shift = note.top() - before.top();
    assert!(shift > 0.0 && shift < row);
    let lower = note.center() + egui::vec2(0.0, note.height() / 4.0);
    let upper = note.center() - egui::vec2(0.0, note.height() / 4.0);
    rig.click_at(upper + egui::vec2(192.0, 0.0), json!({}));
    rig.click_at(lower + egui::vec2(288.0, 0.0), json!({}));
    assert_eq!(notes(&rig).iter().map(|n| n.1).collect::<Vec<_>>(), [72, 72, 72]);

    rig.drag(lower, lower + egui::vec2(96.0, 0.0));
    let moved = notes(&rig);
    assert!(moved[0].0 > 96 && moved[0].1 == 72, "a horizontal drag keeps the pitch");
}

#[test]
fn a_double_click_opens_a_notes_properties_and_maximises_the_window() {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view.clone() };
    session.execute("note.add", &json!({"start": 96, "len": 96, "key": 72})).unwrap();
    let mut rig = Rig::hosted(session, PACE, LoopcraftApp::with_custom_chrome);

    // The view starts out a point a tick with key 84 in the top row.
    let (grid, row) = (rig.rect("piano.grid"), rig.app().session.view.piano.key_height);
    let note = pos2(grid.left() + 96.0 + 40.0, grid.top() + (84.5 - 72.0) * row);
    rig.click_at(note, json!({"double": true}));
    let app = rig.app();
    assert_eq!(app.session.view.piano.dialog.as_ref().map(|dialog| dialog.tool.as_str()), Some(crate::pianotools::PROPS), "{}", app.status);
    assert_eq!(notes(&rig), [(96, 72, 96)], "and the note is as it was");
    rig.key("Escape");
    assert!(rig.app().session.view.piano.dialog.is_none());

    // The empty part of the title bar (over the top row, left of the window's own buttons): the
    // window is asked to fill the screen.
    let bar = rig.rect("window.titlebar");
    let free: Pos2 = pos2(bar.right() - 160.0, bar.top() + 2.0);
    let replies = rig.post("ui.click", json!({"x": free.x, "y": free.y, "double": true}));
    let mut maximised = false;
    for _ in 0..12 {
        rig.frames(1);
        let commands = rig.h.output().viewport_output.get(&egui::ViewportId::ROOT).map(|out| out.commands.clone()).unwrap_or_default();
        maximised |= commands.contains(&egui::ViewportCommand::Maximized(true));
    }
    assert!(maximised && replies.try_recv().unwrap()["ok"] == true);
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
    let listed = rig.app().last_widgets.iter().map(|(id, _)| id.clone()).filter(|id| id.starts_with("mixer.slot0.menu."));
    let row = listed.filter(|id| rig.app().out_of_sight(id)).last().expect("the list is longer than its window");
    let last = row.rsplit('.').next().unwrap();
    rig.click(&row);
    let effects = |rig: &Rig| rig.app().session.project.mixer[2].effects.iter().map(|fx| fx.plugin.kind.id()).collect::<Vec<_>>();
    assert_eq!((effects(&rig), rig.app().plugin_windows.as_slice()), (vec![last], &[PluginTarget::Effect(2, 0)][..]));
    rig.run("mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
    assert_eq!((effects(&rig), rig.app().plugin_windows.len()), (vec![last, "delay"], 1));
}

#[test]
fn escape_closes_the_window_in_front_and_enter_is_its_primary_button() {
    let mut rig = rig(bare());
    // Each tool window, opened as its menu item opens it, alone: Escape closes it.
    let closed: [(&str, fn(&loopcraft_engine::View) -> bool); 10] = [
        ("view.performanceMonitor", |v| !v.tools.performance),
        ("options.log", |v| !v.tools.log),
        ("view.remoteControl", |v| !v.remote_control),
        ("tools.controlCreator", |v| !v.control_creator),
        ("tools.chordProgression", |v| v.composer.chords.is_none()),
        ("tools.riffMachine", |v| v.composer.riff.is_none()),
        ("options.files", |v| v.workspace.is_none()),
        ("options.audio", |v| v.settings.is_none()),
        ("file.export", |v| v.export.is_none()),
        ("help.about", |v| !v.about),
    ];
    for (command, gone) in closed {
        rig.h.state_mut().invoke(command);
        rig.frames(3);
        assert!(!gone(&rig.app().session.view), "{command} opens its window");
        rig.key("Escape");
        assert!(gone(&rig.app().session.view), "Escape closes the window of {command}");
    }
    assert!(notes(&rig).is_empty() && !rig.app().session.dirty, "and nothing was written");

    // Two windows: one press, one window, the one in front; a click brings the other forward.
    rig.run("view.performanceMonitor", json!({}));
    rig.run("options.log", json!({}));
    rig.key("Escape");
    let tools = rig.app().session.view.tools.clone();
    assert!(tools.performance && !tools.log, "the log was opened last");
    rig.key("Escape");
    assert!(!rig.app().session.view.tools.performance);
    // With no window up, Escape is nobody's: the workspace windows stay.
    rig.key("Escape");
    let view = rig.app().session.view.clone();
    assert!(view.playlist && view.mixer && view.channel_rack);

    // Enter goes ahead: the riff machine writes its riff and closes.
    rig.h.state_mut().invoke("tools.riffMachine");
    rig.frames(3);
    assert!(rig.app().session.view.composer.riff.is_some() && notes(&rig).is_empty());
    rig.key("Enter");
    assert!(rig.app().session.view.composer.riff.is_none() && !notes(&rig).is_empty());

    // And the export dialog exports: the host's file dialog is asked where to, and the file is written.
    let file = std::env::temp_dir().join(format!("loopcraft-ui-enter-{}.wav", std::process::id()));
    let path = file.to_string_lossy().into_owned();
    let mut rig = Rig::hosted(bare(), PACE, move |app| app.with_file_picker(Box::new(move |_| Some(path.clone()))));
    rig.run("channel.step", json!({"channel": 0, "step": 0}));
    rig.h.state_mut().invoke("file.export");
    rig.frames(3);
    rig.key("Enter");
    assert!(rig.app().session.view.export.is_none(), "{}", rig.app().status);
    // The export is a job of its own: the file is there when that is done, not with the keypress.
    for _ in 0..400 {
        if file.is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frames(1);
    }
    assert!(file.is_file(), "{}", rig.app().status);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn exit_run_as_a_command_closes_the_window_after_the_question_about_unsaved_work() {
    let quits = |rig: &Rig| rig.app().quit;
    // Nothing to lose: the window closes.
    let mut rig = rig(bare());
    assert_eq!(rig.run("file.exit", json!({}))["exit"], true);
    assert!(quits(&rig));

    // Unsaved work: the question comes first. Escape is Cancel.
    let mut rig = self::rig(bare());
    rig.run("transport.tempo", json!({"bpm": 90}));
    rig.run("file.exit", json!({}));
    assert!(rig.has("confirm.cancel") && !quits(&rig));
    rig.key("Escape");
    assert!(!rig.has("confirm.cancel") && !quits(&rig) && rig.app().session.dirty);
    rig.run("file.exit", json!({}));
    rig.click("confirm.dontsave");
    assert!(quits(&rig));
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

    for id in ["snap", "piano.tool.select", "piano.scale.kind", "piano.scale.root", "piano.ghosts", "panel.mixer.float"] {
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
    // The view starts out a point a tick: the pointer at tick 400 lands on the step line at 384.
    let at = |rig: &Rig, tick: f32| {
        let grid = rig.rect("piano.grid");
        json!([grid.left() + tick, grid.center().y])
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
    rig.h.state_mut().browser_tab = 3;
    rig.frames(3);
    let row = |rig: &Rig, tail: &str| rig.app().last_widgets.iter().map(|(id, _)| id.clone()).find(|id| id.starts_with("browser.") && id.ends_with(tail));
    rig.click(&row(&rig, &format!("browser.dir.{folder}")).expect("the folder is listed"));
    let riff = row(&rig, "riff.mid").expect("the file is listed");
    rig.send("ui.drag", json!({"from": riff, "to": at(&rig, 200.0)}));
    // (The kick's channel takes them on its drum key, as any import into it does.)
    let starts: Vec<u32> = shown(&rig).iter().map(|(start, _)| *start).collect();
    assert_eq!(starts, [384, 480, 192, 288], "{}", rig.app().status);
    assert!(rig.app().session.view.midi_import.is_none());
    rig.run("edit.undo", json!({}));
    assert_eq!(shown(&rig), [(384, 60), (480, 64)], "one undo step takes it back");

    // A pattern that holds nothing for the channel shown is nothing to the roll.
    rig.h.state_mut().browser_tab = 0;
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
    rig.h.state_mut().browser_tab = 2;
    rig.h.state_mut().browser_closed.extend(["generators", "presets"]);
    rig.frames(3);
    // Points of the piano roll's grid, keyboard and ruler, each with a mixer strip's controls behind it.
    let strip = |id: &str| id.strip_prefix("mixer.")?.split('.').next()?.parse::<usize>().ok();
    let points: Vec<(&str, usize, serde_json::Value)> = ["piano.grid", "piano.keys", "piano.ruler"]
        .into_iter()
        .map(|part| {
            let over = rig.rect(part);
            let (insert, behind) = rig
                .app()
                .last_widgets
                .iter()
                .find_map(|(id, rect)| Some((strip(id)?, rect.intersect(over))).filter(|(_, both)| both.is_positive()))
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
    let hint_visible =
        rig.h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(text) if text.galley.text() == "Counting in before recording"));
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
        let node = rig.h.get_by_label("Export").accesskit_node();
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
    use egui::accesskit::{Action, ActionRequest};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let expanded = |rig: &Rig| rig.h.get_by_label("Export").accesskit_node().data().is_expanded();
    let act = |rig: &mut Rig, action: Action| {
        let (target_node, target_tree) = rig.h.get_by_label("Export").accesskit_node().locate();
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
    use egui::accesskit::{Action, ActionRequest};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let expanded = |rig: &Rig| rig.h.get_by_label("Export").accesskit_node().data().is_expanded();
    let act = |rig: &mut Rig, action: Action| {
        let (target_node, target_tree) = rig.h.get_by_label("Export").accesskit_node().locate();
        rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: None }));
        rig.frames(3);
    };
    // Focused: a click there would enter the submenu instead of closing it.
    rig.click("menu.file");
    act(&mut rig, Action::Expand);
    assert!(rig.has("menu.file.export"));
    rig.h.get_by_label("Export").focus();
    rig.frames(3);
    assert!(rig.h.get_by_label("Export").accesskit_node().is_focused(), "Export has focus");
    act(&mut rig, Action::Collapse);
    assert!(!rig.has("menu.file.export"), "collapsing a focused File ▸ Export closes it");
    assert_eq!(expanded(&rig), Some(false));
    // Under a resting pointer: hovering would open it again on the next frame.
    let at = rig.h.get_by_label("Export").rect().center();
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
    use egui::accesskit::{Action, ActionRequest};
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut rig = rig(bare());
    let export = |rig: &Rig| {
        let node = rig.h.get_by_label("Export").accesskit_node();
        (node.data().is_expanded(), node.is_focused())
    };
    let act = |rig: &mut Rig, action: Action| {
        let (target_node, target_tree) = rig.h.get_by_label("Export").accesskit_node().locate();
        rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: None }));
        rig.frames(3);
    };
    rig.click("menu.file");
    act(&mut rig, Action::Expand);
    rig.h.get_by_label("WAV file…").focus();
    rig.frames(3);
    assert!(rig.h.get_by_label("WAV file…").accesskit_node().is_focused(), "a command inside File ▸ Export has focus");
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
    let (bar, own) = (format!("plugin.Channel({row}).presets"), || userpresets::of(PluginKind::Pluck));
    let item = |item: &str| format!("plugin.Channel({row}).presets.menu.{item}");
    let decay = |rig: &Rig| rig.app().session.project.channels[row].plugin.get(PluginKind::Pluck.param_index("decay").unwrap());
    let set = |rig: &mut Rig, value: f32| rig.run("channel.param", json!({"channel": row, "param": "decay", "value": value}));
    // Save preset… asks for the name, and the preset is on disk under it.
    let save = |rig: &mut Rig, name: &str| {
        choose(rig, &[&bar, &item("save")]);
        assert_eq!(rig.app().prompt.as_ref().map(|prompt| prompt.title.as_str()), Some("Save preset"));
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
    assert_eq!(userpresets::of(PluginKind::Tuner), ["Baroque"], "{}", rig.app().status);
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

#[test]
fn ones_own_templates_are_listed_under_the_starters_and_ask_about_unsaved_work_first() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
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
    for name in ["empty", "Slow jam"] {
        assert_eq!(rig.h.query_all_by_role_and_label(Role::MenuItem, name).count(), 1, "{name} is named for a screen reader");
    }
    // The open project has unsaved work: choosing one asks first, and Cancel keeps it.
    rig.click("menu.file.template.0");
    assert!(rig.has("confirm.dontsave") && tempo(&rig) == 93.0);
    rig.key("Escape");
    assert!(tempo(&rig) == 93.0 && rig.app().session.dirty);
    // Don't save opens the user's template of that name, not the built-in empty project, untitled.
    choose(&mut rig, &["menu.file", &sub, "menu.file.template.0"]);
    rig.click("confirm.dontsave");
    let session = &rig.app().session;
    assert_eq!((session.project.tempo, session.path.is_none(), session.dirty), (64.0, true, false), "{}", rig.app().status);
    // With nothing to lose the other opens at once.
    choose(&mut rig, &["menu.file", &sub, "menu.file.template.1"]);
    assert!(!rig.has("confirm.cancel") && tempo(&rig) == 93.0, "{}", rig.app().status);
}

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
    assert!(rig.app().out_of_sight("menu.file.template.29"));
    // A click low on the scroll bar's track scrolls the list down and leaves the menu open.
    rig.click_at(egui::pos2(first.right() - 3.0, window.bottom() - 40.0), json!({}));
    assert!(rig.has("menu.file.template.0") && rig.rect("menu.file.template.0").top() < first.top(), "the menu stays open, scrolled");
    // The last is scrolled to and opened, from a project at a tempo of its own.
    rig.run("transport.tempo", json!({"bpm": 140}));
    rig.click("menu.file.template.29");
    if rig.has("confirm.dontsave") {
        rig.click("confirm.dontsave");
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
    rig.h.state_mut().open_file(&at("first.loopproj"), "project");
    rig.frames(3);
    assert!(rig.has("confirm.save") && rig.has("confirm.dontsave") && tempo(&rig) == 77.0);
    rig.key("Escape");
    assert!(!rig.has("confirm.cancel") && tempo(&rig) == 77.0 && rig.app().session.dirty);
    rig.h.state_mut().open_file(&at("first.loopproj"), "project");
    rig.frames(3);
    rig.click("confirm.dontsave");
    assert_eq!((tempo(&rig), rig.app().session.path.clone(), rig.app().session.dirty), (100.0, Some(at("first.loopproj")), false), "{}", rig.app().status);
    // With nothing to lose it opens at once.
    rig.h.state_mut().open_file(&at("second.loopproj"), "project");
    rig.frames(3);
    assert!(!rig.has("confirm.cancel") && tempo(&rig) == 111.0);

    // File > Recent lists them, newest first; choosing one asks, then opens.
    dirty(&mut rig);
    choose(&mut rig, &["menu.file", "menu.file.sub.recent"]);
    assert!(rig.has("menu.file.recent.0") && rig.has("menu.file.recent.1") && !rig.has("menu.file.recent.2") && rig.has("menu.file.recent.clear"));
    rig.click("menu.file.recent.1");
    assert!(rig.has("confirm.dontsave") && tempo(&rig) == 77.0);
    rig.click("confirm.dontsave");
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
    assert!(rig.has("confirm.dontsave") && tempo(&rig) == 77.0, "{}", rig.app().status);
    rig.click("confirm.dontsave");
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
    for tab in 0..4 {
        hints(&mut rig, &mut gaps, &format!("browser tab {tab}"), |app| app.browser_tab = tab);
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
        for panel in crate::Panel::ALL {
            *app.floating(panel) = true;
        }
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
    assert!(rig.has("confirm.dontsave") && !open(&rig) && rig.app().session.project.tempo == 90.0);
    rig.click("confirm.dontsave");
    let session = &rig.app().session;
    assert!(session.path.is_none() && !session.dirty && session.project.tempo != 90.0);

    // Arrows move the highlight, Enter opens what it is on (the second demo song), Escape closes.
    rig.run("help.welcome", json!({}));
    for key in ["ArrowLeft", "ArrowDown", "ArrowUp", "ArrowRight", "ArrowRight", "ArrowDown", "Enter"] {
        rig.key(key);
    }
    assert!(*rig.app().session.project == (songs::DEMOS[1].build)() && !open(&rig), "{}", rig.app().status);
    rig.run("help.welcome", json!({}));
    rig.key("Escape");
    assert!(!open(&rig));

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
    rig.click("pattern.picker.menu.color0");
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
    let at = rig.rect("playlist.marker0").center();
    rig.pick(at, "playlist.marker.menu", "loop");
    assert_eq!((kind(&rig), rig.app().session.looped(0.0)), (Some(loopcraft_project::MarkerKind::Loop), Some((0, 768))));
    rig.pick(at, "playlist.marker.menu", "end");
    assert_eq!(kind(&rig), Some(loopcraft_project::MarkerKind::End));
    rig.pick(at, "playlist.marker.menu", "delete");
    assert_eq!(kind(&rig), None);

    // A jump goes to the marker picked in its submenu; the line jumps wait for is the project's.
    rig.run("marker.add", json!({"tick": 384, "name": "A"}));
    rig.run("marker.add", json!({"tick": 1536, "name": "B"}));
    let at = rig.rect("playlist.marker1").center();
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
    choose(&mut rig, &["playlist.arrangement", "playlist.arrangement.layer", "playlist.arrangement.layer1"]);
    assert_eq!(rig.app().session.project.clips.len(), 2 * clips.len(), "{}", rig.app().status);
    assert_eq!(rig.app().session.project.clips[..clips.len()], clips[..]);

    rig.run("help.about", json!({}));
    rig.click("about.diagnostics");
    assert_eq!(rig.app().notice, "Diagnostics copied");
    rig.click("about.contributors");
    assert!(rig.app().last_widgets.iter().any(|(id, _)| id.starts_with("about.contributor.")));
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
    assert!(!rig.app().out_of_sight("playlist.arrangement.layer"));
    assert!(rig.app().out_of_sight("playlist.arrangement.63"));
    rig.click("playlist.arrangement.layer");
    assert!(rig.app().out_of_sight("playlist.arrangement.layer63"));
    let first = rig.rect("playlist.arrangement.layer1");
    rig.click_at(pos2(first.right() - 3.0, first.top() + 280.0), json!({}));
    assert!(rig.rect("playlist.arrangement.layer1").top() < first.top());
    rig.click("playlist.arrangement.layer63");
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
    let (folder, mut asked) = (dir.clone(), 0);
    let mut rig = Rig::hosted(session, PACE, move |app| {
        app.with_file_picker(Box::new(move |_| {
            asked += 1;
            Some(folder.join(format!("song {asked}.wav")).to_str().unwrap().to_string())
        }))
    });
    let file = |n: u32| dir.join(format!("song {n}.wav"));
    let export = |rig: &mut Rig| {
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
    assert!(!rig.app().session.jobs.busy() && !file(3).exists() && rig.has("confirm.dontsave"));
    rig.click("confirm.cancel");
    // Wait goes on once the render is done.
    export(&mut rig);
    rig.h.state_mut().invoke("file.new");
    rig.frames(3);
    rig.click("confirm.wait");
    assert!(rig.app().session.jobs.busy() && rig.app().session.project == demo && !rig.has("confirm.dontsave"));
    finish(&mut rig);
    rig.frames(3);
    assert!(file(4).is_file() && rig.has("confirm.dontsave") && rig.has("jobs.done.4"));
    rig.click("confirm.dontsave");
    assert!(rig.app().session.project != demo && !rig.app().session.dirty);

    // A bounce from the clip menu: the clip is audio once the render is done.
    rig.run("channel.step", json!({"channel": 0, "step": 0}));
    rig.run("playlist.addClip", json!({"start": 0}));
    let menu = rig.rect("playlist.clip0.menu").center();
    rig.click_at(menu, json!({}));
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
        rig.click("playlist.clip0.menu");
        rig.click(&format!("playlist.menu.{menu}"));
        rig.click(&format!("playlist.menu.pattern{index}"));
        let clip = &rig.app().session.project.clips[0];
        assert_eq!((&clip.source, clip.offset, clip.len), (&loopcraft_project::ClipSource::Pattern { index }, offset, len));
    }
}

#[test]
fn a_long_pattern_chooser_stays_open_when_its_scroll_bar_is_clicked() {
    let mut rig = rig(Session::default());
    rig.run("playlist.addClip", json!({"start": 0}));
    for _ in 0..19 {
        rig.run("pattern.add", json!({}));
    }
    for menu in ["replace", "preserve"] {
        rig.run("playlist.setClip", json!({"clip": 0, "pattern": 0}));
        rig.click("playlist.clip0.menu");
        rig.click(&format!("playlist.menu.{menu}"));
        let first = rig.rect("playlist.menu.pattern1");
        assert!(rig.app().out_of_sight("playlist.menu.pattern19"), "{menu}: the list runs past the chooser");
        // A click low on the scroll bar's track scrolls the list down and leaves the chooser open.
        rig.click_at(egui::pos2(first.right() - 3.0, first.top() + 280.0), json!({}));
        assert!(rig.has("playlist.menu.pattern1") && rig.rect("playlist.menu.pattern1").top() < first.top(), "{menu}: the chooser stays open, scrolled");
        rig.click("playlist.menu.pattern19");
        let clip = &rig.app().session.project.clips[0];
        assert_eq!(clip.source, loopcraft_project::ClipSource::Pattern { index: 19 }, "{menu}");
        assert!(!rig.has("playlist.menu.pattern19"), "{menu}: choosing a pattern closes the menu");
    }
}

#[test]
fn a_move_puts_the_pointer_over_a_control_without_pressing_it() {
    let mut rig = rig(Session::default());
    let play = rig.rect("transport.play").center();
    let reply = rig.send("ui.move", json!({"id": "transport.play"}));
    assert_eq!((reply["x"].as_f64(), reply["y"].as_f64()), (Some(f64::from(play.x)), Some(f64::from(play.y))));
    assert_eq!(rig.h.ctx.input(|i| i.pointer.hover_pos()), Some(play));
    // Hovered, not pressed: the song stands.
    assert_eq!(rig.send("engine.inspect", json!({}))["transport"]["playing"], json!(false));
}

/// The piano roll open on two notes, in the rig.
fn clipboard_rig() -> Rig {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view };
    session.execute("note.add", &json!({"start": 0, "len": 48, "key": 60})).unwrap();
    session.execute("note.add", &json!({"start": 96, "len": 48, "key": 64})).unwrap();
    Rig::windows(session, PACE, |app| app)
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

/// Ctrl+C, Ctrl+X and Ctrl+V (Cmd on macOS) arrive from the window system as copy, cut and
/// paste, the presses lost: out of a text field they still copy, paste and cut the piano roll's
/// notes, and a key let go of on its own stands for nothing.
#[test]
fn the_window_systems_copy_and_paste_copy_and_paste_notes() {
    use egui::{Event, Key, Modifiers};
    let mut rig = clipboard_rig();
    let count = |rig: &Rig| notes(rig).len();
    let cmd = Modifiers::COMMAND;
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd)]);
    native(&mut rig, vec![Event::Paste(crate::CLIPBOARD_TEXT.into()), released(Key::V, cmd)]);
    assert_eq!(count(&rig), 4, "the copied notes were pasted");
    // The letting go of a key alone is no paste: X pressed before Ctrl, let go with Ctrl held.
    native(&mut rig, vec![released(Key::V, cmd), released(Key::X, cmd)]);
    assert_eq!(count(&rig), 4, "a key let go of stands for nothing");
    native(&mut rig, vec![Event::Cut, released(Key::X, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(count(&rig), 2, "the pasted notes, selected, were cut");
    assert_eq!(rig.h.ctx.input(|i| i.modifiers), Modifiers::NONE);
}

/// A paste into the piano roll lands at the bar at the left edge of its grid: scrolled to bar 3,
/// on its first tick or partway in, notes copied from 0 and 48 come back selected at 768 and 816.
/// With the grid minimised or under a maximised playlist they keep their places; a save keeps
/// them all.
#[test]
fn a_paste_lands_at_the_first_visible_bar() {
    use egui::{Event, Key, Modifiers};
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view };
    session.view.layout = loopcraft_engine::views::Layout::Windows;
    session.view.floating.playlist = false;
    session.execute("note.add", &json!({"start": 0, "len": 24, "key": 60})).unwrap();
    session.execute("note.add", &json!({"start": 48, "len": 24, "key": 64})).unwrap();
    let mut rig = Rig::windows(session, PACE, |app| app);
    let cmd = Modifiers::COMMAND;
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    let selected = |rig: &Rig| {
        let project = &rig.app().session.project;
        let notes = &project.patterns[0].notes[&project.channels[0].id];
        rig.app().piano.selected.iter().map(|&i| notes[i].start).collect::<Vec<u32>>()
    };
    for scroll in [768.0, 800.0] {
        rig.h.state_mut().piano.scroll = scroll;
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
    rig.click("panel.pianoRoll.minimize");
    assert!(rig.app().session.view.frames.piano_roll.minimised);
    assert_eq!(paste(&mut rig), [0, 48], "a minimised grid places nothing");
    rig.h.state_mut().show_window(crate::Panel::PianoRoll);
    rig.frames(3);
    assert!(!rig.app().session.view.frames.piano_roll.minimised);
    assert_eq!(paste(&mut rig), [768, 816], "the restored grid places the paste again");
    // Leave part of the floating grid below the viewport, where no window can cover it.
    let view = &mut rig.h.state_mut().session.view;
    view.floating.piano_roll = true;
    view.frames.piano_roll.rect = Some([20.0, 585.0, 900.0, 520.0]);
    rig.frames(3);
    let grid = rig.rect("piano.grid");
    let bottom = rig.h.ctx.content_rect().bottom();
    assert!(grid.top() < bottom && bottom < grid.bottom());
    rig.h.state_mut().show_window(crate::Panel::Playlist);
    rig.frames(3);
    assert_eq!(paste(&mut rig), [0, 48], "a grid under the maximised playlist places nothing");
    rig.h.state_mut().show_window(crate::Panel::PianoRoll);
    rig.frames(3);
    assert_eq!(paste(&mut rig), [768, 816], "the grid brought to the front places the paste again");
    // Float the playlist over the left of the grid, covering bar 3 but only part of bar 4.
    let view = &mut rig.h.state_mut().session.view;
    view.floating.playlist = true;
    view.frames.playlist.rect = Some([0.0, 0.0, 580.0, 900.0]);
    rig.h.state_mut().show_window(crate::Panel::Playlist);
    rig.frames(3);
    assert_eq!(paste(&mut rig), [1152, 1200], "a partially exposed bar is the first visible bar");

    let menu_paste = |rig: &mut Rig| {
        rig.click("menu.edit");
        rig.click("menu.edit.paste");
        selected(rig)
    };
    let bar4_offset = (1152.0 - rig.app().piano.scroll) * rig.app().piano.px_per_tick;
    let bar4 = grid.left() + bar4_offset;
    let width = bar4 - rig.rect("panel.playlist.titlebar").left() - 2.0;
    rig.h.state_mut().session.view.frames.playlist.rect = Some([0.0, 0.0, width, 900.0]);
    rig.frames(3);
    let area = rig.h.ctx.memory(|m| m.area_rect(crate::Panel::Playlist.layer().id)).unwrap();
    assert!(rig.rect("panel.playlist.titlebar").right() < bar4 && bar4 < area.right());
    assert_eq!(menu_paste(&mut rig), [768, 816], "the resize margin leaves the end of bar 3 visible");

    // Place the short grid inside the editor's vertical span, with bar 4 crossing its right edge.
    let target = crate::PluginTarget::Channel(rig.app().session.project.channels[0].id);
    rig.h.state_mut().session.view.playlist = false;
    rig.h.state_mut().open_plugin(target);
    rig.frames(3);
    let editor = rig.h.ctx.memory(|m| m.area_rect(crate::plugin::window_id(target))).unwrap();
    rig.h.state_mut().piano.px_per_tick = 0.5;
    let bar4_offset = (1152.0 - rig.app().piano.scroll) * rig.app().piano.px_per_tick;
    let x = 20.0 + editor.right() - bar4_offset - 10.0 - grid.left();
    let y = 585.0 + editor.top() + 10.0 - grid.top();
    rig.h.state_mut().session.view.frames.piano_roll.rect = Some([x, y, 900.0, 220.0]);
    rig.frames(3);
    let grid = rig.rect("piano.grid");
    assert!(editor.contains(grid.left_top()) && editor.contains(grid.left_bottom()));
    assert!(grid.left() + bar4_offset < editor.right() && editor.right() < grid.right());
    assert_eq!(menu_paste(&mut rig), [1152, 1200], "the plugin editor covers bar 3");

    // When only the title bar fits on screen, raising the piano roll exposes no grid.
    rig.h.state_mut().session.view.frames.piano_roll.rect = Some([20.0, 900.0, 900.0, 520.0]);
    rig.h.state_mut().show_window(crate::Panel::PianoRoll);
    rig.frames(3);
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

/// With an image and no text on the system clipboard (another app copied one), Ctrl+V (Cmd)
/// comes as a paste of the image: it pastes the copied notes, once a press, whether the key or
/// Ctrl is let go of first.
#[test]
fn a_paste_with_an_image_on_the_clipboard_pastes_the_notes() {
    use egui::{Event, Key, Modifiers};
    let mut rig = clipboard_rig();
    let cmd = Modifiers::COMMAND;
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    let image = || Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([2, 2], egui::Color32::WHITE)));
    native(&mut rig, vec![Event::ModifiersChanged(cmd), image(), released(Key::V, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!(notes(&rig).len(), 4, "V let go of first: one set of notes was pasted");
    native(&mut rig, vec![Event::ModifiersChanged(cmd), image(), Event::ModifiersChanged(Modifiers::NONE), released(Key::V, Modifiers::NONE)]);
    assert_eq!(notes(&rig).len(), 6, "Ctrl let go of first: one set of notes was pasted");
}

/// A paste a text field took is the field's: one that comes with the click into a field reaches
/// it, and one a focused field takes before Enter closes it adds no notes.
#[test]
fn a_paste_a_text_field_takes_is_not_the_pattern_s() {
    use egui::{Event, Key, Modifiers};
    let mut rig = clipboard_rig();
    let count = |rig: &Rig| notes(rig).len();
    let cmd = Modifiers::COMMAND;
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd), Event::ModifiersChanged(Modifiers::NONE)]);

    // The click into an unfocused field and the paste come in one batch.
    rig.h.state_mut().ask("Rename pattern", "", "pattern.set", json!({"pattern": 0}));
    rig.frames(3);
    if let Some(field) = rig.h.ctx.memory(|m| m.focused()) {
        rig.h.ctx.memory_mut(|m| m.surrender_focus(field));
    }
    rig.frames(2);
    assert!(!rig.h.ctx.text_edit_focused(), "the field has let go of the keyboard");
    let at = rig.rect("prompt.text").center();
    native(
        &mut rig,
        vec![
            Event::PointerMoved(at),
            Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
            Event::ModifiersChanged(cmd),
            Event::Paste("Verse".into()),
            released(Key::V, cmd),
            Event::ModifiersChanged(Modifiers::NONE),
        ],
    );
    assert_eq!((count(&rig), rig.app().prompt.as_ref().map(|p| p.text.as_str())), (2, Some("Verse")));

    // The focused field takes the paste, and Enter closes it, in one batch.
    native(
        &mut rig,
        vec![
            Event::ModifiersChanged(cmd),
            Event::Paste("Chorus".into()),
            released(Key::V, cmd),
            Event::ModifiersChanged(Modifiers::NONE),
            Event::Key { key: Key::Enter, physical_key: Some(Key::Enter), pressed: true, repeat: false, modifiers: Modifiers::NONE },
            Event::Key { key: Key::Enter, physical_key: Some(Key::Enter), pressed: false, repeat: false, modifiers: Modifiers::NONE },
        ],
    );
    let project = &rig.app().session.project;
    assert!(rig.app().prompt.is_none() && project.patterns[0].name.contains("Chorus"), "{}", project.patterns[0].name);
    assert_eq!(count(&rig), 2, "no notes were pasted into the pattern");
}

/// Which keys a copy, cut or paste stands for: each with what was held when it came, Shift and
/// all with Ctrl (Cmd), plain Ctrl without (Shift+Insert on Windows is a paste, not the
/// playlist's Ctrl+Shift+V); none for one whose press came too (a browser sends both).
#[test]
fn clipboard_events_stand_for_their_keys() {
    use egui::{Event, Key, Modifiers};
    let (cmd, shift) = (Modifiers::COMMAND, Modifiers::SHIFT);
    let keys = |events: Vec<Event>, held: Modifiers| -> Vec<(Key, Modifiers)> {
        let keys = crate::clipboard_keys(&events, held);
        keys.iter()
            .filter_map(|e| match e {
                Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            })
            .collect()
    };
    let paste = || Event::Paste("x".into());
    // Shift pressed after the paste, or let go of before it, in the same batch.
    assert_eq!(keys(vec![Event::ModifiersChanged(cmd), paste(), Event::ModifiersChanged(cmd | shift)], Modifiers::NONE), [(Key::V, cmd)]);
    assert_eq!(keys(vec![Event::ModifiersChanged(cmd | shift), paste(), Event::ModifiersChanged(cmd)], Modifiers::NONE), [(Key::V, cmd | shift)]);
    // Held from the frame before: no change among the events.
    assert_eq!(keys(vec![paste()], cmd | shift), [(Key::V, cmd | shift)]);
    assert_eq!(keys(vec![Event::ModifiersChanged(shift), paste()], Modifiers::NONE), [(Key::V, cmd)]);
    assert_eq!(keys(vec![Event::Cut], shift), [(Key::X, cmd)]);
    // A paste with an image and no text on the system clipboard is a paste all the same.
    let image = Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::WHITE)));
    assert_eq!(keys(vec![Event::ModifiersChanged(cmd), image], Modifiers::NONE), [(Key::V, cmd)]);
    // A browser's paste comes with its press, which the shortcuts already see.
    let press = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: cmd };
    assert!(keys(vec![press, paste()], cmd).is_empty());
    assert!(keys(vec![released(Key::V, cmd), Event::Text("c".into())], cmd).is_empty());
}

/// The keys go in with the batch and leave what the user holds as it is: Ctrl+Shift held, V
/// tapped twice with a frame between and no change of modifiers, is Ctrl+Shift+V both times.
#[test]
fn the_keys_leave_the_held_modifiers_alone() {
    use egui::{Event, Key, Modifiers};
    let mut rig = clipboard_rig();
    let held = Modifiers::COMMAND | Modifiers::SHIFT;
    native(&mut rig, vec![Event::ModifiersChanged(held), Event::Paste("x".into()), released(Key::V, held)]);
    assert_eq!(rig.h.ctx.input(|i| i.modifiers), held, "still held after the keys");
    let ctx = rig.h.ctx.clone();
    let mut batch = vec![Event::Paste("x".into())];
    rig.h.state_mut().clipboard_input(&ctx, &mut batch);
    let modifiers: Vec<Modifiers> =
        batch.iter().filter_map(|e| if let Event::Key { pressed: true, modifiers, .. } = e { Some(*modifiers) } else { None }).collect();
    assert_eq!(modifiers, [held]);
}

/// The keys go to the editor the pointer was over when the gesture came: a cut over the
/// playlist cuts its selected clip and leaves the piano roll's notes alone, whether the pointer
/// came onto the playlist in the same batch, a button was let go of first, or it moves away in
/// the same batch or the next, also where the key comes with the cut (a browser sends both).
#[test]
fn a_cut_goes_to_the_editor_it_came_over() {
    use egui::{Event, Key, Modifiers, PointerButton};
    let cmd = Modifiers::COMMAND;
    let cut = || [Event::ModifiersChanged(cmd), Event::Cut, released(Key::X, cmd)];
    for case in ["moved away after", "moved away next", "came onto it", "let go first", "let go before it came onto it", "browser", "browser came onto it"] {
        let (mut rig, over, piano) = clip_and_notes();
        let notes = rig.app().session.project.patterns[0].notes.clone();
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
        let project = &rig.app().session.project;
        assert!(project.clips.is_empty(), "{case}: the selected clip was cut");
        assert_eq!(project.patterns[0].notes, notes, "{case}: the notes stay");
    }
}

/// Gestures in one batch with nothing between them are each one: two pastes paste the
/// copied notes twice, whether the window system lost the presses or sent them too (a browser).
#[test]
fn two_pastes_in_a_batch_paste_twice() {
    use egui::{Event, Key, Modifiers};
    let cmd = Modifiers::COMMAND;
    for browser in [false, true] {
        let mut rig = clipboard_rig();
        native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
        let press = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: cmd };
        let paste = || {
            let mut gesture = if browser { vec![press.clone()] } else { vec![] };
            gesture.extend([Event::Paste(crate::CLIPBOARD_TEXT.into()), released(Key::V, cmd)]);
            gesture
        };
        let mut batch = vec![Event::ModifiersChanged(cmd)];
        batch.extend(paste());
        batch.extend(paste());
        batch.push(Event::ModifiersChanged(Modifiers::NONE));
        native(&mut rig, batch);
        assert_eq!(notes(&rig).len(), 6, "browser {browser}: two sets of notes were pasted");
    }
}

/// A cut and a paste in one batch over the audio editor are both done, in that order: the
/// selection goes, and comes back at the cursor.
#[test]
fn a_cut_and_a_paste_in_a_batch_both_edit_the_audio() {
    use egui::{Event, Key, Modifiers};
    let mut session = bare();
    session.view.browser = false;
    session.jobs.sliced = true;
    let wave = (0..8000).map(|i| (i as f32 * 0.02).sin() * 0.5).collect::<Vec<f32>>();
    session.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![wave.clone(), wave] });
    let mut rig = Rig::windows(session, PACE, |app| app);
    let added = rig.h.state_mut().exec("channel.add", json!({"kind": "sampler", "name": "Pad", "sample": "pad.wav"})).unwrap();
    rig.h.state_mut().exec("audio.edit", json!({"channel": added["channel"]})).unwrap();
    rig.frames(3);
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
/// it: the rig, and the middles of the clip and of the piano roll's grid.
fn clip_and_notes() -> (Rig, egui::Pos2, egui::Pos2) {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: true, piano_roll: true, ..session.view };
    session.view.floating.piano_roll = true;
    let mut rig = Rig::windows(session, PACE, |app| app);
    rig.run("channel.step", json!({"channel": 0, "step": 0}));
    rig.run("note.add", json!({"start": 0, "len": 48, "key": 60}));
    // (Right of the piano roll's window, which floats over the start of the song.)
    rig.run("playlist.addClip", json!({"start": 15 * 384}));
    rig.h.state_mut().playlist.selected = vec![0];
    rig.frames(2);
    let (over, piano) = (rig.rect("playlist.clip0").center(), rig.rect("piano.grid").center());
    (rig, over, piano)
}

/// Ctrl+Shift+V (Cmd) comes from the window system as its key, not as a paste: it too goes to
/// the editor the pointer came over in its batch, the playlist, and pastes no notes there.
#[test]
fn a_shifted_paste_goes_to_the_editor_it_came_over() {
    use egui::{Event, Key, Modifiers};
    let (mut rig, over, piano) = clip_and_notes();
    rig.run("edit.copy", json!({}));
    rig.run("playlist.copyTime", json!({"start": 15 * 384, "end": 16 * 384}));
    let notes = rig.app().session.project.patterns[0].notes.clone();
    native(&mut rig, vec![Event::PointerMoved(piano)]);
    let held = Modifiers::COMMAND | Modifiers::SHIFT;
    let stroke = |pressed| Event::Key { key: Key::V, physical_key: Some(Key::V), pressed, repeat: false, modifiers: held };
    native(&mut rig, vec![Event::PointerMoved(over), Event::ModifiersChanged(held), stroke(true), stroke(false), Event::ModifiersChanged(Modifiers::NONE)]);
    let project = &rig.app().session.project;
    let pastes: Vec<&str> = rig.app().session.history().0.into_iter().filter(|done| done.starts_with("Paste")).collect();
    assert_eq!(pastes, ["Paste time"], "the copied time was pasted, once, and nothing else");
    // Pasted at the playhead, the time moves the clip that was there a bar later.
    assert!(project.clips.iter().any(|c| c.start == 16 * 384), "{:?}", project.clips.iter().map(|c| c.start).collect::<Vec<_>>());
    assert_eq!(project.patterns[0].notes, notes, "no notes were pasted");
}

/// Ctrl+Shift+V (its key) and then Ctrl+V (a paste) in one batch, V let go of between them, are
/// two pastes: each is done, by the editor the pointer was over at it.
#[test]
fn a_shifted_paste_and_a_paste_in_a_batch_are_two() {
    use egui::{Event, Key, Modifiers};
    for moved in [false, true] {
        let (mut rig, over, piano) = clip_and_notes();
        rig.run("playlist.copyTime", json!({"start": 15 * 384, "end": 16 * 384}));
        rig.run("edit.copy", json!({}));
        let before = notes(&rig).len();
        native(&mut rig, vec![Event::PointerMoved(over)]);
        let (cmd, held) = (Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT);
        let press = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: held };
        let mut batch = vec![Event::ModifiersChanged(held), press, released(Key::V, held), Event::ModifiersChanged(cmd)];
        if moved {
            batch.push(Event::PointerMoved(piano));
        }
        batch.extend([Event::Paste(crate::CLIPBOARD_TEXT.into()), released(Key::V, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
        native(&mut rig, batch);
        let (clips, pasted) = (rig.app().session.project.clips.len(), notes(&rig).len() - before);
        let pastes: Vec<&str> = rig.app().session.history().0.into_iter().filter(|done| done.starts_with("Paste")).collect();
        // Over the playlist the paste puts the copied clip at the playhead; over the piano roll, the notes.
        let (want, then) = if moved { ((2, before), "Paste") } else { ((3, 0), "Paste clips") };
        assert_eq!(((clips, pasted), pastes), (want, vec!["Paste time", then]), "moved {moved}");
    }
}

/// Two cuts in one batch with the pointer moved between them go each to the editor it came
/// over: the clip and the notes are both cut, whichever comes first, and whether the window
/// system lost the presses or sent them too (a browser).
#[test]
fn two_cuts_in_a_batch_go_each_to_its_own_editor() {
    use egui::{Event, Key, Modifiers};
    let cmd = Modifiers::COMMAND;
    for (first, browser) in [("clip", false), ("notes", false), ("clip", true), ("notes", true)] {
        let case = format!("{first} first{}", if browser { ", browser" } else { "" });
        let (mut rig, over, piano) = clip_and_notes();
        assert!(!rig.app().session.project.patterns[0].notes.is_empty());
        let (from, to) = if first == "clip" { (over, piano) } else { (piano, over) };
        native(&mut rig, vec![Event::PointerMoved(from)]);
        let press = Event::Key { key: Key::X, physical_key: Some(Key::X), pressed: true, repeat: false, modifiers: cmd };
        let cut = || if browser { vec![press.clone(), Event::Cut, released(Key::X, cmd)] } else { vec![Event::Cut, released(Key::X, cmd)] };
        let mut batch = vec![Event::ModifiersChanged(cmd)];
        batch.extend(cut());
        batch.push(Event::PointerMoved(to));
        batch.extend(cut());
        batch.push(Event::ModifiersChanged(Modifiers::NONE));
        native(&mut rig, batch);
        let project = &rig.app().session.project;
        assert!(project.clips.is_empty(), "{case}: the selected clip was cut");
        assert!(project.patterns[0].notes.is_empty(), "{case}: the notes were cut");
    }
}

/// In a text field Ctrl/Cmd+X is the field's, even where its key comes with the cut (a browser
/// sends both): the selected text goes, the pattern's notes stay, and the system clipboard gets
/// the field's text, not ours.
#[test]
fn a_cut_in_a_text_field_is_the_field_s() {
    use egui::{Event, Key, Modifiers};
    let mut rig = clipboard_rig();
    let cmd = Modifiers::COMMAND;
    rig.h.state_mut().ask("Rename pattern", "Verse", "pattern.set", json!({"pattern": 0}));
    rig.frames(3);
    assert!(rig.h.ctx.text_edit_focused());
    let press = Event::Key { key: Key::X, physical_key: Some(Key::X), pressed: true, repeat: false, modifiers: cmd };
    rig.h.input_mut().events.extend([Event::ModifiersChanged(cmd), press, Event::Cut]);
    rig.frames(1);
    let copied: Vec<String> = rig
        .h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| if let egui::OutputCommand::CopyText(text) = c { Some(text.clone()) } else { None })
        .collect();
    native(&mut rig, vec![released(Key::X, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    assert_eq!((notes(&rig).len(), rig.app().prompt.as_ref().map(|p| p.text.as_str())), (2, Some("")));
    assert_eq!(copied, ["Verse"]);
}

/// A Rename… field that opens as the mouse button comes up takes a paste that comes with the
/// release; no notes are pasted into the pattern.
#[test]
fn a_paste_with_the_release_that_opens_a_field_goes_to_it() {
    use egui::{Event, Key, Modifiers, PointerButton};
    let mut rig = clipboard_rig();
    let count = |rig: &Rig| notes(rig).len();
    let cmd = Modifiers::COMMAND;
    native(&mut rig, vec![Event::ModifiersChanged(cmd), Event::Copy, released(Key::C, cmd), Event::ModifiersChanged(Modifiers::NONE)]);
    rig.click("pattern.picker");
    let line = rig.rect("pattern.picker.0").center();
    rig.click_at(line, json!({"button": "secondary"}));
    let rename = rig.rect("pattern.picker.menu.rename").center();
    let button = |pressed| Event::PointerButton { pos: rename, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // Pressed in one frame; let go of, with the paste, in the next.
    rig.h.input_mut().events.extend([Event::PointerMoved(rename), button(true)]);
    rig.frames(1);
    native(
        &mut rig,
        vec![button(false), Event::ModifiersChanged(cmd), Event::Paste("Hook".into()), released(Key::V, cmd), Event::ModifiersChanged(Modifiers::NONE)],
    );
    assert_eq!((count(&rig), rig.app().prompt.as_ref().map(|p| p.text.as_str())), (2, Some("Hook")));
}

/// Only a copy or cut that took something leaves text on the system clipboard: one of an empty
/// pattern leaves what another app put there.
#[test]
fn only_a_copy_that_took_something_leaves_text_on_the_clipboard() {
    let mut session = bare();
    session.view = loopcraft_engine::View { channel_rack: false, mixer: false, playlist: false, piano_roll: true, ..session.view };
    let mut rig = Rig::windows(session, PACE, |app| app);
    let marked = |rig: &mut Rig, command: &str| {
        rig.h.state_mut().invoke(command);
        let copied = rig.app().copied;
        rig.frames(1);
        copied
    };
    assert!(!marked(&mut rig, "edit.copy") && !marked(&mut rig, "edit.cut"), "an empty pattern copies nothing");
    rig.run("note.add", json!({"start": 0, "len": 48, "key": 60}));
    assert!(marked(&mut rig, "edit.copy"), "Edit ▸ Copy took a note");
    assert!(!rig.app().copied, "the frame put the text there and is done");
}
