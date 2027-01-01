//! Headless UI snapshot: runs the real [`LoopcraftApp`] without a window (egui_kittest + wgpu) and
//! writes PNGs, so agents can look at the UI at any time without stealing focus.
//!
//! ```text
//! cargo run -p loopcraft-ui-egui --example snapshot -- [--out ui.png] [--size 1600x900] [--scale 1]
//!     [--empty] [--pick path] [--script steps.jsonl | --step '<json>']... [--stdin]
//!     [--recover-fixture] [--plugin-fixture '<json>'] [--audio-fixture '<json>'] [--midi-fixture '<json>']
//! ```
//!
//! `--pick` gives the app a file dialog that answers every request with `path`, for a shot of
//! something only a host with file dialogs offers (the MIDI import dialog's SoundFont).
//!
//! With `--stdin` it then keeps reading steps from stdin, one JSON line at a time, answering each on
//! stdout before reading the next, so a driver script can react to replies (rects from `ui.widgets`).
//!
//! Each step is a control-channel request (`{"method":"ui.click","params":{"id":"rack.0.step4"}}`,
//! see `crates/ui-egui/src/control.rs`), run in order. The extra method
//! `{"method":"snap","params":{"path":"x.png"}}` writes an intermediate snapshot, and beside it
//! `x.png.access.json`, the access tree as `ui.inspect` reports it. Replies are printed to stdout
//! as JSON lines. File dialogs are answered by a scripted file service: `ui.pick` queues the
//! answer of the next one and `ui.drop` drops files on the window; a pick nothing answered is
//! cancelled.
//!
//! The fixtures stand in for what a desktop has:
//! - `--recover-fixture` leaves a recovery copy of unsaved work behind before the app starts, so it
//!   opens with the offer to recover it;
//! - `--plugin-fixture <json>` gives the app a plugin host of the scanner state, entries and
//!   editor answers the spec describes;
//! - the audio and MIDI fixtures keep capture devices the steps attach (`harness.attachAudioOutput`
//!   and the like), as production attaches them once the Settings window is open; a step such a
//!   fixture answers is not sent to the control channel. `--audio-fixture <json>` and
//!   `--midi-fixture <json>` give their specs (`{"input": {"missing": true}}`), `null` none.
//!
//! The look driver's other harness steps are answered here too: `harness.installInstrument`,
//! `harness.attachScanner` and `harness.finishScan` set up the plugin catalogue,
//! `harness.updateOutcome` leaves what the last update came to; `harness.dropFile`,
//! `harness.focus` and the file chooser answers (`harness.sampleReply`, `harness.exportWavReply`
//! and the like, `path` or `null`) are the control channel's `ui.drop`, `ui.focus` and `ui.pick`.
//!
//! Nothing plays the song here: `{"method":"harness.advance","params":{"seconds":0.5}}` is the
//! clock, and moves the playhead of a song that plays by that much. It is the clock of exports and
//! bounces started from the UI too: they render a slice a frame, and that much more per advance.

#[path = "fixtures/audio.rs"]
mod audio_fixture;
#[path = "fixtures/controls.rs"]
mod controls_fixture;
#[path = "fixtures/midi.rs"]
mod midi_fixture;
#[path = "fixtures/plugins.rs"]
mod plugin_fixture;
#[path = "fixtures/updates.rs"]
mod update_fixture;

use std::io::Write;
use std::sync::{Arc, mpsc};

use craft::automation::access;
use craft::automation::control::{ControlChannel, ControlRequest, result_reply};
use craft::host::ScriptedFiles;
use craft::ui::runtime::windows::WindowHost;
use egui_kittest::Harness;
use loopcraft_engine::Session;
use loopcraft_ui_egui::LoopcraftApp;
use serde_json::{Value, json};

/// Minimum frames after each step, including the time for short gestures and layout to settle.
const SETTLE_FRAMES: usize = 24;

/// Where a run keeps its preferences and recovery copy: its own, never the user's or another run's.
fn data_root() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("loopcraft-snapshot-{}", std::process::id()))
}

