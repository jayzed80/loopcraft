//! Whole workflows walked through the UI as a musician would: every action is a `ui.*` event
//! (a click, a drag, a key, typed text), and the engine is only looked at (`engine.inspect`, the
//! project, the sound the renderer makes). `listen` stands in for the sound card.

use craft::host::Picked;
use craft::ui::runtime::access::Role;
use egui::pos2;
use loopcraft_engine::Session;
use loopcraft_project::{ClipSource, Project, STEP};
use serde_json::{Value, json};

use crate::LoopcraftApp;
use crate::rig::{Rig, sandbox};

pub(super) const PACE: f32 = 0.25;

/// The app as it starts with no project named, in a sandbox of its own with an empty folder of
/// sounds. Every file dialog a journey opens is answered by an [`answer`] queued before the step
/// that opens it: one nobody answered is cancelled.
pub(super) fn start(name: &str, setup: impl FnOnce(&mut Session)) -> (Rig, std::path::PathBuf) {
    start_with(name, setup, |app| app)
}

/// As [`start`], the app set up as its host would (`with_custom_chrome`).
pub(super) fn start_with(name: &str, setup: impl FnOnce(&mut Session), host: impl FnOnce(LoopcraftApp) -> LoopcraftApp + 'static) -> (Rig, std::path::PathBuf) {
    let dir = sandbox(name);
    std::fs::create_dir_all(dir.join("sounds")).unwrap();
    let mut session = Session::default();
    session.keep_recent = true;
    // Renders in the background move with the frames and the harness clock.
    session.jobs.sliced = true;
    session.view.browser = false;
    setup(&mut session);
    (Rig::hosted(session, PACE, host), dir)
}

/// The key that picks the menu row keyed `key` at once: its access letter, as the access tree tells it (L-192).
pub(super) fn letter_of(rig: &Rig, key: &str) -> String {
    let tree = rig.tree();
    let letter = tree.find_key(key).into_iter().find_map(|node| tree.access_key_of(node));
    letter.map(|letter| letter.to_ascii_uppercase().to_string()).unwrap_or_else(|| panic!("{key} has no access letter"))
}

/// The answer of the next file dialog the app opens: `path`, as the user would pick it (a save
/// adds its file type's extension to a name without one).
pub(super) fn answer(rig: &Rig, path: &std::path::Path) {
    rig.files().queue(Picked::Paths(vec![path.to_path_buf()]));
}

pub(super) fn project(rig: &Rig) -> Project {
    (*rig.app().session.project).clone()
}

pub(super) fn inspect(rig: &mut Rig) -> Value {
    rig.send("engine.inspect", json!({}))
}

/// A key with modifiers: `"ctrl"`, `"shift"`, `"alt"`, joined by `+`.
pub(super) fn chord(rig: &mut Rig, held: &str, key: &str) {
    let mut params = json!({"key": key});
    for name in held.split('+').filter(|name| !name.is_empty()) {
        params[name] = json!(true);
    }
    rig.send("ui.key", params);
}

/// What the sound card would get for `seconds` of whatever the transport is doing, as mono, and
/// its sample rate. The app then sees where that left the playhead.
pub(super) fn listen(rig: &mut Rig, seconds: f64) -> (Vec<f32>, f64) {
    let session = &rig.app().session;
    let rate = f64::from(session.with_renderer(|r| r.sample_rate()));
    let mut out = vec![0.0f32; (seconds * rate) as usize * 2];
    for block in out.chunks_mut(2048) {
        session.with_renderer(|r| r.render(block));
    }
    rig.frames(2);
    assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0), "audio is finite and within full scale");
    (out.chunks(2).map(|frame| (frame[0] + frame[1]) / 2.0).collect(), rate)
}

/// The level of `sound` from `from` seconds on, for `len` seconds.
pub(super) fn rms(sound: &(Vec<f32>, f64), from: f64, len: f64) -> f32 {
    let (at, n) = ((from * sound.1) as usize, (len * sound.1) as usize);
    let part = &sound.0[at.min(sound.0.len())..(at + n).min(sound.0.len())];
    (part.iter().map(|x| x * x).sum::<f32>() / part.len().max(1) as f32).sqrt()
}

/// Whether something starts sounding at `at` seconds: much louder just after than just before.
pub(super) fn onset(sound: &(Vec<f32>, f64), at: f64) -> bool {
    let before = if at > 0.0 { rms(sound, at - 0.03, 0.03) } else { 0.0 };
    let after = rms(sound, at, 0.03);
    after > 0.02 && after > before * 2.0
}

/// Undoes with Ctrl+Z until there is nothing left to undo: how many steps that was.
pub(super) fn undo_all(rig: &mut Rig) -> usize {
    wind(rig, "ctrl", "can_undo")
}

pub(super) fn redo_all(rig: &mut Rig) -> usize {
    wind(rig, "ctrl+shift", "can_redo")
}

fn wind(rig: &mut Rig, held: &str, more: &str) -> usize {
    let mut steps = 0;
    while inspect(rig)["file"][more] == true {
        chord(rig, held, "Z");
        steps += 1;
        assert!(steps < 500, "the history never ends");
    }
    steps
}

pub(super) fn clips(rig: &Rig) -> Vec<(usize, u32, ClipSource)> {
    rig.app().session.project.clips.iter().map(|clip| (clip.track, clip.start, clip.source.clone())).collect()
}

/// The steps of `channel` that are on in `pattern`, in order.
pub(super) fn steps(rig: &Rig, pattern: usize, channel: usize) -> Vec<u32> {
    let p = &rig.app().session.project;
    let mut at: Vec<_> = p.patterns[pattern].notes.get(&p.channels[channel].id).into_iter().flatten().map(|n| n.start / STEP).collect();
    at.sort_unstable();
    at
}

