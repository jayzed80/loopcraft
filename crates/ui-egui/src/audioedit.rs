//! The audio editor: the sample of a sampler channel as a waveform (or its spectrum over time)
//! under a time ruler with its markers, a drag selection in frames, a cursor, a gain envelope and a
//! pencil, an audition with its play cursor, and a key for every edit. Beside it, the batch form
//! that processes a folder of files.
//!
//! What it shows is `Session::view.audio_editor` (so `inspect` shows it too) and the audio as the
//! editor's own chain of edits has left it (`Session::editor_audio`). It edits nothing itself: a
//! key runs `audio.op`, which adds to that chain, and Apply runs `audio.commit`, which writes it
//! as one new file and points the channel at it, one step to undo. The editor's body is a command
//! scope: while focus is inside it, Undo and Redo step through the editor's own edits, and Cut,
//! Copy and Paste cut, copy and paste audio. Shift+C sends the selection to the playlist while the pointer is over the editor.
//!
//! Time on the editor's axis is the sample's own: one frame is one unit of `rate` a second
//! ([`tick_of`], [`frame_of`]), which `TICKS_PER_SECOND` divides exactly at every common rate.
//!
//! The spectrogram is made a column at a time, a few dozen a frame, into chunks of [`CHUNK`]
//! columns kept by sample, column width and place: a long file fills in over a few frames instead
//! of holding one up. The strip's painter colours the chunks in the theme's tones.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use craft::host::PickRequest;
use craft::theme::TypeRole;
use craft::theme::Variant;
use craft::theme::variant::{Emphasis, Tone};
use craft::time::Tick;
use craft::timeline::ui::{
    DragEvent, MarkerEdit, MarkerGestures, MarkerStrip, RulerWithMarkers, TimelineRuler, TimelineView, ValueLineEdit, WaveContent, WaveData, WaveInk,
    WaveStroke, WaveTool, WaveformStrip, WheelScroll, time_axis,
};
use craft::timeline::{FrameRate, Marker, MarkerId, TimeDisplay, TimeDivisions, TimeFormat, TimeRange, TimeView, ValueKey, ValueLineInfo};
use craft::ui::buttons::{Button, IconButton, ToggleButton};
use craft::ui::contract::{Bind, CommandSet as _, Commands as _, Entry, LeastHeight, LeastWidth, Props as _, Show as _, ShowContainer as _, Sizing, clicked};
use craft::ui::dialog::{DialogResult, dialog_id};
use craft::ui::display::Shade;
use craft::ui::display::Text;
use craft::ui::layout::RowAlign;
use craft::ui::layout_components::Row;
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, PathRow, PathRowLook};
use craft::ui::pickers::Select;
use craft::ui::primitives::{Draw, PaintShape, StrokeWidth, TextRun};
use craft::ui::runtime::commands::{CommandState, EditCommands};
use craft::ui::runtime::derived::{derived, derived_kept};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::style::SurfaceKind;
use egui::{Color32, CornerRadius, Rect, Ui, pos2};
use loopcraft_dsp::edit::{self, CURVES, Levels};
use loopcraft_dsp::{AudioBuffer, FLOOR_DB, LOWEST_HZ, Spectrogram};
use loopcraft_engine::audioedit::{Batch, EDITS, PROCESSES, State, file_of};
use loopcraft_project::{Channel, PluginKind, Project};
use serde_json::{Value, json};

use crate::LoopcraftApp;
use crate::glyphs::Icon;
use crate::grid::MusicGrid;

/// The width of the editor's body where the window has the room, and the height of its waveform well, in points.
const EDITOR_WIDTH: u16 = 1000;
const WAVE_HEIGHT: f32 = 340.0;
/// What the keys can be set to.
const PEAKS_DB: [f32; 6] = [0.0, -0.3, -1.0, -3.0, -6.0, -12.0];
const GAINS_DB: [f32; 8] = [-12.0, -6.0, -3.0, -1.0, 1.0, 3.0, 6.0, 12.0];
const LUFS: [f32; 7] = [-9.0, -12.0, -14.0, -16.0, -18.0, -23.0, -24.0];
const THRESHOLDS_DB: [f32; 5] = [-30.0, -40.0, -50.0, -60.0, -70.0];
const SILENCES: [f32; 6] = [0.1, 0.25, 0.5, 1.0, 2.0, 5.0];
const RATIOS: [f32; 8] = [0.5, 0.75, 0.9, 1.1, 1.25, 1.5, 2.0, 4.0];
const SEMITONES: [f32; 12] = [-12.0, -7.0, -5.0, -3.0, -2.0, -1.0, 1.0, 2.0, 3.0, 5.0, 7.0, 12.0];
const RATES: [u32; 6] = [22050, 32000, 44100, 48000, 88200, 96000];
const TAILS: [f32; 6] = [0.0, 0.5, 1.0, 2.0, 5.0, 10.0];
/// The gain envelope's range on screen, in decibels: the top of the waveform to its bottom.
const ENVELOPE_DB: (f32, f32) = (-60.0, 12.0);
/// The spectrogram's rows, the columns a texture of it holds and the columns made a frame.
const SPECTRUM_ROWS: usize = 96;
const CHUNK: usize = 256;
const COLUMNS_A_FRAME: usize = 64;
/// The longest selection the editor measures, in seconds.
const MEASURED_SECS: f64 = 60.0;
/// How long a scrub plays from where the pointer is, in seconds.
const SCRUB_SECS: f64 = 0.15;
/// The batch form's key: its rows are `audiobatch.<param>`, its buttons `audiobatch.go` and `.cancel`.
const BATCH: &str = "audiobatch";
/// The frequencies named up the side of the spectrogram, in hertz.
const SPECTRUM_LABELS_HZ: [f32; 3] = [100.0, 1000.0, 10000.0];

/// What the editor asks of the engine when its pass is done: a command and its parameters.
type Asked = Option<(&'static str, Value)>;

/// An edit command the editor's scope took. Several can come in one pass (a cut and a paste the window system sent
/// together); each runs after the pass, in order, on the editor as the one before it left it.
#[derive(Clone, Copy)]
enum Taken {
    Undo,
    Redo,
    /// An `audio.op` over the editor's selection (or at its cursor).
    Op(&'static str),
}

impl Taken {
    /// The command and its parameters, for channel `index` with the editor as `state` holds it now.
    fn command(self, state: &State, index: usize) -> (&'static str, Value) {
        match self {
            Taken::Undo => ("audio.undo", json!({})),
            Taken::Redo => ("audio.redo", json!({})),
            Taken::Op(op) => ("audio.op", op_params(state, index, op)),
        }
    }
}

/// A zoom key of the bar, for the time view to take in the same pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Zoom {
    In,
    Out,
    Fit,
}

/// The editor's own chords, beside the framework's edit commands its scope takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, craft::ui::contract::CommandSet)]
#[command(prefix = "audioedit", scope = "audioedit")]
enum EditorCommand {
    /// Redo the editor's last undone edit: Ctrl+Y beside Ctrl+Shift+Z, as the editor always took it.
    #[command(label = "Redo edit", modal = "declared", default = "Cmd+Y")]
    Redo,
}

/// The framework time of frame `frame` of audio at `rate`.
fn tick_of(frame: usize, rate: u32) -> Tick {
    Tick::from_units(frame as i64, i64::from(rate.max(1)))
}

/// The frame of audio at `rate` that time `t` falls in; never before the first.
fn frame_of(t: Tick, rate: u32) -> usize {
    t.to_units_floor(i64::from(rate.max(1))).max(0) as usize
}

/// The envelope line's 0 to 1 position of a level in decibels, and back.
fn position_of(db: f32) -> f32 {
    ((db - ENVELOPE_DB.0) / (ENVELOPE_DB.1 - ENVELOPE_DB.0)).clamp(0.0, 1.0)
}

fn db_of(position: f32) -> f32 {
    ENVELOPE_DB.0 + position.clamp(0.0, 1.0) * (ENVELOPE_DB.1 - ENVELOPE_DB.0)
}

/// The audio editor and its batch form, shown in the hub's workspace pass.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    batch_form(app, ui);
    let shown = app.session.view.audio_editor.clone();
    let Some(id) = shown.channel else { return };
    let project = app.session.project.clone();
    let found = project.channels.iter().enumerate().find(|(_, c)| c.id == id);
    let Some(((index, channel), buf)) = found.zip(app.session.editor_audio()) else {
        // The channel went, or its sample did: there is nothing to show.
        app.exec("audio.edit", json!({"open": false}));
        return;
    };
    let pending = app.session.editor_pending();
    let (mut state, mut open) = (shown.clone(), true);
    let dialog = crate::widgets::tool_window("audioedit", "Audio editor", &mut open)
        .show(ui, |ui, _| body(app, ui, &mut state, &project, (index, channel), &buf, pending));
    open &= !app.escaped(ui.ctx(), dialog.output.response.id);
    let (mut asked, taken) = dialog.inner.unwrap_or_default();
    if dialog.output.response.contains_pointer() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::C)) {
        asked = Some(("audio.toPlaylist", op_params(&state, index, "playlist")));
    }
    if state.envelope != shown.envelope {
        // The envelope belongs to the file it is drawn on (`audioedit::check`).
        state.envelope_file = app.session.editor_file().map(str::to_string);
    }
    if state != shown {
        let envelope = std::mem::replace(&mut state.envelope, shown.envelope.clone());
        app.session.view.audio_editor = state;
        if envelope != shown.envelope
            && let Err(e) = app.session.draw_envelope(envelope)
        {
            app.status = e.to_string();
        }
    }
    if !open {
        app.exec("audio.edit", json!({"open": false}));
        return;
    }
    if let Some((command, params)) = asked {
        app.exec(command, params);
    }
    for taken in taken {
        let (command, params) = taken.command(&app.session.view.audio_editor, index);
        app.exec(command, params);
    }
}

