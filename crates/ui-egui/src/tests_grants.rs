//! What an agent held to file grants can do by clicks and keys, through the wrapper the MCP bridge
//! puts around it ([`Scoped`]).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::channel;

use craft::automation::screenshot::{CaptureGeometry, Finished};
use craft::host::{Files as _, Picked, ScriptedFiles};
use craft::ui::runtime::windows::WindowHost;
use craft_mcp::roots::{Roots, display_path};
use egui_kittest::kittest::Queryable as _;
use loopcraft_automation::Backend;
use loopcraft_automation::access::Scoped;
use loopcraft_engine::{Session, autosave, jobs};
use serde_json::{Value, json};

use crate::rig::{Rig, sandbox};

/// The running app, as the bridge reaches it.
struct App(Rc<RefCell<Rig>>);

impl Backend for App {
    fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let reply = self.0.borrow_mut().request(method, params.clone());
        if reply["ok"] == true { Ok(reply["result"].clone()) } else { Err(reply["error"].to_string()) }
    }
}

/// The app, and an agent that may read and write only in `folder`.
fn agent(session: Session, folder: &Path) -> (Rc<RefCell<Rig>>, Scoped) {
    agent_within(session, folder, folder)
}

/// The app, and an agent that may read in one folder and write in another.
fn agent_within(session: Session, read: &Path, write: &Path) -> (Rc<RefCell<Rig>>, Scoped) {
    let rig = Rc::new(RefCell::new(Rig::hosted(session, 1.0 / 60.0, |app| app.with_recovery())));
    let (read, write) = ([read.to_path_buf()], [write.to_path_buf()]);
    let roots = Roots::required(&read, &write).unwrap();
    let agent = Scoped::new(Box::new(App(rig.clone())), roots, &read, &write).unwrap();
    (rig, agent)
}

/// Every file in `dir` with what is in it.
fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let paths = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
    let mut files: Vec<_> = paths.flat_map(|path| if path.is_dir() { contents(&path) } else { vec![(path.clone(), std::fs::read(path).unwrap())] }).collect();
    files.sort();
    files
}

/// A sampler, saved to `song` and changed since; with an edit of its sample not applied, if `edited`.
fn changed(song: &Path, edited: bool) -> Session {
    let mut session = Session::default();
    session.view.browser = false;
    session.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] });
    let channel = session.execute("channel.add", &json!({"kind": "sampler", "sample": "pad.wav"})).unwrap()["channel"].clone();
    session.execute("file.save", &json!({"path": song})).unwrap();
    session.execute("transport.tempo", &json!({"bpm": 133})).unwrap();
    if edited {
        session.execute("audio.edit", &json!({"channel": channel})).unwrap();
        session.execute("audio.op", &json!({"op": "reverse"})).unwrap();
        assert!(session.editor_pending());
    }
    session
}

fn execute(agent: &mut Scoped, command: &str, params: Value) {
    agent.call("engine.execute", &json!({"command": command, "params": params})).unwrap();
}

/// Presses the control keyed `id` where it is on screen.
fn press_at(agent: &mut Scoped, id: &str) {
    let widgets = agent.call("ui.widgets", &json!({"prefix": id})).unwrap();
    let place = |side: &str, size: &str| widgets[0][side].as_f64().unwrap() + widgets[0][size].as_f64().unwrap() / 2.0;
    agent.call("ui.click", &json!({"x": place("x", "w"), "y": place("y", "h")})).unwrap();
}