#[test]
fn journey_1_a_first_beat_from_an_empty_project() {
    let (mut rig, dir) = start("journey1", |session| session.view.welcome = true);
    // Welcome > New empty project: the window goes away and the rack holds the drums.
    rig.click("welcome.start.0");
    assert!(!rig.app().session.view.welcome && !rig.has("welcome.start.0"), "the welcome window closes on a new project");
    let names: Vec<_> = rig.app().session.project.channels.iter().map(|c| c.name.clone()).collect();
    assert_eq!(names, ["Kick", "Clap", "Hat", "Snare"]);

    // Kick on the beats, claps on two and four, hats on every second step from the row's menu.
    for step in [0, 4, 8, 12] {
        rig.click(&format!("rack.0.step{step}"));
    }
    for step in [4, 12] {
        rig.click(&format!("rack.1.step{step}"));
    }
    let hat = rig.rect("rack.2.name").center();
    rig.pick(hat, "rack.2.menu", "fillEach2Steps");
    assert_eq!((steps(&rig, 0, 0), steps(&rig, 0, 1), steps(&rig, 0, 2).len()), (vec![0, 4, 8, 12], vec![4, 12], 8));

    // Play: the pattern loops, and the kick is heard on every beat.
    let step_secs = 15.0 / f64::from(rig.app().session.project.tempo);
    rig.click("transport.play");
    let bar = listen(&mut rig, step_secs * 16.0);
    for step in [0, 4, 8, 12] {
        assert!(onset(&bar, step_secs * f64::from(step)), "a hit on step {step}");
    }
    assert!(!onset(&bar, step_secs * 3.0) && rig.app().transport.playing);
    rig.click("transport.stop");
    assert!(!rig.app().transport.playing);

    // The tempo display, dragged up, is faster.
    let (tempo, display) = (rig.app().session.project.tempo, rig.rect("transport.tempo").center());
    rig.drag(display, display - egui::vec2(0.0, 30.0));
    let faster = rig.app().session.project.tempo;
    assert!(faster > tempo + 5.0 && faster <= 999.0, "{tempo} -> {faster}");
    // Its right-click menu plays at half speed, and the tempo stays as it is.
    for on in [true, false] {
        rig.pick(display, "transport.tempo.menu", "halfSpeed");
        assert_eq!((rig.app().session.half_speed, rig.app().session.project.tempo), (on, faster));
    }

    // A second pattern from the pattern selector's +, with a kick off the beat.
    rig.click("pattern.add");
    assert_eq!((rig.app().session.project.patterns.len(), rig.app().session.pattern), (2, 1));
    for step in [3, 11] {
        rig.click(&format!("rack.0.step{step}"));
    }
    assert_eq!((steps(&rig, 1, 0), steps(&rig, 0, 0)), (vec![3, 11], vec![0, 4, 8, 12]));
    // And back through the selector's list.
    rig.click("pattern.picker");
    rig.click("pattern.picker.0");
    assert_eq!(rig.app().session.pattern, 0);

    // The paint tool lays each pattern along a track of its own.
    rig.click("playlist.tool.paint");
    let grid = rig.rect("playlist.grid");
    for (pattern, track) in [(0, 0), (1, 1)] {
        rig.click(&format!("playlist.pattern{pattern}"));
        let y = rig.rect(&format!("playlist.track{track}.name")).center().y;
        rig.drag(pos2(grid.left() + 3.0, y), pos2(grid.left() + 200.0, y));
    }
    let placed = clips(&rig);
    for (pattern, track) in [(0, 0), (1, 1)] {
        let on_track = placed.iter().filter(|(t, _, source)| *t == track && *source == ClipSource::Pattern { index: pattern });
        let starts: Vec<_> = on_track.map(|(_, start, _)| *start).collect();
        assert!(starts.len() >= 2 && starts.iter().enumerate().all(|(n, start)| *start == n as u32 * 384), "pattern {pattern} on track {track}: {placed:?}");
    }
    assert_eq!(placed.iter().filter(|(track, ..)| *track > 1).count(), 0);

    // Song mode plays the playlist: both tracks sound, the off-beat kick with the beat.
    rig.click("transport.mode");
    assert_eq!(inspect(&mut rig)["transport"]["mode"], "song");
    rig.click("transport.play");
    let step_secs = 15.0 / f64::from(faster);
    let bar = listen(&mut rig, step_secs * 16.0);
    assert!(onset(&bar, 0.0) && onset(&bar, step_secs * 3.0) && onset(&bar, step_secs * 8.0), "both patterns play in the song");
    rig.click("transport.stop");

    // File > Save asks where to (the host's dialog), and the project is on disk.
    let saved = project(&rig);
    answer(&rig, &dir.join("picked 1"));
    rig.click("menu.file");
    rig.click("menu.file.save");
    let file = dir.join("picked 1.loopproj");
    assert!(file.is_file() && !rig.app().session.dirty, "{}", rig.app().status);
    assert!(serde_json::from_slice::<Project>(&std::fs::read(&file).unwrap()).unwrap() == saved);

    // File > New is an empty project again; File > Recent brings the saved one back as it was.
    rig.click("menu.file");
    rig.click("menu.file.new");
    assert!(!rig.has("confirm.dontSave") && rig.app().session.project.clips.is_empty() && rig.app().session.path.is_none());
    for id in ["menu.file", "menu.file.sub.recent", "menu.file.recent.0"] {
        rig.click(id);
    }
    assert!(project(&rig) == saved && rig.app().session.path.as_deref() == file.to_str() && !rig.app().session.dirty, "{}", rig.app().status);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn journey_2_a_melody_in_the_piano_roll_and_back_through_the_history() {
    let (mut rig, dir) = start("journey2", |_| {});
    let begin = project(&rig);

    // F8: the plugin picker. An instrument picked there is a channel, selected, its editor open.
    rig.key("F8");
    assert!(rig.has("picker.panel"));
    rig.click("picker.plugin.pluck");
    let app = rig.app();
    assert_eq!((app.session.project.channels.len(), app.session.channel, app.plugin_windows.len(), app.session.view.tools.picker), (5, 4, 1, None));
    rig.key("Escape");
    assert!(rig.app().plugin_windows.is_empty());
    let id = rig.app().session.project.channels[4].id;
    let notes = move |rig: &Rig| -> Vec<(u32, u8, u32, f32)> {
        rig.app().session.project.patterns[0].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.key, n.len, n.vel)).collect()
    };
    let shape = |rig: &Rig| notes(rig).into_iter().map(|(start, key, ..)| (start, key)).collect::<Vec<_>>();

    // F7: the piano roll, on that channel. A point a tick, key 84 in the top row.
    rig.key("F7");
    let (c5, c6) = (rig.rect("piano.keys.key60"), rig.rect("piano.keys.key72"));
    let row = (c5.center().y - c6.center().y) / 12.0;
    let (scroll, px) = (rig.app().piano.scroll(), rig.app().piano.px_per_tick());
    // The grid begins at the gutter's right edge, on the view's time axis; the rows are spaced as the gutter's two Cs
    // an octave apart, and key 60's row is the reference for the rest.
    let at = move |tick: f32, key: f32| pos2(c5.right() + (tick - scroll) * px, c5.center().y - (key - 60.0) * row);
    // The pencil: a click is a note on the grid; with Alt, off it.
    rig.click_at(at(3.0, 60.0), json!({}));
    rig.click_at(at(99.0, 62.0), json!({}));
    rig.click_at(at(208.0, 64.0), json!({"alt": true}));
    assert_eq!(shape(&rig), [(0, 60), (96, 62), (208, 64)]);
    // The stamp: a click is a chord from that key up.
    rig.click("piano.stamp");
    rig.click("piano.stamp.1");
    assert_eq!(rig.app().session.view.piano.stamp, "major");
    rig.click_at(at(390.0, 60.0), json!({}));
    rig.click("piano.stamp");
    rig.click("piano.stamp.0");
    assert_eq!(shape(&rig), [(0, 60), (96, 62), (208, 64), (384, 60), (384, 64), (384, 67)]);

    // The select tool: a box around the first two, which then move together when one is dragged.
    rig.click("piano.tool.select");
    rig.drag(at(170.0, 63.6), at(1.0, 59.2));
    assert_eq!(rig.app().piano.selected, [0, 1]);
    rig.drag(at(12.0, 60.0), at(108.0, 61.0));
    assert_eq!(shape(&rig)[..3], [(96, 61), (192, 63), (208, 64)]);
    // Keys transpose and nudge the selection: a semitone, an octave, a grid step.
    chord(&mut rig, "shift", "ArrowUp");
    chord(&mut rig, "ctrl", "ArrowUp");
    chord(&mut rig, "shift", "ArrowRight");
    assert_eq!(shape(&rig)[..3], [(120, 74), (216, 76), (208, 64)]);
    chord(&mut rig, "ctrl", "ArrowDown");
    chord(&mut rig, "shift", "ArrowLeft");
    assert_eq!(shape(&rig)[..3], [(96, 62), (192, 64), (208, 64)]);
    // The same from the Tools menu's Transpose submenu, and back by key.
    for id in ["piano.tools", "piano.menu.transpose", "piano.menu.transpose.octaveUp"] {
        rig.click(id);
    }
    assert_eq!(shape(&rig)[..3], [(96, 74), (192, 76), (208, 64)]);
    chord(&mut rig, "ctrl", "ArrowDown");

    // The lane under the grid: a note's stem dragged down is a softer note.
    let lane = rig.rect("piano.lane");
    let stem = pos2(at(97.0, 60.0).x, lane.bottom() - notes(&rig)[0].3 * lane.height());
    rig.drag(stem, pos2(stem.x, lane.bottom() - lane.height() * 0.25));
    let vel = notes(&rig)[0].3;
    assert!((0.15..0.35).contains(&vel) && notes(&rig)[1].3 > 0.7, "{vel}");

    // Tools > Quantise…: the dialog, on the one note that is off the grid.
    rig.click("piano.note2");
    assert_eq!(rig.app().piano.selected, [2]);
    rig.click("piano.tools");
    rig.click("piano.menu.dialog.quantize");
    assert!(rig.has("piano.dialog.grid") && rig.has("piano.dialog.strength"));
    rig.click("piano.dialog.go");
    assert!(rig.app().session.view.piano.dialog.is_none());
    assert_eq!(shape(&rig)[..3], [(96, 62), (192, 64), (216, 64)]);

    // Back through everything to the start, and forward again: nothing is lost either way.
    let end = project(&rig);
    let undone = undo_all(&mut rig);
    assert!(project(&rig) == begin, "undo ({undone} steps) is the project as it began");
    assert_eq!(redo_all(&mut rig), undone);
    assert!(project(&rig) == end, "redo is the project as it was left");
    let _ = std::fs::remove_dir_all(dir);
}

/// The level of what is bright in `sound` (its sample-to-sample change) over `len` seconds from `from`.
pub(super) fn brightness(sound: &(Vec<f32>, f64), from: f64, len: f64) -> f32 {
    let (at, n) = ((from * sound.1) as usize, (len * sound.1) as usize);
    let part = &sound.0[at.min(sound.0.len())..(at + n).min(sound.0.len())];
    (part.windows(2).map(|pair| (pair[1] - pair[0]).powi(2)).sum::<f32>() / part.len().max(1) as f32).sqrt()
}