fn db_label(db: f32) -> String {
    if db == 0.0 { "0 dB".into() } else { format!("{db:+} dB") }
}

/// A length in frames as seconds, to the millisecond.
fn secs_label(frames: usize, rate: f64) -> String {
    format!("{:.3} s", frames as f64 / rate)
}

/// A drop-down keyed `audioedit.<key>` named `caption` (shown before it) over `options`, showing `current`: the
/// option picked this pass. As wide as its widest option up to a field length, so a row of them
/// fits the editor's width.
fn choose<T: Copy + PartialEq>(ui: &mut Ui, key: &str, caption: &str, current: T, options: &[T], label: impl Fn(T) -> String, hint: &str) -> Option<T> {
    let entries: Vec<Entry<usize>> = options.iter().enumerate().map(|(n, option)| Entry::new(n, label(*option))).collect();
    let was = options.iter().position(|option| *option == current);
    let mut at = was.unwrap_or(usize::MAX);
    Text::new(caption.to_owned()).shade(Shade::Muted).show(ui);
    Select::new(caption.to_owned(), Bind::bound(&mut at), &entries)
        .sizing(Sizing::Content)
        .automation_key(format!("audioedit.{key}"))
        .tooltip(hint.to_owned())
        .show(ui);
    if Some(at) == was { None } else { options.get(at).copied() }
}

/// The effects the Effect key can run: each mixer slot's as it is set, then the effect kinds on
/// offer (Options ▸ Manage plugins), favourites first, and `chosen` even if it is hidden since.
fn effects(project: &Project, chosen: &str) -> Vec<(Option<(usize, usize)>, PluginKind, String)> {
    let track = |i: usize, name: &str| {
        if !name.is_empty() {
            name.to_string()
        } else if i == 0 {
            "Master".into()
        } else {
            format!("Track {i}")
        }
    };
    let slots = project.mixer.iter().enumerate().flat_map(|(i, insert)| {
        insert.effects.iter().enumerate().map(move |(n, fx)| (Some((i, n)), fx.plugin.kind, format!("{} · {}", track(i, &insert.name), fx.plugin.kind.label())))
    });
    let mut offered = loopcraft_engine::workspace::visible_kinds();
    let kept = PluginKind::from_id(chosen).filter(|k| !offered.contains(k));
    offered.extend(kept);
    let kinds = offered.into_iter().filter(|k| !k.is_generator()).map(|k| (None, k, k.label().to_string()));
    slots.chain(kinds).collect()
}

/// The parameters of `op` for channel `index`, as the editor is set, over its selection.
fn op_params(state: &State, index: usize, op: &str) -> Value {
    let mut params = edit_params(state, op);
    params["channel"] = json!(index);
    if let Some((from, to)) = state.selection {
        (params["from"], params["to"]) = (json!(from), json!(to));
    }
    params
}

/// The editor's body: a command scope over the bar, the readout, the time view with its ruler and
/// strip, the keys and their settings.
fn body(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    state: &mut State,
    project: &Project,
    (index, channel): (usize, &Channel),
    buf: &Arc<AudioBuffer>,
    pending: bool,
) -> (Asked, Vec<Taken>) {
    let frames = buf.frames();
    // An undo may have brought back a shorter file than the selection was made in.
    state.selection = state.selection.map(|(from, to)| (from.min(frames), to.min(frames))).filter(|(from, to)| from < to);
    state.cursor = state.cursor.min(frames);
    crate::widgets::fine()
        .command_scope(EditorCommand::SCOPE)
        .show(ui, |ui, cx| {
            let mut taken = Vec::new();
            // The chords the scope takes while focus is inside it, each as the editor's own state allows.
            let selected = state.selection.is_some();
            cx.publish(EditCommands::Undo, CommandState::new().enabled(!state.edits.is_empty()));
            cx.publish(EditCommands::Redo, CommandState::new().enabled(!state.undone.is_empty()));
            cx.publish(EditorCommand::Redo, CommandState::new().enabled(!state.undone.is_empty()));
            cx.publish(EditCommands::Cut, CommandState::new().enabled(selected));
            cx.publish(EditCommands::Copy, CommandState::new().enabled(selected));
            cx.publish(EditCommands::Paste, CommandState::new().enabled(true));
            // Each command is taken once, so the measuring run and the real run do not repeat it.
            while let Some((command, _)) = cx.take_command::<EditCommands>() {
                taken.extend(match command {
                    EditCommands::Undo => Some(Taken::Undo),
                    EditCommands::Redo => Some(Taken::Redo),
                    EditCommands::Cut => Some(Taken::Op("cut")),
                    EditCommands::Copy => Some(Taken::Op("copy")),
                    EditCommands::Paste => Some(Taken::Op("paste")),
                    _ => None,
                });
            }
            while let Some((EditorCommand::Redo, _)) = cx.take_command::<EditorCommand>() {
                taken.push(Taken::Redo);
            }
            let mut zoom = None;
            let bar = toolbar(app, ui, state, (index, frames), pending, &mut zoom);
            let readout = info(ui, state, channel, buf, index);
            let wave = timeline(app, ui, state, project, (index, channel), buf, (pending, zoom));
            let keys = keys(app, ui, state, index);
            settings(ui, state, project);
            (bar.or(readout).or(wave).or(keys), taken)
        })
        .inner
        .unwrap_or_default()
}

/// The bar: audition, zoom, the editor's own undo, how it shows and what is done with the edits.
fn toolbar(app: &mut LoopcraftApp, ui: &mut Ui, state: &mut State, (index, frames): (usize, usize), pending: bool, zoom: &mut Option<Zoom>) -> Asked {
    let playing = app.session.with_renderer(|r| r.preview_pos()).is_some();
    // Audition, zoom, undo and the view from the start; what is done with the edits at the end.
    let bar = Row::new().sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(EDITOR_WIDTH))).align(RowAlign::SpaceBetween);
    bar.show(ui, |ui, _| {
        let mut asked = None;
        let _ = Row::new().show(ui, |ui, _| {
            let play = IconButton::new(Icon::Play.id()).label("Play").selected(playing).automation_key("audioedit.play");
            if clicked(&play.tooltip("Play the selection, or from the cursor on").show(ui)) {
                // Its own range: the selection as the editor has it, not as the session last saw it.
                let (from, to) = state.selection.unwrap_or((state.cursor, frames));
                asked = Some(("audio.preview", json!({"channel": index, "from": from, "to": to})));
            }
            if clicked(&IconButton::new(Icon::Stop.id()).label("Stop").automation_key("audioedit.stop").tooltip("Stop playing").show(ui)) {
                asked = Some(("audio.preview", json!({"stop": true})));
            }
            // The zoom keys act on the view the editor keeps; the view's own keys (with focus in it) zoom it too.
            let keys = [
                (Zoom::Out, "audioedit.zoomOut", "−", "Zoom out about the centre of the view"),
                (Zoom::In, "audioedit.zoomIn", "+", "Zoom in about the centre of the view"),
                (Zoom::Fit, "audioedit.fit", "Fit", "Show the whole sample"),
            ];
            for (asked, key, caption, hint) in keys {
                if clicked(&Button::new(caption).automation_key(key).tooltip(hint).show(ui)) {
                    *zoom = Some(asked);
                }
            }
            let undo = state.edits.last().map(|e| format!("Undo {e}"));
            let redo = state.undone.first().map(|e| format!("Redo {e}"));
            let undo_hint = undo.clone().unwrap_or_else(|| "Undo: no edit in the editor yet".into());
            let shown = IconButton::new(Icon::Undo.id()).label("Undo edit").enabled(undo.is_some()).automation_key("audioedit.undo").tooltip(undo_hint);
            if clicked(&shown.show(ui)) {
                asked = Some(("audio.undo", json!({})));
            }
            let redo_hint = redo.clone().unwrap_or_else(|| "Redo: nothing undone".into());
            let shown = IconButton::new(Icon::Redo.id()).label("Redo edit").enabled(redo.is_some()).automation_key("audioedit.redo").tooltip(redo_hint);
            if clicked(&shown.show(ui)) {
                asked = Some(("audio.redo", json!({})));
            }
            let toggles: [(&str, &str, &mut bool, &str); 5] = [
                (
                    "spectrogram",
                    "Spectrum",
                    &mut state.spectrogram,
                    "Show the spectrum over time instead of the waveform: low notes at the bottom, high at the top",
                ),
                ("summed", "Sum", &mut state.summed, "Show the channels summed into one"),
                ("bars", "Bars", &mut state.bars, "Number the ruler in bars and beats at the song's tempo instead of seconds"),
                ("snap", "Snap", &mut state.snap, "Put the selection's edges on the nearest zero crossings, where a cut makes no click"),
                (
                    "envelope",
                    "Envelope",
                    &mut state.show_envelope,
                    "Draw a gain envelope over the sample: click to add a point, drag one to move it, right-click to remove it",
                ),
            ];
            for (key, caption, on, hint) in toggles {
                ToggleButton::new(caption, Bind::bound(on)).automation_key(format!("audioedit.{key}")).tooltip(hint).show(ui);
            }
            let pencil_hint = "The pencil: drag over the waveform to draw the samples of the channel the stroke starts in; Repair smooths a short selection";
            ToggleButton::new("Pencil", Bind::bound(&mut state.pencil))
                .icon(Icon::Draw.id())
                .icon_only()
                .automation_key("audioedit.pencil")
                .tooltip(pencil_hint)
                .show(ui);
            let marker =
                Button::new("Marker").automation_key("audioedit.marker").tooltip("Put a marker at the cursor; right-click one in the ruler to remove it");
            if clicked(&marker.show(ui)) {
                asked = Some(("audio.marker", json!({"at": state.cursor})));
            }
        });
        let _ = Row::new().show(ui, |ui, _| {
            let revert = Button::new("Revert").automation_key("audioedit.revert").tooltip("Drop the edits and the gain envelope: the sample as it was opened");
            if clicked(&revert.show(ui)) {
                asked = Some(("audio.revert", json!({})));
            }
            let apply = Button::new("Apply")
                .selected(pending)
                .automation_key("audioedit.apply")
                .tooltip("Write the edits, under the gain envelope, as one new file the channel plays: one step to undo");
            // Edits waiting to be applied light the key in the accent.
            let apply = if pending { apply.variant(Variant::look(Emphasis::Solid, Tone::Accent)) } else { apply };
            if clicked(&apply.show(ui)) {
                asked = Some(("audio.commit", json!({})));
            }
        });
        asked
    })
    .inner
    .flatten()
}

