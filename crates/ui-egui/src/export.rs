//! The export dialog: what File ▸ Export's WAV, FLAC, MP3, MIDI and stems items open instead of
//! rendering at once. It edits the [`RenderOptions`] in `Session::view.export` (so `inspect` shows
//! them). Export asks the host for a destination and calls `file.export`. MIDI is written immediately.
//! Audio renders in the background and the render strip (`jobs.rs`) shows its progress.
//! The piano roll's score export ([`piano_score`]) asks the same way and writes the one channel's notes.

use std::path::PathBuf;

use craft::theme::variant::Tone;
use craft::ui::choice::{Segmented, SegmentedLook, Switch, SwitchLook};
use craft::ui::contract::{Bind, BodyCx, Entry, LabelScheme, LeastWidth, Pad, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::Row;
use craft::ui::runtime::env::Env;
use craft::ui::runtime::focus::Initial;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::{SurfaceKind, TypeRole};
use egui::Ui;
use loopcraft_engine::package::{Channels, Format, Range, RenderOptions, Split, Tail};
use serde_json::json;

use crate::dialogs::{self, Then};
use crate::widgets;
use crate::{FileDialog, LoopcraftApp};

/// Opens the dialog on the format of export command `id`, keeping what is already set when it
/// is open. Returns whether `id` was such a command.
pub fn open(app: &mut LoopcraftApp, id: &str) -> bool {
    let (format, split) = match id {
        "file.export" => (Format::Wav, Split::Single),
        "file.exportFlac" => (Format::Flac, Split::Single),
        "file.exportMp3" => (Format::Mp3, Split::Single),
        "file.exportOgg" => (Format::Ogg, Split::Single),
        "file.exportMidi" => (Format::Midi, Split::Single),
        "file.exportStems" => (Format::Wav, Split::Channels),
        _ => return false,
    };
    let session = &mut app.session;
    // Dither is the right default for a person; commands keep it off so their output never changes.
    let mode = if session.project.clips.is_empty() { Range::Pattern } else { Range::Song };
    let options = session.view.export.unwrap_or(RenderOptions { mode, dither: true, ..RenderOptions::default() });
    session.view.export = Some(RenderOptions { format, split, ..options });
    true
}

/// What an export finishes with once the host has answered where to write.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Pending {
    /// The export dialog's Export: the file dialog that was asked, and the options as they were when Export was
    /// clicked.
    Options { dialog: FileDialog, options: RenderOptions },
    /// The piano roll's displayed score, as a MIDI file (its Tools ▸ Export score as MIDI…).
    Score,
}

/// The file dialog an export of `options` asks: one file in the format's own kind, else a folder.
fn dialog_of(options: &RenderOptions) -> FileDialog {
    match (options.format, options.split) {
        (Format::Midi, _) => FileDialog::ExportMidi,
        (Format::Wav, Split::Single) => FileDialog::ExportWav,
        (Format::Flac, Split::Single) => FileDialog::ExportFlac,
        (Format::Mp3, Split::Single) => FileDialog::ExportMp3,
        (Format::Ogg, Split::Single) => FileDialog::ExportOgg,
        _ => FileDialog::ExportFolder,
    }
}

