//! What a frame of the UI costs, measured headless: the app runs in a bare [`egui::Context`]
//! (no window, no GPU), the way `eframe` drives it while no screen reader listens. The `heard`
//! rows of the benchmark are the same scenes with one listening: egui builds its AccessKit tree
//! and the controls describe themselves; only then is there a tree whose nodes the `controls`
//! column can count.
//!
//! The benchmark prints the table (times need a release build):
//!
//! ```text
//! cargo test --release -p loopcraft-ui-egui perf::bench -- --ignored --nocapture
//! ```
//!
//! The tests beside it hold what must not creep back up (frames while idle, and that a project
//! twice as large shows no more than the large one): counts and relations, so they are the same
//! on every machine.

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft::host::ScriptedFiles;
use craft::ui::runtime::windows::WindowHost;
use craft::window::system::NoWindows;
use eframe::App;
use egui::{Event, Pos2, Rect, vec2};
use loopcraft_dsp::AudioBuffer;
use loopcraft_engine::{Session, prefs, views, workspace};
use loopcraft_project::{
    AutoPoint, AutomationClip, Channel, Clip, ClipSource, EffectSlot, Insert, Marker, Note, PPQ, Pattern, Plugin, PluginKind, Project, STEP, Send, Target,
    Track,
};
use serde_json::json;

use crate::browser::model::Tab;
use crate::{LoopcraftApp, Panel, PluginTarget};

/// The viewport shared by every benchmark scene and frame-budget test. Keep the same area
/// visible across runs so changes in the number of controls and draw calls are comparable.
const SIZE: egui::Vec2 = vec2(1600.0, 900.0);
const DT: f32 = 1.0 / 60.0;
const BAR: u32 = PPQ * 4;
/// How much more than the large project's figure a project twice as large may show: one part in this many.
const SLACK: usize = 20;

/// The app in a bare egui context.
struct Rig {
    ctx: egui::Context,
    frame: eframe::Frame,
    app: LoopcraftApp,
    /// The last frame's shapes and when it asked to be painted again.
    shapes: Vec<egui::epaint::ClippedShape>,
    repaint: Duration,
}

/// One frame's cost: laying the UI out, turning its shapes into triangles, and how much there was.
#[derive(Clone, Copy, Default)]
struct Cost {
    ui: Duration,
    tessellate: Duration,
    shapes: usize,
    vertices: usize,
    /// The nodes of the access tree; none while nothing listens.
    controls: usize,
}

fn count(shape: &egui::Shape) -> usize {
    match shape {
        egui::Shape::Noop => 0,
        egui::Shape::Vec(shapes) => shapes.iter().map(count).sum(),
        egui::Shape::PaintChunk(parts) => parts.iter().map(|part| count(&part.shape)).sum(),
        _ => 1,
    }
}

impl Rig {
    fn new(mut session: Session) -> Self {
        crate::rig::tiled(&mut session);
        let ctx = egui::Context::default();
        let mut app = LoopcraftApp::new(session).install_on(&ctx, Arc::new(NoWindows)).expect("the runtime installs on a bare context");
        // A scripted service answers every pick, so no native dialog can open.
        app.attach_files(Arc::new(ScriptedFiles::new()));
        let mut rig = Rig { ctx, frame: eframe::Frame::_new_kittest(), app: app.with_custom_chrome(), shapes: Vec::new(), repaint: Duration::ZERO };
        rig.settle();
        rig
    }

    /// Turns the access tree on, as a listening screen reader does, and lets it fill.
    fn listen(&mut self) {
        WindowHost::of(&self.ctx).keep_access_tree();
        self.settle();
    }