/// What is open, what is selected and how loud it is, and what has not been applied; the stretch
/// tempo key when a tempo was found for a sampler.
fn info(ui: &mut Ui, state: &State, channel: &Channel, buf: &Arc<AudioBuffer>, index: usize) -> Asked {
    let (frames, rate) = (buf.frames(), f64::from(buf.sample_rate.max(1)));
    let file = file_of(&channel.plugin, state.pad).unwrap_or("");
    let file = std::path::Path::new(file).file_name().and_then(|f| f.to_str()).unwrap_or("");
    let layout = match buf.channels.len() {
        1 => "mono".to_string(),
        2 => "stereo".to_string(),
        n => format!("{n} channels"),
    };
    let chosen = state
        .selection
        .map_or(String::new(), |(from, to)| format!("  ·  selected {} – {} ({})", secs_label(from, rate), secs_label(to, rate), secs_label(to - from, rate)));
    // The levels the measure after the strip kept for this selection: none until a selection gesture has ended.
    let levels = levels_key(buf, state.selection).and_then(|key| derived_kept::<_, Measured>(ui.ctx(), egui::Id::unique(LEVELS), &key));
    let levels = match (levels, state.selection) {
        (Some(held), _) => {
            let Levels { peak, rms, lufs } = held.1;
            let lufs = if lufs.is_finite() { format!("{lufs:.1} LUFS") } else { "silent".into() };
            format!("  ·  peak {peak:.1} dB, RMS {rms:.1} dB, {lufs}")
        }
        (None, Some(chosen)) if !measured(buf, chosen) => "  ·  levels: select a minute or less".into(),
        _ => String::new(),
    };
    let edits = match state.edits.len() {
        0 => String::new(),
        1 => "  ·  1 edit to apply".into(),
        n => format!("  ·  {n} edits to apply"),
    };
    let tempo = state.tempo.map_or(String::new(), |bpm| format!("  ·  {bpm:.1} BPM"));
    let text = format!("{}  ·  {file}  ·  {} Hz  ·  {layout}  ·  {}{chosen}{levels}{edits}{tempo}", channel.name, buf.sample_rate, secs_label(frames, rate));
    let sampler = channel.plugin.kind == PluginKind::Sampler;
    Row::new()
        .show(ui, |ui, _| {
            let readout =
                Text::new(text.clone()).automation_key("audioedit.info").tooltip("The sample, the selection and how loud it is, and the edits not yet applied");
            // Edits not yet applied show in the accent.
            let readout = if state.edits.is_empty() { readout } else { readout.tone(Tone::Accent) };
            readout.show(ui);
            let set = Button::new("Use as stretch tempo")
                .automation_key("audioedit.setTempo")
                .tooltip("Make the tempo found the sampler's own: with stretch on, it follows the song's");
            (state.tempo.is_some() && sampler && clicked(&set.show(ui))).then(|| ("audio.tempo", json!({"channel": index, "set": true})))
        })
        .inner
        .flatten()
}

/// Where the store keeps a selection's levels, beside the audio they were measured from.
const LEVELS: &str = "audioedit.levels";
type Measured = (Arc<AudioBuffer>, Levels);
/// What the store keys a selection's levels by: the audio's address and length and the selection.
type LevelsKey = (usize, usize, usize, usize);

/// Whether `selection` is short enough to measure in a pass without a stall.
fn measured(buf: &AudioBuffer, (from, to): (usize, usize)) -> bool {
    to - from <= (MEASURED_SECS * f64::from(buf.sample_rate.max(1))) as usize
}

/// The key of the levels of `selection` of `buf`, when it is one the editor measures.
fn levels_key(buf: &Arc<AudioBuffer>, selection: Option<(usize, usize)>) -> Option<LevelsKey> {
    selection.filter(|chosen| measured(buf, *chosen)).map(|(from, to)| (Arc::as_ptr(buf) as usize, buf.frames(), from, to))
}

/// Measures the selection once per selection and file; the readout above the strip shows what this kept.
fn measure(ui: &Ui, buf: &Arc<AudioBuffer>, selection: Option<(usize, usize)>) {
    if let Some(key) = levels_key(buf, selection) {
        let (from, to) = (key.2, key.3);
        derived(ui.ctx(), egui::Id::unique(LEVELS), &key, || (Arc::clone(buf), edit::levels(buf, from, to)));
    }
}

/// The lowest and highest sample of each bucket of `hop` frames, per lane: the first two channels,
/// or their mean.
struct Peaks {
    /// Kept so that the address the store keys it by cannot pass to other audio.
    _audio: Arc<AudioBuffer>,
    lanes: Vec<Vec<(f32, f32)>>,
}

fn peaks(buf: &Arc<AudioBuffer>, hop: usize, summed: bool) -> Peaks {
    let count = buf.channels.len().max(1) as f32;
    let mean = |i: usize| buf.channels.iter().filter_map(|c| c.get(i)).sum::<f32>() / count;
    let bucket = |at: &dyn Fn(usize) -> f32| -> Vec<(f32, f32)> {
        (0..buf.frames().div_ceil(hop))
            .map(|n| {
                let (from, to) = (n * hop, ((n + 1) * hop).min(buf.frames()));
                let first = at(from);
                (from..to).map(at).fold((first, first), |(lo, hi), s| (lo.min(s), hi.max(s)))
            })
            .collect()
    };
    let lanes = if summed { vec![bucket(&mean)] } else { buf.channels.iter().take(2).map(|c| bucket(&|i: usize| c.get(i).copied().unwrap_or(0.0))).collect() };
    Peaks { _audio: Arc::clone(buf), lanes }
}

/// Toolbar zoom keeps the middle of the visible sample in place, even when the cursor is offscreen.
fn zoom_sample(view: &mut TimeView, fitted: &mut bool, step: Zoom, width: f32, end: Tick, limit: u32) {
    if step == Zoom::Fit || end <= Tick::ZERO || !width.is_finite() || width <= 0.0 {
        *fitted = true;
        return;
    }
    let width = f64::from(width);
    let fit = width / end.seconds();
    let before = if *fitted { fit } else { view.points_per_second };
    let factor = if step == Zoom::In { 2.0 } else { 0.5 };
    let after = (before * factor).clamp(TimeView::MIN_ZOOM, f64::from(limit.max(1)));
    if after <= fit {
        *fitted = true;
        return;
    }
    let centre = if *fitted { end.seconds() / 2.0 } else { view.start.seconds() + width / (2.0 * before) };
    let span = width / after;
    *fitted = false;
    view.start = Tick::from_seconds_f64((centre - span / 2.0).clamp(0.0, (end.seconds() - span).max(0.0)));
    view.points_per_second = after;
}