/// Gives the picked `path` its format's extension and runs the export, asking first when that
/// names another file there is already. The dialog stays open on refusal. The piano roll's score
/// runs `file.exportMidi` on the channel it shows.
pub(crate) fn finish(app: &mut LoopcraftApp, pending: Pending, path: PathBuf) {
    let (dialog, format) = match pending {
        Pending::Options { dialog, options } => (dialog, options.format),
        Pending::Score => (FileDialog::ExportMidi, Format::Midi),
    };
    // Not every host's file dialog adds the extension, and a dot in a name ("Mix v1.2") is not
    // one. The engine takes `.midi` for a MIDI file as well as `.mid`.
    let file = match (dialog, format) {
        (FileDialog::ExportFolder, _) => path.clone(),
        (_, Format::Wav) => dialogs::with_extension(&path, "wav", &[]),
        (_, Format::Flac) => dialogs::with_extension(&path, "flac", &[]),
        (_, Format::Mp3) => dialogs::with_extension(&path, "mp3", &[]),
        (_, Format::Ogg) => dialogs::with_extension(&path, "ogg", &[]),
        (_, Format::Midi) => dialogs::with_extension(&path, "mid", &["midi"]),
    };
    let Pending::Options { options, .. } = pending else {
        let params = json!({"path": file.to_string_lossy(), "what": "channel"});
        return dialogs::save_to(app, "file.exportMidi", params, &path, &file);
    };
    let mut params = json!(options);
    // A MIDI file is one file, whatever the Files row was left on for sound.
    if options.format == Format::Midi {
        params["split"] = json!(Split::Single);
    }
    params["path"] = json!(file.to_string_lossy());
    // (A MIDI file is written at once: there is nothing to render.)
    params["background"] = json!(options.format != Format::Midi);
    dialogs::save_to(app, "file.export", params, &path, &file);
}

/// The piano roll's Tools ▸ Export score as MIDI…: asks where to write the displayed score.
pub(crate) fn piano_score(app: &mut LoopcraftApp) {
    app.pick(FileDialog::ExportMidi, Then::Export(Pending::Score));
}

/// The export tool window: a modeless dialog with the format's rows.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let Some(mut options) = app.session.view.export else { return };
    let estimate = estimate(app, &options);
    let mut open = true;
    let buttons = [
        FooterButton::new("Cancel", DialogRole::Cancel).key("cancel").tooltip("Close without exporting"),
        FooterButton::new("Export…", DialogRole::Accept).key("go").enabled(estimate.is_ok()).stays_open(true).tooltip(if options.format == Format::Midi {
            "Choose where to save the MIDI file"
        } else {
            "Choose where to save, then export in the background"
        }),
    ];
    // Enter after the export shortcut should ask for the destination. If there is
    // nothing to render, start in the options so the keyboard can change the range.
    let initial = if estimate.is_ok() { Initial::Default } else { Initial::Control };
    let shown = widgets::tool_window("export", "Export", &mut open).initial_focus(initial).buttons(buttons).show(ui, |ui, _| body(ui, &mut options, &estimate));
    if !open {
        app.session.view.export = None;
        return;
    }
    app.session.view.export = Some(options);
    if shown.picked == Some(1) {
        let dialog = dialog_of(&options);
        app.pick(dialog, Then::Export(Pending::Options { dialog, options }));
    }
}

/// A dialog's options in a sunken inset: labels in their own column at the rows' start, each control filling the
/// column after it, a dialog's width wide (the window takes its size from its content, so the equal cells have room).
pub(crate) fn form(ui: &mut Ui, name: &'static str, body: impl FnOnce(&mut Ui, &mut BodyCx<'_>)) {
    options_form(ui, name, LeastWidth::Dialog, body);
}

fn options_form(ui: &mut Ui, name: &'static str, width: LeastWidth, body: impl FnOnce(&mut Ui, &mut BodyCx<'_>)) {
    let mut body = Some(body);
    widgets::fine().surface(SurfaceKind::Sunken).pad(Pad::Control).show(ui, |ui, _| {
        FieldGroup::new(name).labels(LabelScheme::Inspector).sizing(Sizing::RoleWidthAtMost(width)).show(ui, |ui, cx| {
            if let Some(body) = body.take() {
                body(ui, cx);
            }
        });
    });
}

/// One row of choices: a caption and a segmented row of equal buttons across the field, the current one lit, each
/// button keyed `<prefix>.<key>.<id>`. A row that does not apply keeps its value and is out of reach.
pub(crate) fn pick<T>(ui: &mut Ui, prefix: &str, key: &str, caption: &str, value: &mut T, choices: &[(T, &str, &str)], hint: &str, applies: bool)
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let entries: Vec<Entry<T>> =
        choices.iter().map(|(choice, id, name)| Entry::new(choice.clone(), name.to_string()).full_key(format!("{prefix}.{key}.{id}"))).collect();
    Field::new(caption.to_string()).id_salt(key).enabled(applies).show(ui, |ui, _| {
        Segmented::new(caption.to_string(), Bind::bound(&mut *value), &entries)
            .look(SegmentedLook::Buttons)
            .sizing(Sizing::FillWidth)
            .tooltip(hint.to_string())
            .show(ui);
    });
}