#[test]
fn journey_3_mixing_routing_effects_presets_sidechain_and_automation() {
    use loopcraft_engine::userpresets;
    use loopcraft_project::PluginKind;
    let (mut rig, dir) = start("journey3", |_| {});
    for step in [0, 4, 8, 12] {
        rig.click(&format!("rack.0.step{step}"));
    }
    let hat = rig.rect("rack.2.name").center();
    rig.pick(hat, "rack.2.menu", "fillEach2Steps");
    let insert = |rig: &Rig, channel: usize| rig.app().session.project.channels[channel].insert;
    assert_eq!((insert(&rig, 0), insert(&rig, 2)), (1, 3), "each drum starts on a track of its own");

    // The rack's target display: the wheel and a drag pick the mixer track.
    rig.send("ui.scroll", json!({"id": "rack.2.insert", "dy": 50}));
    assert_eq!(insert(&rig, 2), 4);
    let target = rig.rect("rack.3.insert").center();
    rig.drag(target, target - egui::vec2(0.0, 40.0));
    assert!(insert(&rig, 3) > 4, "dragging up is a higher track: {}", insert(&rig, 3));

    // Four bars of the pattern in the playlist.
    rig.click("playlist.tool.paint");
    let (grid, y) = (rig.rect("playlist.grid"), rig.rect("playlist.track0.name").center().y);
    rig.drag(pos2(grid.left() + 3.0, y), pos2(grid.left() + 220.0, y));
    rig.click("playlist.tool.draw");
    let bars = clips(&rig).len();
    assert!(bars >= 3, "{:?}", clips(&rig));

    // An effect from the empty slot's list: it lands in the slot and its editor opens.
    rig.click("mixer.4.select");
    rig.click("mixer.slot0");
    rig.click("mixer.slot0.menu.filter");
    let effect = |rig: &Rig, insert: usize, slot: usize| rig.app().session.project.mixer[insert].effects[slot].plugin.clone();
    assert_eq!((effect(&rig, 4, 0).kind, rig.app().plugin_windows.len()), (PluginKind::Filter, 1));
    // Its knobs turn: dragged down the cutoff is lower, and a double-click is the default again.
    let cutoff = PluginKind::Filter.param_index("cutoff").unwrap();
    let (open, knob) = (effect(&rig, 4, 0).get(cutoff), rig.rect("plugin.Effect(4, 0).cutoff").center());
    rig.drag(knob, knob + egui::vec2(0.0, 40.0));
    let dark = effect(&rig, 4, 0).get(cutoff);
    assert!(dark < open - 0.1, "{open} -> {dark}");
    rig.double_click("plugin.Effect(4, 0).cutoff");
    assert_eq!(effect(&rig, 4, 0).get(cutoff), open);
    rig.drag(knob, knob + egui::vec2(0.0, 40.0));
    assert_eq!(effect(&rig, 4, 0).get(cutoff), dark);

    // A preset of one's own, saved from the slot's menu and loaded on another track's filter.
    let slot = rig.rect("mixer.slot0").center();
    rig.click_at(slot, json!({"button": "secondary"}));
    rig.click("mixer.slot0.menu.presets");
    rig.click("mixer.slot0.menu.preset.save");
    rig.text("Dark");
    rig.key("Enter");
    assert_eq!(userpresets::of(PluginKind::Filter, None), ["Dark"], "{}", rig.app().status);
    rig.click("mixer.5.select");
    rig.click("mixer.slot0");
    rig.click("mixer.slot0.menu.filter");
    assert_eq!(effect(&rig, 5, 0).get(cutoff), open);
    rig.click_at(slot, json!({"button": "secondary"}));
    rig.click("mixer.slot0.menu.presets");
    rig.click("mixer.slot0.menu.preset.own0");
    assert_eq!(effect(&rig, 5, 0).params, effect(&rig, 4, 0).params, "{}", rig.app().status);
    rig.key("Escape");

    // A sidechain: a compressor on the hats, its detector set to the key, and the kick's track
    // sent there from the knob at the foot of the hats' strip.
    rig.click("mixer.4.select");
    rig.click("mixer.slot1");
    rig.click("mixer.slot1.menu.compressor");
    let detector = PluginKind::Compressor.param_index("detector").unwrap();
    rig.click("plugin.Effect(4, 1).detector");
    assert_eq!(effect(&rig, 4, 1).get(detector), 1.0, "the detector listens to the sidechain");
    rig.key("Escape");
    assert_eq!(rig.app().plugin_windows, [crate::PluginTarget::Effect(4, 0)], "Escape closes the plugin window in front");
    rig.click("mixer.1.select");
    let send = rig.rect("mixer.4.send").center();
    rig.pick(send, "mixer.4.send.menu", "sidechainToThisTrack");
    let sends: Vec<_> = rig.app().session.project.mixer[1].sends.iter().map(|s| (s.to, s.sidechain, s.level)).collect();
    assert_eq!(sends, [(4, true, 1.0)]);

    // Automation: the cutoff's menu makes a clip as long as the song, flat at the knob's value.
    let knob = rig.rect("plugin.Effect(4, 0).cutoff").center();
    rig.pick(knob, "plugin.Effect(4, 0).cutoff.menu", "createAutomationClip");
    let points = |rig: &Rig| rig.app().session.project.automation[0].points.iter().map(|p| (p.tick, p.value)).collect::<Vec<_>>();
    assert_eq!(points(&rig).iter().map(|p| p.1).collect::<Vec<_>>(), [dark, dark], "{}", rig.app().status);
    rig.key("Escape");
    assert!(rig.app().plugin_windows.is_empty());
    // In the playlist a click on the clip is a point there.
    let clip = rig.rect(&format!("playlist.clip.{bars}"));
    rig.click_at(pos2(clip.center().x, clip.top() + clip.height() * 0.3), json!({}));
    assert!(points(&rig).len() == 3 && points(&rig)[1].1 > dark, "{:?}", points(&rig));
    // A double-click opens the editor (and adds nothing); the line tool lays a ramp from open to shut.
    rig.click_at(pos2(clip.left() + clip.width() * 0.25, clip.bottom() - 6.0), json!({"double": true}));
    assert_eq!((rig.app().session.view.automation.clip, points(&rig).len()), (Some(0), 3));
    let curve = rig.rect("autoedit.curve");
    rig.click_at(pos2(curve.left() + curve.width() * 0.75, curve.top() + curve.height() * 0.5), json!({}));
    assert_eq!(points(&rig).len(), 4, "the draw tool adds a point in the editor");
    rig.click("autoedit.tool.line");
    rig.drag(pos2(curve.left() + 1.0, curve.top() + 4.0), pos2(curve.right() - 1.0, curve.bottom() - 4.0));
    let ramp = points(&rig);
    assert!(ramp[0].1 > 0.9 && ramp[ramp.len() - 1].1 < 0.1 && ramp.windows(2).all(|pair| pair[0].1 >= pair[1].1), "{ramp:?}");
    rig.key("Escape");
    assert_eq!(rig.app().session.view.automation.clip, None);

    // And it is heard: the hats are bright in the first bar and dull in the last, the kick as loud.
    rig.click("transport.mode");
    rig.click("transport.play");
    let bar = 240.0 / f64::from(rig.app().session.project.tempo);
    let song = listen(&mut rig, bar * bars as f64);
    let (first, last) = (brightness(&song, 0.0, bar), brightness(&song, bar * (bars - 1) as f64, bar));
    assert!(first > last * 2.0, "the filter closes over the song: {first} then {last}");
    assert!(onset(&song, 0.0) && onset(&song, bar * (bars - 1) as f64), "the kick plays through");
    rig.click("transport.stop");
    let _ = std::fs::remove_dir_all(dir);
}

/// Writes `seconds` of a 440 Hz tone that dies away from half scale to nothing, as 16-bit mono.
pub(crate) fn write_tone(path: &std::path::Path, seconds: f32) {
    let frames = (seconds * 48_000.0) as u32;
    write_wav(path, frames, |i| (i as f32 * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.5 * (1.0 - i as f32 / frames as f32));
}

/// Writes `frames` of `sample` (the level of each frame) as 16-bit mono at 48 kHz.
pub(crate) fn write_wav(path: &std::path::Path, frames: u32, sample: impl Fn(u32) -> f32) {
    let rate = 48_000u32;
    let mut wav = [&b"RIFF"[..], &(36 + frames * 2).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
    wav.extend([&rate.to_le_bytes()[..], &(rate * 2).to_le_bytes(), &2u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &(frames * 2).to_le_bytes()].concat());
    wav.extend((0..frames).flat_map(|i| ((sample(i) * 32767.0) as i16).to_le_bytes()));
    std::fs::write(path, wav).unwrap();
}

/// A WAV file's first channel, its sample rate and its length in seconds (16, 24 or 32-bit float).
pub(super) fn read_wav(path: &std::path::Path) -> (Vec<f32>, u32, f64) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!((&bytes[..4], &bytes[8..12]), (&b"RIFF"[..], &b"WAVE"[..]), "{}", path.display());
    let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (mut at, mut format, mut data) = (12, None, None);
    while at + 8 <= bytes.len() {
        let len = word(at + 4) as usize;
        match &bytes[at..at + 4] {
            b"fmt " => {
                format = Some((u16::from_le_bytes([bytes[at + 10], bytes[at + 11]]), word(at + 12), u16::from_le_bytes([bytes[at + 22], bytes[at + 23]])))
            }
            b"data" => data = Some(&bytes[at + 8..(at + 8 + len).min(bytes.len())]),
            _ => {}
        }
        at += 8 + len + len % 2;
    }
    let ((channels, rate, bits), data) = (format.expect("a fmt chunk"), data.expect("a data chunk"));
    let width = usize::from(bits / 8);
    let sample = |frame: &[u8]| match bits {
        16 => f32::from(i16::from_le_bytes([frame[0], frame[1]])) / 32768.0,
        24 => (i32::from_le_bytes([0, frame[0], frame[1], frame[2]]) >> 8) as f32 / 8_388_608.0,
        32 => f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]),
        other => panic!("{other}-bit audio"),
    };
    let first: Vec<f32> = data.chunks_exact(width * usize::from(channels)).map(sample).collect();
    let secs = first.len() as f64 / f64::from(rate);
    (first, rate, secs)
}

pub(super) fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0, |peak, x| peak.max(x.abs()))
}

/// Lets the renders in the background finish on the harness clock.
pub(super) fn finish_jobs(rig: &mut Rig) {
    for _ in 0..60 {
        if !rig.app().session.jobs.busy() {
            break;
        }
        rig.send("harness.advance", json!({"seconds": 5}));
    }
    rig.frames(3);
    assert!(!rig.app().session.jobs.busy(), "the render never ends");
}

