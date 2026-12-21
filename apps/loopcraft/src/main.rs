//! The LoopCraft desktop app: the egui frontend in a native window, audio out through the system
//! device, MIDI keyboards in, native file dialogs, and (with `--control <port>`) the JSON control channel that the
//! CLI bridge and MCP server drive.
//!
//! ```text
//! loopcraft [project.loopproj] [--demo [song]] [--control <port>]
//! ```
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

use loopcraft_engine::{CHANNEL_STATE_EXTENSION, MIXER_STATE_EXTENSION, PROJECT_EXTENSION, Session};
use loopcraft_ui_egui::{ControlRequest, FileDialog, LoopcraftApp};
use serde_json::{Value, json};

mod audio_in;
mod audio_out;
mod build_channel;
mod build_flavor;
mod launch_profile;
#[cfg(any(test, not(target_os = "freebsd")))]
mod midi_in;
#[cfg(not(target_os = "freebsd"))]
mod midi_out;
mod plugins;
mod profile_root;
mod song_clock;
mod system_settings;

/// Whether LoopCraft draws its own title bar and window buttons: always on Windows, never on macOS
/// (the system's traffic lights and title bar stay). On Linux and the BSDs the suite's shared rule
/// decides (`craft-window`: the desktop's frame where the compositor draws one, LoopCraft's on
/// GNOME's Wayland session); `LOOPCRAFT_TITLEBAR=app` or `=system` overrides it.
fn custom_chrome() -> bool {
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        return cfg!(target_os = "windows");
    }
    !craft_window::Choice::probe(craft_window::Prefix::new("LOOPCRAFT")).frame().decorations()
}

fn pick_file(dialog: FileDialog) -> Option<String> {
    let audio = loopcraft_audiofile::EXTENSIONS;
    let picked = match dialog {
        FileDialog::Open => rfd::FileDialog::new().add_filter("LoopCraft project or package", &[PROJECT_EXTENSION, "zip"]).pick_file(),
        FileDialog::Save => {
            rfd::FileDialog::new().add_filter("LoopCraft project", &[PROJECT_EXTENSION]).set_file_name(format!("untitled.{PROJECT_EXTENSION}")).save_file()
        }
        FileDialog::ExportWav => rfd::FileDialog::new().add_filter("WAV audio", &["wav"]).set_file_name("song.wav").save_file(),
        FileDialog::ImportAudio => rfd::FileDialog::new().add_filter("Audio", audio).add_filter("SoundFont", &["sf2"]).pick_file(),
        FileDialog::ImportMidi => rfd::FileDialog::new().add_filter("MIDI file", &["mid", "midi"]).pick_file(),
        FileDialog::OpenSoundFont => rfd::FileDialog::new().add_filter("SoundFont", &["sf2"]).pick_file(),
        FileDialog::ExportFolder | FileDialog::PluginFolder => rfd::FileDialog::new().pick_folder(),
        FileDialog::ExportMidi => rfd::FileDialog::new().add_filter("MIDI file", &["mid"]).set_file_name("song.mid").save_file(),
        FileDialog::ExportFlac => rfd::FileDialog::new().add_filter("FLAC audio", &["flac"]).set_file_name("song.flac").save_file(),
        FileDialog::ExportMp3 => rfd::FileDialog::new().add_filter("MP3 audio", &["mp3"]).set_file_name("song.mp3").save_file(),
        FileDialog::ExportOgg => rfd::FileDialog::new().add_filter("Ogg Vorbis audio", &["ogg"]).set_file_name("song.ogg").save_file(),
        FileDialog::ExportZip => rfd::FileDialog::new().add_filter("Zipped loop package", &["zip"]).set_file_name("song.zip").save_file(),
        FileDialog::OpenZip => rfd::FileDialog::new().add_filter("Zipped loop package", &["zip"]).pick_file(),
        FileDialog::SaveMixerState => {
            rfd::FileDialog::new().add_filter("Mixer track state", &[MIXER_STATE_EXTENSION]).set_file_name(format!("track.{MIXER_STATE_EXTENSION}")).save_file()
        }
        FileDialog::OpenMixerState => rfd::FileDialog::new().add_filter("Mixer track state", &[MIXER_STATE_EXTENSION]).pick_file(),
        FileDialog::SaveChannelState => rfd::FileDialog::new()
            .add_filter("Channel state", &[CHANNEL_STATE_EXTENSION])
            .set_file_name(format!("channel.{CHANNEL_STATE_EXTENSION}"))
            .save_file(),
        FileDialog::OpenChannelState => rfd::FileDialog::new().add_filter("Channel state", &[CHANNEL_STATE_EXTENSION]).pick_file(),
    };
    picked.map(|p| p.to_string_lossy().into_owned())
}