/// One on/off row: a caption and a lamp at the field's start, keyed `<prefix>.<key>`.
pub(crate) fn lamp(ui: &mut Ui, prefix: &str, key: &str, caption: &str, value: &mut bool, hint: &str, applies: bool) {
    Field::new(caption.to_string()).id_salt(key).enabled(applies).show(ui, |ui, _| {
        // Keep the lamp's hit area on its mark even when the field spans the dialog.
        Row::new().show(ui, |ui, _| {
            Switch::new(Bind::bound(&mut *value))
                .look(SwitchLook::FieldLamp)
                .label(caption.to_string())
                .automation_key(format!("{prefix}.{key}"))
                .tooltip(hint.to_string())
                .show(ui);
        });
    });
}

/// How long and how large the export will be, or why there is nothing to export.
fn estimate(app: &LoopcraftApp, o: &RenderOptions) -> Result<String, &'static str> {
    let seconds = o.seconds(&app.session).map_err(|_| "No loop region is set: mark one in the playlist first")?;
    if seconds <= 0.0 {
        return Err("Nothing to export yet: the playlist is empty");
    }
    let length = format!("Length {}:{:04.1}", (seconds / 60.0) as u32, seconds % 60.0);
    if o.format == Format::Midi {
        return Ok(length);
    }
    let rings = o.tail_mode == Tail::Leave && o.tail > 0.0;
    // An MP3 or Ogg Vorbis file is its bitrate (kilobits, so 125 bytes, a second); the others their channels of samples.
    let channels = if o.format == Format::Wav && o.channels != Channels::Stereo { 1.0 } else { 2.0 };
    let rate =
        if matches!(o.format, Format::Mp3 | Format::Ogg) { f64::from(o.bitrate) * 125.0 } else { f64::from(o.sample_rate) * channels * f64::from(o.bits / 8) };
    let megabytes = (seconds + if rings { f64::from(o.tail) } else { 0.0 }) * rate / 1e6;
    // A tail ends when it is silent, and lossless packing depends on the music: both only shrink the file.
    Ok(format!(
        "{length}{}, {}{megabytes:.1} MB{}",
        if rings { format!(" + up to {} s tail", o.tail) } else { String::new() },
        if rings || o.format == Format::Flac { "up to " } else { "" },
        if o.split == Split::Single { "" } else { " per file" },
    ))
}