/// The time view: the ruler with the markers over the strip, which selects, draws or shapes the
/// envelope as the toolbar says. The view's zoom and scroll are the engine state's, read before
/// the view runs and written back after it.
fn timeline(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    state: &mut State,
    project: &Project,
    (index, channel): (usize, &Channel),
    buf: &Arc<AudioBuffer>,
    (pending, zoom): (bool, Option<Zoom>),
) -> Asked {
    let (frames, rate) = (buf.frames(), buf.sample_rate.max(1));
    let format = TimeFormat::timecode(FrameRate::new(i64::from(rate), 1)).display(TimeDisplay::Seconds);
    let end = tick_of(frames, rate);
    let mut fitted = state.zoom <= 0.0;
    let mut view =
        TimeView::new(tick_of(state.scroll as usize, rate), if fitted { TimeView::default().points_per_second } else { f64::from(rate) / state.zoom });
    // Up to eight points per sample, including at sample rates above the timeline's default zoom limit.
    let zoom_limit = rate.saturating_mul(8);
    // PLAN: review-1 #8: production also drew the song's bar lines over the wave, with "bar N" labels in seconds mode (old `audioedit.rs:449-460`); the view draws one set of divisions (the ruler's), so the song's bars show only under the Bars key.
    let grid: Arc<dyn TimeDivisions> = Arc::new(if state.bars { MusicGrid::sample_bars(project, rate) } else { MusicGrid::seconds(rate) });
    let playing = app.session.with_renderer(|r| r.preview_pos());
    // The Slicer's cuts of this file, while it is as the Slicer has it.
    let marks: Vec<Tick> = if pending {
        Vec::new()
    } else {
        let file = file_of(&channel.plugin, state.pad).unwrap_or("");
        let slicers = project.channels.iter().filter(|c| c.plugin.kind == PluginKind::Slicer && c.plugin.sample == file);
        slicers.flat_map(|slicer| app.session.slice_frames(&slicer.plugin).into_iter().skip(1)).map(|(from, _)| tick_of(from, rate)).collect()
    };
    let accent = crate::markerlane::accent(ui);
    let markers: Vec<Marker> = state
        .markers
        .iter()
        .enumerate()
        .map(|(n, at)| Marker {
            id: MarkerId(n as u64),
            start: tick_of(*at, rate),
            name: format!("Marker {}", n + 1),
            custom: Some(accent),
            ..Marker::default()
        })
        .collect();
    // The engine has no command to move a marker: the flags take no drag.
    let fixed: Vec<MarkerId> = markers.iter().map(|m| m.id).collect();
    let keys: Vec<ValueKey> = state.envelope.iter().map(|(at, db)| ValueKey::new(tick_of(*at, rate), position_of(*db))).collect();
    // The line runs flat from the start to the first point and from the last to the end.
    let first = state.envelope.first().map_or(0.0, |p| p.1);
    let last = state.envelope.last().map_or(0.0, |p| p.1);
    let points: Vec<(Tick, f32)> = std::iter::once((Tick::ZERO, position_of(first)))
        .chain(keys.iter().map(|k| (k.at, k.position)))
        .chain(std::iter::once((end, position_of(last))))
        .collect();
    let lanes = if state.summed { 1 } else { buf.channels.len().clamp(1, 2) };
    if playing.is_some() {
        ui.ctx().request_repaint();
    }
    // The well takes the editor's width where the window has it, and its own height: a strip alone is a control high.
    let well =
        Row::new().surface(SurfaceKind::Well).least_height(LeastHeight::Points(WAVE_HEIGHT)).sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(EDITOR_WIDTH)));
    let asked = well.show(ui, |ui, _| {
        if let Some(step) = zoom {
            zoom_sample(&mut view, &mut fitted, step, ui.available_width(), end, zoom_limit);
        }
        let time = TimelineView::new("Sample", Bind::bound(&mut view), format, end)
            .strip()
            .sizing(Sizing::Fill)
            .fitted(Bind::bound(&mut fitted))
            .divisions(grid.clone())
            .wheel_scroll(WheelScroll::Time)
            // The fit shows the sample whole and no more, however short.
            .fit_origin(Tick::ZERO)
            .zoom_limit(zoom_limit);
        time.show(ui, |ui, _| {
            let mut asked: Asked = None;
            let env = Env::of(ui);
            let axis = time_axis(&env.view());
            let mut head = tick_of(state.cursor, rate);
            let strip = MarkerStrip::new("Markers", &markers).gestures(MarkerGestures::Point).fixed(&fixed).automation_key("audioedit.markers");
            let ruler = TimelineRuler::new("Time", Bind::bound(&mut head))
                .automation_key("audioedit.ruler")
                .tooltip("Click to put the cursor there, drag to scrub; right-click a marker to remove it");
            let (flags, ruler) = RulerWithMarkers::new(strip, ruler).show(ui);
            let removed = flags.context.or_else(|| flags.edits.iter().find_map(|edit| if let MarkerEdit::Delete(id) = edit { Some(*id) } else { None }));
            if let Some(MarkerId(n)) = removed {
                asked = Some(("audio.marker", json!({"remove": n})));
            }
            for event in ruler.playhead.events.iter() {
                let Some(at) = event.value() else { continue };
                let frame = frame_of(*at, rate).min(frames);
                state.cursor = frame;
                // A scrub plays a moment from each place it reaches; a click only places the cursor.
                if matches!(event, craft::behavior::EditEvent::Update { .. }) {
                    let to = frame + (SCRUB_SECS * f64::from(rate)) as usize;
                    asked = Some(("audio.preview", json!({"channel": index, "from": frame, "to": to})));
                }
            }

            // Buckets about a device point wide at the view's zoom, in powers of two so a zoom rebuilds them only
            // when it crosses one.
            let per_point = axis.map_or(1.0, |axis| f64::from(rate) / axis.view.points_per_second.max(f64::MIN_POSITIVE));
            let hop = if per_point >= 2.0 { 1usize << (per_point.log2().floor() as u32).min(24) } else { 1 };
            let traced = (!state.spectrogram).then(|| {
                let key = (Arc::as_ptr(buf) as usize, frames, hop, state.summed);
                derived(ui.ctx(), egui::Id::unique("audioedit.peaks"), &key, || peaks(buf, hop, state.summed))
            });
            let lane_refs: Vec<&[(f32, f32)]> = traced.as_ref().map(|p| p.lanes.iter().map(Vec::as_slice).collect()).unwrap_or_default();
            let painted = state.spectrogram.then(|| axis.map(|axis| spectrum(ui, buf, lanes, state.summed, axis))).flatten().unwrap_or_default();
            let data = if state.spectrogram { WaveData::painted(lanes) } else { WaveData::lanes(&lane_refs, hop as f64 / f64::from(rate), Tick::ZERO) };
            // The pencil draws once the samples show, at a frame a point or less: further out, one stroke would
            // sweep over thousands of frames.
            let drawing = state.pencil && per_point <= 1.0;
            let (tool, hint) = if drawing {
                (WaveTool::Draw, "Drag to draw the samples (over one channel, or every one when they are summed)")
            } else if state.show_envelope {
                (WaveTool::Envelope, "Click to add an envelope point, drag one to move it, right-click one to remove it")
            } else if state.pencil {
                (WaveTool::Select, "Zoom in until the samples show to draw them; select a short stretch and Repair to smooth a click")
            } else {
                (WaveTool::Select, "Drag to select, click to put the cursor there, double-click to select everything. Scroll to move along")
            };
            // The strip always paints its playhead. At rest it follows the ruler's edit cursor.
            let cursor = tick_of(state.cursor, rate);
            let played = playing.map_or(cursor, |at| tick_of(state.preview_from.saturating_add(at as usize), rate));
            let mut strip = WaveformStrip::new("Waveform", data).ink(WaveInk::Accent).tool(tool).marks(&marks).automation_key("audioedit.wave").tooltip(hint);
            strip = strip.playhead(Bind::given(played));
            if let Some((from, to)) = state.selection {
                strip = strip.selection(TimeRange::from_bounds(tick_of(from, rate), tick_of(to, rate)));
            } else if playing.is_some() {
                strip = strip.cursor(cursor);
            }
            if state.show_envelope || !state.envelope.is_empty() {
                strip = strip.envelope(ValueLineInfo::new(&points, &keys, "audioedit.envelopeLine").name("Gain envelope"));
            }
            if state.spectrogram
                && let Some(axis) = axis
            {
                strip = strip.painter(WaveContent::new(move |cx, lane, rect| cx.with_draw(|d| paint_spectrum(d, &painted, lane, rect, &axis, rate))));
            }
            let out = strip.show(ui);

            if let Some(at) = out.cursor {
                state.cursor = frame_of(at, rate).min(frames);
            }
            if let Some(event) = &out.selection
                && let Some(range) = event.value()
            {
                let (reach, snapping) = ((rate / 100) as usize, state.snap);
                let snap = |t: Tick| {
                    let frame = frame_of(t, rate).min(frames);
                    if snapping { edit::zero_crossing(buf, frame, reach) } else { frame }
                };
                state.selection = range.map(|r| (snap(r.start), snap(r.end()))).filter(|(from, to)| from < to);
            }
            // Measured once a selection gesture has ended, not at each range a drag passes.
            if !matches!(out.selection, Some(DragEvent::Begin(_) | DragEvent::Update(_))) {
                measure(ui, buf, state.selection);
            }
            if let Some(DragEvent::Commit(stroke)) = &out.stroke {
                let lane = if state.summed { None } else { stroke.lane };
                if let Some(drawn) = drawn(stroke, lane, rate, frames) {
                    asked = Some(("audio.op", {
                        let mut p = drawn;
                        p["channel"] = json!(index);
                        p
                    }));
                }
            }
            // Under the envelope tool a click off a point adds one (`AddKey`), a drag moves a point or the level.
            if let Some(edit) = out.envelope.as_ref().and_then(|event| event.landed()) {
                shape_envelope(state, edit, rate);
            }
            if let Some((at, ..)) = out.envelope_context {
                let frame = frame_of(at, rate);
                state.envelope.retain(|(point, _)| *point != frame);
            }
            asked
        })
    });
    // A user zoom or scroll writes `fitted` off; the view's own fit sets it again.
    if fitted {
        (state.zoom, state.scroll) = (0.0, 0.0);
    } else if view.points_per_second > 0.0 {
        state.zoom = f64::from(rate) / view.points_per_second;
        state.scroll = frame_of(view.start, rate) as f64;
    }
    asked.inner.and_then(|shown| shown.inner).flatten()
}