#[test]
fn journey_4_audio_from_the_browser_to_an_exported_file() {
    let (mut rig, dir) = start("journey4", |_| {});
    write_tone(&dir.join("sounds").join("tone.wav"), 2.0);
    let audio = |rig: &Rig, clip: usize| rig.app().session.project.clips[clip].clone();

    // The browser's Files tab: Add a folder… asks the host for it, and the sound is listed.
    chord(&mut rig, "alt", "F8");
    rig.click("browser.tab.files");
    answer(&rig, &dir.join("sounds"));
    rig.click("browser.addFolder");
    let row = |rig: &Rig, tail: &str| rig.keys("browser.").into_iter().find(|id| id.ends_with(tail));
    let folder = row(&rig, "sounds").expect("the folder is listed");
    rig.click(&folder);
    let file = row(&rig, "tone.wav").expect("the sound is listed");
    // Dragged onto the playlist it is an audio clip of its own sampler channel, as long as the sound.
    let (grid, y) = (rig.rect("playlist.grid"), rig.rect("playlist.track0.name").center().y);
    rig.send("ui.drag", json!({"from": file, "to": [grid.left() + 3.0, y]}));
    let tempo = f64::from(rig.app().session.project.tempo);
    let sampler = rig.app().session.project.channels.len() - 1;
    let clip = audio(&rig, 0);
    assert!(matches!(clip.source, ClipSource::Audio { .. }) && (clip.track, clip.start) == (0, 0), "{clip:?} {}", rig.app().status);
    assert!((f64::from(clip.len) - 2.0 * tempo / 60.0 * 96.0).abs() <= 1.0, "two seconds of sound: {} ticks", clip.len);
    chord(&mut rig, "alt", "F8");
    assert!(!rig.app().session.view.browser);

    // The handles: a fade in and out dragged along the clip, the gain dragged down (4 pixels a decibel).
    let shown = rig.rect("playlist.clip.0");
    let per_tick = shown.width() / clip.len as f32;
    let handle = rig.rect("playlist.clip.0.fadeIn").center();
    rig.drag(handle, handle + egui::vec2(96.0 * per_tick, 0.0));
    let handle = rig.rect("playlist.clip.0.fadeOut").center();
    rig.drag(handle, handle - egui::vec2(96.0 * per_tick, 0.0));
    let handle = rig.rect("playlist.clip.0.gain").center();
    rig.drag(handle, handle + egui::vec2(0.0, 24.0));
    let clip = audio(&rig, 0);
    assert!((80..=112).contains(&clip.audio.fade_in) && (80..=112).contains(&clip.audio.fade_out), "{:?}", clip.audio);
    assert!((-6.5..=-5.5).contains(&clip.audio.gain), "{}", clip.audio.gain);
    rig.double_click("playlist.clip.0.gain");
    assert_eq!(audio(&rig, 0).audio.gain, 0.0, "a double-click on the gain handle is 0 dB");
    // The clip's menu has the gain and the fades' curve too, each in a submenu.
    for (submenu, item) in [("gain", "gain-6"), ("fadeCurve", "curveSCurve")] {
        for id in ["playlist.clip.0.menu".to_string(), format!("playlist.menu.{submenu}"), format!("playlist.menu.{item}")] {
            rig.click(&id);
        }
    }
    let set = audio(&rig, 0).audio;
    assert_eq!(
        (set.gain, set.curve_in, set.curve_out),
        (-6.0, loopcraft_project::FadeCurve::SCurve, loopcraft_project::FadeCurve::SCurve),
        "{}",
        rig.app().status
    );
    rig.double_click("playlist.clip.0.gain");

    // A second clip of the sound (the menu's Duplicate), dragged back over the first, and Ctrl+F:
    // the first fades out and the second in over the overlap.
    rig.click("playlist.clip.0.menu");
    rig.click("playlist.menu.duplicate");
    assert_eq!((audio(&rig, 1).start, audio(&rig, 1).source.clone()), (clip.len, clip.source.clone()));
    let second = rig.rect("playlist.clip.1");
    let hold = pos2(second.center().x, second.bottom() - 6.0);
    rig.drag(hold, hold - egui::vec2(96.0 * per_tick, 0.0));
    let start = audio(&rig, 1).start;
    assert!(start < clip.len && start > clip.len - 200, "the second clip overlaps the first: {start}");
    chord(&mut rig, "ctrl", "F");
    let (a, b) = (audio(&rig, 0), audio(&rig, 1));
    assert_eq!((a.audio.fade_out, b.audio.fade_in), (clip.len - start, clip.len - start), "{}", rig.app().status);

    // Shift+drag on a clip's end stretches it: longer, the same audio.
    let second = rig.rect("playlist.clip.1");
    let end = pos2(second.right() - 1.0, second.bottom() - 6.0);
    rig.send("ui.drag", json!({"from": [end.x, end.y], "to": [end.x + 96.0 * per_tick, end.y], "shift": true}));
    let b = audio(&rig, 1);
    assert!(b.audio.stretch > 1.1 && b.len > clip.len + 48, "stretch {} len {} {}", b.audio.stretch, b.len, rig.app().status);

    // Split at the playhead: the ruler sets the song position (in song mode), Ctrl+E cuts the selected clip there.
    rig.click("transport.mode");
    let ruler = rig.rect("playlist.ruler");
    rig.click_at(pos2(rig.rect("playlist.grid").left() + 96.0 * per_tick + 1.0, ruler.center().y), json!({}));
    assert_eq!(rig.app().transport.tick, 96.0);
    let first = rig.rect("playlist.clip.0");
    rig.click_at(pos2(first.left() + 6.0, first.bottom() - 6.0), json!({}));
    assert_eq!(rig.app().playlist.selected, [0]);
    chord(&mut rig, "ctrl", "E");
    let parts: Vec<_> = rig.app().session.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect();
    assert!(parts.len() == 3 && parts.contains(&(0, 96, 0)) && parts.contains(&(96, clip.len - 96, 96)), "{parts:?}");

    // The audio editor, from the clip's menu: a region selected, normalised and reversed. Closing
    // the editor applies its edits as one new file the channel points at; the original stays as it was.
    // (The short part has no room for its menu's corner: Alt+right-click opens it.)
    rig.click_at(pos2(first.left() + 6.0, first.bottom() - 6.0), json!({"button": "secondary", "alt": true}));
    rig.click("playlist.menu.edit");
    assert_eq!(rig.app().session.view.audio_editor.channel, Some(rig.app().session.project.channels[sampler].id));
    let wave = rig.rect("audioedit.wave");
    rig.drag(pos2(wave.left() + wave.width() * 0.25, wave.center().y), pos2(wave.left() + wave.width() * 0.75, wave.center().y));
    let selection = rig.app().session.view.audio_editor.selection;
    assert!(selection.is_some(), "a drag over the waveform selects");
    rig.click("audioedit.op.normalize");
    rig.click("audioedit.op.reverse");
    rig.key("Escape");
    assert_eq!(rig.app().session.view.audio_editor.channel, None);
    let edited = rig.app().session.project.channels[sampler].plugin.sample.clone();
    assert!(edited.contains("edit 1") && std::path::Path::new(&edited).is_file(), "{edited} {}", rig.app().status);
    let (tone, rate, secs) = read_wav(std::path::Path::new(&edited));
    let at = |part: f64| (part * secs * f64::from(rate)) as usize;
    assert!((secs - 2.0).abs() < 0.01 && (peak(&tone) - 1.0).abs() < 0.02, "{secs} s, peak {}", peak(&tone));
    assert!(peak(&tone[at(0.26)..at(0.3)]) < peak(&tone[at(0.7)..at(0.74)]) * 0.6, "the region plays backwards: it swells");
    assert!(peak(&tone[at(0.0)..at(0.2)]) <= 0.51 && peak(&read_wav(&dir.join("sounds").join("tone.wav")).0) <= 0.51, "the rest is untouched");

    // Consolidate to audio, from the clip's menu: the dialog, a render in the background, and
    // the clip plays the new file.
    let before = rig.app().session.project.clips.len();
    rig.click("playlist.clip.1.menu");
    rig.click("playlist.menu.consolidate");
    rig.click("piano.dialog.go");
    finish_jobs(&mut rig);
    let project = rig.app().session.project.clone();
    let rendered: Vec<_> = project.channels.iter().filter(|c| c.plugin.sample.contains("Consolidated")).map(|c| c.id).collect();
    assert_eq!((rendered.len(), project.clips.len()), (1, before), "{}", rig.app().status);
    assert!(project.clips.iter().any(|c| c.source == ClipSource::Audio { channel: rendered[0] }));

    // File > Export > WAV file…: 16 bit, as a job in the background, and the strip says when it is done.
    answer(&rig, &dir.join("picked 1"));
    for id in ["menu.file", "menu.file.sub.export", "menu.file.export", "export.bits.16", "export.go"] {
        rig.click(id);
    }
    assert!(rig.app().session.view.export.is_none(), "{}", rig.app().status);
    finish_jobs(&mut rig);
    // (Job 1 was the consolidation.)
    assert!(rig.has("jobs.done.2") && rig.has("jobs.done.2.dismiss"), "the render strip tells that the export is done");
    let song_secs = inspect(&mut rig)["transport"]["song_secs"].as_f64().unwrap();
    let (exported, rate, secs) = read_wav(&dir.join("picked 1.wav"));
    assert!(rate == 44100 && secs >= song_secs - 0.01 && secs <= song_secs + 4.1, "{secs} s of a {song_secs} s song");
    assert!((0.05..=1.0).contains(&peak(&exported)), "peak {}", peak(&exported));
    let _ = std::fs::remove_dir_all(dir);
}

/// Plays `beats` of the song on the harness clock; where that leaves the playhead, to the nearest tick.
pub(super) fn advance(rig: &mut Rig, beats: f64) -> u32 {
    let seconds = beats * 60.0 / f64::from(rig.app().session.project.tempo);
    rig.send("harness.advance", json!({"seconds": seconds}))["tick"].as_f64().unwrap().round() as u32
}

/// A key of the typing keyboard held for `beats`.
pub(super) fn hold(rig: &mut Rig, key: &str, beats: f64) {
    rig.send("ui.key", json!({"key": key, "action": "down"}));
    advance(rig, beats);
    rig.send("ui.key", json!({"key": key, "action": "up"}));
}

/// Picks `item` of the main menu `menu`.
pub(super) fn menu(rig: &mut Rig, menu: &str, item: &str) {
    rig.click(&format!("menu.{menu}"));
    rig.click(&format!("menu.{item}"));
}

/// (start, key, len) of the selected channel's notes in the selected pattern, in order.
pub(super) fn taken(rig: &Rig) -> Vec<(u32, u8, u32)> {
    let session = &rig.app().session;
    let id = session.project.channels[session.channel].id;
    let mut notes: Vec<_> = session.project.patterns[session.pattern].notes.get(&id).into_iter().flatten().map(|n| (n.start, n.key, n.len)).collect();
    notes.sort_unstable();
    notes
}

#[test]
fn journey_5_recording_from_the_typing_keyboard() {
    use loopcraft_engine::recopts::LeadIn;
    let (mut rig, dir) = start("journey5", |_| {});
    let options = |rig: &Rig| rig.app().session.record;

    // Record armed, the count-in on, Play: one bar is counted in while the song waits at its start.
    rig.click("transport.record");
    menu(&mut rig, "options", "options.precount");
    assert!(rig.app().recording && options(&rig).precount);
    rig.click("transport.play");
    assert_eq!((advance(&mut rig, 2.0), rig.app().lead), (0, LeadIn::Count));
    hold(&mut rig, "X", 0.5);
    assert!(taken(&rig).is_empty(), "what is played over the count-in is not kept");
    // The bar is over half a beat on: the pattern plays, and a C held for a beat from there is a note on the grid.
    assert_eq!((advance(&mut rig, 2.0), rig.app().lead), (48, LeadIn::None));
    hold(&mut rig, "Z", 1.0);
    rig.click("transport.stop");
    assert_eq!(taken(&rig), [(48, 60, 96)], "{}", rig.app().status);
    assert!(!rig.app().transport.playing && rig.app().recording, "Stop leaves Record armed");
    // The take is one undo step.
    chord(&mut rig, "ctrl", "Z");
    assert!(taken(&rig).is_empty());

    // Step entry: with the song standing, each key is a note at the cursor a snap step long, a full stop a rest.
    menu(&mut rig, "options", "options.precount");
    menu(&mut rig, "options", "options.stepEdit");
    for _ in 0..3 {
        rig.click("snap");
    }
    assert!(options(&rig).step_edit && !options(&rig).precount && rig.app().session.view.snap == loopcraft_engine::views::Snap::Beat);
    for key in ["Z", "C", "Period", "B"] {
        rig.key(key);
    }
    assert_eq!(taken(&rig), [(0, 60, 96), (96, 64, 96), (288, 67, 96)], "{}", rig.app().status);
    assert!(!rig.app().transport.playing);
    menu(&mut rig, "options", "options.stepEdit");

    // Loop record with Blend off: each lap replaces what it passes over, the step-entered notes too.
    menu(&mut rig, "options", "options.blendNotes");
    assert!(!options(&rig).blend_notes && options(&rig).loop_record && !options(&rig).step_edit);
    rig.click("transport.play");
    advance(&mut rig, 1.0);
    hold(&mut rig, "Z", 1.0);
    // Into the second lap, which is a whole one: a D on its second beat (the snap is a beat still).
    assert_eq!(advance(&mut rig, 2.0 + 1.0), 96);
    hold(&mut rig, "X", 0.5);
    // And on into the third: only what the second lap played is left.
    assert_eq!(advance(&mut rig, 2.5 + 0.5), 48);
    assert_eq!(taken(&rig), [(96, 62, 96)], "{}", rig.app().status);
    rig.click("transport.stop");
    assert_eq!(taken(&rig), [(96, 62, 96)]);

    // Free playing with Record off is remembered: Tools > Dump score log writes it into a new pattern.
    rig.click("transport.record");
    assert!(!rig.app().recording);
    chord(&mut rig, "ctrl", "F4");
    assert!(rig.app().session.pattern == 1 && taken(&rig).is_empty());
    for key in ["Z", "C", "B"] {
        hold(&mut rig, key, 0.5);
    }
    assert!(taken(&rig).is_empty(), "nothing is written while Record is off");
    dump_score_log(&mut rig, 2);
    let keys: Vec<u8> = taken(&rig).iter().map(|note| note.1).collect();
    assert!(keys.ends_with(&[60, 64, 67]), "the log holds what was played, in order: {:?} {}", taken(&rig), rig.app().status);
    assert!(taken(&rig).windows(2).all(|pair| pair[0].0 < pair[1].0));
    let _ = std::fs::remove_dir_all(dir);
}