    /// One frame, fed `events`.
    fn step(&mut self, events: Vec<Event>) -> Cost {
        let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)), predicted_dt: DT, events, ..Default::default() };
        self.app.before_input(&self.ctx, &mut input);
        let (app, frame) = (&mut self.app, &mut self.frame);
        let start = Instant::now();
        let mut out = self.ctx.run_ui(input, |ui| {
            app.logic(ui.ctx(), frame);
            app.ui(ui, frame);
        });
        let ui = start.elapsed();
        // No renderer takes the font atlas.
        out.textures_delta.clear();
        self.repaint = out.viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        self.shapes = out.shapes;
        let start = Instant::now();
        let meshes = self.ctx.tessellate(self.shapes.clone(), out.pixels_per_point);
        let vertices = meshes.iter().map(|m| if let egui::epaint::Primitive::Mesh(mesh) = &m.primitive { mesh.vertices.len() } else { 0 }).sum();
        let controls = WindowHost::of(&self.ctx).access_tree_view(egui::ViewportId::ROOT).map_or(0, |tree| tree.node_count());
        Cost { ui, tessellate: start.elapsed(), shapes: self.shapes.iter().map(|s| count(&s.shape)).sum(), vertices, controls }
    }

    fn settle(&mut self) {
        for _ in 0..8 {
            self.step(Vec::new());
        }
    }

    /// The keys on screen that start with `prefix`, from the access tree.
    fn keys(&self, prefix: &str) -> Vec<String> {
        let Some(tree) = WindowHost::of(&self.ctx).access_tree_view(egui::ViewportId::ROOT) else { return Vec::new() };
        tree.keys().into_iter().filter_map(|node| tree.key_of(node).filter(|key| key.starts_with(prefix)).map(str::to_owned)).collect()
    }

    /// A click on the control keyed `key`.
    fn click(&mut self, key: &str) {
        let tree = WindowHost::of(&self.ctx).access_tree_view(egui::ViewportId::ROOT).expect("the access tree is on");
        let node = tree.find_key(key).into_iter().next().unwrap_or_else(|| panic!("no control '{key}'"));
        let at = tree.bounds_of(node).unwrap_or_else(|| panic!("control '{key}' has no bounds")).center();
        let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        for event in [Event::PointerMoved(at), button(true), button(false), Event::PointerGone] {
            self.step(vec![event]);
        }
        self.settle();
    }

    /// The frames an event loop would run over a second with nothing happening, each coming when
    /// the frame before asked for it. The opening second (windows fading in, scroll bars finding
    /// their place) is let pass first.
    fn idle_frames(&mut self) -> usize {
        for _ in 0..60 {
            self.step(Vec::new());
        }
        let (mut frames, mut clock) = (0, Duration::ZERO);
        while self.repaint < Duration::from_secs(1).saturating_sub(clock) {
            clock += self.repaint.max(Duration::from_secs_f32(DT));
            self.step(Vec::new());
            frames += 1;
        }
        frames
    }
}

/// The demo song.
fn demo() -> Rig {
    let mut session = Session::default();
    session.execute("file.openDemo", &json!({})).unwrap();
    Rig::new(session)
}