/// The screen x of frame `frame` of audio at `rate`, on `axis`.
fn axis_x(axis: &craft::timeline::ui::TimeAxis, frame: usize, rate: u32, left: f32) -> f32 {
    axis.x_of(tick_of(frame, rate), left)
}

/// The parameters of `audio.op` for a stroke of the pencil drawn on `lane` (every channel when
/// `None`): every frame the stroke passes, from point to point with no gaps.
fn drawn(stroke: &WaveStroke, lane: Option<usize>, rate: u32, frames: usize) -> Option<Value> {
    let last = frames.checked_sub(1)?;
    let mut values = BTreeMap::new();
    let at = |(t, v): (Tick, f32)| (frame_of(t, rate).min(last), v.clamp(-1.0, 1.0));
    let mut points = stroke.points.iter().copied().map(at);
    let mut was = points.next()?;
    values.insert(was.0, was.1);
    for now in points {
        let (lo, hi) = (was.0.min(now.0), was.0.max(now.0));
        let (a, b) = if was.0 <= now.0 { (was.1, now.1) } else { (now.1, was.1) };
        for frame in lo..=hi {
            let t = if hi > lo { (frame - lo) as f32 / (hi - lo) as f32 } else { 1.0 };
            values.insert(frame, a + (b - a) * t);
        }
        was = now;
    }
    let from = *values.keys().next()?;
    Some(json!({"op": "draw", "from": from, "values": values.values().collect::<Vec<_>>(), "lane": lane}))
}

/// Applies an edit of the envelope line to the points the editor keeps: a key moved between its
/// neighbours, added or removed, or the level of the keys a line drag holds.
fn shape_envelope(state: &mut State, edit: &ValueLineEdit, rate: u32) {
    match edit {
        ValueLineEdit::MoveKey { to, position, index, .. } => {
            let lo = index.checked_sub(1).and_then(|i| state.envelope.get(i)).map_or(0, |p| p.0);
            let hi = state.envelope.get(index + 1).map_or(usize::MAX, |p| p.0);
            if let Some(point) = state.envelope.get_mut(*index) {
                *point = (frame_of(*to, rate).clamp(lo, hi), db_of(*position));
            }
        }
        ValueLineEdit::AddKey { at, position, .. } => {
            let point = (frame_of(*at, rate), db_of(*position));
            let at = state.envelope.partition_point(|(frame, _)| *frame <= point.0);
            state.envelope.insert(at, point);
        }
        ValueLineEdit::DeleteKey { at, .. } => {
            let frame = frame_of(*at, rate);
            state.envelope.retain(|(point, _)| *point != frame);
        }
        ValueLineEdit::Level { between, position, .. } => {
            let db = db_of(*position);
            match between {
                Some((a, b)) => {
                    let ends = [frame_of(*a, rate), frame_of(*b, rate)];
                    state.envelope.iter_mut().filter(|(frame, _)| ends.contains(frame)).for_each(|point| point.1 = db);
                }
                None if state.envelope.is_empty() => state.envelope.push((0, db)),
                None => state.envelope.iter_mut().for_each(|point| point.1 = db),
            }
        }
        _ => {}
    }
}

/// The keys: two rows, an edit each, and what the second row ends with.
fn keys(app: &mut LoopcraftApp, ui: &mut Ui, state: &State, index: usize) -> Asked {
    let extra = [
        ("playlist", "To playlist", "Put the selection or whole sample in the playlist as a new audio clip at the song position (Shift+C)"),
        ("tempo", "Tempo", "Find the tempo of the selection, or of the whole sample, from its hits"),
        ("pads", "To pads", "Make a Drum Pads channel with a pad for each stretch between the markers"),
        ("slicer", "To slicer", "Make a Slicer channel that starts a slice at each marker"),
    ];
    let second: Vec<_> = PROCESSES.iter().copied().chain(extra).collect();
    let mut asked = None;
    for ops in [EDITS.to_vec(), second] {
        // Each row's keys share the editor's width in equal cells.
        let pressed = Row::new()
            .sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(EDITOR_WIDTH)))
            .show(ui, |ui, _| {
                let mut pressed = None;
                for (op, caption, hint) in &ops {
                    let key = Button::new(*caption).tight().sizing(Sizing::FillWidth).automation_key(format!("audioedit.op.{op}")).tooltip(*hint);
                    if clicked(&key.show(ui)) {
                        pressed = Some((*op, *caption));
                    }
                }
                pressed
            })
            .inner
            .flatten();
        let Some((op, caption)) = pressed else {
            continue;
        };
        if state.selection.is_none() && matches!(op, "trim" | "delete" | "cut" | "copy" | "repair") {
            app.status = format!("{caption}: drag over the waveform first to select what to {}", caption.to_lowercase());
            continue;
        }
        let params = op_params(state, index, op);
        asked = Some(match op {
            "playlist" => ("audio.toPlaylist", params),
            "tempo" => ("audio.tempo", params),
            "pads" => ("audio.markersToPads", json!({})),
            "slicer" => ("audio.markersToSlicer", json!({})),
            _ => ("audio.op", params),
        });
    }
    asked
}

/// What the keys are set to.
fn settings(ui: &mut Ui, state: &mut State, project: &Project) {
    Row::new().show(ui, |ui, _| {
        let curves: Vec<usize> = (0..CURVES.len()).collect();
        let current = CURVES.iter().position(|c| c.1 == state.curve).unwrap_or(0);
        let caption = |n: usize| CURVES.get(n).map_or("", |c| c.2).to_string();
        if let Some(n) = choose(ui, "curve", "Fades", current, &curves, caption, "The shape the fade keys fade along")
            && let Some(curve) = CURVES.get(n)
        {
            state.curve = curve.1.to_string();
        }
        let dbs: [(&str, &str, &[f32], &mut f32, fn(f32) -> String, &str); 4] = [
            ("peak", "Normalise to", &PEAKS_DB, &mut state.normalize_db, db_label, "The peak the Normalise key brings the selection to"),
            ("lufs", "Loudness", &LUFS, &mut state.lufs, |v| format!("{v} LUFS"), "The integrated loudness the Loudness key brings the selection to"),
            ("gain", "Gain", &GAINS_DB, &mut state.gain_db, db_label, "How much louder or quieter the Gain key makes the selection"),
            ("threshold", "Threshold", &THRESHOLDS_DB, &mut state.gate_db, db_label, "What the Gate and Trim silence keys take for silence"),
        ];
        for (key, caption, levels, level, label, hint) in dbs {
            if let Some(v) = choose(ui, key, caption, *level, levels, label, hint) {
                *level = v;
            }
        }
        let secs = |v: f32| format!("{v} s");
        if let Some(v) = choose(ui, "silence", "Silence", state.silence_secs, &SILENCES, secs, "How much silence the Insert silence key puts in") {
            state.silence_secs = v;
        }
    });
    Row::new().show(ui, |ui, _| {
        if let Some(v) =
            choose(ui, "ratio", "Stretch", state.ratio, &RATIOS, |v| format!("× {v}"), "How many times as long the Stretch key makes the selection")
        {
            state.ratio = v;
        }
        if let Some(v) =
            choose(ui, "semitones", "Pitch", state.semitones, &SEMITONES, |v| format!("{v:+} st"), "How far the Pitch key moves the selection, in semitones")
        {
            state.semitones = v;
        }
        let quality = |rhythmic: bool| if rhythmic { "Rhythmic".to_string() } else { "Tonal".to_string() };
        if let Some(v) =
            choose(ui, "quality", "Quality", state.rhythmic, &[false, true], quality, "Tonal keeps notes whole; Rhythmic keeps the attack of every hit")
        {
            state.rhythmic = v;
        }
        if let Some(v) = choose(ui, "rate", "Rate", state.rate, &RATES, |v| format!("{v} Hz"), "The sample rate the Resample key converts the sample to") {
            state.rate = v;
        }
        let choices = effects(project, if state.effect_slot.is_none() { &state.effect_kind } else { "" });
        let chosen = choices.iter().position(|(slot, kind, _)| match state.effect_slot {
            Some(at) => *slot == Some(at),
            None => slot.is_none() && kind.id() == state.effect_kind,
        });
        let numbers: Vec<usize> = (0..choices.len()).collect();
        let name = |n: usize| choices.get(n).map_or_else(|| "Choose".to_string(), |c| c.2.clone());
        let effect_hint = "The effect the Effect key runs: a mixer slot's as it is set, or an effect with a preset";
        if let Some(n) = choose(ui, "effect", "Effect", chosen.unwrap_or(usize::MAX), &numbers, name, effect_hint)
            && let Some((slot, kind, _)) = choices.get(n)
        {
            (state.effect_slot, state.effect_kind, state.effect_preset) = (*slot, kind.id().to_string(), String::new());
        }
        let presets: Vec<&str> = match (state.effect_slot, PluginKind::from_id(&state.effect_kind)) {
            (None, Some(kind)) => std::iter::once("").chain(loopcraft_engine::presets::of(kind).map(|p| p.name)).collect(),
            _ => vec![""],
        };
        let mixer = state.effect_slot.is_some();
        let named = |name: &str| {
            if mixer {
                "As set".to_string()
            } else if name.is_empty() {
                "Default".to_string()
            } else {
                name.to_string()
            }
        };
        let current = presets.iter().position(|p| *p == state.effect_preset).unwrap_or(0);
        let numbers: Vec<usize> = (0..presets.len()).collect();
        let preset_hint = "The preset the effect runs with (a mixer slot's runs as it is set)";
        if let Some(n) = choose(ui, "preset", "Preset", current, &numbers, |n| named(presets.get(n).copied().unwrap_or("")), preset_hint) {
            state.effect_preset = presets.get(n).copied().unwrap_or("").to_string();
        }
        let tail = |v: f32| if v == 0.0 { "None".to_string() } else { format!("{v} s") };
        if let Some(v) = choose(ui, "tail", "Tail", state.tail_secs, &TAILS, tail, "How long the effect may ring on past the selection, over what follows") {
            state.tail_secs = v;
        }
    });
}