/// Ends a run that cannot go on, leaving no data behind.
fn fail(message: &str) -> ! {
    let _ = std::fs::remove_dir_all(data_root());
    eprintln!("{message}");
    std::process::exit(1);
}

fn settle(h: &mut Harness<'_, LoopcraftApp>) {
    for _ in 0..SETTLE_FRAMES {
        step(h);
    }
    // Long drags deliver one move per frame. Finish the release before accepting
    // the next request, without advancing idle captures or waiting indefinitely.
    let host = WindowHost::of(&h.ctx);
    for _ in 0..craft::automation::synthetic::MAX_DRAG_STEPS {
        if host.injected_idle() {
            break;
        }
        step(h);
    }
}

fn step(h: &mut Harness<'_, LoopcraftApp>) {
    let dt = h.ctx.input(|input| f64::from(input.predicted_dt));
    step_by(h, dt);
}

fn step_by(h: &mut Harness<'_, LoopcraftApp>, dt: f64) {
    // Set the frame time once. Layout passes share it, and a fixture can sample
    // motion more often than the ordinary step without changing later frames.
    h.input_mut().time = Some(h.ctx.input(|input| input.time + dt));
    // The eframe harness calls raw_input_hook once for each frame it runs.
    h.step();
    // kittest handles resize requests but has no window manager to acknowledge a
    // maximize or restore. Report the last command back on the next frame, at
    // the capture's fixed size, so the shell draws the corresponding caption.
    if let Some(root) = h.output().viewport_output.get(&egui::ViewportId::ROOT)
        && let Some(maximized) = root.commands.iter().rev().find_map(|command| match command {
            egui::ViewportCommand::Maximized(on) => Some(*on),
            _ => None,
        })
    {
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(maximized);
    }
}

/// A native window receives the pointer as a separate image. The hotspot and bitmap are
/// already in physical pixels, so only the pointer position needs the frame's scale.
fn cursor_pixels(cursor: &egui::CustomCursorImage, at: egui::Pos2, scale: f32) -> impl Iterator<Item = (u32, u32, egui::Color32)> {
    let [w, h] = cursor.size;
    let [hx, hy] = cursor.hotspot;
    let left = i64::from((at.x * scale).floor() as i32) - i64::from(hx);
    let top = i64::from((at.y * scale).floor() as i32) - i64::from(hy);
    let points = (0..h).flat_map(move |y| (0..w).map(move |x| (x, y)));
    points.zip(cursor.rgba.as_chunks::<4>().0).filter_map(move |((x, y), &[r, g, b, a])| {
        if a == 0 {
            return None;
        }
        let x = u32::try_from(left + i64::from(x)).ok()?;
        let y = u32::try_from(top + i64::from(y)).ok()?;
        Some((x, y, egui::Color32::from_rgba_unmultiplied(r, g, b, a)))
    })
}

fn snap(h: &mut Harness<'_, LoopcraftApp>, path: &str) -> Result<(), String> {
    // Keep kittest's synthetic arrow only when there is no window cursor bitmap.
    h.set_render_cursor(h.output().platform_output.cursor_image.is_none());
    let mut img = h.render()?;
    if let Some(cursor) = &h.output().platform_output.cursor_image
        && let Some(at) = h.ctx.input(|input| input.pointer.hover_pos())
    {
        for (x, y, ink) in cursor_pixels(cursor, at, h.output().pixels_per_point) {
            if let Some(pixel) = img.get_pixel_mut_checked(x, y) {
                let [r, g, b, a] = pixel.0;
                pixel.0 = egui::Color32::from_rgba_unmultiplied(r, g, b, a).blend(ink).to_srgba_unmultiplied();
            }
        }
    }
    img.save(path).map_err(|e| format!("{path}: {e}"))?;
    // Every node, not the first page `ui.inspect` gives by default.
    let tree = access::inspect(&WindowHost::of(&h.ctx), egui::ViewportId::ROOT, &json!({"limit": u64::MAX}))?;
    let beside = format!("{path}.access.json");
    let text = serde_json::to_string_pretty(&tree).map_err(|e| e.to_string())?;
    std::fs::write(&beside, text).map_err(|e| format!("{beside}: {e}"))?;
    println!("{}", json!({"snapshot": path, "width": img.width(), "height": img.height()}));
    Ok(())
}