/// A project far larger than the demo: `scale` × (60 channels, 80 dense patterns (the first with
/// 2000 notes on one channel), 150 tracks holding 3000 clips (pattern, audio and automation), 60
/// mixer tracks with effects and sends).
fn large_project(scale: usize) -> Project {
    let (channels, patterns, tracks, clips, inserts) = (60 * scale, 80 * scale, 150 * scale, 3000 * scale, 60 * scale);
    let mut p = Project { channels: Vec::new(), ..Project::default() };
    for i in 0..channels {
        let sampler = i % 10 == 9;
        let mut plugin = Plugin::new(if sampler { PluginKind::Sampler } else { [PluginKind::DrumSynth, PluginKind::TripleOsc, PluginKind::Pluck][i % 3] });
        if sampler {
            plugin.sample = format!("perf{}.wav", (i / 10) % 6);
        }
        let color = [60 + (i * 37 % 160) as u8, 60 + (i * 59 % 160) as u8, 60 + (i * 83 % 160) as u8];
        p.add_channel(Channel { name: format!("Channel {}", i + 1), color, plugin, insert: i + 1, group: format!("Group {}", i / 20), ..Channel::default() });
    }
    let ids: Vec<u32> = p.channels.iter().map(|c| c.id).collect();
    p.patterns = (0..patterns as u32)
        .map(|n| {
            let mut pattern = Pattern { name: format!("Pattern {}", n + 1), ..Pattern::default() };
            // Steps on some channels, melodies on others: 8 channels, 64 notes each, over four bars.
            for k in 0..8u32 {
                let id = ids[((n * 7 + k * 5) as usize) % channels];
                let notes = (0..64u32).map(|s| Note {
                    start: s * STEP,
                    len: if k % 2 == 0 { STEP } else { STEP * 3 },
                    key: 48 + ((s * (k + 3) + n) % 36) as u8,
                    ..Note::default()
                });
                pattern.notes.insert(id, notes.collect());
            }
            pattern
        })
        .collect();
    // The piano roll's pattern: 2000 notes on the first channel, over 125 bars.
    let melody = (0..2000u32).map(|s| Note {
        start: s * STEP,
        len: STEP * (1 + s % 4),
        key: 36 + (s * 7 % 60) as u8,
        vel: 0.3 + (s % 8) as f32 * 0.08,
        ..Note::default()
    });
    p.patterns[0].notes.insert(ids[0], melody.collect());
    p.automation = (0..10)
        .map(|n| AutomationClip {
            name: format!("Automation {}", n + 1),
            target: Target::InsertVolume { insert: n + 1 },
            points: (0..50u32).map(|k| AutoPoint::at(k * PPQ / 2, ((k * 7 + n as u32) % 10) as f32 / 10.0)).collect(),
            ..AutomationClip::default()
        })
        .collect();
    p.tracks = (0..tracks).map(|i| Track { name: if i % 3 == 0 { format!("Part {i}") } else { String::new() }, ..Track::default() }).collect();
    p.clips = (0..clips)
        .map(|n| {
            let (track, slot) = (n % tracks, (n / tracks) as u32);
            let source = match track % 15 {
                3 => ClipSource::Audio { channel: ids[10 * (n % 6) + 9] },
                7 => ClipSource::Automation { index: n % 10 },
                _ => ClipSource::Pattern { index: 1 + n % (patterns - 1) },
            };
            Clip { track, start: slot * 4 * BAR, len: 4 * BAR - PPQ, offset: 0, source, muted: n % 17 == 0, group: 0, audio: Default::default() }
        })
        .collect();
    p.markers = (0..8).map(|n| Marker { tick: n * 10 * BAR, name: format!("Part {}", n + 1), ..Marker::default() }).collect();
    let kinds = [PluginKind::Reverb, PluginKind::Delay, PluginKind::Compressor, PluginKind::ParametricEq];
    p.mixer = (0..=inserts)
        .map(|i| Insert {
            name: if i % 4 == 1 { format!("Bus {i}") } else { String::new() },
            effects: (0..3).map(|s| EffectSlot { plugin: Plugin::new(kinds[(i + s) % kinds.len()]), ..EffectSlot::default() }).collect(),
            sends: if i > 1 { vec![Send { to: 1, level: 0.5, sidechain: i % 5 == 0 }] } else { Vec::new() },
            ..Insert::default()
        })
        .collect();
    p
}