/// Tools ▸ Dump score log to selected pattern ▸ Last `minutes` minutes.
fn dump_score_log(rig: &mut Rig, minutes: u32) {
    for id in ["menu.tools", "menu.tools.sub.dumpScoreLog", &format!("menu.tools.dumpScoreLog.{minutes}")] {
        rig.click(id);
    }
}

#[test]
fn the_tools_menu_recovers_the_score_log_of_the_window_picked() {
    let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
    rig.run("transport.tempo", json!({"bpm": 120}));
    rig.run("pattern.add", json!({}));
    // Bass nine minutes and piano one minute before now on the app's own clock, each held a second.
    let now = rig.app().now;
    for (channel, key, at) in [(0, 40, now - 540.0), (1, 72, now - 60.0)] {
        rig.run("record.key", json!({"channel": channel, "key": key, "seconds": at}));
        rig.run("record.key", json!({"channel": channel, "key": key, "on": false, "seconds": at + 1.0}));
    }
    let dumped = |rig: &Rig| {
        let session = &rig.app().session;
        let mut notes: Vec<_> = session.project.patterns[session.pattern].notes.iter().flat_map(|(ch, n)| n.iter().map(|n| (*ch, n.start, n.key))).collect();
        notes.sort_unstable();
        notes
    };
    let ids = (rig.app().session.project.channels[0].id, rig.app().session.project.channels[1].id);

    dump_score_log(&mut rig, 2);
    assert_eq!(dumped(&rig), [(ids.1, 0, 72)], "two minutes: only the piano {}", rig.app().status);
    rig.run("edit.undo", json!({}));
    assert!(dumped(&rig).is_empty());
    dump_score_log(&mut rig, 10);
    assert_eq!(dumped(&rig), [(ids.0, 0, 40), (ids.1, 480 * 192, 72)], "ten minutes: both, eight minutes apart {}", rig.app().status);
}