/// One control connection: JSON lines in, JSON lines out, each request answered by the UI thread.
fn serve_connection(stream: TcpStream, requests: Sender<ControlRequest>, ctx: egui::Context) -> std::io::Result<()> {
    let mut writer = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => {
                let method = message["method"].as_str().unwrap_or_default();
                let params = message.get("params").cloned().unwrap_or(json!({}));
                // Fails fast, with the reason, while the window isn't being drawn.
                let mut reply = loopcraft_ui_egui::ask(&requests, method, params, || ctx.request_repaint());
                reply["id"] = message.get("id").cloned().unwrap_or(Value::Null);
                reply
            }
            Err(e) => json!({"ok": false, "error": format!("not JSON: {e}")}),
        };
        writeln!(writer, "{reply}")?;
    }
    Ok(())
}

/// Listens on localhost only: the control channel can do anything the user can.
fn start_control(port: u16, requests: Sender<ControlRequest>, ctx: egui::Context) {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("loopcraft: control channel: cannot listen on port {port}: {e}");
            return;
        }
    };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (requests, ctx) = (requests.clone(), ctx.clone());
            std::thread::spawn(move || {
                if let Err(e) = serve_connection(stream, requests, ctx) {
                    log::debug!("control connection ended: {e}");
                }
            });
        }
    });
}

/// The app icon for the window, taskbar and Dock (assets/app-icon, regenerated by
/// `packaging/icons.sh`). macOS gets the padded variant so it sits on Apple's icon grid in the Dock.
fn app_icon() -> egui::IconData {
    #[cfg(all(target_os = "macos", loopcraft_nightly_v1))]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/loopcraft-nightly-macos-512.png");
    #[cfg(all(target_os = "macos", not(loopcraft_nightly_v1)))]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/loopcraft-macos-512.png");
    #[cfg(all(not(target_os = "macos"), loopcraft_nightly_v1))]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/loopcraft-nightly.png");
    #[cfg(all(not(target_os = "macos"), not(loopcraft_nightly_v1)))]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.loopcraft.png");
    eframe::icon_data::from_png_bytes(png).unwrap_or_default()
}