/// The large project (`scale` times the base size) on screen, listened to: rack, mixer, playlist
/// and the piano roll floating over them on the 2000-note pattern; with `files`, the browser on a
/// folder of 5000 files (it lists the first 2000).
fn large(files: bool, scale: usize) -> Rig {
    let mut session = Session::new(large_project(scale));
    for n in 0..6 {
        // Ten seconds each: the audio clips draw their waveforms.
        let wave = (0..480_000).map(|i| ((i as f32 * 0.002 * (n + 1) as f32).sin() * (i as f32 * 0.00001).cos()) * 0.8).collect();
        session.add_sample(&format!("perf{n}.wav"), AudioBuffer { sample_rate: 48_000, channels: vec![wave] });
    }
    session.view.piano_roll = true;
    let mut rig = Rig::new(session);
    rig.app.session.view.floating.piano_roll = true;
    rig.app.desk.show_window(Panel::Playlist);
    rig.listen();
    if files {
        let dir = std::env::temp_dir().join(format!("loopcraft-ui-perf-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..5000 {
            std::fs::write(dir.join(format!("sample {n:04}.wav")), b"").unwrap();
        }
        let folder = dir.to_string_lossy().into_owned();
        // The folder stays in the (temporary) preferences: the tree shows the folders they name.
        rig.app.exec("browser.addFolder", json!({"path": folder}));
        rig.app.browser.tab = Tab::Files;
        rig.settle();
        rig.click(&format!("browser.dir.{folder}"));
        let _ = std::fs::remove_dir_all(dir);
        assert!(rig.keys("browser.file.").len() > 10, "the folder is listed");
        // The benchmark needs the tree to open the folder, but only the "heard"
        // scenarios should pay for rebuilding it during the measured frames.
        rig.ctx.disable_accesskit();
    }
    rig.settle();
    rig
}

/// The demo with every tool window open.
fn windows() -> Rig {
    let mut rig = demo();
    let view = &mut rig.app.session.view;
    view.piano_roll = true;
    view.settings = Some(prefs::Tab::Audio);
    view.export = Some(Default::default());
    (view.remote_control, view.touch_controller, view.channel_settings) = (true, true, true);
    view.tools = views::Tools { picker: None, generators: true, effects: true, performance: true, toolbars: true, log: true, ..Default::default() };
    view.workspace = Some(workspace::Window::Plugins);
    view.composer.riff = Some(Default::default());
    view.composer.chords = Some(Default::default());
    view.floating = views::Floating { playlist: true, piano_roll: true, channel_rack: true, mixer: true };
    rig.app.plugin_windows = (0..4).map(PluginTarget::Channel).chain([PluginTarget::Effect(0, 0)]).collect();
    rig.settle();
    rig
}

/// Prints what frames cost while the pointer works at control `key`: `events` gives each frame's, from the control's
/// centre, with the button held throughout when `held`.
fn busy(name: &str, mut rig: Rig, key: &str, held: bool, events: impl Fn(usize, Pos2) -> Vec<Event>) {
    const FRAMES: usize = 240;
    rig.listen();
    let tree = WindowHost::of(&rig.ctx).access_tree_view(egui::ViewportId::ROOT).expect("the access tree is on");
    let at = tree.find_key(key).first().and_then(|node| tree.bounds_of(*node)).unwrap_or_else(|| panic!("no control '{key}'")).center();
    rig.ctx.disable_accesskit();
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    let edits = rig.app.session.revision;
    rig.step(vec![Event::PointerMoved(at)]);
    if held {
        rig.step(vec![button(true)]);
    }
    let passes = rig.ctx.cumulative_pass_nr();
    let mut costs: Vec<f64> = (0..FRAMES).map(|n| rig.step(events(n, at)).ui.as_secs_f64() * 1e3).collect();
    let passes = (rig.ctx.cumulative_pass_nr() - passes) as f64 / FRAMES as f64;
    rig.step(vec![button(false)]);
    let edits = rig.app.session.revision - edits;
    costs.sort_by(f64::total_cmp);
    println!(
        "{name:<20}{:>9.3}{:>9.3}{:>9.3}   {edits} edits, {passes:.2} passes a frame",
        costs.iter().sum::<f64>() / FRAMES as f64,
        costs[FRAMES * 95 / 100],
        costs[FRAMES - 1]
    );
}

/// The rows of [`busy`]: what a hand does all day in each scene.
#[test]
#[ignore = "a benchmark: run it in a release build, with --nocapture"]
fn interactions() {
    // There and back, `by` away at most.
    let swing = |by: egui::Vec2| move |n: usize, at: Pos2| vec![Event::PointerMoved(at + by * (n as f32 / 20.0).sin().abs())];
    let wheel = |by: egui::Vec2, modifiers| {
        move |n: usize, _: Pos2| {
            let delta = if n % 80 < 40 { -by } else { by };
            let turn = Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                modifiers,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
            };
            vec![Event::ModifiersChanged(modifiers), turn]
        }
    };
    let rolled = || {
        let mut rig = demo();
        rig.app.session.view.piano_roll = true;
        rig.app.desk.show_window(Panel::PianoRoll);
        let project = Arc::clone(&rig.app.session.project);
        let melody = |notes: &[Note]| notes.iter().any(|note| note.key != 60);
        let (pattern, id) =
            (project.patterns.iter().enumerate()).find_map(|(n, pattern)| Some((n, *pattern.notes.iter().find(|(_, notes)| melody(notes))?.0))).unwrap();
        rig.app.exec("pattern.select", json!({"pattern": pattern}));
        rig.app.exec("channel.select", json!({"channel": project.channels.iter().position(|ch| ch.id == id)}));
        rig.settle();
        rig
    };
    for (scene, make) in [("demo", &demo as &dyn Fn() -> Rig), ("large", &|| large(false, 1))] {
        let row = |what: &str| format!("{scene}, {what}");
        busy(&row("pointer moves"), make(), "playlist.grid", false, swing(vec2(200.0, 60.0)));
        busy(&row("scroll tracks"), make(), "playlist.grid", false, wheel(vec2(0.0, 30.0), egui::Modifiers::NONE));
        busy(&row("scroll song"), make(), "playlist.grid", false, wheel(vec2(0.0, 30.0), egui::Modifiers::SHIFT));
        busy(&row("zoom song"), make(), "playlist.grid", false, wheel(vec2(0.0, 30.0), egui::Modifiers::CTRL));
        busy(&row("fader drag"), make(), "mixer.1.volume", true, swing(vec2(0.0, 60.0)));
    }
    busy("demo, clip drag", demo(), "playlist.clip.0", true, swing(vec2(100.0, 0.0)));
    busy("demo, across tracks", demo(), "playlist.clip.0", true, swing(vec2(100.0, 96.0)));
    busy("demo, channel knob", demo(), "rack.0.pan", true, swing(vec2(0.0, 60.0)));
    busy("demo, note drag", rolled(), "piano.note1", true, swing(vec2(100.0, 60.0)));
}