#[test]
fn rack_input_channel_sixteen_is_reachable_at_double_scale() {
    let dir = sandbox("rack-input-scroll");
    for keyboard in [false, true] {
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let count = if keyboard { 16 } else { 1 };
        let ports: Vec<_> = (1..=count).map(|n| format!("Keys {n:02}")).collect();
        session.execute("options.set", &json!({"midi_inputs": ports})).unwrap();
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(512.0, 300.0), 2.0, |app| app);
        let port = format!("rack.0.menu.input.{}", count - 1);
        let last = format!("{port}.ch16");
        if keyboard {
            rig.send("ui.focus", json!({"id":"rack.0.name"}));
            chord(&mut rig, "shift", "F10");
            let letter = letter_of(&rig, "rack.0.menu.input");
            rig.key(&letter);
            for (key, expected) in [("End", port.as_str()), ("ArrowUp", "rack.0.menu.input.14"), ("ArrowDown", port.as_str())] {
                rig.key(key);
                assert_eq!(on(&rig), expected);
                assert!(!out_of_sight(&rig, expected) && rig.h.ctx.content_rect().contains_rect(rig.rect(expected)), "{key} focused a clipped port");
            }
            rig.key("ArrowRight");
            rig.key("End");
            assert_eq!(on(&rig), last);
            assert!(rig.h.ctx.content_rect().contains_rect(rig.rect(&last)));
            rig.key("Enter");
        } else {
            rig.click_at(rig.rect("rack.0.name").center(), json!({"button": "secondary"}));
            rig.click("rack.0.menu.input");
            rig.click(&port);
            rig.click(&last);
        }
        assert_eq!(rig.app().session.project.input_channels(ports.last().unwrap(), 15), [0]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The key of the control the keyboard is on; empty when it is on none.
pub(super) fn on(rig: &Rig) -> String {
    rig.focused().unwrap_or_default()
}

#[test]
fn journey_6_the_keyboard_alone() {
    let (mut rig, dir) = start("journey6", |session| session.view.welcome = true);
    // The welcome window: arrows move the highlight (it starts on New empty project), Enter opens.
    rig.key("ArrowDown");
    rig.key("ArrowUp");
    rig.key("Enter");
    assert!(!rig.app().session.view.welcome && rig.app().session.project.channels.len() == 4);

    // A beat by keys: Ctrl+F6 goes from panel to panel, Tab walks the controls of one in the
    // order they are laid out (a row of the rack is two stops: its controls, then its steps) and
    // Enter presses the one the keyboard is on. The kick's first step, then every fourth: Ctrl+Right is a beat on.
    let focused = |rig: &Rig, id: &str| rig.focused().as_deref() == Some(id);
    // Ctrl+F6 lands on a panel's title (L-233).
    let mut keys = 0;
    while !focused(&rig, "panel.channelRack.tab") {
        chord(&mut rig, "ctrl", "F6");
        keys += 1;
        assert!(keys < 8, "Ctrl+F6 never reaches the channel rack");
    }
    while !focused(&rig, "rack.0.step0") {
        rig.key("Tab");
        keys += 1;
        assert!(keys < 16, "Tab never reaches the rack's steps");
    }
    for step in [0, 4, 8, 12] {
        assert!(focused(&rig, &format!("rack.0.step{step}")), "a beat on is step {step}");
        rig.key("Enter");
        chord(&mut rig, "ctrl", "ArrowRight");
    }
    assert_eq!(steps(&rig, 0, 0), [0, 4, 8, 12], "{keys} keys to the first step");
    // The hat's steps are the same Tab stop two rows down: every second step, by the arrows alone.
    rig.key("Home");
    for _ in 0..2 {
        rig.key("ArrowDown");
    }
    for _ in 0..12 {
        rig.key("ArrowLeft");
    }
    for step in [0, 2, 4, 6] {
        assert!(focused(&rig, &format!("rack.2.step{step}")), "two steps on is step {step}");
        rig.key("Space");
        rig.key("ArrowRight");
        rig.key("ArrowRight");
    }
    assert_eq!(steps(&rig, 0, 2), [0, 2, 4, 6]);
    // The row's own menu opens on its name with Shift+F10: the steps turn a place to the right.
    rig.key("Tab");
    chord(&mut rig, "shift", "Tab");
    chord(&mut rig, "shift", "Tab");
    for _ in 0..5 {
        rig.key("ArrowRight");
    }
    assert!(focused(&rig, "rack.2.select"));
    rig.key("ArrowLeft");
    chord(&mut rig, "shift", "F10");
    assert_eq!(on(&rig), "rack.2.menu.rename");
    // A row's own letter picks it at once (L-192): Rotate right's.
    let letter = letter_of(&rig, "rack.2.menu.rotateRight");
    rig.key(&letter);
    assert!(!rig.has("rack.2.menu.rotateRight") && steps(&rig, 0, 2) == [1, 3, 5, 7], "{:?} {}", steps(&rig, 0, 2), rig.app().status);
    chord(&mut rig, "ctrl", "Z");

    // What has no control in reach has a key or a menu. Record is armed by its key.
    rig.key("Escape");
    chord(&mut rig, "shift", "R");
    assert!(rig.app().session.live.armed, "Shift+R arms Record");
    chord(&mut rig, "shift", "R");
    assert!(!rig.app().session.live.armed);
    // The menu bar: F10 puts the keyboard on it, the arrows go along it and into a menu, an entry's
    // own letter chooses it (L-192). Options > Step edit, and off again by its key. The pick gives the keyboard
    // back to the control that held it before the menu bar took it (L-230).
    let before = on(&rig);
    rig.key("F10");
    assert_eq!(on(&rig), "menu.file");
    for _ in 0..5 {
        rig.key("ArrowRight");
    }
    assert_eq!(on(&rig), "menu.options");
    rig.key("ArrowDown");
    assert!(rig.has("menu.options.stepEdit") && on(&rig).starts_with("menu.options."), "{}", on(&rig));
    let letter = letter_of(&rig, "menu.options.stepEdit");
    rig.key(&letter);
    assert!(rig.app().session.record.step_edit && !rig.has("menu.options.stepEdit") && on(&rig) == before, "{} after, {before} before", on(&rig));
    chord(&mut rig, "ctrl", "E");
    assert!(!rig.app().session.record.step_edit, "Ctrl+E is Step edit");
    // Tools is the menu after Options: its Macros are a submenu (Right goes in, Escape comes out), and the
    // riff machine opens from it and closes by Escape.
    rig.key("F10");
    for _ in 0..6 {
        rig.key("ArrowRight");
    }
    assert_eq!(on(&rig), "menu.tools");
    rig.key("ArrowDown");
    for _ in 0..30 {
        if on(&rig) == "menu.tools.sub.macros" {
            break;
        }
        rig.key("ArrowDown");
    }
    assert_eq!(on(&rig), "menu.tools.sub.macros");
    rig.key("ArrowRight");
    assert_eq!(on(&rig), "menu.transport.cancelRecording");
    rig.key("Escape");
    assert!(on(&rig) == "menu.tools.sub.macros" && !rig.has("menu.transport.cancelRecording") && rig.has("menu.tools.riffMachine"), "{}", on(&rig));
    let letter = letter_of(&rig, "menu.tools.riffMachine");
    rig.key(&letter);
    assert!(rig.app().session.view.composer.riff.is_some(), "{}", rig.app().status);
    rig.key("Escape");
    assert!(rig.app().session.view.composer.riff.is_none());
    // Alt with a menu's letter opens it at once; Escape closes it.
    chord(&mut rig, "alt", "V");
    assert!(rig.has("menu.view.mixer"));
    rig.key("Escape");
    assert!(!rig.has("menu.view.mixer"));

    // Transport by keys: Space plays and stops (once Escape has taken the keys back from the
    // step that had them), L is pattern/song, Ctrl+F4 a new pattern, Ctrl+Z undoes it.
    rig.key("Escape");
    rig.key("Space");
    assert!(rig.app().transport.playing);
    rig.key("Space");
    assert!(!rig.app().transport.playing);
    rig.key("L");
    assert!(rig.app().session.song_mode);
    rig.key("L");
    chord(&mut rig, "ctrl", "F4");
    assert_eq!(rig.app().session.project.patterns.len(), 2);
    chord(&mut rig, "ctrl", "Z");
    assert_eq!(rig.app().session.project.patterns.len(), 1);
    chord(&mut rig, "ctrl+shift", "Z");
    assert_eq!(rig.app().session.project.patterns.len(), 2);
    // Tap tempo: taps two frames (half a second) apart are 120 BPM.
    for _ in 0..4 {
        let _ = rig.post("ui.key", json!({"key": "T", "ctrl": true, "shift": true}));
        rig.frames(2);
    }
    let tempo = rig.app().session.project.tempo;
    assert!((tempo - 120.0).abs() < 1.0, "tapping sets the tempo: {tempo} {}", rig.app().status);

    // Tab leaves the focus on a control. It keeps only the keys that press and adjust it (Space
    // among them): letters still run their shortcuts, and Escape hands Space back to the transport.
    rig.key("Tab");
    rig.key("Tab");
    rig.key("L");
    assert!(rig.app().session.song_mode, "a letter is a shortcut whatever Tab has focused");
    rig.key("L");
    rig.key("Escape");
    rig.key("Space");
    assert!(rig.app().transport.playing, "Space plays again once Escape has let the control go");
    rig.key("Space");
    assert!(!rig.app().transport.playing);

    // The workspace windows by their keys: each closes and opens again.
    let shown = |rig: &Rig| {
        let view = &rig.app().session.view;
        [view.playlist, view.channel_rack, view.piano_roll, view.mixer, view.browser]
    };
    let before = shown(&rig);
    for (n, (held, key)) in [("", "F5"), ("", "F6"), ("", "F7"), ("", "F9"), ("alt", "F8")].into_iter().enumerate() {
        chord(&mut rig, held, key);
        assert_eq!(shown(&rig)[n], !before[n], "{key} toggles its window");
        chord(&mut rig, held, key);
        assert_eq!(shown(&rig), before, "{key} again puts it back");
    }

    // Every dialog and tool window that has a key opens by it and closes by Escape, and the
    // transport keys work again at once: no window keeps the keyboard.
    let open: [(&str, &str, fn(&loopcraft_engine::View) -> bool); 4] = [
        ("", "F8", |view| view.tools.picker.is_some()),
        ("ctrl", "F8", |view| view.tools.picker.is_some()),
        ("ctrl", "R", |view| view.export.is_some()),
        ("ctrl", "F", |view| view.browser),
    ];
    for (held, key, is_open) in open {
        chord(&mut rig, held, key);
        assert!(is_open(&rig.app().session.view), "{held}+{key} opens its window");
        rig.key("Escape");
        if key != "F" {
            assert!(!is_open(&rig.app().session.view), "Escape closes what {held}+{key} opened");
        }
        rig.key("Space");
        assert!(rig.app().transport.playing, "Space plays after {held}+{key} and Escape");
        rig.key("Space");
        assert!(!rig.app().transport.playing);
    }
    // A text field keeps the keys only while it is typed in: Ctrl+F types into the browser's
    // search (Space is a space there), Escape leaves it and clears it.
    chord(&mut rig, "ctrl", "F");
    rig.text("hat");
    rig.key("Space");
    assert!(!rig.app().transport.playing && rig.app().session.view.browser);
    rig.key("Escape");
    rig.key("Space");
    assert!(rig.app().transport.playing, "the search field lets go of the keys once it is left");
    rig.key("Space");
    chord(&mut rig, "alt", "F8");

    // The rename prompt: F2, type, Enter; and F2, Escape leaves the name alone.
    rig.key("F2");
    assert!(rig.has("prompt.text"));
    rig.text("Verse");
    rig.key("Enter");
    let name = |rig: &Rig| rig.app().session.project.patterns[rig.app().session.pattern].name.clone();
    assert_eq!((name(&rig).as_str(), rig.has("prompt.text")), ("Verse", false));
    rig.key("F2");
    rig.text("Other");
    rig.key("Escape");
    assert_eq!((name(&rig).as_str(), rig.has("prompt.text")), ("Verse", false));
    // Find next empty takes the empty pattern after the selected one, not the one before it, and
    // asks its name: from the selector's list, and by F4. Ctrl+F4 does not ask. With no empty
    // pattern after it, it makes one. In a list longer than the window the finds stay in reach
    // above the lines, and a line far down is scrolled to.
    for _ in 0..40 {
        rig.run("pattern.add", json!({}));
    }
    let count = rig.app().session.project.patterns.len();
    for _ in 0..3 {
        rig.run("pattern.add", json!({}));
    }
    let full = count + 1;
    rig.run("note.add", json!({"pattern": full, "channel": 0, "start": 0, "key": 60}));
    let state = |rig: &Rig| (rig.has("prompt.text"), rig.app().session.pattern, rig.app().session.project.patterns.len());
    rig.click("pattern.picker");
    rig.click(&format!("pattern.picker.{full}"));
    assert_eq!(rig.app().session.pattern, full);
    rig.click("pattern.picker");
    rig.click("pattern.picker.findNextEmpty");
    assert_eq!(state(&rig), (true, full + 1, count + 3));
    rig.text("Chorus");
    rig.key("Enter");
    assert_eq!((name(&rig).as_str(), state(&rig)), ("Chorus", (false, full + 1, count + 3)));
    rig.run("pattern.select", json!({"pattern": full}));
    rig.key("F4");
    assert_eq!(state(&rig), (true, full + 1, count + 3));
    rig.key("Escape");
    rig.run("pattern.select", json!({"pattern": full}));
    rig.click("pattern.picker");
    rig.click("pattern.picker.findNextEmptyNoNaming");
    assert_eq!(state(&rig), (false, full + 1, count + 3));
    rig.run("pattern.select", json!({"pattern": full}));
    chord(&mut rig, "ctrl", "F4");
    assert_eq!(state(&rig), (false, full + 1, count + 3));
    chord(&mut rig, "ctrl", "F4");
    assert_eq!(state(&rig), (false, full + 2, count + 4));
    // In the scrolled list a line let go over the finds stays where it is (the lines scrolled away
    // under them are out of reach); let go over a line in sight, it moves there.
    let filled = |rig: &Rig| rig.app().session.project.patterns.iter().rposition(|p| !p.notes.values().all(Vec::is_empty));
    let in_sight = |rig: &Rig, n: usize| {
        let (line, find) = (rig.rect(&format!("pattern.picker.{n}")), rig.rect("pattern.picker.findNextEmptyNoNaming"));
        assert!(line.top() > find.bottom() && line.bottom() < 900.0, "line {n} at {line:?} is in sight");
        line.center()
    };
    rig.click("pattern.picker");
    let (line, find) = (in_sight(&rig, full), rig.rect("pattern.picker.findNextEmpty").center());
    rig.drag(line, find);
    assert_eq!(filled(&rig), Some(full));
    rig.key("Escape");
    rig.click("pattern.picker");
    let (line, to) = (in_sight(&rig, full), in_sight(&rig, full - 1));
    rig.drag(line, to);
    assert_eq!(filled(&rig), Some(full - 1));
    rig.key("Escape");

    // Save by Ctrl+S (the host's dialog names the file), New by Ctrl+N; the question about
    // unsaved work is answered by Escape (cancel).
    answer(&rig, &dir.join("picked 1"));
    chord(&mut rig, "ctrl", "S");
    assert!(dir.join("picked 1.loopproj").is_file() && !rig.app().session.dirty, "{}", rig.app().status);
    let count = rig.app().session.project.patterns.len();
    // From the last pattern Ctrl+F4 makes one: an unsaved change.
    rig.run("pattern.select", json!({"pattern": count - 1}));
    chord(&mut rig, "ctrl", "F4");
    chord(&mut rig, "ctrl", "N");
    assert!(rig.has("confirm.dontSave"));
    rig.key("Escape");
    assert!(!rig.has("confirm.dontSave") && rig.app().session.project.patterns.len() == count + 1);
    let _ = std::fs::remove_dir_all(dir);
}

/// The app window at another size.
pub(super) fn resize(rig: &mut Rig, width: f32, height: f32) {
    rig.set_size(egui::vec2(width, height));
    rig.frames(4);
}

/// The controls in view with one of `prefixes`: each node's key and bounds.
pub(super) fn controls(rig: &Rig, prefixes: &[&str]) -> Vec<(String, egui::Rect)> {
    let tree = rig.tree();
    let mut shown = Vec::new();
    for node in tree.keys() {
        let Some(key) = tree.key_of(node) else { continue };
        // (What a scroll area has out of sight is reached by scrolling: not a fault.)

        if !prefixes.iter().any(|prefix| key.starts_with(prefix)) || tree.clipped(node) {
            continue;
        }
        if let Some(rect) = tree.bounds_of(node) {
            shown.push((key.to_owned(), rect));
        }
    }
    shown
}

/// Whether no node keyed `key` is in view: none in the tree, or each cut by its scroll area.
fn out_of_sight(rig: &Rig, key: &str) -> bool {
    let tree = rig.tree();
    tree.find_key(key).into_iter().all(|node| tree.clipped(node))
}

/// Picks `row` of `panel`'s panel menu (`undock`, `dock`, `close`, `minimize`), whose rows are in
/// the tree only while it is open. `float` is the float toggle: `undock` where the open menu
/// offers it (the panel is docked), else `dock`.
pub(super) fn panel_row(rig: &mut Rig, panel: &str, row: &str) {
    rig.click(&format!("panel.{panel}.menu"));
    let row = match row {
        "float" if rig.has(&format!("panel.{panel}.undock")) => "undock",
        "float" => "dock",
        row => row,
    };
    rig.click(&format!("panel.{panel}.{row}"));
}

/// What is wrong with the layout at this window size: controls of the toolbar, of the panels'
/// headers and tool strips and of the open tool windows that are cut off by the window or by their
/// panel, strips whose buttons lie over one another, and editors with no room left.
fn layout_faults(rig: &Rig, size: egui::Vec2) -> Vec<String> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size).expand(0.5);
    let mut faults = Vec::new();
    // The toolbar, and the windows that float over the workspace (dialogs and tool windows).
    let whole = ["menu.", "transport.", "master.", "view.", "snap", "pattern.", "edit.", "options.metronome"];
    let floating = [
        "export.",
        "settings.",
        "picker.plugin",
        "picker.panel",
        "welcome.",
        "about.",
        "piano.dialog",
        "audioedit.",
        "autoedit.",
        "prompt.",
        "confirm.",
        "riff.",
        "chords.",
    ];
    let floating =
        ["performance.", "log.", "toolbars.", "plugins.", "files.", "remote.", "touch.", "background."].into_iter().chain(floating).collect::<Vec<_>>();
    for (id, rect) in controls(rig, &whole).into_iter().chain(controls(rig, &floating)) {
        if !screen.contains_rect(rect) {
            faults.push(format!("{id} is cut off by the window: {rect:?}"));
        }
    }
    // The workspace panels: the header's tab and menu button, then the strip of tools under it.
    let view = &rig.app().session.view;
    let floats = [view.floating.channel_rack, view.floating.mixer, view.floating.playlist, view.floating.piano_roll];
    let panels = [
        ("channelRack", view.channel_rack, &["rack.filter", "rack.add", "rack.length", "rack.swing", "rack.graph"][..], "rack.0.name"),
        ("mixer", view.mixer, &["mixer.addInsert", "mixer.layout"][..], "mixer.0.volume"),
        ("playlist", view.playlist, &["playlist.tool.", "playlist.follow", "playlist.zoom."][..], "playlist.grid"),
        (
            "pianoRoll",
            view.piano_roll,
            &["piano.tool.", "piano.channel", "piano.scale.", "piano.ghosts", "piano.stamp", "piano.view", "piano.tools"][..],
            "piano",
        ),
    ];
    for ((panel, open, strip, body), floats) in panels.into_iter().zip(floats) {
        // (The playlist and the piano roll share a place when docked: one of them is behind its tab.)
        if !open || !rig.has(body) {
            continue;
        }
        if floats {
            // A floating window may hang off the edge, as long as its title bar can be taken hold
            // of: by its grip, or by the tools on it (a drag that starts on a key moves the window).
            let grip = rig.rect(&format!("panel.{panel}.titlebar"));
            let bar = |rect: &egui::Rect| (rect.center().y - grip.center().y).abs() < grip.height() / 2.0;
            if !screen.intersects(grip) && !controls(rig, strip).iter().any(|(_, rect)| bar(rect) && screen.contains_rect(*rect)) {
                faults.push(format!("the floating {panel} is out of reach: its title bar is at {grip:?}"));
            }
            continue;
        }
        // The header ends in the panel's menu button, which every docked header has.
        let (close, tab) = (rig.rect(&format!("panel.{panel}.menu")), rig.rect(&format!("panel.{panel}.tab")));
        if !screen.contains_rect(close) || !screen.contains_rect(tab) || close.left() < tab.right() {
            faults.push(format!("the header of {panel} is cut off or folded: tab {tab:?} menu {close:?}"));
        }
        let body_rect = rig.rect(body);
        if body_rect.width() < 16.0 || body_rect.height() < 16.0 || !screen.intersects(body_rect) {
            faults.push(format!("{panel} has no room left: {body} is {body_rect:?}"));
        }
        let tools = controls(rig, strip);
        for (n, (id, rect)) in tools.iter().enumerate() {
            if !screen.contains_rect(*rect) || rect.right() > close.right() + 2.0 {
                faults.push(format!("{id} is cut off: {rect:?} in a panel that ends at {}", close.right()));
            }
            for (other, over) in &tools[n + 1..] {
                if rect.shrink(1.0).intersects(over.shrink(1.0)) && id != other {
                    faults.push(format!("{id} and {other} lie over one another: {rect:?} {over:?}"));
                }
            }
        }
    }
    faults
}