fn main() -> eframe::Result {
    let argv: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // Plain `--version` / `-V` are answered before profile preparation, updates, or any window.
    if build_flavor::version_query(&argv) {
        println!("{}", build_flavor::version_line(build_flavor::COMPILED, build_flavor::STABLE_VERSION_LINE, build_flavor::VERSION));
        return Ok(());
    }
    if build_flavor::COMPILED == build_flavor::BuildFlavor::Stable
        && let Some(result) = loopcraft_ui_egui::updates::finish_helper()
    {
        let failed = result.is_err();
        if let Err(error) = result {
            eprintln!("Update failed: {error}");
        }
        std::process::exit(i32::from(failed));
    }
    let interactive = launch_profile::is_interactive(&argv);
    let launch = match launch_profile::prepare_launch(build_flavor::COMPILED, argv) {
        Ok(launch) => launch,
        Err(error) => {
            eprintln!("LoopCraft launch profile: {error}");
            // The release build has no console on Windows: without a message box it would just vanish.
            // A plugin scan started by the app itself must not wait on a box nobody asked for.
            if interactive {
                rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Error)
                    .set_title("LoopCraft cannot start")
                    .set_description(launch_profile::failure_message(&error))
                    .set_buttons(rfd::MessageButtons::Ok)
                    .show();
            }
            std::process::exit(1);
        }
    };
    if launch.is_version_query() {
        println!("{}", build_flavor::version_line(build_flavor::COMPILED, build_flavor::STABLE_VERSION_LINE, build_flavor::VERSION));
        return Ok(());
    }
    let nightly = launch.profile.is_nightly();
    if let Some(root) = launch.profile.root() {
        loopcraft_engine::autosave::set_data_dir(root.to_path_buf());
    }
    let (mut project, mut demo, mut control) = (None, None, None);
    let mut args = launch.passthrough_args.iter().map(|a| a.to_string_lossy().into_owned()).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // The name of a demo song may follow; First Light without one.
            "--demo" => demo = Some(args.next_if(|name| loopcraft_engine::songs::find(name).is_some())),
            "--control" => control = args.next().and_then(|p| p.parse::<u16>().ok()),
            // Asked by the app itself, to look inside one plugin file where a crash cannot reach it.
            "--scan-plugin" => {
                plugins::answer(&args.next().unwrap_or_default());
                return Ok(());
            }
            "-h" | "--help" => {
                println!("usage: loopcraft [project.{PROJECT_EXTENSION}] [--demo [song]] [--control <port>] [--version]");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("{}", build_flavor::version_line(build_flavor::COMPILED, build_flavor::STABLE_VERSION_LINE, build_flavor::VERSION));
                return Ok(());
            }
            path => project = Some(path.to_string()),
        }
    }
    plugins::install();
    let mut session = Session::default();
    // A person works here: what is opened and saved goes on the list of recent projects.
    session.keep_recent = true;
    // Started on nothing in particular: the last project, for a user who asked for that.
    let project = project.or_else(|| demo.is_none().then(loopcraft_engine::prefs::reopen).flatten());
    // Started on no project at all: the welcome window, unless the user turned it off.
    session.view.welcome = loopcraft_engine::prefs::welcome(project.is_some() || demo.is_some());
    let opened = match project {
        Some(path) => session.execute("file.open", &json!({"path": path})),
        None => match demo {
            Some(name) => session.execute("file.openDemo", &json!({"name": name})),
            // A new project as the preferences say (its tempo).
            None => session.execute("file.new", &json!({})),
        },
    };
    if let Err(e) = opened {
        eprintln!("loopcraft: {e}");
    }
    // The output opens with the first frame, from the saved audio settings; the input when a take starts.
    let input = Arc::new(Mutex::new(String::new()));
    let clock = Arc::new(song_clock::SongClock::default());
    let audio = audio_out::AudioHost::new(session.renderer.clone(), input.clone()).with_clock(clock.clone());

    let chrome = custom_chrome();
    let app_title = if nightly { "LoopCraft Nightly" } else { "LoopCraft" };
    let app_id = if nightly { build_flavor::NIGHTLY_APP_ID } else { build_flavor::APP_ID };
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(app_title)
            // Wayland and X11 match the window to the desktop entry by this id.
            .with_app_id(app_id)
            .with_icon(app_icon())
            .with_inner_size([1920.0, 1080.0])
            .with_min_inner_size([1024.0, 600.0])
            .with_decorations(!chrome),
        ..Default::default()
    };
    if let Some(root) = launch.profile.root() {
        options.persistence_path = Some(root.join("egui-state"));
    }
    eframe::run_native(
        app_title,
        options,
        Box::new(move |cc| {
            let wake_in = cc.egui_ctx.clone();
            let wake_out = cc.egui_ctx.clone();
            let display = raw_window_handle::HasDisplayHandle::display_handle(cc).ok().map(|handle| handle.as_raw());
            let mut app = LoopcraftApp::new(session)
                .with_file_picker(Box::new(pick_file))
                .with_audio_recorder(Box::new(audio_in::CpalIn::new(input).with_clock(clock).with_waker(move || wake_in.request_repaint())))
                .with_audio_settings(Box::new(audio.with_waker(move || wake_out.request_repaint())))
                .with_system_settings(Box::new(system_settings::SystemSettings::new(cc.egui_ctx.clone(), display)))
                .with_context(&cc.egui_ctx)
                .with_plugin_host(Box::new(plugins::Plugins))
                .with_recovery();
            if !nightly {
                app.show_update_outcome_on_start();
            }
            plugins::start(&cc.egui_ctx);
            // Plugin editors belong to the app's window, and stay in front of it.
            #[cfg(windows)]
            if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(cc)
                && let raw_window_handle::RawWindowHandle::Win32(window) = handle.as_raw()
            {
                loopcraft_plugins::set_owner(window.hwnd.get() as *mut std::ffi::c_void);
            }
            // On X11 too; under Wayland the editors' X11 windows have no owner to name.
            #[cfg(all(unix, not(target_os = "macos")))]
            if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(cc) {
                match handle.as_raw() {
                    raw_window_handle::RawWindowHandle::Xlib(window) => loopcraft_plugins::set_owner(window.window as usize as *mut std::ffi::c_void),
                    raw_window_handle::RawWindowHandle::Xcb(window) => loopcraft_plugins::set_owner(window.window.get() as usize as *mut std::ffi::c_void),
                    _ => {}
                }
            }
            #[cfg(not(target_os = "freebsd"))]
            {
                app = app.with_midi_input(Box::new(midi_in::MidirIn::new(cc.egui_ctx.clone()))).with_midi_output(Box::new(midi_out::MidirOut::default()));
            }
            if chrome {
                app = app.with_custom_chrome();
            }
            if let Some(port) = control {
                let (tx, rx) = mpsc::channel();
                start_control(port, tx, cc.egui_ctx.clone());
                app = app.with_control(rx);
            }
            Ok(Box::new(app))
        }),
    )
}