/// The parameters of the key `op`, as the editor is set (an effect renders in the background).
fn edit_params(state: &State, op: &str) -> Value {
    let mut params = state.params(op);
    params["cursor"] = json!(state.cursor);
    params
}

/// The spectrogram of [`CHUNK`] columns, made a few at a time: each band's level in decibels, a
/// row of [`CHUNK`] per band from the highest down.
struct Chunk {
    /// Kept so that the address the store keys it by cannot pass to other audio.
    _audio: Arc<AudioBuffer>,
    spectrogram: Spectrogram,
    levels: Vec<f32>,
    next: usize,
}

/// What the store keys a chunk by: the audio's address and length, the frames a column covers,
/// the chunk's place and its channel (`None`: their mean).
type ChunkKey = (usize, usize, usize, usize, Option<usize>);

/// A chunk of a lane's spectrogram as the strip's painter shows it, over frames `frames`.
struct Shown {
    lane: usize,
    key: ChunkKey,
    chunk: Arc<Mutex<Chunk>>,
    frames: (usize, usize),
}

/// `a` mixed toward `b` by `t`, 0 to 1.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let ch = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t) as u8;
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

/// Follow the waveform's accent through to the loudest bins. Spectral peaks are
/// signal levels, so they do not use the warning colour reserved for clipping.
fn spectrum_stops(d: &Draw<'_>) -> [Color32; 5] {
    let well = d.role(|c| c.surface.sunken).egui();
    let trace = d.role(|c| c.accent.indicator).egui();
    let peak = d.role(|c| c.text.normal).egui();
    [well, mix(well, trace, 0.45), trace, mix(trace, peak, 0.6), peak]
}

/// A colour of the palette `stops` for a level in decibels, on a square law so that the quiet half
/// of the range stays dark and the loud parts stand out.
fn spectrum_colour(stops: &[Color32; 5], db: f32) -> Color32 {
    let at = ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0).powi(2) * (stops.len() - 1) as f32;
    let n = (at as usize).min(stops.len() - 2);
    mix(stops[n], stops[n + 1], at - n as f32)
}

/// Paints lane `lane` of the spectrogram into `rect`: each chunk `spectrum` left, coloured in the
/// theme's palette, and a few frequencies up the side.
fn paint_spectrum(d: &Draw<'_>, painted: &[Shown], lane: usize, rect: Rect, axis: &craft::timeline::ui::TimeAxis, rate: u32) {
    let stops = spectrum_stops(d);
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    for shown in painted.iter().filter(|shown| shown.lane == lane) {
        let c = shown.chunk.lock().unwrap_or_else(PoisonError::into_inner);
        let image = || egui::ColorImage::new([CHUNK, SPECTRUM_ROWS], c.levels.iter().map(|db| spectrum_colour(&stops, *db)).collect());
        let texture = d.cached_texture((shown.key, c.next, stops.map(|stop| stop.to_array())), image);
        let x = |frame: usize| axis_x(axis, frame, rate, rect.left());
        d.texture(Rect::from_min_max(pos2(x(shown.frames.0), rect.top()), pos2(x(shown.frames.1), rect.bottom())), texture, whole);
    }
    // The rows run from LOWEST_HZ up to half the rate, each band an equal musical width.
    let nyquist = (rate / 2) as f32;
    for hz in SPECTRUM_LABELS_HZ.into_iter().filter(|hz| *hz < nyquist) {
        let up = (hz / LOWEST_HZ).ln() / (nyquist / LOWEST_HZ).ln();
        let y = rect.bottom() - up * rect.height();
        let label = if hz >= 1000.0 { format!("{}k", hz / 1000.0) } else { format!("{hz}") };
        // Give the scale its own background over bright spectral peaks and clear the cursor at the origin.
        let run = TextRun::new(label).role(TypeRole::Caption).color(d.role(|c| c.text.normal));
        let size = d.layout(&run, rect.width()).size();
        let label = Rect::from_min_size(pos2(rect.left() + size.y, y - size.y / 2.0), size);
        let plate = label.expand(d.width(StrokeWidth::Thin));
        if rect.contains_rect(plate) {
            d.fill(&PaintShape::Rect(plate, CornerRadius::ZERO), d.role(|c| c.surface.sunken));
            d.text(label, &run);
        }
    }
}

/// The spectrum over time of each of `lanes` lanes over the span `axis` shows (`TimeAxis::visible`): of channel `n` of
/// `buf`, or of the mean of its channels when `summed`. Each chunk holds [`CHUNK`] columns of
/// `hop` frames, a power of two near a point's worth; what is not yet made is made here,
/// [`COLUMNS_A_FRAME`] columns at most, and the frame after is asked for. Returns each lane's
/// chunks with the frames each covers, for the strip's painter.
fn spectrum(ui: &Ui, buf: &Arc<AudioBuffer>, lanes: usize, summed: bool, axis: craft::timeline::ui::TimeAxis) -> Vec<Shown> {
    let rate = buf.sample_rate.max(1);
    let fpp = f64::from(rate) / axis.view.points_per_second.max(f64::MIN_POSITIVE);
    let hop = (fpp.max(1.0).ceil() as usize).next_power_of_two().max(16);
    let frames = buf.frames();
    let span = CHUNK * hop;
    let (first, last) = (frame_of(axis.visible.start, rate) / span, frame_of(axis.visible.end(), rate) / span);
    let mut budget = COLUMNS_A_FRAME;
    let mut shown = Vec::new();
    for lane in 0..lanes {
        let what = if summed { None } else { Some(lane) };
        for chunk in first..=last.min(frames / span) {
            let key: ChunkKey = (Arc::as_ptr(buf) as usize, frames, hop, chunk, what);
            let make = || {
                let levels = vec![FLOOR_DB; CHUNK * SPECTRUM_ROWS];
                Mutex::new(Chunk { _audio: Arc::clone(buf), spectrogram: Spectrogram::new(buf.sample_rate, SPECTRUM_ROWS), levels, next: 0 })
            };
            let held = derived(ui.ctx(), egui::Id::unique("audioedit.spectrum").with((chunk, what)), &key, make);
            let mut c = held.lock().unwrap_or_else(PoisonError::into_inner);
            let (mut samples, mut column) = (vec![0.0f32; Spectrogram::SIZE], [0.0f32; SPECTRUM_ROWS]);
            while c.next < CHUNK && budget > 0 {
                let centre = (chunk * CHUNK + c.next) * hop + hop / 2;
                if centre >= frames {
                    c.next = CHUNK;
                    break;
                }
                let start = centre as i64 - (Spectrogram::SIZE / 2) as i64;
                for (k, s) in samples.iter_mut().enumerate() {
                    let at = usize::try_from(start + k as i64).ok();
                    let sample = |c: &Vec<f32>| at.and_then(|at| c.get(at)).copied().unwrap_or(0.0);
                    *s = match what {
                        Some(n) => buf.channels.get(n).map_or(0.0, sample),
                        None => buf.channels.iter().map(sample).sum::<f32>() / buf.channels.len().max(1) as f32,
                    };
                }
                c.spectrogram.column(&samples, Spectrogram::SIZE / 2, &mut column);
                let x = c.next;
                for (row, db) in column.iter().enumerate() {
                    if let Some(level) = c.levels.get_mut((SPECTRUM_ROWS - 1 - row) * CHUNK + x) {
                        *level = *db;
                    }
                }
                c.next += 1;
                budget -= 1;
            }
            if c.next < CHUNK {
                ui.ctx().request_repaint();
            }
            drop(c);
            shown.push(Shown { lane, key, chunk: held, frames: (chunk * span, (chunk + 1) * span) });
        }
    }
    shown
}