#[test]
fn journey_7_window_management_at_three_sizes_in_three_themes() {
    // As on the desktop, where the app draws its own title bar with the window's buttons.
    let (mut rig, dir) = start_with("journey7", |_| {}, |app| app.with_custom_chrome());
    let floating = |rig: &Rig| {
        let floats = rig.app().session.view.floating;
        [floats.channel_rack, floats.mixer, floats.playlist, floats.piano_roll]
    };
    // Each panel floats from its header's menu and docks again from the same menu.
    rig.key("F7");
    for (n, panel) in ["channelRack", "mixer", "playlist", "pianoRoll"].into_iter().enumerate() {
        // (The playlist and the piano roll share a place: the one behind comes forward by its tab.)
        if !rig.has(&format!("panel.{panel}.menu")) {
            rig.click(&format!("panel.{panel}.tab"));
        }
        panel_row(&mut rig, panel, "undock");
        assert!(floating(&rig)[n], "{panel} floats");
        assert!(layout_faults(&rig, egui::vec2(1400.0, 900.0)).is_empty(), "{panel} floating: {:#?}", layout_faults(&rig, egui::vec2(1400.0, 900.0)));
        panel_row(&mut rig, panel, "dock");
        assert!(!floating(&rig)[n], "{panel} docks again");
    }
    rig.click("panel.playlist.tab");

    let mut faults = Vec::new();
    for theme in ["dark", "light", "charcoal"] {
        menu(&mut rig, "options", "options.theme");
        rig.click(&format!("settings.theme.{theme}"));
        rig.key("Escape");
        assert_eq!(inspect(&mut rig)["view"]["theme"], theme);
        for (width, height) in [(1024.0, 640.0), (2560.0, 1440.0), (900.0, 1400.0), (1400.0, 900.0)] {
            resize(&mut rig, width, height);
            let size = egui::vec2(width, height);
            let mut note =
                |rig: &Rig, what: &str| faults.extend(layout_faults(rig, size).into_iter().map(|fault| format!("{theme} {width}x{height} {what}: {fault}")));
            note(&rig, "docked, playlist");
            rig.click("panel.pianoRoll.tab");
            note(&rig, "docked, piano roll");
            rig.click("panel.playlist.tab");
            // Every panel floating at once, and docked again by View > Dock all windows.
            for panel in ["channelRack", "mixer", "playlist"] {
                panel_row(&mut rig, panel, "float");
            }
            note(&rig, "floating");
            // On the widest window the playlist is dragged off to the far corner by its title bar:
            // when the window is narrow again, it is still within reach.
            if width > 2000.0 {
                let grip = rig.rect("panel.playlist.titlebar");
                rig.drag(pos2(grip.left() + 40.0, grip.center().y), pos2(width - 80.0, height - 80.0));
                assert!(rig.rect("panel.playlist.titlebar").left() > 1400.0, "a floating window is dragged by its title bar");
                resize(&mut rig, 1400.0, 900.0);
                let reach = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
                assert!(reach.intersects(rig.rect("panel.playlist.titlebar")), "the dragged window is within reach of a narrower window");
                resize(&mut rig, width, height);
            }
            chord(&mut rig, "ctrl+shift", "H");
            assert_eq!(floating(&rig), [false; 4]);
            // (That is the desk as it starts out: the piano roll is closed again, and F7 brings it back.)
            assert!(!rig.app().session.view.piano_roll);
            rig.key("F7");
            rig.click("panel.playlist.tab");
            // The tool windows and dialogs, one at a time, each opened from its menu and closed by Escape.
            let windows: [(&str, &str, fn(&loopcraft_engine::View) -> bool); 11] = [
                ("file", "", |view| view.export.is_some()),
                ("options", "options.audio", |view| view.settings.is_some()),
                ("options", "options.files", |view| view.workspace.is_some()),
                ("view", "view.performanceMonitor", |view| view.tools.performance),
                ("view", "view.pluginPicker", |view| view.tools.picker.is_some()),
                ("view", "view.touchController", |view| view.touch_controller),
                ("tools", "tools.riffMachine", |view| view.composer.riff.is_some()),
                ("tools", "tools.chordProgression", |view| view.composer.chords.is_some()),
                ("tools", "tools.controlCreator", |view| view.control_creator),
                ("help", "help.welcome", |view| view.welcome),
                ("help", "help.about", |view| view.about),
            ];
            // (In one theme: the others have the same fonts and metrics.)
            for (bar, item, open) in windows.into_iter().filter(|_| theme == "dark") {
                if item.is_empty() {
                    chord(&mut rig, "ctrl", "R");
                } else {
                    menu(&mut rig, bar, item);
                }
                assert!(open(&rig.app().session.view), "{theme} {width}x{height}: {bar} {item} opens ({})", rig.app().status);
                note(&rig, if item.is_empty() { "export" } else { item });
                rig.key("Escape");
                assert!(!open(&rig.app().session.view), "{theme} {width}x{height}: Escape closes {bar} {item}");
            }
        }
    }
    // The windows layout, as new installs start: the playlist maximised in the workspace and the
    // rack floating over it; then the mixer and the piano roll opened over them, maximised too.
    rig.run("view.layout", json!({"tiled": false}));
    for (width, height) in [(1024.0, 640.0), (2560.0, 1440.0), (900.0, 1400.0), (1400.0, 900.0)] {
        resize(&mut rig, width, height);
        let size = egui::vec2(width, height);
        faults.extend(layout_faults(&rig, size).into_iter().map(|fault| format!("windows {width}x{height}: {fault}")));
        for key in ["F9", "F7"] {
            rig.key(key);
        }
        assert!(rig.app().session.view.mixer && rig.app().session.view.piano_roll);
        faults.extend(layout_faults(&rig, size).into_iter().map(|fault| format!("windows {width}x{height}, all open: {fault}")));
        chord(&mut rig, "ctrl+shift", "H");
    }
    // (Each fault once, whatever the theme and the windows open over it.)
    let mut kinds: Vec<&str> = faults.iter().map(|fault| fault.split_once(": ").map_or(fault.as_str(), |(_, what)| what)).collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert!(faults.is_empty(), "{} layout faults, {} of a kind:\n{}\nthe first: {:?}", faults.len(), kinds.len(), kinds.join("\n"), faults.first());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tool_windows_and_dialogs_fit_a_1920x1080_window_at_twice_the_interface_scale() {
    let (mut rig, dir) = start("scaled", |session| {
        // (As the app starts: with the browser taking its part of the window.)
        session.view.browser = true;
        let wave = (0..8000).map(|i| (i as f32 * 0.02).sin() * 0.5).collect();
        session.add_sample("pad.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![wave] });
    });
    // An interface scale of 200% in a 1920×1080 window leaves half as many points to lay out in.
    let size = egui::vec2(960.0, 540.0);
    resize(&mut rig, size.x, size.y);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size).expand(0.5);
    let pad = rig.run("channel.add", json!({"kind": "sampler", "name": "Pad", "sample": "pad.wav"}))["channel"].as_u64().unwrap();
    rig.run("automation.add", json!({"target": {"type": "channel-volume", "channel": project(&rig).channels[0].id}}));
    // Each window alone: it is on the screen whole, and so is every control of it that is not
    // scrolled out of sight, where the pointer takes hold of it.
    let mut faults = Vec::new();
    let mut check = |rig: &mut Rig, what: &str, prefix: &str| {
        rig.frames(4);
        let all = rig.keys(prefix);
        let cut: Vec<String> = controls(rig, &[prefix]).into_iter().filter(|(_, rect)| !screen.contains(rect.center())).map(|(id, _)| id).collect();
        if all.is_empty() || !cut.is_empty() {
            faults.push(format!("{what}: {} controls, cut off by the window: {cut:?}", all.len()));
        }
        // The windows on screen: the dialog nodes of the tree, named by their title.
        let tree = rig.tree();
        let windows = [Role::DIALOG, Role::ALERT_DIALOG].into_iter().flat_map(|role| tree.with_role(role));
        for window in windows {
            let Some(bounds) = tree.bounds_of(window) else { continue };
            if !screen.contains_rect(bounds) {
                faults.push(format!("{what}: its window {:?} hangs off the screen: {bounds:?}", tree.name_of(window).unwrap_or_default()));
            }
        }
        // What is out of sight is scrolled to with the wheel over the window: to its far corner, here.
        let hidden = |rig: &Rig| all.iter().filter(|id| out_of_sight(rig, id)).cloned().collect::<Vec<_>>();
        let (before, over) = (hidden(rig), controls(rig, &[prefix]).first().map(|(_, rect)| rect.center()));
        if let (false, Some(over)) = (before.is_empty(), over) {
            rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dx": -4000, "dy": -4000}));
            if before.iter().all(|id| out_of_sight(rig, id)) {
                faults.push(format!("{what}: {before:?} stay out of sight when the window is scrolled"));
            }
        }
    };
    chord(&mut rig, "ctrl", "R");
    check(&mut rig, "export", "export.");
    rig.key("Escape");
    for tool in crate::pianotools::TOOLS {
        crate::pianotools::open(rig.h.state_mut(), tool.id, &json!({}));
        check(&mut rig, tool.id, "piano.dialog");
        rig.key("Escape");
        assert!(rig.app().session.view.piano.dialog.is_none(), "Escape closes the {} dialog", tool.id);
    }
    for (item, prefix) in [("tools.riffMachine", "riff."), ("tools.chordProgression", "chords.")] {
        menu(&mut rig, "tools", item);
        check(&mut rig, item, prefix);
        rig.key("Escape");
    }
    rig.run("audio.edit", json!({"channel": pad}));
    check(&mut rig, "the audio editor", "audioedit.");
    rig.key("Escape");
    rig.run("automation.edit", json!({"automation": 0}));
    check(&mut rig, "the automation editor", "autoedit.");
    rig.key("Escape");
    for (bar, item, prefix) in
        [("options", "options.general", "settings."), ("help", "help.welcome", "welcome."), ("view", "view.performanceMonitor", "performance.")]
    {
        menu(&mut rig, bar, item);
        check(&mut rig, item, prefix);
        rig.key("Escape");
    }
    assert!(faults.is_empty(), "{faults:#?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A small generator of the same numbers every run (xorshift).
pub(super) struct Dice(pub u64);

impl Dice {
    /// A number below `n`.
    pub(super) fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

/// Input that nobody waits for the reply to, and just the frames it takes to play back.
pub(super) fn jab(rig: &mut Rig, method: &str, params: Value, frames: usize) {
    drop(rig.post(method, params));
    rig.frames(frames);
}

/// What the hostile user is kept from, because it ends the session or changes what the keys are:
/// leaving the project for another (the menu bar, the welcome window), and the shortcut editor.
const SPARED: [&str; 3] = ["menu.", "welcome.", "settings.tab.keyboard"];

/// Every control on screen with one of `prefixes` (and none of `spared`), in an order of the dice's choosing: a
/// double-click, a right-click, a drag from it to anywhere, then Escape, Enter or Delete, and now
/// and then a moment of the song.
pub(super) fn hammer(rig: &mut Rig, dice: &mut Dice, prefixes: &[&str], spared: &[&str]) -> usize {
    let size = rig.size();
    let mut targets: Vec<_> =
        controls(rig, prefixes).into_iter().filter(|(id, rect)| rect.is_positive() && !spared.iter().any(|spared| id.starts_with(spared))).collect();
    for n in (1..targets.len()).rev() {
        targets.swap(n, dice.roll(n + 1));
    }
    // Bounded: of a crowded panel, the few dozen the dice put first.
    targets.truncate(24);
    for (n, (_, rect)) in targets.iter().enumerate() {
        let at = rect.center();
        jab(rig, "ui.click", json!({"x": at.x, "y": at.y, "double": true}), 5);
        jab(rig, "ui.click", json!({"x": at.x, "y": at.y, "button": "secondary"}), 4);
        let to = [dice.roll(size.x as usize), dice.roll(size.y as usize)];
        jab(rig, "ui.drag", json!({"from": [at.x, at.y], "to": to, "steps": 2}), 5);
        let key = ["Escape", "Enter", "Delete"][dice.roll(3)];
        jab(rig, "ui.key", json!({"key": key}), 2);
        if n % 8 == 0 {
            jab(rig, "harness.advance", json!({"seconds": 0.05}), 1);
        }
    }
    targets.len()
}

#[test]
fn journey_8_a_hostile_user_breaks_nothing_and_undo_goes_all_the_way_back() {
    let (mut rig, dir) = start("journey8", |_| {});
    let original = project(&rig);
    let mut dice = Dice(0x5EED_1234_ABCD_0001);
    // What is opened before each round (keys and clicks, as a user would), and the controls it is let loose on.
    let key = |held: &'static str, key: &'static str| json!({"key": key, held: true});
    let click = |id: &'static str| json!({"id": id});
    let rounds: [(&str, Vec<Value>, &[&str]); 16] = [
        ("toolbar", vec![], &["transport.", "master.", "view.", "snap", "pattern.", "edit.", "options.metronome"]),
        ("channel rack", vec![], &["rack."]),
        ("mixer", vec![], &["mixer."]),
        ("playlist", vec![], &["playlist.", "panel.", "dock."]),
        ("piano roll", vec![json!({"key": "F7"})], &["piano."]),
        ("browser", vec![key("alt", "F8")], &["browser."]),
        ("plugin picker", vec![json!({"key": "F8"})], &["picker."]),
        ("export", vec![key("ctrl", "R")], &["export."]),
        ("instrument window", vec![click("rack.0.name")], &["plugin."]),
        ("settings", vec![click("menu.options"), click("menu.options.audio")], &["settings."]),
        ("file settings", vec![click("menu.options"), click("menu.options.files")], &["files."]),
        ("touch controller", vec![click("menu.view"), click("menu.view.touchController")], &["touch."]),
        ("riff machine", vec![click("menu.tools"), click("menu.tools.riffMachine")], &["riff."]),
        ("chord progression", vec![click("menu.tools"), click("menu.tools.chordProgression")], &["chords."]),
        ("quantise dialog", vec![json!({"key": "F7"}), click("piano.tools"), click("piano.menu.dialog.quantize")], &["piano.dialog."]),
        ("about", vec![click("menu.help"), click("menu.help.about")], &["about."]),
    ];
    let (mut hit, mut edits) = (0, 0);
    for (name, open, prefixes) in rounds {
        // The desk as it starts out, with nothing holding the keyboard (a text field the last round
        // left it in would take the keys that open this one), then what the round is about.
        chord(&mut rig, "ctrl+shift", "H");
        rig.h.ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        for step in open {
            let method = if step.get("id").is_some() { "ui.click" } else { "ui.key" };
            rig.send(method, step);
        }
        let found = hammer(&mut rig, &mut dice, prefixes, &SPARED);
        assert!(found > 0, "{name}: nothing to click");
        hit += found;

        // Whatever is up is closed; the app still draws, says what state it is in, and sounds sane.
        for _ in 0..4 {
            jab(&mut rig, "ui.key", json!({"key": "Escape"}), 2);
        }
        rig.frames(2);
        assert!(rig.has("menu.file") && rig.has("transport.play"), "{name}: the app keeps drawing");
        let state = inspect(&mut rig);
        assert!(state["project"]["channels"].is_array() && !state.to_string().is_empty(), "{name}: inspect serialises");
        listen(&mut rig, 0.1);

        // Undo, all the way: the project is the one the session began with.
        let steps = rig.app().session.history().0.len();
        assert!(steps < 200, "{name}: {steps} undo steps: more than the history keeps");
        edits += steps;
        for _ in 0..steps {
            chord(&mut rig, "ctrl", "Z");
        }
        let left = rig.app().session.history().0;
        assert!(left.is_empty(), "{name}: Ctrl+Z does not get past {:?} ({})", left.last(), rig.app().status);
        assert!(project(&rig) == original, "{name}: undoing {steps} steps is not the project it began with");
    }
    assert!(hit > 200 && edits > 100, "{hit} controls were found and {edits} edits made: too few to mean anything");
    let _ = std::fs::remove_dir_all(dir);
}