#[test]
#[ignore = "a benchmark: run it in a release build, with --nocapture"]
fn bench() {
    const FRAMES: usize = 300;
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "{:<20}{:>9}{:>9}{:>9}{:>9}{:>8}{:>9}{:>9}{:>12}",
        "scenario", "mean ms", "p95 ms", "max ms", "tess ms", "shapes", "vertices", "controls", "idle frames"
    );
    let run = |name: &str, mut rig: Rig, playing: bool| {
        let idle = if playing { "-".to_string() } else { rig.idle_frames().to_string() };
        if playing {
            rig.app.exec("transport.play", json!({}));
        }
        let mut block = vec![0.0; 2 * 800];
        let mut costs: Vec<Cost> = (0..FRAMES)
            .map(|_| {
                if playing {
                    // The audio device plays a frame's worth between two frames.
                    rig.app.session.with_renderer(|r| r.render(&mut block));
                }
                rig.step(Vec::new())
            })
            .collect();
        let last = costs.last().copied().unwrap_or_default();
        costs.sort_by_key(|c| c.ui);
        let mean = |of: fn(&Cost) -> Duration| ms(costs.iter().map(of).sum::<Duration>() / FRAMES as u32);
        let (p95, max) = (ms(costs[FRAMES * 95 / 100].ui), ms(costs[FRAMES - 1].ui));
        let (ui, tessellate) = (mean(|c| c.ui), mean(|c| c.tessellate));
        println!("{name:<20}{ui:>9.3}{p95:>9.3}{max:>9.3}{tessellate:>9.3}{:>8}{:>9}{:>9}{idle:>12}", last.shapes, last.vertices, last.controls);
    };
    run("demo, idle", demo(), false);
    run("demo, playing", demo(), true);
    run("large project", large(true, 1), false);
    run("large, playing", large(true, 1), true);
    run("every window open", windows(), false);
    // With a screen reader listening: egui builds the AccessKit tree and every control tells of itself.
    let heard = |mut rig: Rig| {
        rig.listen();
        rig
    };
    run("demo, heard", heard(demo()), false);
    run("large, heard", heard(large(true, 1)), false);
    run("windows, heard", heard(windows()), false);
}