/// The dialog's rows; what is clicked is applied to `o`.
fn body(ui: &mut Ui, o: &mut RenderOptions, estimate: &Result<String, &'static str>) {
    // Leave room for the five bitrate buttons with units and the longer split names.
    let width = LeastWidth::Points(Env::of(ui).tokens.size.dialog.columns.round() as u16);
    options_form(ui, "Export options", width, |ui, _| {
        let formats = [
            (Format::Wav, "wav", "WAV"),
            (Format::Flac, "flac", "FLAC"),
            (Format::Mp3, "mp3", "MP3"),
            (Format::Ogg, "ogg", "OGG"),
            (Format::Midi, "midi", "MIDI"),
        ];
        let hint = "WAV and FLAC hold the sound exactly, MP3 and OGG a small copy of it, a MIDI file the notes";
        pick(ui, "export", "format", "Format", &mut o.format, &formats, hint, true);
        let (audio, mp3) = (o.format != Format::Midi, o.format == Format::Mp3);
        let lossy = mp3 || o.format == Format::Ogg;
        // What the format cannot hold falls back to what it can.
        if o.format == Format::Flac && o.bits == 32 {
            o.bits = 24;
        }
        if mp3 && o.sample_rate > 48000 {
            o.sample_rate = 48000;
        }
        if !audio && o.mode == Range::Loop {
            o.mode = Range::Song;
        }
        let ranges = [(Range::Song, "song", "Full song"), (Range::Pattern, "pattern", "Pattern"), (Range::Loop, "loop", "Loop region")];
        let ranges = ranges.get(..if audio { 3 } else { 2 }).unwrap_or_default();
        pick(ui, "export", "mode", "Range", &mut o.mode, ranges, "The whole playlist, the selected pattern or the loop region", true);

        // A pattern has no playlist tracks to split.
        let song = o.mode != Range::Pattern;
        if !song && o.split == Split::Lanes {
            o.split = Split::Single;
        }
        let splits = [
            (Split::Single, "single", "One file"),
            (Split::Tracks, "tracks", "Mixer tracks"),
            (Split::Channels, "channels", "Channels"),
            (Split::Lanes, "lanes", "Playlist tracks"),
        ];
        let splits = splits.get(..if song { 4 } else { 3 }).unwrap_or_default();
        let hint = "The mix in one file, or a folder with a file per mixer track, channel or playlist track";
        pick(ui, "export", "split", "Files", &mut o.split, splits, hint, audio);
        let layouts = [
            (Channels::Stereo, "stereo", "Stereo"),
            (Channels::Mono, "mono", "Mono"),
            (Channels::Left, "left", "Left only"),
            (Channels::Right, "right", "Right only"),
        ];
        pick(
            ui,
            "export",
            "channels",
            "Channels",
            &mut o.channels,
            &layouts,
            "WAV: both sides, the two mixed into one channel, or one side alone",
            o.format == Format::Wav,
        );
        let rates = [(44100, "44100", "44.1 kHz"), (48000, "48000", "48 kHz"), (88200, "88200", "88.2 kHz"), (96000, "96000", "96 kHz")];
        let rates = rates.get(..if mp3 { 2 } else { 4 }).unwrap_or_default();
        pick(ui, "export", "rate", "Sample rate", &mut o.sample_rate, rates, "44.1 kHz is the standard for music, 48 kHz for video", audio);
        // A lossy file has a bitrate where the others have a depth.
        if lossy {
            let bitrates =
                [(128, "128", "128 kbit/s"), (160, "160", "160 kbit/s"), (192, "192", "192 kbit/s"), (256, "256", "256 kbit/s"), (320, "320", "320 kbit/s")];
            pick(ui, "export", "bitrate", "Bitrate", &mut o.bitrate, &bitrates, "More bits a second keep more of the sound in a larger file", audio);
        } else {
            let depths = [(16, "16", "16 bit"), (24, "24", "24 bit"), (32, "32", "32 bit float")];
            let depths = depths.get(..if o.format == Format::Flac { 2 } else { 3 }).unwrap_or_default();
            pick(ui, "export", "bits", "Bit depth", &mut o.bits, depths, "16 bit for release; 24 bit or float to work on further", audio);
        }
        // Dither is for 16 bits only: at other depths its light is out, and the choice kept.
        let dithers = audio && !lossy && o.bits == 16;
        let mut dither = o.dither && dithers;
        lamp(ui, "export", "dither", "Dither", &mut dither, "A trace of noise that hides the rounding to 16 bits", dithers);
        if dithers {
            o.dither = dither;
        }
        let tails = [(Tail::Cut, "cut", "Cut at the end"), (Tail::Leave, "leave", "Ring out"), (Tail::Wrap, "wrap", "Wrap to the start")];
        pick(ui, "export", "tail", "Tail", &mut o.tail_mode, &tails, "Sound past the end: cut off, left to ring, or mixed into the start", audio);
        let lengths = [(1.0, "1", "1 s"), (2.0, "2", "2 s"), (4.0, "4", "4 s"), (8.0, "8", "8 s"), (16.0, "16", "16 s")];
        let hint = "The tail ends at silence, or after this long";
        pick(ui, "export", "tailSecs", "Longest tail", &mut o.tail, &lengths, hint, audio && o.tail_mode != Tail::Cut);
        let peaks = [(None, "off", "Off"), (Some(0.0), "0", "0 dB"), (Some(-0.3), "0.3", "-0.3 dB"), (Some(-1.0), "1", "-1 dB"), (Some(-3.0), "3", "-3 dB")];
        pick(ui, "export", "normalize", "Normalise", &mut o.normalize, &peaks, "Brings the loudest peak of each file to this level", audio);
        let stems = audio && o.split == Split::Tracks;
        lamp(ui, "export", "includeMaster", "Include master", &mut o.include_master, "Write the full mix alongside the mixer tracks", stems);
        let hint = "Off bypasses effects on every mixer track except the master for this export";
        lamp(ui, "export", "insertFx", "Insert effects", &mut o.insert_fx, hint, audio);
        let hint = "Off exports without the effects on the master track";
        lamp(ui, "export", "masterFx", "Master effects", &mut o.master_fx, hint, audio && (o.split != Split::Tracks || o.include_master));
        let hint = "Write the playlist markers into the WAV file as cue points";
        lamp(ui, "export", "markers", "Markers", &mut o.markers, hint, o.format == Format::Wav && o.mode != Range::Pattern);
        // A MIDI file's own choices, out of reach for sound.
        let hint = "Write arpeggios, echoes, layers and swing as they play, not the notes as written";
        lamp(ui, "export", "expand", "As heard", &mut o.expand, hint, !audio);
        let hint = "All channels in one track (a format 0 file), for players that read only one";
        lamp(ui, "export", "oneTrack", "One track", &mut o.one_track, hint, !audio);
    });
    match estimate {
        Ok(text) => Text::new(text.clone()).role(TypeRole::MessageBody).shade(Shade::Faint).show(ui),
        Err(why) => Text::new(*why).role(TypeRole::MessageBody).tone(Tone::Bad).show(ui),
    };
}