/// The harness of a run: a window of `size` points at `scale` pixels a point. A character no face
/// has draws as a box, as in the app's window, so a capture shows what a person sees instead of
/// ending the run (egui_kittest panics on one by default).
fn harness_builder<State>(size: (f32, f32), scale: f32) -> egui_kittest::HarnessBuilder<State> {
    Harness::builder().with_size(egui::vec2(size.0, size.1)).with_pixels_per_point(scale).allow_missing_glyphs()
}

/// A fixture's JSON spec from the command line.
fn spec(arg: &str, text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("{arg}: {e}"))
}

/// The control request a step of the look driver's harness vocabulary is, where the control
/// channel already does what it asks: a file dropped on the window, a control given the keyboard,
/// the answer of the next file chooser (`null` cancels it). `None` for any other method.
fn as_control_request(method: &str, params: &Value) -> Option<Result<(&'static str, Value), String>> {
    let path = || params.get("path").and_then(Value::as_str).map(str::to_owned);
    let answer = |field: &str| match params.get("path") {
        Some(Value::Null) => Ok(json!({"cancel": true})),
        Some(Value::String(path)) if field == "files" => Ok(json!({"files": [path]})),
        Some(Value::String(path)) => Ok(Value::Object(std::iter::once((field.to_owned(), json!(path))).collect())),
        _ => Err(format!("{method} needs a path or null")),
    };
    Some(match method {
        "harness.dropFile" => match path().and_then(|path| std::fs::canonicalize(path).ok()).filter(|path| path.is_file()) {
            Some(path) => Ok(("ui.drop", json!({"paths": [path]}))),
            None => Err("drop requires an existing file".into()),
        },
        "harness.focus" => Ok(("ui.focus", json!({"id": params.get("id").cloned().unwrap_or(Value::Null)}))),
        "harness.sampleReply" | "harness.openProjectReply" => answer("files").map(|p| ("ui.pick", p)),
        "harness.pluginFolderReply" | "harness.exportFolderReply" => answer("folder").map(|p| ("ui.pick", p)),
        "harness.exportWavReply" => answer("save").map(|p| ("ui.pick", p)),
        _ => return None,
    })
}

/// A scripted chooser cancels before the next frame. Check the request that
/// actually reached the host, including the project filter and Save As suffix.
fn check_chooser(picker: &ScriptedFiles, params: &Value) -> Result<Value, String> {
    use craft::host::PickKind;
    use loopcraft_engine::PROJECT_EXTENSION;

    let requests = picker.requests();
    let [request] = requests.as_slice() else {
        return Err(format!("expected one file chooser, got {}", requests.len()));
    };
    let project = request.filters.iter().any(|filter| filter.extensions.iter().any(|ext| ext == PROJECT_EXTENSION));
    let matches = match params["kind"].as_str() {
        Some("open") => request.kind == PickKind::Open && project,
        Some("save") => {
            let suffix = request.file_name.as_deref().and_then(|name| std::path::Path::new(name).extension());
            request.kind == PickKind::Save && project && suffix.is_some_and(|ext| ext == PROJECT_EXTENSION)
        }
        Some("folder") => request.kind == PickKind::Folder,
        _ => return Err("expected a chooser kind of open, save or folder".into()),
    };
    if !matches {
        return Err(format!("unexpected {:?} chooser with filters {:?} and name {:?}", request.kind, request.filters, request.file_name));
    }
    Ok(json!(true))
}