#[test]
fn a_project_outside_the_write_root_is_not_saved_by_clicks_or_keys() {
    type Way = (&'static str, fn(&mut Scoped));
    let ask = |agent: &mut Scoped| execute(agent, "file.exit", json!({}));
    let ways: [Way; 6] = [
        ("Save, by its id", |agent| _ = agent.call("ui.click", &json!({"id": "confirm.save"})).unwrap()),
        ("Save, by its place", |agent| press_at(agent, "confirm.save")),
        ("Enter", |agent| _ = agent.call("ui.key", &json!({"key": "Enter"})).unwrap()),
        ("Save, held and let go", |agent| {
            agent.call("ui.click", &json!({"id": "confirm.save", "hold": true})).unwrap();
            agent.call("ui.release", &json!({"button": "left"})).unwrap();
        }),
        ("Ctrl+S, with no question", |agent| {
            agent.call("ui.key", &json!({"key": "Escape"})).unwrap();
            agent.call("ui.key", &json!({"key": "S", "ctrl": true})).unwrap();
        }),
        // The press is all there is to play, and what it runs comes after that.
        ("Ctrl+S, held down", |agent| {
            agent.call("ui.key", &json!({"key": "Escape"})).unwrap();
            agent.call("ui.key", &json!({"key": "S", "ctrl": true, "hold": true})).unwrap();
        }),
    ];
    for (way, save) in ways {
        for edited in [false, true] {
            for granted in [false, true] {
                let case = format!("{way}, edited: {edited}, granted: {granted}");
                let dir = sandbox("grants-save");
                let (inside, outside) = (dir.join("inside"), dir.join("outside"));
                std::fs::create_dir_all(&inside).unwrap();
                std::fs::create_dir_all(&outside).unwrap();
                let folder = if granted { &inside } else { &outside };
                let (rig, mut agent) = agent(changed(&folder.join("song.loopproj"), edited), &inside);
                let before = contents(folder);
                ask(&mut agent);
                assert!(rig.borrow().has("confirm.save"), "{case}");
                save(&mut agent);
                let mut rig = rig.borrow_mut();
                assert_eq!(contents(folder) == before, !granted, "{case}: {}", rig.app().status);
                assert_eq!(rig.app().session.dirty, !granted, "{case}");
                if !granted {
                    assert!(rig.app().status.contains("outside the write root"), "{case}: {}", rig.app().status);
                    assert_eq!(rig.app().session.editor_pending(), edited, "{case}: the edits stay in the editor");
                    // The user can.
                    rig.run("file.exit", json!({}));
                    rig.click("confirm.save");
                    assert!(!rig.app().session.dirty && contents(folder) != before, "{case}: {}", rig.app().status);
                }
                drop(rig);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }
}

/// The audio editor writes a sample as it is heard with its edits.
#[test]
fn edited_audio_is_not_written_outside_the_write_root_by_keys() {
    for granted in [false, true] {
        let dir = sandbox("grants-clip");
        let (inside, outside) = (dir.join("inside"), dir.join("outside"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let folder = if granted { &inside } else { &outside };
        let (rig, mut agent) = agent(changed(&folder.join("song.loopproj"), true), &inside);
        let before = contents(folder);
        execute(&mut agent, "options.shortcut", json!({"command": "audio.toPlaylist", "shortcut": "Ctrl+Alt+K"}));
        agent.call("ui.key", &json!({"key": "K", "ctrl": true, "alt": true})).unwrap();
        assert_eq!(contents(folder) == before, !granted, "granted: {granted}: {}", rig.borrow().app().status);
        assert_eq!(rig.borrow().app().status.contains("outside the write root"), !granted, "{}", rig.borrow().app().status);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The chooser of a project never saved can have an answer waiting for it.
#[test]
fn a_file_chosen_outside_the_write_root_is_not_written_for_an_agent() {
    let dir = sandbox("grants-chooser");
    let (inside, song) = (dir.join("inside"), dir.join("song.loopproj"));
    std::fs::create_dir_all(&inside).unwrap();
    let mut session = Session::default();
    session.execute("transport.tempo", &json!({"bpm": 133})).unwrap();
    let (rig, mut agent) = agent(session, &inside);
    for file in [song.clone(), inside.join("song.loopproj")] {
        rig.borrow_mut().send("ui.pick", json!({"save": file}));
        execute(&mut agent, "file.exit", json!({}));
        agent.call("ui.click", &json!({"id": "confirm.save"})).unwrap();
        assert_eq!(file.exists(), file != song, "{}", rig.borrow().app().status);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The user, or whoever answers, takes longer than the click that brought the chooser up.
#[test]
fn a_chooser_that_is_answered_late_is_held_to_the_write_root_it_was_opened_under() {
    let export = |agent: &mut Scoped| {
        agent.call("ui.key", &json!({"key": "R", "ctrl": true})).unwrap();
        agent.call("ui.click", &json!({"id": "export.go"})).unwrap();
    };
    let save = |agent: &mut Scoped| _ = agent.call("ui.key", &json!({"key": "S", "ctrl": true})).unwrap();
    let ways: [(&str, &str, &dyn Fn(&mut Scoped)); 2] = [("Save", "song.loopproj", &save), ("Export", "song.wav", &export)];
    for (way, name, ask) in ways {
        for by_agent in [true, false] {
            for granted in [true, false] {
                let case = format!("{way}, by the agent: {by_agent}, granted: {granted}");
                let dir = sandbox("grants-late");
                let inside = dir.join("inside");
                std::fs::create_dir_all(&inside).unwrap();
                let mut session = Session::default();
                session.execute("note.add", &json!({"key": 60, "start": 0})).unwrap();
                let (rig, mut agent) = agent(session, &inside);
                let files = Arc::new(ScriptedFiles::held());
                rig.borrow_mut().h.state_mut().attach_files(files.clone());
                if by_agent {
                    ask(&mut agent);
                } else {
                    let folder = [dir.clone()];
                    ask(&mut Scoped::new(Box::new(App(rig.clone())), Roots::required(&folder, &folder).unwrap(), &folder, &folder).unwrap());
                }
                let mut rig = rig.borrow_mut();
                rig.frames(20);
                assert!(files.pending_pick().is_some() && rig.app().session.grants().is_none(), "{case}: {}", rig.app().status);
                let file = if granted { inside.join(name) } else { dir.join(name) };
                let before = contents(&dir);
                files.answer_next(Picked::Saved { path: file.clone(), file_type: Some(0) }).unwrap();
                rig.frames(5);
                while !rig.app().session.jobs().is_empty() {
                    rig.frames(1);
                }
                rig.frames(5);
                let written = granted || !by_agent;
                assert_eq!(file.exists(), written, "{case}: {}", rig.app().status);
                assert_eq!(contents(&dir) != before, written, "{case}");
                assert_eq!(rig.app().status.contains("outside the write root"), !written, "{case}: {}", rig.app().status);
                assert!(rig.app().session.grants().is_none(), "{case}");
                drop(rig);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }
}

#[test]
fn only_the_user_chooses_the_backup_folder() {
    let dir = sandbox("grants-backups");
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let (rig, mut agent) = agent(Session::default(), &inside);
    let files = Arc::new(ScriptedFiles::held());
    rig.borrow_mut().h.state_mut().attach_files(files.clone());
    execute(&mut agent, "options.files", json!({"open": true}));
    for (folder, by_agent, set) in [(&outside, true, None), (&inside, true, None), (&outside, false, Some(&outside))] {
        if by_agent {
            agent.call("ui.click", &json!({"id": "files.backup.browse"})).unwrap();
        } else {
            rig.borrow_mut().click("files.backup.browse");
        }
        rig.borrow_mut().frames(20);
        files.answer_next(Picked::Paths(vec![folder.clone()])).unwrap();
        rig.borrow_mut().frames(5);
        let expected = set.map_or(String::new(), |folder| folder.to_str().unwrap().to_owned());
        assert_eq!(rig.borrow().app().session.prefs().workspace.backup_folder, expected, "{}", rig.borrow().app().status);
    }
    // The window lists what is there for the user alone.
    std::fs::write(outside.join("song 2023-11-14 22-16-20.loopproj"), "").unwrap();
    for held in [true, false] {
        let grants = held.then(|| Roots::new(std::slice::from_ref(&inside), &[]).unwrap());
        rig.borrow_mut().h.state_mut().session.hold_to(grants);
        rig.borrow_mut().frames(80);
        assert_eq!(rig.borrow().has("files.backup0"), !held);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Loaded from the menu of an instrument: a preset is a file in the user's data folder, and plays others.
#[test]
fn a_preset_of_the_users_is_loaded_by_clicks_only_from_the_read_root() {
    for (data, sample, loads) in [("inside", "inside", true), ("inside", "outside", false), ("outside", "inside", false)] {
        let case = format!("data folder {data}, sample {sample}");
        let dir = sandbox("grants-presets");
        let inside = dir.join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(dir.join("outside")).unwrap();
        autosave::set_data_dir(dir.join(data).join("data"));
        let sample = dir.join(sample).join("pad.wav");
        let pad = loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] };
        std::fs::write(&sample, loopcraft_audiofile::encode_wav(&pad, loopcraft_audiofile::WavFormat::Pcm24)).unwrap();
        let mut user = Session::default();
        user.execute("channel.add", &json!({"kind": "sampler", "sample": sample})).unwrap();
        user.execute("preset.save", &json!({"name": "Mine"})).unwrap();
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("channel.add", &json!({"kind": "sampler"})).unwrap();
        let (row, id) = (session.channel, session.project.channels[session.channel].id);
        let (rig, mut agent) = agent(session, &inside);
        let menu = format!("plugin.Channel({row}).presets");
        let played =
            || (rig.borrow().app().session.project.channels[row].plugin.sample.clone(), rig.borrow().app().session.sample(sample.to_str().unwrap()).is_some());
        for by_agent in [true, false] {
            rig.borrow_mut().h.state_mut().open_plugin(crate::PluginTarget::Channel(id));
            rig.borrow_mut().frames(3);
            for item in ["", ".menu.own0", ".menu.own0.load"] {
                let item = format!("{menu}{item}");
                if by_agent {
                    // (One it may not read is not listed.)
                    assert_eq!(agent.call("ui.click", &json!({"id": item})).is_ok(), data == "inside" || item == menu, "{case}: {item}");
                } else {
                    rig.borrow_mut().click(&item);
                }
            }
            rig.borrow_mut().frames(20);
            rig.borrow_mut().key("Escape");
            let expected = if loads || !by_agent { (sample.to_str().unwrap().to_owned(), true) } else { Default::default() };
            assert_eq!(played(), expected, "{case}, by the agent: {by_agent}: {}", rig.borrow().app().status);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The browser shows an agent's search in the agent's folders alone, and what the user had open and
/// found is there again after it.
#[test]
fn the_browser_is_as_the_user_left_it_after_an_agent_rereads_it() {
    let dir = sandbox("grants-browser");
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for folder in [&inside, &outside] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("kick.wav"), "").unwrap();
    }
    let mut session = Session::default();
    session.execute("browser.addFolder", &json!({"path": outside})).unwrap();
    let (rig, mut agent) = agent(session, &inside);
    let kick = outside.join("kick.wav");
    let shown = |row: &str| rig.borrow().has(&format!("browser.{row}.{}", kick.display()));
    rig.borrow_mut().click("browser.tab.files");
    rig.borrow_mut().click(&format!("browser.dir.{}", outside.display()));
    assert!(shown("file"));
    for searching in [false, true] {
        if searching {
            rig.borrow_mut().click("browser.search");
            rig.borrow_mut().text("kick");
        }
        for item in ["browser.options", "browser.options.menu.reread"] {
            agent.call("ui.click", &json!({"id": item})).unwrap();
        }
        rig.borrow_mut().frames(3);
        assert!(shown(if searching { "found" } else { "file" }), "searching: {searching}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What an agent looks for is found in its folders alone, however it asks and also once its request is
/// over; what the user looks for after it, in all of them.
#[test]
fn a_search_stays_within_the_grants_it_was_asked_for_under() {
    let dir = sandbox("grants-search");
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    let mut session = Session::default();
    for folder in [&inside, &outside] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("kick.wav"), "").unwrap();
        session.execute("browser.addFolder", &json!({"path": folder})).unwrap();
    }
    let (rig, mut agent) = agent(session, &inside);
    let mut other = {
        let read = [outside.clone()];
        Scoped::new(Box::new(App(rig.clone())), Roots::required(&read, &read).unwrap(), &read, &read).unwrap()
    };
    let found = || [&inside, &outside].map(|folder| rig.borrow().has(&format!("browser.found.{}", folder.join("kick.wav").display())));
    let steps: [(&str, [bool; 2]); 7] = [
        ("command", [true, false]),
        ("other", [false, true]),
        ("user", [true, true]),
        ("typed", [true, false]),
        ("more", [true, true]),
        ("agent more", [true, false]),
        ("user", [true, true]),
    ];
    for (step, expected) in steps {
        match step {
            "command" => execute(&mut agent, "tools.browserFind", json!({"query": "kick"})),
            "other" => execute(&mut other, "tools.browserFind", json!({"query": "kick"})),
            "user" => drop(rig.borrow_mut().run("tools.browserFind", json!({"query": "kick"}))),
            "typed" => {
                agent.call("ui.click", &json!({"id": "browser.search"})).unwrap();
                agent.call("ui.key", &json!({"key": "A", "ctrl": true})).unwrap();
                agent.call("ui.text", &json!({"text": "kic"})).unwrap();
            }
            "more" => {
                rig.borrow_mut().click("browser.search");
                rig.borrow_mut().key("End");
                rig.borrow_mut().text("k");
            }
            _ => {
                agent.call("ui.click", &json!({"id": "browser.search"})).unwrap();
                agent.call("ui.key", &json!({"key": "End"})).unwrap();
                agent.call("ui.text", &json!({"text": ".wav"})).unwrap();
            }
        }
        for frames in [0, 40] {
            rig.borrow_mut().frames(frames);
            assert_eq!(found(), expected, "{step}, {frames} frames later");
        }
        // The search is made anew where the folders are read again.
        for item in ["browser.options", "browser.options.menu.reread"] {
            rig.borrow_mut().click(item);
        }
        rig.borrow_mut().frames(3);
        assert_eq!(found(), expected, "{step}, reread");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The menus, and the windows that stay open, list what the user keeps for whoever acted last: an
/// agent's click still shows once its request is over.
#[test]
fn lists_that_an_agent_opens_hold_only_what_it_may_read() {
    for data_is_inside in [true, false] {
        let dir = sandbox("grants-lists");
        let inside = dir.join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        let data = dir.join(if data_is_inside { "inside" } else { "outside" });
        autosave::set_data_dir(data.clone());
        let mut session = Session::default();
        for (command, params) in [
            ("channel.add", json!({"kind": "pluck"})),
            ("preset.save", json!({"name": "Mine"})),
            ("file.saveAsTemplate", json!({"name": "Mine"})),
            ("script.save", json!({"name": "Mine", "text": "transport.stop"})),
            ("options.files", json!({"open": true})),
        ] {
            session.execute(command, &params).unwrap();
        }
        let id = session.project.channels[session.channel].id;
        let presets = format!("plugin.Channel({}).presets", session.channel);
        std::fs::create_dir_all(data.join("backups")).unwrap();
        std::fs::write(data.join("backups/song 2023-11-14 22-16-20.loopproj"), "").unwrap();
        let (rig, mut agent) = agent(session, &inside);
        rig.borrow_mut().run("tools.browserFind", json!({"query": "pluck: mine"}));
        let (templates, scripts) = ("menu.file.sub.newFromTemplate", "menu.tools.sub.scripts");
        let lists = [
            (vec!["menu.file", templates], "menu.file.template.0".to_owned()),
            (vec!["menu.tools", scripts], "menu.scripts.run.Mine".to_owned()),
            (vec![presets.as_str()], format!("{presets}.menu.own0")),
        ];
        for by_agent in [true, false] {
            let case = format!("data folder inside: {data_is_inside}, by the agent: {by_agent}");
            for (clicks, row) in &lists {
                rig.borrow_mut().h.state_mut().open_plugin(crate::PluginTarget::Channel(id));
                rig.borrow_mut().frames(3);
                for id in clicks {
                    if by_agent {
                        agent.call("ui.click", &json!({"id": id})).unwrap();
                    } else {
                        rig.borrow_mut().click(id);
                    }
                }
                rig.borrow_mut().frames(5);
                // What the menu holds, and what stays on screen beside it.
                for shown in [row, "files.backup0", "browser.preset.pluck.Mine"] {
                    assert_eq!(rig.borrow().has(shown), data_is_inside || !by_agent, "{shown}, {case}");
                }
                assert_eq!(rig.borrow().app().scripts.names() == ["Mine"], data_is_inside || !by_agent, "{case}");
                rig.borrow_mut().key("Escape");
                rig.borrow_mut().key("Escape");
            }
        }
        // An agent that leaves the screen alone changes no list, nor does any agent one in an open menu.
        for id in &lists[0].0 {
            rig.borrow_mut().click(id);
        }
        for (command, shown) in [("transport.stop", true), ("view.scriptOutput", data_is_inside)] {
            execute(&mut agent, command, json!({}));
            rig.borrow_mut().frames(5);
            assert_eq!(rig.borrow().has("files.backup0"), shown, "{command}");
            assert!(rig.borrow().has(&lists[0].1), "{command}");
        }
        // What the user does with the mouse or the keyboard, and not through a client, counts too.
        let key = egui::Event::Key { key: egui::Key::F15, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        rig.borrow_mut().h.event(key.clone());
        rig.borrow_mut().frames(5);
        assert!(rig.borrow().has("files.backup0"));
        // But not for what an agent looks for.
        execute(&mut agent, "tools.browserFind", json!({"query": "pluck: mine"}));
        rig.borrow_mut().h.event(key);
        rig.borrow_mut().frames(5);
        assert!(rig.borrow().has("files.backup0"));
        assert_eq!(rig.borrow().has("browser.preset.pluck.Mine"), data_is_inside);
        execute(&mut agent, "channel.select", json!({"channel": 0}));
        assert_eq!(rig.borrow().has("browser.preset.pluck.Mine"), data_is_inside, "the rows are made again");
        assert!(rig.borrow().has("files.backup0"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The user types and scrolls while what an agent types is under way: that search stays the agent's.
#[test]
fn a_search_of_an_agent_stays_so_while_the_user_acts() {
    let dir = sandbox("grants-typing");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
    let within = |method: &str, params: Value| json!({"method": method, "params": params, "read_roots": [dir], "write_roots": [dir]});
    rig.post("ui.actWithin", within("ui.click", json!({"id": "browser.search"})));
    rig.post("ui.actWithin", within("ui.text", json!({"text": "kic"})));
    for frame in 0..40 {
        if rig.app().session.grants().is_some() {
            rig.h.event(egui::Event::Key { key: egui::Key::F15, physical_key: None, pressed: frame % 2 == 0, repeat: false, modifiers: egui::Modifiers::NONE });
        }
        rig.frames(1);
    }
    let app = rig.app();
    assert!(app.session.grants().is_none() && app.browser.query.as_str() == "kic");
    assert!(app.browser.asked_by.is_some() && app.session.viewer().is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A panel can be in a window of its own, where the main window does not see what the user does.
#[test]
fn a_click_in_a_panels_own_window_gives_the_user_the_lists_back() {
    let dir = sandbox("grants-window");
    std::fs::create_dir_all(&dir).unwrap();
    let press = egui::Event::PointerButton { pos: egui::pos2(9.0, 9.0), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
    let mut app = crate::LoopcraftApp::new(Session::default());
    for (events, given_back) in [(vec![], false), (vec![egui::Event::PointerMoved(egui::pos2(9.0, 9.0))], false), (vec![press], true)] {
        app.session.show_to(Some(Roots::new(std::slice::from_ref(&dir), &[]).unwrap()));
        let mut input = egui::RawInput { viewport_id: egui::ViewportId::from_hash_of("panel"), events, ..Default::default() };
        input.viewports.insert(input.viewport_id, egui::ViewportInfo::default());
        egui::Context::default().run_ui(input, |ui| app.follow_user_in(ui)).textures_delta.clear();
        assert_eq!(app.session.viewer().is_none(), given_back);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A command waits for an answer or for renders to end: the zip it opens is unpacked beside it. It
/// is held where the agent asked for it, and where the agent answers for the user.
#[test]
fn a_command_that_waits_is_held_to_the_write_root_it_was_asked_for_under() {
    let answers = ["confirm.wait", "confirm.canceljob", "confirm.dontSave", "confirm.save"];
    // Whether the agent asks and answers, and whether the zip is in the write root.
    let ways = [(true, true, true), (true, true, false), (true, false, false), (false, true, false), (false, false, false)];
    for (answer, (asks, replies, in_root)) in answers.into_iter().flat_map(|answer| ways.map(|way| (answer, way))) {
        let case = format!("{answer}, the agent asks: {asks}, answers: {replies}, in the root: {in_root}");
        let granted = in_root || !(asks || replies);
        let dir = sandbox("grants-waiting");
        let (inside, outside) = (dir.join("inside"), dir.join("outside"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let zip = if in_root { &inside } else { &outside }.join("other.zip");
        let pad = loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] };
        std::fs::write(dir.join("pad.wav"), loopcraft_audiofile::encode_wav(&pad, loopcraft_audiofile::WavFormat::Pcm24)).unwrap();
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("channel.add", &json!({"kind": "sampler", "sample": dir.join("pad.wav")})).unwrap();
        session.execute("file.exportZip", &json!({"path": zip})).unwrap();
        session.execute("options.set", &json!({"recent_projects": [zip]})).unwrap();
        session.execute("file.openDemo", &json!({})).unwrap();
        session.jobs.sliced = true;
        let renders = matches!(answer, "confirm.wait" | "confirm.canceljob");
        if renders {
            session.execute("playlist.addClip", &json!({"start": loopcraft_project::PPQ * 4 * 200})).unwrap();
            session.execute("file.export", &json!({"path": inside.join("song.wav"), "background": true})).unwrap();
        }
        session.dirty = !renders;
        let (rig, mut agent) = agent_within(session, &dir, &inside);
        let files = Arc::new(ScriptedFiles::held());
        rig.borrow_mut().h.state_mut().attach_files(files.clone());
        let mut click = |by_agent: bool, id: &str| {
            if by_agent {
                agent.call("ui.click", &json!({"id": id})).unwrap();
            } else {
                rig.borrow_mut().click(id);
            }
        };
        for id in ["menu.file", "menu.file.sub.recent", "menu.file.recent.0"] {
            click(asks, id);
        }
        rig.borrow_mut().frames(20);
        assert!(rig.borrow().app().session.grants().is_none(), "{case}");
        click(replies, answer);
        let mut rig = rig.borrow_mut();
        rig.frames(20);
        if answer == "confirm.wait" {
            assert!(rig.app().jobs.after.is_some() && rig.app().session.jobs.busy(), "{case}");
            rig.h.state_mut().session.cancel_jobs(None).unwrap();
            rig.frames(5);
        }
        if answer == "confirm.save" {
            files.answer_next(Picked::Saved { path: inside.join("song.loopproj"), file_type: Some(0) }).unwrap();
            rig.frames(20);
            assert!(inside.join("song.loopproj").exists(), "{case}: {}", rig.app().status);
        }
        let unpacked = zip.with_file_name("other_unpacked").exists();
        assert_eq!(unpacked, granted, "{case}: {}", rig.app().status);
        assert_eq!(rig.app().status.contains("outside the write root"), !granted, "{case}: {}", rig.app().status);
        assert!(rig.app().session.grants().is_none(), "{case}");
        drop(rig);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// What one agent asked for is not for another to answer, with folders that are not the same: its
/// answer does nothing, not even what it could do itself.
#[test]
fn a_question_of_one_agent_is_not_answered_by_another() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum By {
        Asker,
        SameFolders,
        Wider,
        Narrower,
        Other,
        User,
    }
    // What is asked for, and the answer that has it done.
    let questions = [
        ("file.new", "confirm.dontSave"),
        ("file.new", "confirm.save"),
        ("file.new", "confirm.wait"),
        ("file.new", "confirm.canceljob"),
        ("file.exit", "confirm.dontSave"),
        ("file.exit", "confirm.save"),
        ("file.exit", "confirm.canceljob"),
        ("mixer.set", "Enter"),
        ("preset.save", "confirm.replace"),
    ];
    let all = [By::Asker, By::SameFolders, By::Wider, By::Narrower, By::Other, By::User];
    for ((command, answer), by) in questions.into_iter().flat_map(|question| all.map(|by| (question, by))) {
        let case = format!("{command}, {answer}, by: {by:?}");
        let dir = sandbox("grants-two-agents");
        let (own, inner, other) = (dir.join("own"), dir.join("own/inner"), dir.join("other"));
        [&inner, &other].into_iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
        autosave::set_data_dir(own.join("data"));
        let song = own.join("song.loopproj");
        let mut session = changed(&song, false);
        let channel = session.channel;
        session.execute("preset.save", &json!({"channel": channel, "name": "Mine"})).unwrap();
        session.execute("channel.param", &json!({"channel": channel, "param": "pitch", "value": 5})).unwrap();
        if matches!(answer, "confirm.wait" | "confirm.canceljob") {
            session.jobs.sliced = true;
            session.execute("playlist.addClip", &json!({"start": loopcraft_project::PPQ * 4 * 200})).unwrap();
            session.execute("file.export", &json!({"path": own.join("song.wav"), "background": true})).unwrap();
            session.dirty = false;
        }
        let (rig, mut asker) = agent(session, &own);
        let roots = |folder: &PathBuf| Roots::required(std::slice::from_ref(folder), std::slice::from_ref(folder)).unwrap();
        {
            let app = &mut *rig.borrow_mut();
            let app = app.h.state_mut();
            // The user asked for the same, or for something that waits for the renders by now: the agent's takes its place.
            if answer == "confirm.wait" {
                app.jobs.after = Some(crate::dialogs::Waiting::new(app, ("file.exit".into(), json!({}))));
            }
            for grants in [None, Some(roots(&own))] {
                app.session.hold_to(grants);
                match command {
                    "file.exit" if app.session.grants().is_some() => {}
                    "file.new" | "file.exit" => app.invoke_with(command, json!({})),
                    "preset.save" => app.ask("Save preset", "Mine", command, json!({"channel": channel})),
                    _ => app.ask("Rename", "Verse", command, json!({"insert": 1})),
                }
            }
            app.session.hold_to(None);
        }
        if command == "file.exit" {
            // A command that the app sees to later.
            execute(&mut asker, command, json!({}));
        }
        rig.borrow_mut().frames(3);
        if command == "preset.save" {
            asker.call("ui.key", &json!({"key": "Enter"})).unwrap();
            assert!(rig.borrow().has(answer), "{case}: {}", rig.borrow().app().status);
        }
        let files = contents(&dir);
        let folder = match by {
            By::Asker | By::SameFolders | By::User => &own,
            By::Wider => &dir,
            By::Narrower => &inner,
            By::Other => &other,
        };
        let one = std::slice::from_ref(folder);
        let mut second = Scoped::new(Box::new(App(rig.clone())), roots(folder), one, one).unwrap();
        let give = |agent: &mut Scoped| match answer {
            "Enter" => agent.call("ui.key", &json!({"key": "Enter"})),
            _ => agent.call("ui.click", &json!({"id": answer})),
        };
        match by {
            By::User if answer == "Enter" => drop(rig.borrow_mut().request("ui.key", json!({"key": "Enter"}))),
            By::User => rig.borrow_mut().click(answer),
            By::Asker => drop(give(&mut asker).unwrap()),
            _ => drop(give(&mut second).unwrap()),
        }
        let mut rig = rig.borrow_mut();
        rig.frames(5);
        assert!(answer == "Enter" || !rig.has(answer), "{case}: it was answered");
        let (app, now) = (rig.app(), contents(&dir));
        let (started_anew, left) = (app.session.project.tempo != 133.0, app.pending.leaving);
        let done = match (command, answer) {
            ("file.new", "confirm.dontSave") => started_anew,
            ("file.new", "confirm.save") => started_anew && now != files,
            ("file.new", "confirm.wait") => app.jobs.after.as_ref().unwrap().then.0 == command,
            ("file.new", _) => started_anew && !app.session.jobs.busy(),
            ("file.exit", "confirm.save") => left && now != files,
            ("file.exit", _) => left && !app.session.jobs.busy(),
            ("mixer.set", _) => app.session.project.mixer[1].name == "Verse",
            _ => now != files,
        };
        let may = matches!(by, By::Asker | By::SameFolders | By::User);
        assert_eq!(done, may, "{case}: {}", app.status);
        if !may {
            assert!(!started_anew && !left && now == files && app.status.contains("Another agent"), "{case}: {}", app.status);
            assert_eq!(app.session.jobs.busy(), matches!(answer, "confirm.wait" | "confirm.canceljob"), "{case}");
        }
        assert!(app.session.grants().is_none(), "{case}");
        drop(rig);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn work_to_recover_is_not_answered_for_by_clicks_or_keys() {
    fn centre(rig: &Rc<RefCell<Rig>>, label: &str) -> Value {
        let at = rig.borrow().h.get_by_label(label).rect().center();
        json!({"x": at.x, "y": at.y})
    }
    let dir = sandbox("grants-recovery");
    std::fs::create_dir_all(&dir).unwrap();
    let kept = || autosave::recovery().map(|project| project.tempo);
    for answer in ["Recover", "Discard", "Enter"] {
        let mut crashed = Session::default();
        crashed.execute("transport.tempo", &json!({"bpm": 133})).unwrap();
        assert!(crashed.autosave().unwrap());
        // The user data folder is within the grant: a copy is still not the agent's to answer for.
        let (rig, mut agent) = agent(Session::default(), &dir);
        if answer == "Enter" {
            agent.call("ui.key", &json!({"key": "Enter"})).unwrap();
        } else {
            agent.call("ui.click", &centre(&rig, answer)).unwrap();
        }
        assert_eq!((kept(), rig.borrow().app().session.dirty), (Some(133.0), false), "{answer}");
        assert!(rig.borrow().app().status.contains("only the user"), "{answer}: {}", rig.borrow().app().status);
        assert!(rig.borrow().app().dialogs.shows_modal(), "{answer}: it is still asked");
        // A shortcut of the agent's own runs the commands just as little.
        agent.call("ui.key", &json!({"key": "Escape"})).unwrap();
        for command in ["file.recover", "file.discardRecovery"] {
            execute(&mut agent, "options.shortcut", json!({"command": command, "shortcut": "Ctrl+Alt+K"}));
            agent.call("ui.key", &json!({"key": "K", "ctrl": true, "alt": true})).unwrap();
            assert!(kept() == Some(133.0) && rig.borrow().app().status.contains("only the user"), "{command}: {}", rig.borrow().app().status);
            execute(&mut agent, "options.shortcut", json!({"command": command}));
        }
        drop(agent);
        drop(rig);
        // The user can.
        let rig = Rc::new(RefCell::new(Rig::hosted(Session::default(), 1.0 / 60.0, |app| app.with_recovery())));
        let discard = rig.borrow().h.get_by_label("Discard").rect().center();
        rig.borrow_mut().click_at(discard, json!({}));
        assert_eq!(kept(), None, "{answer}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Requests that come together: each is held to the folders it came with, and to no others.
#[test]
fn write_roots_hold_only_the_request_they_came_with() {
    let dir = sandbox("grants-order");
    let (inside, song) = (dir.join("inside"), dir.join("song.loopproj"));
    std::fs::create_dir_all(&inside).unwrap();
    let mut rig = Rig::hosted(changed(&song, false), 1.0 / 60.0, |app| app);
    let within = |folder: &Path| json!({"method": "ui.key", "params": {"key": "S", "ctrl": true}, "read_roots": [folder], "write_roots": [folder]});
    let tempo_saved = || serde_json::from_slice::<Value>(&std::fs::read(&song).unwrap()).unwrap()["tempo"].as_f64();
    let before = tempo_saved();

    // A key of the agent's, between two of a client that is held to nothing.
    let replies = [rig.post("ui.move", json!({"x": 5, "y": 5})), rig.post("ui.actWithin", within(&inside)), rig.post("engine.inspect", json!({}))];
    rig.frames(30);
    assert!(replies.iter().all(|reply| reply.try_recv().unwrap()["ok"] == true));
    assert!(rig.app().session.dirty && tempo_saved() == before && rig.app().session.grants().is_none());
    let replies = [rig.post("ui.actWithin", within(&inside)), rig.post("ui.key", json!({"key": "S", "ctrl": true}))];
    rig.frames(30);
    assert!(replies.iter().all(|reply| reply.try_recv().unwrap()["ok"] == true));
    assert!(!rig.app().session.dirty && tempo_saved() == Some(133.0), "{}", rig.app().status);

    // Two agents, each with a folder of its own: the project is saved for one of them, and then changed.
    for (order, saved) in [([&inside, &dir], false), ([&dir, &inside], true)] {
        rig.run("transport.tempo", json!({"bpm": 140}));
        let first = rig.post("ui.actWithin", within(order[0]));
        let second = rig.post("ui.actWithin", within(order[1]));
        while first.try_recv().is_err() {
            rig.frames(1);
        }
        assert!(rig.app().session.dirty != saved && second.try_recv().is_err(), "{order:?}: {}", rig.app().status);
        rig.h.state_mut().session.execute("transport.tempo", &json!({"bpm": 150})).unwrap();
        rig.frames(30);
        assert_eq!((second.try_recv().unwrap()["ok"].clone(), rig.app().session.dirty), (json!(true), saved), "{order:?}: {}", rig.app().status);
    }

    // An answer that was not given by the agent whose key comes right after it.
    rig.run("transport.tempo", json!({"bpm": 160}));
    rig.run("file.exit", json!({}));
    let replies = [rig.post("ui.dialog.confirm", json!({"dialog": "top", "choice": "save"})), rig.post("ui.actWithin", within(&inside))];
    rig.frames(30);
    assert!(replies.iter().all(|reply| reply.try_recv().unwrap()["ok"] == true));
    assert!(!rig.app().session.dirty && tempo_saved() == Some(160.0), "{}", rig.app().status);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Its Run and its Save, by the user and by an agent with or without a grant for the scripts.
#[test]
fn a_macro_is_saved_from_the_script_window_only_in_the_write_root() {
    let runs = |agent: &mut dyn FnMut(&str, Value)| {
        agent("ui.focus", json!({"id": "scripts.prompt"}));
        agent("ui.text", json!({"text": "script.stop {\"name\": \"Mine\"}"}));
        agent("ui.click", json!({"id": "scripts.run"}));
    };
    for granted in [Some(false), Some(true), None] {
        let dir = sandbox("grants-macro");
        let (inside, data) = (dir.join("inside"), dir.join("data"));
        for folder in [&inside, &data] {
            std::fs::create_dir_all(folder).unwrap();
        }
        autosave::set_data_dir(data.clone());
        let (rig, mut agent) = agent(Session::default(), if granted == Some(true) { &data } else { &inside });
        rig.borrow_mut().run("script.record", json!({}));
        rig.borrow_mut().run("transport.tempo", json!({"bpm": 141}));
        rig.borrow_mut().run("view.scriptOutput", json!({}));
        if granted.is_some() {
            runs(&mut |method, params| _ = agent.call(method, &params).unwrap());
        } else {
            runs(&mut |method, params| _ = rig.borrow_mut().send(method, params));
        }
        let saved = std::fs::read_to_string(data.join("scripts/Mine.loopscript")).ok();
        let refused = granted == Some(false);
        assert_eq!(saved.is_some_and(|text| text.contains("141")), !refused, "granted: {granted:?}");
        assert_eq!(rig.borrow().app().session.scripts().recording().is_some(), refused, "granted: {granted:?}: what is refused goes on");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// It is written passes after it was asked for, and then for whoever asked.
#[test]
fn a_screenshot_is_written_in_the_write_root_and_over_no_recovery_copy() {
    let dir = sandbox("grants-screenshot");
    let (inside, data) = (dir.join("inside"), dir.join("data"));
    for folder in [&inside, &data] {
        std::fs::create_dir_all(folder).unwrap();
    }
    autosave::set_data_dir(data.clone());
    let copy = data.join("autosave-0123456789abcdef0123456789abcdef.loopproj");
    std::fs::write(&copy, "of another session").unwrap();
    let shoot = |path: &Path, root: Option<&Path>| {
        let mut rig = Rig::hosted(Session::default(), 1.0 / 60.0, |app| app);
        let params = json!({"path": path});
        let _asked = match root {
            Some(root) => rig.post("ui.actWithin", json!({"method": "ui.screenshot", "params": params, "read_roots": [root], "write_roots": [root]})),
            None => rig.post("ui.screenshot", params),
        };
        let ctx = rig.h.ctx.clone();
        rig.h.state_mut().serve_control(&ctx);
        assert!(rig.app().session.grants().is_none(), "only the screenshot is held to them");
        // (The rig has no graphics card to draw the picture with.)
        let (reply, replies) = channel();
        let picture = Arc::new(egui::ColorImage::filled([8, 8], egui::Color32::GRAY));
        let taken = Finished::new(1, Some(path.to_str().unwrap().into()), None, CaptureGeometry::new([8.0, 8.0], 64), Some(reply), Ok(picture));
        rig.h.state_mut().control.as_mut().unwrap().finish_shots(vec![taken]);
        replies.try_recv().unwrap()
    };
    for (path, root, why) in [
        (copy.clone(), Some(&data), Some("kept for a recovery copy")),
        (copy.clone(), None, Some("kept for a recovery copy")),
        (data.join("shot.png"), Some(&inside), Some("outside the write root")),
        (inside.join("shot.png"), Some(&inside), None),
        (inside.join("shot.png"), None, None),
    ] {
        let _ = std::fs::remove_file(inside.join("shot.png"));
        let reply = shoot(&path, root.map(PathBuf::as_path));
        match why {
            Some(why) => assert!(reply["ok"] == false && reply["error"].as_str().unwrap().contains(why), "{path:?} within {root:?}: {reply}"),
            None => assert!(reply["ok"] == true && std::fs::read(&path).unwrap().starts_with(b"\x89PNG"), "{path:?} within {root:?}: {reply}"),
        }
        assert!(std::fs::read(&copy).unwrap() == b"of another session" && contents(&data).len() == 1);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Whoever's input that is.
#[test]
fn a_screenshot_waits_for_no_input() {
    let dir = sandbox("grants-screenshot-input");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rig = Rig::hosted(Session::default(), 1.0 / 60.0, |app| app);
    let key = rig.post("ui.key", json!({"key": "K"}));
    let _shot = rig.post("ui.actWithin", json!({"method": "ui.screenshot", "params": {}, "read_roots": [dir], "write_roots": [dir]}));
    let behind = rig.post("engine.inspect", json!({}));
    let ctx = rig.h.ctx.clone();
    rig.h.state_mut().serve_control(&ctx);
    assert!(key.try_recv().is_err() && behind.try_recv().unwrap()["ok"] == true);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_request_with_write_roots_that_cannot_be_read_does_nothing() {
    let dir = sandbox("grants-malformed");
    std::fs::create_dir_all(&dir).unwrap();
    let mut rig = Rig::hosted(changed(&dir.join("song.loopproj"), false), 1.0 / 60.0, |app| app);
    let save = json!({"key": "S", "ctrl": true});
    for request in [
        json!({"method": "ui.key", "params": save}),
        json!({"method": "ui.key", "params": save, "read_roots": [dir], "write_roots": "."}),
        json!({"method": "ui.key", "params": save, "read_roots": [dir], "write_roots": [1]}),
        json!({"method": "ui.key", "params": save, "read_roots": [dir], "write_roots": [dir.join("not there")]}),
        json!({"method": "ui.key", "params": save, "write_roots": [dir]}),
        json!({"method": "ui.key", "params": save, "read_roots": [dir.join("not there")], "write_roots": [dir]}),
        json!({"params": save, "read_roots": [dir], "write_roots": [dir]}),
        // Its answer would wait for the next chooser, also of the user's.
        json!({"method": "ui.pick", "params": {"save": dir.join("other.loopproj")}, "read_roots": [dir], "write_roots": [dir]}),
        json!({"method": "engine.execute", "params": {"command": "file.save"}, "read_roots": [dir], "write_roots": [dir]}),
        json!({"method": "ui.actWithin", "params": {"method": "ui.key", "params": save, "read_roots": [dir], "write_roots": [dir]}, "read_roots": [dir], "write_roots": [dir]}),
    ] {
        assert_eq!(rig.request("ui.actWithin", request.clone())["ok"], false, "{request}");
        assert!(rig.app().session.dirty, "{request}");
    }
    // With no folder at all, nothing can be written.
    rig.send("ui.actWithin", json!({"method": "ui.key", "params": save, "read_roots": [dir], "write_roots": []}));
    assert!(rig.app().session.dirty && rig.app().status.contains("no write root"), "{}", rig.app().status);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A hidden window plays no input. What needs none is answered all the same, and what was asked for
/// before the window shows is held to the folders it came with.
#[test]
fn input_that_waits_for_a_hidden_window_keeps_nothing_else_waiting() {
    let dir = sandbox("grants-hidden");
    let (inside, song) = (dir.join("inside"), dir.join("song.loopproj"));
    std::fs::create_dir_all(&inside).unwrap();
    let mut rig = Rig::hosted(changed(&song, false), 1.0 / 60.0, |app| app);
    rig.run("file.exit", json!({}));
    let before = std::fs::read(&song).unwrap();
    let hidden = |rig: &mut Rig| {
        let ctx = rig.h.ctx.clone();
        (0..10).for_each(|_| rig.h.state_mut().serve_control(&ctx));
    };
    let answer = rig.post(
        "ui.actWithin",
        json!({"method": "ui.dialog.confirm", "params": {"dialog": "top", "choice": "save"}, "read_roots": [inside], "write_roots": [inside]}),
    );
    let (state, other) = (rig.post("engine.inspect", json!({})), rig.post("ui.key", json!({"key": "S", "ctrl": true})));
    hidden(&mut rig);
    assert!(state.try_recv().unwrap()["ok"] == true && other.try_recv().is_err());
    // A command of a client that is held to nothing.
    let copy = dir.join("copy.loopproj");
    rig.h.state_mut().session.execute("transport.tempo", &json!({"bpm": 150})).unwrap();
    assert!(answer.try_recv().unwrap()["ok"] == true);
    rig.frames(2);
    assert!(rig.app().session.dirty && std::fs::read(&song).unwrap() == before, "{}", rig.app().status);
    rig.frames(30);
    assert!(other.try_recv().unwrap()["ok"] == true && !rig.app().session.dirty, "{}", rig.app().status);
    let saved = rig.post("engine.execute", json!({"command": "file.save", "params": {"path": copy}}));
    let _key = rig.post("ui.actWithin", json!({"method": "ui.key", "params": {"key": "K"}, "read_roots": [inside], "write_roots": [inside]}));
    hidden(&mut rig);
    assert!(saved.try_recv().unwrap()["ok"] == true && copy.exists());
    rig.frames(30);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Everything in the app that opens the file manager, for the user and for an agent, on what is in the
/// read root and on what is not.
#[test]
fn the_file_manager_opens_for_an_agent_only_on_what_it_may_read() {
    for place in ["inside", "outside"] {
        let dir = sandbox("grants-reveal");
        let inside = dir.join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        // (As the file manager is given it.)
        let data = display_path(&dir.canonicalize().unwrap()).join(place).join("data");
        let (scripts, backups, loops) = (data.join("scripts"), data.join("backups"), data.join("loops"));
        for folder in [&scripts, &backups, &loops] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let kick = loops.join("kick.wav");
        std::fs::write(&kick, "").unwrap();
        autosave::set_data_dir(data.clone());
        let mut session = Session::default();
        session.execute("browser.addFolder", &json!({"path": loops})).unwrap();
        session.execute("options.files", &json!({"open": true})).unwrap();
        let render = data.join("song.wav");
        session.jobs.finished.push(jobs::Finished { id: 1, label: "Export song.wav".into(), result: Ok(json!({"path": render})) });
        session.jobs.ended += 1;
        let (rig, mut agent) = agent(session, &inside);
        // The user has the folder open in the browser, with the file selected.
        rig.borrow_mut().click("browser.tab.files");
        rig.borrow_mut().click(&format!("browser.dir.{}", loops.display()));
        let row = format!("browser.file.{}", kick.display());
        rig.borrow_mut().click(&row);
        let item = format!("{row}.menu.showInFileManager");
        let ways: [(&[&str], &str, &Path); 6] = [
            (&["menu.tools", "menu.tools.sub.scripts"], "menu.scripts.folder", &scripts),
            (&[], "files.data.open", &data),
            (&[], "files.backup.open", &backups),
            (&[], "browser.reveal", &kick),
            (&[&row], &item, &kick),
            (&[], "jobs.done.1.reveal", &render),
        ];
        for by_agent in [true, false] {
            for (before, opens, shown) in ways {
                let case = format!("{opens}, {place}, by the agent: {by_agent}");
                for id in before.iter().chain([&opens]) {
                    let click = json!({"id": id, "button": if **id == row { "secondary" } else { "primary" }});
                    if by_agent {
                        agent.call("ui.click", &click).unwrap();
                    } else {
                        rig.borrow_mut().send("ui.click", click);
                    }
                }
                let revealed = std::mem::take(&mut rig.borrow_mut().h.state_mut().jobs.revealed);
                let may = place == "inside" || !by_agent;
                assert_eq!(revealed, if may { vec![shown.to_path_buf()] } else { Vec::new() }, "{case}");
                let status = rig.borrow().app().status.clone();
                assert_eq!(status.contains("outside the read root"), !may, "{case}: {status}");
                rig.borrow_mut().h.state_mut().status.clear();
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// A button acts when it is let go: with the roots of whoever pressed it, whatever lets it go and when.
#[test]
fn what_an_agent_holds_down_is_let_go_under_its_own_grants() {
    type Way = (&'static str, fn(&Rc<RefCell<Rig>>, &mut Scoped));
    let release = json!({"button": "left"});
    let ways: [Way; 4] = [
        ("the connection ends", |rig, _| WindowHost::of(&rig.borrow().h.ctx).end_injection()),
        ("a client with no roots", |rig, _| _ = rig.borrow_mut().request("ui.release", json!({"button": "left"}))),
        ("a client with no roots that opens a menu", |rig, _| {
            let reply = rig.borrow_mut().request("ui.click", json!({"id": "menu.tools.browserFind"}));
            assert_eq!(reply["ok"], true, "{reply}");
        }),
        ("an agent with other roots", |_, other| _ = other.call("ui.release", &json!({"button": "left"}))),
    ];
    for place in ["inside", "outside"] {
        for (way, let_go) in ways {
            let case = format!("{place}, {way}");
            let dir = sandbox("grants-held");
            let (inside, folder) = (dir.join("inside"), dir.join(place));
            for made in [&inside, &folder.join("data")] {
                std::fs::create_dir_all(made).unwrap();
            }
            let song = folder.join("song.loopproj");
            let mut session = changed(&song, false);
            autosave::set_data_dir(folder.join("data"));
            session.execute("options.files", &json!({"open": true})).unwrap();
            let before = std::fs::read(&song).unwrap();
            let (rig, mut agent) = agent(session, &inside);
            let whole = [dir.clone()];
            let mut other = Scoped::new(Box::new(App(rig.clone())), Roots::required(&whole, &whole).unwrap(), &whole, &whole).unwrap();
            let done = || (std::fs::read(&song).unwrap() != before, !rig.borrow().app().jobs.revealed.is_empty());
            for held in ["file.save", "files.data.open"] {
                agent.call("ui.click", &json!({"id": held, "hold": true})).unwrap();
                // By now the user is held to nothing.
                rig.borrow_mut().frames(20);
                assert!(rig.borrow().app().session.grants().is_none(), "{case}");
                assert!(!done().1, "{case}: {held} acts when it is pressed");
                let_go(&rig, &mut other);
                rig.borrow_mut().frames(20);
                assert!(rig.borrow().app().session.grants().is_none(), "{case}");
            }
            let may = place == "inside";
            assert_eq!(done(), (may, may), "{case}: {}", rig.borrow().app().status);
            // Nothing is held down any more, and the user can.
            agent.call("ui.release", &release).unwrap_or_default();
            rig.borrow_mut().click("file.save");
            rig.borrow_mut().click("files.data.open");
            assert_eq!(done(), (true, true), "{case}: {}", rig.borrow().app().status);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

/// A file that the user drags is the user's to drop, also after an agent's input; one that an agent
/// drags and does not let go is not dropped for it by the user's next click.
#[test]
fn a_drag_is_dropped_under_the_grants_of_whoever_began_it() {
    let dir = sandbox("grants-drag");
    let (inside, outside) = (dir.join("inside"), dir.join("outside"));
    for folder in [&inside, &outside] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let kick = outside.join("kick.wav");
    let sound = loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.5; 800]] };
    std::fs::write(&kick, loopcraft_audiofile::encode_wav(&sound, loopcraft_audiofile::WavFormat::Pcm16)).unwrap();
    for by_agent in [false, true] {
        let mut session = Session::default();
        session.execute("channel.add", &json!({"kind": "sampler"})).unwrap();
        session.execute("browser.addFolder", &json!({"path": outside})).unwrap();
        let (rig, mut agent) = agent(session, &inside);
        let mouse = |pos: egui::Pos2, pressed: Option<bool>| {
            let mut rig = rig.borrow_mut();
            rig.h.event(egui::Event::PointerMoved(pos));
            if let Some(pressed) = pressed {
                rig.h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            }
            rig.frames(3);
        };
        rig.borrow_mut().click("browser.tab.files");
        rig.borrow_mut().click(&format!("browser.dir.{}", outside.display()));
        let row = format!("browser.file.{}", kick.display());
        let (from, to) = (rig.borrow().rect(&row).center(), rig.borrow().rect("rack.0.name").center());
        let half = from + (to - from) / 2.0;
        if by_agent {
            agent.call("ui.click", &json!({"x": from.x, "y": from.y, "hold": true})).unwrap();
            for at in [half, to] {
                agent.call("ui.move", &json!({"x": at.x, "y": at.y})).unwrap();
            }
            rig.borrow_mut().frames(20);
            mouse(to, Some(true));
            mouse(to, Some(false));
        } else {
            agent.call("ui.move", &json!({"x": 5, "y": 5})).unwrap();
            rig.borrow_mut().frames(20);
            mouse(from, Some(true));
            mouse(half, None);
            mouse(to, None);
            mouse(to, Some(false));
        }
        rig.borrow_mut().frames(20);
        let rig = rig.borrow();
        let taken = rig.app().session.project.channels.iter().any(|channel| channel.plugin.sample == kick.to_string_lossy());
        assert_eq!(taken, !by_agent, "by the agent: {by_agent}: {}", rig.app().status);
        assert_eq!(rig.app().status.contains("outside the read root"), by_agent, "{}", rig.app().status);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Whatever an agent left of its input, a modifier or a button that is down, the user's click is the user's.
#[test]
fn a_click_of_the_user_after_an_agents_input_is_held_to_no_grants() {
    for (left, request) in [("a modifier", json!({"x": 5, "y": 5, "ctrl": true})), ("a button", json!({"x": 5, "y": 5, "hold": true}))] {
        let dir = sandbox("grants-user-click");
        let inside = dir.join("inside");
        std::fs::create_dir_all(&inside).unwrap();
        let (rig, mut agent) = agent(changed(&dir.join("song.loopproj"), false), &inside);
        agent.call(if left == "a button" { "ui.click" } else { "ui.move" }, &request).unwrap();
        let mut rig = rig.borrow_mut();
        rig.frames(20);
        let pos = rig.rect("file.save").center();
        // (The click that lets go of the agent's button is played with it.)
        for _ in 0..if left == "a button" { 2 } else { 1 } {
            rig.h.event(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                rig.h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                rig.frames(2);
            }
            rig.frames(5);
        }
        assert!(!rig.app().session.dirty, "{left}: {}", rig.app().status);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