#[cfg(test)]
mod tests {
    use craft::host::{PickKind, Picked};
    use loopcraft_engine::Session;

    use super::*;
    use crate::rig::{Rig, sandbox};

    #[test]
    fn enter_after_the_export_shortcut_asks_for_a_destination_and_cancel_keeps_the_options() {
        sandbox("export-keys");
        let mut rig = Rig::with(Session::default(), 0.05);
        rig.run("channel.step", json!({"channel": 0, "step": 0}));
        rig.send("ui.key", json!({"key": "R", "ctrl": true}));
        let options = rig.app().session.view.export.expect("the shortcut opens export");
        assert_eq!(rig.focused().as_deref(), Some("export.go"));
        rig.key("Enter");
        assert_eq!(rig.files().requests().len(), 1);
        assert_eq!(rig.app().session.view.export, Some(options));
        rig.key("Escape");
        assert!(rig.app().session.view.export.is_none());
    }

    #[test]
    fn export_items_open_the_dialog_and_export_asks_for_the_path_then_runs_the_command() {
        let dir = sandbox("export");
        std::fs::create_dir_all(&dir).unwrap();
        let mut rig = Rig::with(Session::default(), 0.05);
        rig.run("channel.step", json!({"channel": 0, "step": 0}));
        // An export is carried on by the session here, not on a worker.
        rig.h.state_mut().session.jobs.sliced = true;

        // Nothing is asked and nothing rendered until Export: the items only open the dialog.
        rig.h.state_mut().invoke("file.exportFlac");
        rig.frames(3);
        let opened = rig.app().session.view.export.unwrap();
        assert_eq!((opened.format, opened.split, opened.mode, opened.dither), (Format::Flac, Split::Single, Range::Pattern, true));
        rig.h.state_mut().session.view.export = Some(RenderOptions { sample_rate: 96000, tail_mode: Tail::Cut, ..opened });
        rig.h.state_mut().invoke("file.exportStems");
        rig.frames(3);
        let options = rig.app().session.view.export.unwrap();
        assert_eq!((options.format, options.split, options.sample_rate), (Format::Wav, Split::Channels, 96000), "another item keeps what was set");
        assert!(rig.files().requests().is_empty() && !open(rig.h.state_mut(), "file.exportZip"));
        assert!(estimate(rig.app(), &options).is_ok());
        assert!(estimate(rig.app(), &RenderOptions { mode: Range::Loop, ..options }).is_err());
        let mp3 = RenderOptions { format: Format::Mp3, split: Split::Single, sample_rate: 44100, bitrate: 320, ..options };
        assert_ne!(estimate(rig.app(), &mp3).unwrap(), estimate(rig.app(), &RenderOptions { bitrate: 128, ..mp3 }).unwrap());

        let big = RenderOptions { sample_rate: 96000, bits: 32, ..options };
        let sized = |format, channels| estimate(rig.app(), &RenderOptions { format, channels, ..big }).unwrap();
        assert_eq!(
            [sized(Format::Wav, Channels::Stereo), sized(Format::Wav, Channels::Left), sized(Format::Flac, Channels::Mono)],
            ["Length 0:01.8, 1.4 MB per file", "Length 0:01.8, 0.7 MB per file", "Length 0:01.8, up to 1.4 MB per file"]
        );
        // A cancelled file dialog leaves the dialog as it was.
        rig.click("export.go");
        rig.frames(3);
        let asked = rig.files().requests();
        assert!(asked.len() == 1 && matches!(asked[0].kind, PickKind::Folder));
        assert!(rig.app().session.view.export.is_some());

        // An export that is refused leaves it too, with the reason.
        let stems = dir.join("stems");
        let refused = Pending::Options { dialog: FileDialog::ExportFolder, options: RenderOptions { mode: Range::Loop, ..options } };
        finish(rig.h.state_mut(), refused, stems.clone());
        assert!(rig.app().status.contains("loop region") && rig.app().session.view.export.is_some() && !stems.exists());

        // A started export renders in the background, and closes the dialog.
        rig.files().queue(Picked::Paths(vec![stems.clone()]));
        rig.click("export.go");
        rig.frames(3);
        // (The folder is made as the job starts; what it renders is not there yet.)
        assert!(rig.app().session.jobs.busy() && !stems.join("01 Kick.wav").exists(), "started, not yet made");
        while rig.app().session.jobs.busy() {
            rig.h.state_mut().session.poll_jobs();
        }
        assert!(stems.join("01 Kick.wav").is_file());
        assert!(rig.app().session.view.export.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exporting_midi_writes_the_picked_file_without_starting_an_audio_job() {
        let dir = sandbox("export-midi-now");
        std::fs::create_dir_all(&dir).unwrap();
        let mut rig = Rig::with(Session::default(), 0.05);
        rig.run("channel.step", json!({"channel": 0, "step": 0}));
        rig.h.state_mut().invoke("file.exportMidi");
        rig.frames(3);
        rig.files().queue(Picked::Paths(vec![dir.join("beat")]));
        rig.click("export.go");
        rig.frames(3);
        assert!(rig.app().session.view.export.is_none(), "{}", rig.app().status);
        assert!(!rig.app().session.jobs.busy());
        assert!(std::fs::read(dir.join("beat.mid")).unwrap().starts_with(b"MThd"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn insert_effects_can_be_toggled_independently_for_audio() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.h.state_mut().invoke("file.export");
        rig.frames(2);
        let effects = |rig: &Rig| rig.app().session.view.export.map(|o| (o.insert_fx, o.master_fx));
        assert_eq!(effects(&rig), Some((true, true)));
        let blank = egui::pos2(rig.rect("export").center().x, rig.rect("export.masterFx").center().y);
        rig.click_at(blank, json!({}));
        assert_eq!(effects(&rig), Some((true, true)), "the empty part of the field leaves effects enabled");
        rig.click("export.insertFx");
        assert_eq!(effects(&rig), Some((false, true)));
        rig.click("export.format.midi");
        rig.click("export.insertFx");
        assert_eq!(effects(&rig), Some((false, true)));
        rig.click("export.format.wav");
        rig.click("export.masterFx");
        rig.click("export.insertFx");
        assert_eq!(effects(&rig), Some((true, false)));
    }

    #[test]
    fn markers_can_be_turned_on_for_a_wav_file_of_the_song() {
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.h.state_mut().invoke("file.export");
        rig.frames(2);
        let markers = |rig: &crate::rig::Rig| rig.app().session.view.export.map(|o| o.markers);
        assert_eq!(markers(&rig), Some(false), "off by default");
        // A pattern has no playlist markers.
        rig.click("export.markers");
        assert_eq!(markers(&rig), Some(false));
        rig.click("export.mode.song");
        rig.click("export.markers");
        assert_eq!(markers(&rig), Some(true));
        // Nor does another format take them.
        rig.click("export.format.flac");
        rig.click("export.markers");
        assert_eq!(markers(&rig), Some(true));
    }

    #[test]
    fn wav_channels_are_picked_in_the_dialog_and_out_of_reach_for_other_formats() {
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        let channels = |rig: &crate::rig::Rig| rig.app().session.view.export.map(|o| o.channels);
        rig.h.state_mut().invoke("file.export");
        rig.frames(2);
        assert_eq!(channels(&rig), Some(Channels::Stereo));
        rig.click("export.channels.right");
        assert_eq!(channels(&rig), Some(Channels::Right));
        rig.click("export.format.flac");
        rig.click("export.channels.mono");
        assert_eq!(channels(&rig), Some(Channels::Right), "kept, and out of reach");
        rig.click("export.format.wav");
        rig.click("export.channels.mono");
        assert_eq!(channels(&rig), Some(Channels::Mono));
    }

    #[test]
    fn a_screen_reader_hears_which_wav_layout_is_selected() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.h.state_mut().invoke("file.export");
        rig.frames(2);
        let selected = |rig: &crate::rig::Rig| {
            ["Stereo", "Mono", "Left only", "Right only"]
                .map(|label| rig.h.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled().map(|t| t == egui::accesskit::Toggled::True))
        };
        assert_eq!(selected(&rig), [Some(true), Some(false), Some(false), Some(false)]);
        rig.h.get_by_role_and_label(Role::RadioButton, "Right only").click_accesskit();
        rig.frames(4);
        assert_eq!(rig.app().session.view.export.map(|o| o.channels), Some(Channels::Right));
        assert_eq!(selected(&rig), [Some(false), Some(false), Some(false), Some(true)]);
    }

    #[test]
    fn a_screen_reader_finds_include_master_by_its_label_and_hears_it_turn() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.h.state_mut().invoke("file.export");
        rig.frames(2);
        rig.click("export.split.tracks");
        let told = |rig: &crate::rig::Rig| rig.h.get_by_role_and_label(Role::Switch, "Include master").accesskit_node().toggled();
        let before = rig.app().session.view.export.map(|o| o.include_master).unwrap();
        assert_eq!(told(&rig), Some(Toggled::from(before)));
        rig.h.get_by_role_and_label(Role::Switch, "Include master").click_accesskit();
        rig.frames(4);
        assert_eq!(rig.app().session.view.export.map(|o| o.include_master), Some(!before));
        assert_eq!(told(&rig), Some(Toggled::from(!before)));
    }

    #[test]
    fn a_midi_files_own_choices_are_in_the_dialog_and_out_of_reach_for_sound() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let options = |rig: &Rig| rig.app().session.view.export.map(|o| (o.format, o.expand, o.one_track));
        rig.h.state_mut().invoke("file.exportMidi");
        rig.frames(2);
        rig.click("export.expand");
        rig.click("export.oneTrack");
        assert_eq!(options(&rig), Some((Format::Midi, true, true)));
        // The two rows sit under the others, inside the dialog, above its buttons.
        let (above, last) = (rig.rect("export.masterFx"), rig.rect("export.oneTrack"));
        assert!(rig.rect("export.expand").top() > above.bottom() && last.bottom() < rig.rect("export.go").top(), "{above:?} {last:?}");
        // For sound they stay as set, and out of reach.
        rig.click("export.format.wav");
        rig.click("export.oneTrack");
        assert_eq!(options(&rig), Some((Format::Wav, true, true)));
    }
}