/// Answers the look driver's harness steps that set up the engine's plugin catalogue: an installed
/// instrument, a scanner that waits, the scan's answer. `None` for any other method.
fn catalogue_fixture(method: &str, params: &Value) -> Option<Result<Value, String>> {
    use loopcraft_engine::hosting;
    Some(match method {
        "harness.installInstrument" => {
            hosting::set_installed(vec![hosting::Found {
                format: loopcraft_project::Format::Clap,
                path: "fixture.clap".into(),
                id: "fixture.keys".into(),
                name: "Fixture Keys".into(),
                vendor: "Fixture Vendor".into(),
                instrument: true,
            }]);
            Ok(json!(true))
        }
        // The real scan stays pending until `harness.finishScan` gives the host's answer.
        "harness.attachScanner" => {
            hosting::set_scanner(Box::new(|_| {}));
            Ok(json!(true))
        }
        "harness.finishScan" => {
            let found = serde_json::from_value(params["found"].clone());
            let skipped = serde_json::from_value(params["skipped"].clone());
            match (found, skipped) {
                (Ok(found), Ok(skipped)) if hosting::scan_status().busy => {
                    hosting::finish_scan(found, skipped);
                    Ok(json!(true))
                }
                (Ok(_), Ok(_)) => Err("no pending scan".into()),
                _ => Err("expected found plugin records and skipped reasons".into()),
            }
        }
        _ => return None,
    })
}

/// Leaves the record the update helper writes (`installed` or `failed`) in this run's own data
/// folder, then lets the app read it as it does on a start.
fn update_outcome(app: &mut LoopcraftApp, params: &Value) -> Result<Value, String> {
    let paths = craft::update::Paths::for_app(&loopcraft_ui_egui::updates::APP)?;
    // Never a user's records: the driver gives the run a data folder of its own.
    let own = std::env::current_dir().map_err(|e| e.to_string())?.join("update-fixture/loopcraft");
    if paths.data != own {
        return Err("update outcome requires isolated snapshot data".into());
    }
    let (record, content) = match params["outcome"].as_str() {
        Some("installed") => (paths.data.join("self-update-done.txt"), env!("CARGO_PKG_VERSION")),
        Some("failed") => (paths.logs().join("self-update-error.txt"), "fixture installer failure"),
        _ => return Err("expected installed or failed update outcome".into()),
    };
    if let Some(folder) = record.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    std::fs::write(&record, content).map_err(|e| e.to_string())?;
    app.show_update_outcome_on_start();
    if record.exists() {
        return Err("update result was not consumed".into());
    }
    Ok(json!(true))
}