/// The batch form, while `view.audio_editor.batch` is open: a modeless form in the hub's dialog
/// host, opened once, its values written back into the session each pass so `inspect` shows them;
/// Process runs `audio.batch` in the background and closes it.
fn batch_form(app: &mut LoopcraftApp, ui: &mut Ui) {
    let id = dialog_id(BATCH);
    match app.dialogs.take_by_id::<HostedParamDialog>(id) {
        Some(DialogResult::Ok(result)) => {
            if let Some(batch) = app.session.view.audio_editor.batch.as_mut() {
                read_batch(batch, &result.fields);
            }
            app.exec("audio.batch", json!({"background": true}));
            app.session.view.audio_editor.batch = None;
            return;
        }
        // Cancel, and any other way the form can end (the result enum is non-exhaustive), closes the batch.
        Some(_) => {
            app.session.view.audio_editor.batch = None;
            return;
        }
        None => {}
    }
    let Some(shown) = app.session.view.audio_editor.batch.clone() else {
        // Closed by a command while the form was up.
        if app.dialogs.get_by_id::<HostedParamDialog>(id).is_some() {
            app.dialogs.close_by_id(id);
        }
        return;
    };
    match app.dialogs.get_by_id::<HostedParamDialog>(id) {
        Some(form) => {
            let mut batch = shown.clone();
            read_batch(&mut batch, form.fields());
            if batch != shown {
                app.session.view.audio_editor.batch = Some(batch);
            }
        }
        None => {
            let mut fields = DialogFields::new();
            fields.set("trim", shown.trim);
            fields.set("mono", shown.mono);
            fields.set("normalize", shown.normalize);
            fields.set("rate", shown.rate.to_string());
            fields.set("out", shown.out.clone());
            let (folder, out) = (shown.folder.clone(), shown.out.clone());
            let form = HostedParamDialog::new(ui.ctx(), BATCH, fields, move |fields| {
                ParamDialog::new(BATCH, "Process folder", batch_params(&folder, &out)).values(Bind::bound(fields)).ok_label(Label::from("Process")).ok_key("go")
            });
            app.dialogs.open(form.modeless());
        }
    }
}

/// The batch form's rows: the folder, where the files go, and what is done to each.
fn batch_params(folder: &str, out: &str) -> Vec<Param> {
    let rates = std::iter::once(("0".to_string(), Label::from("Keep the rate"))).chain(RATES.iter().map(|r| (r.to_string(), Label::from(format!("{r} Hz")))));
    vec![
        Param::read_only_text("folder", "Every audio file of", folder.to_string()),
        Param::custom("out", "Written into", |ui, fields, _| {
            let mut out = fields.text("out").unwrap_or_default().to_string();
            let row = PathRow::new("Written into", Bind::bound(&mut out))
                .look(PathRowLook::Location)
                .pick(PickRequest::folder("Choose the folder the processed files go into: never the folder they come from"))
                .browse_key("audiobatch.out.browse")
                .show(ui);
            if let Some(path) = row.picked {
                fields.set("out", path);
            }
            row.response
        })
        .opens_with(out.to_string()),
        Param::new("trim", "Trim silence", ParamKind::bool(true)),
        Param::new("mono", "To mono", ParamKind::bool(false)),
        Param::new("normalize", "Normalise", ParamKind::bool(true)),
        Param::new("rate", "Rate", ParamKind::choice(rates.collect(), Some("0".to_string()))),
    ]
}

/// The batch as the form's values have it.
fn read_batch(batch: &mut Batch, fields: &DialogFields) {
    batch.trim = fields.bool("trim").unwrap_or(batch.trim);
    batch.mono = fields.bool("mono").unwrap_or(batch.mono);
    batch.normalize = fields.bool("normalize").unwrap_or(batch.normalize);
    if let Some(rate) = fields.text("rate").and_then(|r| r.parse().ok()) {
        batch.rate = rate;
    }
    match fields.get("out") {
        Some(FieldValue::Text(out)) => batch.out = out.clone(),
        Some(FieldValue::Json(Value::String(out))) => batch.out = out.clone(),
        _ => {}
    }
}

/// The batch form on `folder`, as the browser's folder menu opens it.
pub(crate) fn process(app: &mut LoopcraftApp, folder: &str) {
    app.session.view.audio_editor.batch = Some(Batch::new(folder));
}

#[cfg(test)]
mod tests {
    use egui::Pos2;
    use loopcraft_engine::Session;

    use super::*;
    use crate::rig::{Rig, sandbox};

    #[test]
    fn the_effect_list_offers_what_the_plugin_manager_offers() {
        crate::rig::scratch_data();
        let mut s = Session::default();
        for p in [json!({"kind": "reverb", "hidden": true}), json!({"kind": "delay", "hidden": true}), json!({"kind": "compressor", "favorite": true})] {
            s.execute("options.plugins", &p).unwrap();
        }
        let kinds = |chosen: &str| effects(&s.project, chosen).into_iter().map(|(_, kind, _)| kind).collect::<Vec<_>>();
        let offered = kinds("eq");
        assert!(!offered.contains(&PluginKind::Reverb) && !offered.contains(&PluginKind::Delay), "hidden effects are not offered: {offered:?}");
        assert_eq!(offered.first(), Some(&PluginKind::Compressor), "favourites first");
        // The effect chosen before it was hidden stays in the list: the Effect key still runs it.
        assert_eq!(kinds("reverb").iter().filter(|k| **k == PluginKind::Reverb).count(), 1);
        s.execute("options.reset", &json!({})).unwrap();
    }

    /// The app with a sampler channel playing a one-second stereo sample, "saved" in a sandbox
    /// folder `name`: the rig, the channel and the folder.
    fn rig(name: &str) -> (Rig, usize, std::path::PathBuf) {
        rig_at_rate(name, 8000)
    }

    fn rig_at_rate(name: &str, rate: u32) -> (Rig, usize, std::path::PathBuf) {
        let dir = sandbox(name);
        let mut session = Session::default();
        session.path = Some(dir.join("song.loopproj").to_string_lossy().into_owned());
        session.view.browser = false;
        session.jobs.sliced = true;
        let wave = |phase: f32| (0..rate).map(|i| (i as f32 * 0.02 + phase).sin() * 0.5).collect();
        session.add_sample("pad.wav", AudioBuffer { sample_rate: rate, channels: vec![wave(0.0), wave(1.0)] });
        let mut rig = Rig::with(session, 1.0 / 60.0);
        // The sample is in the bank already: nothing is read from disk.
        let added = rig.run("channel.add", json!({"kind": "sampler", "name": "Pad", "sample": "pad.wav"}));
        let index = added["channel"].as_u64().unwrap() as usize;
        (rig, index, dir)
    }

    fn editor(rig: &Rig) -> &State {
        &rig.app().session.view.audio_editor
    }

    /// The point at `x`, `y` (fractions) of the control `key`.
    fn at(rig: &Rig, key: &str, x: f32, y: f32) -> Pos2 {
        let r = rig.rect(key);
        pos2(r.left() + r.width() * x, r.top() + r.height() * y)
    }

    #[test]
    fn the_effect_list_offers_only_the_shown_effects_the_favourites_first() {
        crate::rig::scratch_data();
        let mut s = Session::default();
        s.execute("options.plugins", &json!({"kind": "reverb", "hidden": true})).unwrap();
        s.execute("options.plugins", &json!({"kind": "limiter", "favorite": true})).unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb"})).unwrap();
        let choices = effects(&s.project, "");
        // A mixer slot stays on offer as it is set, even with its kind hidden.
        assert!(choices.iter().any(|(slot, kind, _)| *slot == Some((1, 0)) && *kind == PluginKind::Reverb), "{choices:?}");
        let kinds: Vec<PluginKind> = choices.into_iter().filter(|(slot, ..)| slot.is_none()).map(|(_, kind, _)| kind).collect();
        assert!(!kinds.contains(&PluginKind::Reverb), "{kinds:?}");
        assert!(kinds.iter().all(|k| !k.is_generator()), "{kinds:?}");
        assert_eq!(kinds.first(), Some(&PluginKind::Limiter), "{kinds:?}");
    }