#[test]
fn an_idle_app_stops_painting_and_its_frames_keep_nothing() {
    let mut rig = demo();
    assert!(rig.idle_frames() <= 2, "with nothing playing, moving or pending, no frame is asked for");
    let project = Arc::clone(&rig.app.session.project);
    let (held, ran) = (Arc::strong_count(&project), rig.app.session.log().len());
    for _ in 0..30 {
        rig.step(Vec::new());
    }
    assert!(Arc::ptr_eq(&project, &rig.app.session.project) && rig.app.session.log().len() == ran, "a frame runs no command");
    assert_eq!(Arc::strong_count(&project), held, "and takes no copy of the project that outlives it");
    // A screen reader listening changes none of that: telling of the controls asks for no frame.
    WindowHost::of(&rig.ctx).keep_access_tree();
    assert!(rig.idle_frames() <= 2, "idle with assistive technology on");
    rig.ctx.disable_accesskit();

    // While the song plays the playhead moves, so every frame asks for the next.
    rig.app.exec("transport.play", json!({}));
    rig.step(Vec::new());
    assert_eq!(rig.repaint, Duration::ZERO);
}

/// A reading that takes another size as the song plays (a peak's digits, an overloaded master) lays the window out a
/// second time in the same frame: a stutter.
#[test]
fn playback_lays_the_window_out_once_a_frame() {
    for (mut rig, project) in [(demo(), "demo"), (large(false, 1), "large")] {
        let mut block = [0.0; 1600];
        rig.app.exec("transport.play", json!({}));
        // A track's meter takes its room when it first sounds, so the song first plays through at eight times the speed.
        let mut play = |rig: &mut Rig, speed: usize| {
            let before = rig.ctx.cumulative_pass_nr() - rig.ctx.cumulative_frame_nr();
            for _ in 0..300 {
                for _ in 0..speed {
                    rig.app.session.with_renderer(|r| r.render(&mut block));
                }
                rig.step(Vec::new());
            }
            rig.ctx.cumulative_pass_nr() - rig.ctx.cumulative_frame_nr() - before
        };
        play(&mut rig, 8);
        assert_eq!(play(&mut rig, 1), 0, "{project}: extra layout passes");
        assert!(rig.app.transport.playing && rig.app.meters.iter().flatten().any(|level| *level > 0.0), "{project}: the song sounds");
    }
}

/// The scaling check below cannot catch extra work on every frame at both project sizes.
/// Compare the same counts as production, excluding the access tree's unkeyed structural nodes.
#[test]
fn a_large_project_stays_within_the_production_frame_budget() {
    let mut rig = large(false, 1);
    let frame = rig.step(Vec::new());
    let keyed = rig.keys("").len();
    let notes = rig.keys("piano.note").len();
    assert!((1..15_000).contains(&frame.shapes), "{} shapes, {keyed} keyed controls, {notes} notes", frame.shapes);
    assert!((1..1_500).contains(&keyed), "{keyed} keyed controls");
    assert!((1..500).contains(&notes), "{notes} notes of 2000");
}

#[test]
fn a_large_project_costs_what_is_in_sight() {
    let (mut one, mut two) = (large(false, 1), large(false, 2));
    let (base, double) = (one.step(Vec::new()), two.step(Vec::new()));
    assert!(base.controls > 0 && base.shapes > 0, "the frame was a full one: {} nodes, {} shapes", base.controls, base.shapes);
    // A project twice as large in every dimension shows what the large one shows: only what is in sight is drawn and described.
    assert!(double.controls <= base.controls + base.controls / SLACK, "{} nodes of the large project, {} of twice its size", base.controls, double.controls);
    assert!(double.shapes <= base.shapes + base.shapes / SLACK, "{} shapes of the large project, {} of twice its size", base.shapes, double.shapes);
    // What is in sight has its key; what is scrolled away has none until it is back.
    for (first, far, kind) in
        [("rack.0.name", "rack.59.", "rack rows"), ("playlist.clip.0", "playlist.clip.2999", "clips"), ("mixer.1.volume", "mixer.60.", "mixer strips")]
    {
        let (near, away) = (one.keys(first).len(), one.keys(far).len());
        assert!(near > 0 && away == 0, "{kind}: {near} and {away}");
    }
    let notes = one.keys("piano.note").len();
    assert!((1..2000).contains(&notes), "{notes} notes of 2000");
    let steps = one.keys("rack.1.step").len();
    assert!((1..64).contains(&steps), "{steps} steps of a row of 64");
}