fn run() -> Result<(), String> {
    let (mut out, mut size, mut scale, mut demo, mut steps) = ("ui.png".to_string(), (1600.0, 900.0), 1.0, true, Vec::<Value>::new());
    let (mut interactive, mut pick) = (false, None::<String>);
    let mut recover = false;
    let (mut plugins, mut audio, mut midi) = (None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--out" => out = value()?,
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("--size WxH")?;
                size = (w.parse().map_err(|_| "bad width")?, h.parse().map_err(|_| "bad height")?);
            }
            "--scale" => scale = value()?.parse().map_err(|_| "bad --scale")?,
            "--empty" => demo = false,
            "--stdin" => interactive = true,
            "--pick" => pick = Some(value()?),
            "--step" => steps.push(serde_json::from_str(&value()?).map_err(|e| format!("--step: {e}"))?),
            "--script" => {
                let path = value()?;
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("//")) {
                    steps.push(serde_json::from_str(line).map_err(|e| format!("{path}: {e}: {line}"))?);
                }
            }
            "--recover-fixture" => recover = true,
            "--plugin-fixture" => plugins = plugin_fixture::install(&spec(&arg, &value()?)?),
            "--audio-fixture" => audio = Some(audio_fixture::AudioFixture::install(&spec(&arg, &value()?)?)),
            "--midi-fixture" => midi = Some(midi_fixture::MidiFixture::install(&spec(&arg, &value()?)?)),
            _ => {
                return Err("usage: snapshot [--out ui.png] [--size WxH] [--scale 1] [--empty] [--pick path] [--script f.jsonl | --step json]... [--stdin] \
                            [--recover-fixture] [--plugin-fixture json] [--audio-fixture json] [--midi-fixture json]"
                    .into());
            }
        }
    }
    // The capture devices are there unless a spec says `null`: a step attaches them, as production attaches
    // its hosts on the step, and a state that attaches none never sees them.
    let mut audio = audio.unwrap_or_else(|| audio_fixture::AudioFixture::install(&json!({})));
    let mut midi = midi.unwrap_or_else(|| midi_fixture::MidiFixture::install(&json!({})));
    if recover {
        // Unsaved work of a session that did not end cleanly: its recovery copy is in this run's data root.
        let mut left = Session::default();
        left.execute("transport.tempo", &json!({"bpm": 140})).map_err(|e| e.to_string())?;
        left.autosave().map_err(|e| e.to_string())?;
    }
    let mut session = Session::default();
    // An export or a bounce moves with the frames and `harness.advance`, so a script sees the same every run.
    session.jobs.sliced = true;
    if demo {
        session.execute("file.openDemo", &json!({})).map_err(|e| e.to_string())?;
    }
    let (tx, rx) = mpsc::channel::<ControlRequest>();
    let picker = Arc::new(if pick.is_some() { ScriptedFiles::held() } else { ScriptedFiles::new() });
    let files: Arc<dyn craft::host::Files> = picker.clone();
    let mut queued_pick = None;
    let mut harness = harness_builder(size, scale).wgpu().build_eframe(move |cc| {
        WindowHost::of(&cc.egui_ctx).keep_access_tree();
        // No system to follow: a snapshot looks the same on every machine.
        use craft::window::policy::{self, Backend, Desktop, DesktopKind, Os, Runtime, TitleBarPref, WindowKind};
        let desktop = Desktop { kind: DesktopKind::Other, ssd: None, gtk_theme: None, icon_theme: None };
        let frame = policy::decide(Os::Linux, Runtime::Native, Backend::X11, &desktop, WindowKind::Main, TitleBarPref::Integrated, None);
        let app = match LoopcraftApp::new(session).install_framed(cc, loopcraft_ui_egui::SystemReader::unwatched(), Backend::X11, frame) {
            Ok(app) => app,
            Err(e) => fail(&format!("the framework does not install: {e}")),
        };
        let mut app = if recover { app.with_recovery() } else { app };
        app.attach_control(ControlChannel::new(rx), None);
        app.attach_files(files);
        update_fixture::install(&mut app);
        if let Some(host) = plugins {
            app.attach_plugin_host(host);
        }
        app
    });
    settle(&mut harness);
    let mut run_step = |step: Value| -> Result<(), String> {
        let method = step["method"].as_str().unwrap_or_default().to_string();
        let params = step.get("params").cloned().unwrap_or(json!({}));
        if method == "snap" {
            return snap(&mut harness, params["path"].as_str().unwrap_or("snap.png"));
        }
        if method == "harness.checkRestoreCaption" {
            use egui::accesskit::Role;
            use egui_kittest::kittest::Queryable as _;
            let maximized = harness.input().viewports.get(&egui::ViewportId::ROOT).and_then(|info| info.maximized);
            let result = if maximized == Some(true) && harness.query_by_role_and_label(Role::Button, "Restore").is_some() {
                Ok(json!(true))
            } else {
                Err(format!("expected the Restore button after maximizing the root window (maximized: {maximized:?})"))
            };
            println!("{}", json!({"method": method, "reply": result_reply(result)}));
            return Ok(());
        }
        if method == "harness.checkRecoveryPrompt" {
            use egui::accesskit::Role;
            use egui_kittest::kittest::Queryable as _;
            let can_recover = harness.query_by_role_and_label(Role::Dialog, "Recover Unsaved Work").is_some()
                && ["Recover", "Discard"].iter().all(|label| harness.query_by_role_and_label(Role::Button, label).is_some());
            let result = if can_recover { Ok(json!(true)) } else { Err("missing recovery dialog or recovery choices".to_owned()) };
            println!("{}", json!({"method": method, "reply": result_reply(result)}));
            return Ok(());
        }
        if method == "harness.loadWarning" {
            for average in [0.25, 0.65, 0.8, 0.9] {
                harness.state().session.with_renderer(|renderer| {
                    renderer.load.average = average;
                    renderer.load.contended = 2;
                    renderer.load.overruns = 1;
                });
                settle(&mut harness);
            }
            println!("{}", json!({"method": method, "reply": result_reply(Ok(json!(true)))}));
            return Ok(());
        }
        // A step a fixture answers is the fixture's; the rest go to the app's control channel.
        if let Some(result) = controls_fixture::handle(&mut harness, &method, &params) {
            println!("{}", json!({"method": method, "reply": result_reply(result)}));
            return Ok(());
        }
        let mut handled = audio.as_mut().and_then(|fixture| fixture.handle(&mut harness, &method, &params));
        if handled.is_none() {
            handled = midi.as_mut().and_then(|fixture| fixture.handle(harness.state_mut(), &method, &params));
        }
        if handled.is_none() {
            handled = catalogue_fixture(&method, &params);
        }
        if handled.is_none() {
            handled = update_fixture::handle(&mut harness, &method, &params);
        }
        if handled.is_none() && method == "harness.updateOutcome" {
            handled = Some(update_outcome(harness.state_mut(), &params));
        }
        match method.as_str() {
            "harness.nativeInstance" => {
                let mode = params["mode"].as_str().unwrap_or_default();
                handled = Some(plugin_fixture::native_instance(harness.state_mut(), mode).map(|()| json!(true)));
            }
            "harness.masterLevels" => {
                handled = Some(match serde_json::from_value::<[f32; 2]>(params["levels"].clone()) {
                    Ok(levels) if levels.iter().all(|v| v.is_finite() && *v >= 0.0) => {
                        audio_fixture::attach_meter(harness.state_mut(), levels);
                        Ok(json!(levels))
                    }
                    _ => Err("expected two finite nonnegative gains".into()),
                });
            }
            "harness.checkPadStrike" => {
                let note = params["note"].as_u64().filter(|n| (60..=75).contains(n)).ok_or("expected a drum pad note")?;
                let held = harness.state().held_keys(0).find(|(key, _)| *key == note as u8);
                let velocity = held.and_then(|(_, velocity)| velocity);
                let matches = match params["strike"].as_str() {
                    Some("released") => held.is_none(),
                    Some("keyboard") => velocity.is_some_and(|v| (v - 0.625).abs() < 0.001),
                    Some("soft") => velocity.is_some_and(|v| v > 0.0 && v < 0.35),
                    Some("hard") => velocity.is_some_and(|v| v > 0.9),
                    _ => false,
                };
                handled = Some(if matches { Ok(json!(velocity)) } else { Err(format!("unexpected pad velocity {velocity:?}")) });
            }
            "harness.checkChooser" => handled = Some(check_chooser(&picker, &params)),
            "harness.pluginFolderReply" | "harness.exportFolderReply" | "harness.openProjectReply" | "harness.sampleReply" | "harness.exportWavReply" => {
                queued_pick = Some((method.clone(), picker.requests().len()));
            }
            "harness.checkPluginFolderReply"
            | "harness.checkExportFolderReply"
            | "harness.checkOpenProjectReply"
            | "harness.checkSampleReply"
            | "harness.checkExportWavReply" => {
                let expected = method.replace("harness.check", "harness.");
                let consumed = queued_pick.take().is_some_and(|(name, before)| name.eq_ignore_ascii_case(&expected) && picker.requests().len() > before);
                handled = Some(if consumed { Ok(json!(true)) } else { Err(format!("{expected} was not consumed")) });
            }
            _ => {}
        }
        if let Some(result) = handled {
            // Leave a returned sweep queued until the script can hold its analysis.
            if !matches!(method.as_str(), "harness.returnSweep" | "harness.holdMeasurementAnalysis") {
                settle(&mut harness);
            }
            println!("{}", json!({"method": method, "reply": result_reply(result)}));
            return Ok(());
        }
        let (control, params) = match as_control_request(&method, &params) {
            Some(Ok((control, params))) => (control.to_string(), params),
            Some(Err(error)) => {
                println!("{}", json!({"method": method, "reply": result_reply(Err(error))}));
                return Ok(());
            }
            None => (method.clone(), params),
        };
        let (request, replies) = ControlRequest::new(control, params);
        tx.send(request).map_err(|e| e.to_string())?;
        settle(&mut harness);
        if let Some(path) = &pick {
            use craft::host::{Files as _, PickKind, Picked};
            if let Some(pending) = picker.pending_pick() {
                let answer = if pending.request.kind == PickKind::Save {
                    Picked::Saved { path: path.into(), file_type: None }
                } else {
                    Picked::Paths(vec![path.into()])
                };
                picker.answer(answer);
                settle(&mut harness);
            }
        }
        println!("{}", json!({"method": method, "reply": replies.try_recv().unwrap_or(json!({"ok": false, "error": "no reply"}))}));
        Ok(())
    };
    for step in steps {
        run_step(step)?;
    }
    if interactive {
        // A driver on the other end of a pipe: one step a line, each answered on stdout before the next is read.
        for line in std::io::stdin().lines() {
            let line = line.map_err(|e| e.to_string())?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(&line) {
                Ok(step) => run_step(step)?,
                Err(e) => println!("{}", json!({"reply": {"ok": false, "error": format!("not JSON: {e}")}})),
            }
            std::io::stdout().flush().map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    snap(&mut harness, &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_near_the_window_edge_keeps_its_hotspot_and_clips_the_overhang() {
        let cursor = egui::CustomCursorImage { size: [3, 1], hotspot: [1, 0], rgba: Arc::from([0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0]) };
        let at = egui::pos2(0.0, 1.5);
        let seen: Vec<_> = cursor_pixels(&cursor, at, 2.0).collect();
        assert_eq!(seen, [(0, 3, egui::Color32::WHITE)], "only the hotspot pixel is visible");
    }

    fn demo_with_controls() -> (Harness<'static, LoopcraftApp>, mpsc::Sender<ControlRequest>) {
        loopcraft_engine::scope::isolate();
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut h = harness_builder((1600.0, 900.0), 1.0).build_eframe(move |cc| {
            WindowHost::of(&cc.egui_ctx).keep_access_tree();
            let mut app = LoopcraftApp::new(session).install(cc, loopcraft_ui_egui::SystemReader::unwatched()).unwrap().with_custom_chrome();
            app.attach_control(ControlChannel::new(rx), None);
            app
        });
        settle(&mut h);
        (h, tx)
    }

    #[test]
    fn a_long_drag_releases_and_replies_before_the_next_step() {
        let (mut h, tx) = demo_with_controls();
        let params = json!({"from": [100, 20], "to": [120, 20], "steps": SETTLE_FRAMES + 4});
        let (request, reply) = ControlRequest::new("ui.drag", params);
        tx.send(request).unwrap();
        settle(&mut h);
        let result = reply.try_recv().unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert!(!h.ctx.input(|i| i.pointer.any_down()));
    }

    #[test]
    fn stationary_double_click_resets_the_mixer_cap() {
        let (mut h, tx) = demo_with_controls();
        let send = |h: &mut Harness<'_, LoopcraftApp>, method: &str, params| {
            let (request, reply) = ControlRequest::new(method, params);
            tx.send(request).unwrap();
            settle(h);
            let reply = reply.try_recv().unwrap();
            assert_eq!(reply["ok"], true, "{method}: {reply}");
        };
        send(&mut h, "engine.execute", json!({"command": "view.mixer", "params": {"open": true}}));
        send(&mut h, "engine.execute", json!({"command": "mixer.select", "params": {"insert": 1}}));
        send(&mut h, "engine.execute", json!({"command": "mixer.layout", "params": {"layout": "wide"}}));
        let unity = h.state().session.project.mixer[1].volume;
        send(&mut h, "engine.execute", json!({"command": "mixer.set", "params": {"insert": 1, "volume": 0.3}}));
        assert!(h.state().session.project.mixer[1].volume < unity);
        send(&mut h, "ui.move", json!({"id": "mixer.1.volume.thumb"}));
        send(&mut h, "ui.click", json!({"id": "mixer.1.volume", "double": true}));
        assert_eq!(h.state().session.project.mixer[1].volume, unity);
    }

    /// A capture of a character no face has goes on with a box in its place: the look captures
    /// ended at a channel named in a script the build had no face for.
    #[test]
    fn a_glyph_no_face_has_draws_as_a_box_and_the_run_goes_on() {
        let mut harness = harness_builder::<()>((200.0, 80.0), 1.0).build_ui(|ui| {
            ui.label("\u{10fffd} Kick");
        });
        harness.run();
    }

    /// The driver's file steps reach the control channel's own methods: a drop needs a file that is
    /// there, and a chooser's answer is a path or a cancel.
    #[test]
    fn the_drivers_file_steps_are_the_control_channels_drop_and_pick() {
        let missing = as_control_request("harness.dropFile", &json!({"path": "no such file.wav"}));
        assert!(matches!(missing, Some(Err(_))), "a drop of nothing is refused: {missing:?}");
        let here = std::env::current_exe().map_err(|e| e.to_string());
        let here = here.as_ref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
        let dropped = as_control_request("harness.dropFile", &json!({"path": here}));
        assert!(matches!(&dropped, Some(Ok(("ui.drop", p))) if p["paths"].as_array().is_some_and(|paths| paths.len() == 1)), "{dropped:?}");
        let save = as_control_request("harness.exportWavReply", &json!({"path": "out/render.wav"}));
        assert!(matches!(&save, Some(Ok(("ui.pick", p))) if p["save"] == "out/render.wav"), "{save:?}");
        let folder = as_control_request("harness.exportFolderReply", &json!({"path": "out"}));
        assert!(matches!(&folder, Some(Ok(("ui.pick", p))) if p["folder"] == "out"), "{folder:?}");
        let cancel = as_control_request("harness.sampleReply", &json!({"path": null}));
        assert!(matches!(&cancel, Some(Ok(("ui.pick", p))) if p["cancel"] == true), "{cancel:?}");
        let focus = as_control_request("harness.focus", &json!({"id": "rack.0.name"}));
        assert!(matches!(&focus, Some(Ok(("ui.focus", p))) if p["id"] == "rack.0.name"), "{focus:?}");
        assert!(as_control_request("ui.click", &json!({"id": "rack.0.step4"})).is_none(), "the control channel's own methods pass through");
    }

    /// The scanner the driver attaches keeps a scan open until the driver gives its answer, which
    /// the plugin catalogue then lists.
    #[test]
    fn an_attached_scanner_waits_for_the_drivers_answer() {
        assert!(matches!(catalogue_fixture("harness.attachScanner", &json!({})), Some(Ok(_))));
        let early = catalogue_fixture("harness.finishScan", &json!({"found": [], "skipped": []}));
        assert!(matches!(early, Some(Err(_))), "no scan has started: {early:?}");
        assert!(loopcraft_engine::hosting::start_scan(Vec::new()), "the scan starts");
        let found = json!([{"format": "clap", "path": "a.clap", "id": "a", "name": "Fixture Pad", "instrument": true}]);
        let done = catalogue_fixture("harness.finishScan", &json!({"found": found, "skipped": []}));
        assert!(matches!(done, Some(Ok(_))), "{done:?}");
        assert!(loopcraft_engine::hosting::installed_plugins().iter().any(|f| f.name == "Fixture Pad"), "the catalogue lists what the scan found");
        assert!(catalogue_fixture("harness.advance", &json!({})).is_none(), "other methods are not the fixture's");
    }
}

fn main() {
    // Scripted runs never touch the user's preferences or recovery copy, nor each other's.
    let data = data_root();
    loopcraft_engine::autosave::set_data_dir(data.clone());
    let result = run();
    let _ = std::fs::remove_dir_all(data);
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