    #[test]
    fn the_editor_selects_by_dragging_and_its_keys_edit_the_selection_until_applied() {
        let (mut rig, index, dir) = rig("audioedit-select");
        rig.run("audio.edit", json!({"channel": index}));

        // A drag across the middle of the waveform selects the middle of the file, in frames.
        let (from_at, to_at) = (at(&rig, "audioedit.wave", 0.25, 0.5), at(&rig, "audioedit.wave", 0.75, 0.5));
        rig.drag(from_at, to_at);
        let (from, to) = editor(&rig).selection.expect("a selection");
        assert!(from > 0 && from < 4000 && to > 4000 && to < 8000, "{from}..{to}");

        // A key edits what is selected: in the editor only.
        rig.click("audioedit.op.trim");
        let session = &rig.app().session;
        assert_eq!((session.editor_audio().unwrap().frames(), &editor(&rig).edits[..]), (to - from, &["Trim".to_string()][..]), "{}", rig.app().status);
        assert!(session.project.channels[index].plugin.sample == "pad.wav" && !session.history().0.contains(&"Apply edits"), "nothing written yet");

        // Ctrl+Z with focus in the editor steps back in its own edits; its redo key steps on.
        rig.send("ui.focus", json!({"id": "audioedit.play"}));
        let steps = rig.app().session.history().0.len();
        rig.send("ui.key", json!({"key": "Z", "ctrl": true}));
        assert_eq!((rig.app().session.editor_audio().unwrap().frames(), editor(&rig).undone.len()), (8000, 1));
        assert_eq!(rig.app().session.history().0.len(), steps, "the project's undo is untouched");
        // Both redo shortcuts stay inside the focused editor, as does the toolbar button.
        for shortcut in [json!({"key": "Y", "ctrl": true}), json!({"key": "Z", "ctrl": true, "shift": true})] {
            rig.send("ui.key", shortcut.clone());
            assert_eq!(rig.app().session.editor_audio().unwrap().frames(), to - from, "{shortcut}");
            assert_eq!(rig.app().session.history().0.len(), steps);
            rig.send("ui.key", json!({"key": "Z", "ctrl": true}));
            assert_eq!(rig.app().session.editor_audio().unwrap().frames(), 8000);
        }
        rig.click("audioedit.redo");
        assert_eq!(rig.app().session.editor_audio().unwrap().frames(), to - from);

        // Apply: one file, one step of the project's undo.
        rig.click("audioedit.apply");
        let session = &rig.app().session;
        let sample = &session.project.channels[index].plugin.sample;
        assert!(sample.ends_with("pad edit 1.wav"), "{sample} ({})", rig.app().status);
        assert_eq!((session.history().0.last(), editor(&rig).edits.len()), (Some(&"Apply edits"), 0));

        // Trim wants a selection and says so; play auditions from the cursor; stop stops.
        rig.click("audioedit.op.trim");
        assert!(rig.app().status.contains("select") && editor(&rig).edits.is_empty());
        rig.click("audioedit.play");
        assert!(rig.app().session.with_renderer(|r| r.preview_pos()).is_some());
        rig.click("audioedit.stop");
        assert!(rig.app().session.with_renderer(|r| r.preview_pos()).is_none());
        rig.run("audio.edit", json!({"open": false}));
        assert!(!rig.has("audioedit.wave"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toolbar_zoom_keeps_the_middle_of_a_high_rate_sample_under_the_pencil() {
        let (mut rig, index, dir) = rig_at_rate("audioedit-zoom", 48_000);
        rig.run("audio.edit", json!({"channel": index}));
        let before = rig.app().session.editor_audio().unwrap();
        let middle = before.frames() / 2;

        // The cursor is still at the start. Repeated presses should zoom into the middle of the file.
        for _ in 0..7 {
            rig.click("audioedit.zoomIn");
        }
        rig.click("audioedit.pencil");
        rig.drag(at(&rig, "audioedit.wave", 0.4, 0.125), at(&rig, "audioedit.wave", 0.6, 0.125));
        assert_eq!(editor(&rig).edits, ["draw"], "{}", rig.app().status);
        let after = rig.app().session.editor_audio().unwrap();
        assert_ne!(after.channels[0][middle], before.channels[0][middle]);
        assert_eq!(after.channels[1], before.channels[1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pencil_envelope_markers_spectrum_and_effect_are_at_hand() {
        let (mut rig, index, dir) = rig("audioedit-tools");
        rig.run("audio.edit", json!({"channel": index}));

        // A click puts the cursor; the Marker key marks it; a right-click on its flag takes it away.
        rig.click_at(at(&rig, "audioedit.wave", 0.5, 0.5), json!({}));
        let cursor = editor(&rig).cursor;
        assert!(cursor > 3000 && cursor < 5000 && editor(&rig).selection.is_none(), "{cursor}");
        rig.click("audioedit.marker");
        assert_eq!(editor(&rig).markers, [cursor]);
        let flag = pos2(at(&rig, "audioedit.wave", 0.5, 0.0).x, rig.rect("audioedit.markers").center().y);
        rig.click_at(flag, json!({"button": "secondary"}));
        assert!(editor(&rig).markers.is_empty());

        // The envelope: a click adds a point at the frame and the level it is at (the middle is below 0 dB).
        rig.click("audioedit.envelope");
        rig.click_at(at(&rig, "audioedit.wave", 0.25, 0.5), json!({}));
        let points = editor(&rig).envelope.clone();
        assert!(points.len() == 1 && points[0].0.abs_diff(2000) < 200 && points[0].1 < 0.0, "{points:?}");
        rig.click("audioedit.envelope");

        // The pencil, zoomed in until the samples show: a stroke in the first channel is one edit of the chain,
        // and draws that channel only.
        rig.h.state_mut().session.view.audio_editor.zoom = 0.5;
        rig.frames(2);
        rig.click("audioedit.pencil");
        let wave = rig.rect("audioedit.wave");
        let lane = wave.top() + wave.height() / 4.0;
        rig.drag(pos2(wave.left() + 20.0, lane - wave.height() / 8.0), pos2(wave.left() + 60.0, lane - wave.height() / 8.0));
        assert_eq!(editor(&rig).edits, ["draw"], "{}", rig.app().status);
        let drawn = rig.app().session.editor_audio().unwrap();
        let scroll = editor(&rig).scroll as usize;
        assert!(drawn.channels[0][scroll + 15] > 0.1 && drawn.channels[1][scroll + 15] != drawn.channels[0][scroll + 15]);
        rig.click("audioedit.pencil");
        rig.click("audioedit.fit");

        // The spectrum fills in over a few frames.
        rig.click("audioedit.spectrogram");
        rig.frames(30);
        assert!(editor(&rig).spectrogram && rig.has("audioedit.wave"));

        // The effect key renders in the background; the job puts it in.
        rig.h.state_mut().session.view.audio_editor.selection = Some((0, 2000));
        rig.frames(2);
        rig.click("audioedit.op.effect");
        while !rig.app().session.jobs().is_empty() {
            rig.h.state_mut().session.poll_jobs();
        }
        assert_eq!(rig.app().session.jobs.finished.last().map(|job| job.label.as_str()), Some("Effect: Reverb"), "{}", rig.app().status);
        assert_eq!(editor(&rig).edits.last().map(String::as_str), Some("Effect: Reverb"));
        rig.run("audio.revert", json!({}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mono 16-bit WAV of `audio`, as the RIFF specification lays it out.
    fn wav(audio: &AudioBuffer) -> Vec<u8> {
        let data: Vec<u8> = audio.channels[0].iter().flat_map(|s| ((s * 32767.0) as i16).to_le_bytes()).collect();
        let mut out =
            [b"RIFF".as_slice(), &(36 + data.len() as u32).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
        out.extend([audio.sample_rate.to_le_bytes(), (audio.sample_rate * 2).to_le_bytes()].concat());
        out.extend([2u16.to_le_bytes(), 16u16.to_le_bytes()].concat());
        out.extend([b"data".as_slice(), &(data.len() as u32).to_le_bytes(), &data].concat());
        out
    }

    #[test]
    fn the_batch_dialog_processes_a_folder() {
        let (mut rig, _, dir) = rig("audioedit-batch");
        let folder = dir.join("hits");
        std::fs::create_dir_all(&folder).unwrap();
        let tone = AudioBuffer { sample_rate: 8000, channels: vec![(0..4000).map(|i| (i as f32 * 0.1).sin() * 0.3).collect()] };
        std::fs::write(folder.join("hit.wav"), wav(&tone)).unwrap();
        process(rig.h.state_mut(), folder.to_str().unwrap());
        rig.frames(3);
        rig.click("audiobatch.mono");
        assert!(editor(&rig).batch.as_ref().is_some_and(|b| b.mono));
        rig.click("audiobatch.go");
        while !rig.app().session.jobs().is_empty() {
            rig.h.state_mut().session.poll_jobs();
        }
        assert!(editor(&rig).batch.is_none() && dir.join("hits processed").join("hit.wav").is_file(), "{}", rig.app().status);
        assert!(folder.join("hit.wav").is_file(), "the original stays");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn shift_c_over_the_editor_or_its_key_sends_the_selection_to_the_playlist() {
        let (mut h, index, dir) = rig("audioedit-send");
        h.run("audio.edit", json!({"channel":index}));
        let wave = h.rect("audioedit.wave");
        let at = |fraction: f32| pos2(wave.left() + wave.width() * fraction, wave.center().y);
        h.drag(at(0.25), at(0.75));
        let (from, to) = editor(&h).selection.expect("a selection");
        let sent = |h: &Rig| h.app().session.project.clips.iter().filter(|c| matches!(c.source, loopcraft_project::ClipSource::Audio { .. })).count();

        // Shift+C is the editor's only while the pointer is over it.
        h.h.event(egui::Event::PointerMoved(pos2(5.0, 890.0)));
        h.frames(2);
        h.send("ui.key", json!({"key":"C","shift":true}));
        assert_eq!(sent(&h), 0);
        h.h.event(egui::Event::PointerMoved(at(0.5)));
        h.frames(2);
        h.send("ui.key", json!({"key":"C","shift":true}));
        let session = &h.app().session;
        let made = &session.project.channels[session.channel];
        assert_eq!((sent(&h), session.sample(&made.plugin.sample).map(|b| b.frames())), (1, Some(to - from)), "{}", h.app().status);
        assert_eq!((session.project.channels[index].plugin.sample.as_str(), session.history().0.last()), ("pad.wav", Some(&"Send to playlist")));

        // The key, with nothing selected: the whole sample.
        h.click_at(at(0.5), json!({}));
        assert_eq!(editor(&h).selection, None);
        h.click("audioedit.op.playlist");
        let session = &h.app().session;
        let made = &session.project.channels[session.channel];
        assert_eq!((sent(&h), session.sample(&made.plugin.sample).map(|b| b.frames())), (2, Some(8000)), "{}", h.app().status);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
