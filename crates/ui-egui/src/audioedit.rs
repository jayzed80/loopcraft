//! The audio editor: the sample of a sampler channel as a waveform (or its spectrum over time)
//! under a time ruler, a drag selection in frames, a cursor, markers, a gain envelope and a
//! pencil, an audition with its play cursor, and a key for every edit. Beside it, the batch
//! dialog that processes a folder of files.
//!
//! What it shows is `Session::view.audio_editor` (so `inspect` shows it too) and the audio as the
//! editor's own chain of edits has left it (`Session::editor_audio`). It edits nothing itself: a
//! key runs `audio.op`, which adds to that chain, and Apply runs `audio.commit`, which writes it
//! as one new file and points the channel at it, one step to undo. Over the window, Ctrl+Z and
//! Ctrl+Shift+Z step through the editor's own edits, Ctrl+X, C and V cut, copy and paste audio,
//! and Shift+C sends the selection to the playlist (`audio.toPlaylist`).
//!
//! The spectrogram is made a column at a time, a few dozen a frame, into textures of
//! [`CHUNK`] columns cached by sample, column width and place: a long file fills in over a few
//! frames instead of holding one up, and a frame with nothing left to make costs a few images.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use egui::{Align2, Color32, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use loopcraft_dsp::edit::{self, CURVES, Levels};
use loopcraft_dsp::{AudioBuffer, FLOOR_DB, LOWEST_HZ, Spectrogram};
use loopcraft_engine::audioedit::{Batch, EDITS, PROCESSES, State, file_of};
use loopcraft_project::{Channel, PPQ, PluginKind, Project};
use serde_json::{Value, json};

use crate::theme::{self as t, font, line};
use crate::widgets::{self, Icon};
use crate::{FileDialog, LoopcraftApp};

const SIZE: egui::Vec2 = vec2(1000.0, 560.0);
const PAD: f32 = 10.0;
const ROW: f32 = 24.0;
const GAP: f32 = 6.0;
const INFO_H: f32 = 16.0;
const RULER_H: f32 = 18.0;
/// The closest view: eight pixels to a frame.
const MIN_ZOOM: f64 = 0.125;
/// Room a ruler label needs, and the least a bar must span to be marked and to be numbered.
const LABEL_PX: f64 = 64.0;
const BAR_PX: (f32, f32) = (6.0, 34.0);
/// The ruler's steps, in seconds.
const STEPS: [f64; 18] = [0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0];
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
/// How near the pointer must come to an envelope point or a marker to take it, in pixels.
const NEAR_PX: f32 = 8.0;
/// The spectrogram's rows, the columns a texture of it holds and the columns made a frame.
const SPECTRUM_ROWS: usize = 96;
const CHUNK: usize = 256;
const COLUMNS_A_FRAME: usize = 64;
/// The longest selection the window measures, in seconds.
const MEASURED_SECS: f64 = 60.0;
/// How long a scrub plays from where the pointer is, in seconds.
const SCRUB_SECS: f64 = 0.15;
/// Where the window notes the frame the pointer was last over it: the shortcuts it takes then.
const HOVERED: &str = "audioedit.hovered";

/// What the window asks of the engine when its frame is done: a command and its parameters.
type Asked = Option<(&'static str, Value)>;

/// Whether the shortcut of command `id` is the audio editor's this frame: the pointer was over it
/// on the last one, and it has its own undo, redo, cut, copy and paste.
pub(crate) fn claims(ctx: &egui::Context, id: &str) -> bool {
    let over = ctx.data(|d| d.get_temp::<u64>(egui::Id::unique(HOVERED))).is_some_and(|seen| seen + 1 >= ctx.cumulative_frame_nr());
    over && matches!(id, "edit.undo" | "edit.redo" | "edit.cut" | "edit.copy" | "edit.paste")
}

pub fn show(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    batch_window(app, ctx, workspace, frame);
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
    let (mut state, mut asked) = (shown.clone(), None);
    let open = widgets::window(app, ctx, egui::Id::unique("audioedit"), "Audio editor", workspace.center() - SIZE / 2.0, workspace, frame, |app, ui| {
        asked = body(app, ui, &mut state, &project, (index, channel), &buf, pending);
    });
    if state != shown {
        app.session.view.audio_editor = state;
    }
    if !open {
        asked = Some(("audio.edit", json!({"open": false})));
    }
    if let Some((command, params)) = asked {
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

/// Zooms to `fpp` frames a pixel (`fit` shows the whole file), keeping `frame` `px` pixels from
/// the left edge.
fn zoom(state: &mut State, fpp: f64, fit: f64, frame: f64, px: f64) {
    let fpp = fpp.clamp(MIN_ZOOM.min(fit), fit);
    state.zoom = if fpp >= fit { 0.0 } else { fpp };
    state.scroll = (frame - px * fpp).max(0.0);
}

/// The lowest and highest sample under each pixel column, for the first two channels or for
/// their mean. Made when the audio or the view changes, not every frame.
fn peaks(ui: &Ui, buf: &Arc<AudioBuffer>, scroll: f64, fpp: f64, columns: usize, summed: bool) -> Arc<Vec<Vec<(f32, f32)>>> {
    let key = (Arc::as_ptr(buf) as usize, buf.frames(), scroll.to_bits(), fpp.to_bits(), columns, summed);
    let made = || {
        let count = buf.channels.len().max(1) as f32;
        let mean = |i: usize| buf.channels.iter().filter_map(|c| c.get(i)).sum::<f32>() / count;
        let column = |at: &dyn Fn(usize) -> f32, x: usize| {
            // Through the next column's first frame, so the trace has no gaps.
            let (from, to) = ((scroll + x as f64 * fpp) as usize, ((scroll + (x + 1) as f64 * fpp).ceil() as usize + 1).min(buf.frames()));
            let first = if from < to { at(from) } else { 0.0 };
            (from..to).map(at).fold((first, first), |(lo, hi), s| (lo.min(s), hi.max(s)))
        };
        let traces: Vec<Vec<(f32, f32)>> = if summed {
            vec![(0..columns).map(|x| column(&mean, x)).collect()]
        } else {
            let trace = |c: &Vec<f32>| {
                let at = |i: usize| c.get(i).copied().unwrap_or(0.0);
                (0..columns).map(|x| column(&at, x)).collect()
            };
            buf.channels.iter().take(2).map(trace).collect()
        };
        (Arc::clone(buf), Arc::new(traces))
    };
    widgets::cached(ui.ctx(), "audioedit.peaks", key, made).1
}

/// A row of controls laid out from the left.
struct Row {
    x: f32,
    top: f32,
}

impl Row {
    fn take(&mut self, width: f32) -> Rect {
        let rect = Rect::from_min_size(pos2(self.x, self.top), vec2(width, ROW));
        self.x += width + 4.0;
        rect
    }
}

/// A caption and a drop-down beside it, at the end of `row`: the value of `options` picked.
#[allow(clippy::too_many_arguments)]
fn pick<T: Copy + PartialEq>(
    app: &mut LoopcraftApp,
    ui: &Ui,
    row: &mut Row,
    key: &str,
    caption: &str,
    width: f32,
    current: T,
    options: &[T],
    label: impl Fn(T) -> String,
    hint: &str,
) -> Option<T> {
    let p = ui.painter();
    let text = p.text(pos2(row.x, row.top + ROW / 2.0), Align2::LEFT_CENTER, caption, font(12.0), t::TEXT_DIM());
    row.x = text.right() + 5.0;
    let drop = row.take(width);
    row.x += 8.0;
    let names: Vec<String> = options.iter().map(|o| label(*o)).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let at = options.iter().position(|o| *o == current);
    widgets::dropdown(app, ui, &format!("audioedit.{key}"), drop, &label(current), &names, at, hint).and_then(|n| options.get(n).copied())
}

/// The effects the Effect key can run: each mixer slot's as it is set, then every effect kind on
/// offer (Options ▸ Manage plugins), the favourites first.
fn effects(project: &Project) -> Vec<(Option<(usize, usize)>, PluginKind, String)> {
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
    let kinds = loopcraft_engine::workspace::visible_kinds().into_iter().filter(|k| !k.is_generator()).map(|k| (None, k, k.label().to_string()));
    slots.chain(kinds).collect()
}

#[allow(clippy::too_many_lines)]
fn body(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    state: &mut State,
    project: &Project,
    (index, channel): (usize, &Channel),
    buf: &Arc<AudioBuffer>,
    pending: bool,
) -> Asked {
    let (rect, _) = ui.allocate_exact_size(SIZE, Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let inner = rect.shrink(PAD);
    let mut top = inner.top();
    let mut bottom = inner.bottom();
    let mut from_top = |h: f32| {
        let r = Rect::from_min_size(pos2(inner.left(), top), vec2(inner.width(), h));
        top += h + GAP;
        r
    };
    let (bar, info) = (from_top(ROW), from_top(INFO_H));
    let mut from_bottom = |h: f32| {
        bottom -= h;
        let r = Rect::from_min_size(pos2(inner.left(), bottom), vec2(inner.width(), h));
        bottom -= GAP;
        r
    };
    let (settings2, settings1, keys2, keys1) = (from_bottom(ROW), from_bottom(ROW), from_bottom(ROW), from_bottom(ROW));
    let well = Rect::from_min_max(pos2(inner.left(), top), pos2(inner.right(), bottom));
    let (ruler, wave) = well.shrink(1.0).split_top_bottom_at_y(well.top() + 1.0 + RULER_H);

    let (frames, rate) = (buf.frames(), f64::from(buf.sample_rate.max(1)));
    // An undo may have brought back a shorter file than the selection was made in.
    state.selection = state.selection.map(|(from, to)| (from.min(frames), to.min(frames))).filter(|(from, to)| from < to);
    state.cursor = state.cursor.min(frames);
    let width = f64::from(wave.width().max(1.0));
    let fit = (frames as f64 / width).max(f64::MIN_POSITIVE);
    let fpp = if state.zoom > 0.0 { state.zoom.clamp(MIN_ZOOM.min(fit), fit) } else { fit };
    let scroll = state.scroll.clamp(0.0, (frames as f64 - width * fpp).max(0.0));
    state.scroll = scroll;
    let x_of = |frame: f64| wave.left() + ((frame - scroll) / fpp) as f32;
    let frame_of = |x: f32| (scroll + f64::from(x - wave.left()) * fpp).clamp(0.0, frames as f64);
    let mut asked: Asked = None;
    let here = |mut params: Value| {
        params["channel"] = json!(index);
        params
    };

    // Over the window, its own undo, redo, cut, copy and paste (a focused text field's in it).
    if ui.rect_contains_pointer(rect) {
        let (ctx, now) = (ui.ctx().clone(), ui.ctx().cumulative_frame_nr());
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(HOVERED), now));
    }
    if ui.rect_contains_pointer(rect) && !ui.ctx().text_edit_focused() {
        let ctx = ui.ctx().clone();
        use egui::{Key, Modifiers as M};
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_shortcut(&egui::KeyboardShortcut::new(modifiers, key)));
        if pressed(M::COMMAND | M::SHIFT, Key::Z) || pressed(M::COMMAND, Key::Y) {
            asked = Some(("audio.redo", json!({})));
        } else if pressed(M::COMMAND, Key::Z) {
            asked = Some(("audio.undo", json!({})));
        } else if let Some(op) = [(Key::X, "cut"), (Key::C, "copy"), (Key::V, "paste")].into_iter().find(|(key, _)| pressed(M::COMMAND, *key)).map(|(_, op)| op)
        {
            asked = Some(("audio.op", here(edit_params(state, op))));
        } else if pressed(M::SHIFT, Key::C) {
            asked = Some(("audio.toPlaylist", here(json!({}))));
        }
    }

    // The bar: audition, zoom, the editor's own undo, how it shows and what is done with the edits.
    let playing = app.session.with_renderer(|r| r.preview_pos());
    let mut row = Row { x: bar.left(), top: bar.top() };
    if widgets::icon_button(app, ui, "audioedit.play", row.take(30.0), Icon::Play, playing.is_some(), t::TEXT(), "Play the selection, or from the cursor on")
        .clicked()
    {
        // Its own range: the selection as the window has it, not as the session last saw it.
        let (from, to) = state.selection.unwrap_or((state.cursor, frames));
        asked = Some(("audio.preview", here(json!({"from": from, "to": to}))));
    }
    if widgets::icon_button(app, ui, "audioedit.stop", row.take(30.0), Icon::Stop, false, t::TEXT(), "Stop playing").clicked() {
        asked = Some(("audio.preview", json!({"stop": true})));
    }
    row.x += 8.0;
    let centre = scroll + width * fpp / 2.0;
    for (id, caption, hint, to) in
        [("zoomOut", "−", "Zoom out", fpp * 2.0), ("zoomIn", "+", "Zoom in", fpp / 2.0), ("fit", "Fit", "Show the whole sample", fit)]
    {
        if widgets::text_button(app, ui, &format!("audioedit.{id}"), row.take(30.0), caption, false, hint) {
            zoom(state, to, fit, centre, width / 2.0);
        }
    }
    row.x += 8.0;
    let dim = |some: bool| if some { t::TEXT() } else { t::TEXT_DIM() };
    let (undo, redo) = (state.edits.last().map(|e| format!("Undo {e} (Ctrl+Z)")), state.undone.first().map(|e| format!("Redo {e} (Ctrl+Shift+Z)")));
    let undo_hint = undo.clone().unwrap_or_else(|| "Undo: no edit in the editor yet".into());
    if widgets::icon_button(app, ui, "audioedit.undo", row.take(30.0), Icon::Undo, false, dim(undo.is_some()), &undo_hint).clicked() {
        asked = Some(("audio.undo", json!({})));
    }
    let redo_hint = redo.clone().unwrap_or_else(|| "Redo: nothing undone".into());
    if widgets::icon_button(app, ui, "audioedit.redo", row.take(30.0), Icon::Redo, false, dim(redo.is_some()), &redo_hint).clicked() {
        asked = Some(("audio.redo", json!({})));
    }
    row.x += 8.0;
    let toggles: [(&str, &str, f32, &mut bool, &str); 5] = [
        (
            "spectrogram",
            "Spectrum",
            70.0,
            &mut state.spectrogram,
            "Show the spectrum over time instead of the waveform: low notes at the bottom, high at the top",
        ),
        ("summed", "Sum", 42.0, &mut state.summed, "Show the channels summed into one"),
        ("bars", "Bars", 42.0, &mut state.bars, "Number the ruler in bars and beats at the song's tempo instead of seconds"),
        ("snap", "Snap", 46.0, &mut state.snap, "Put the selection's edges on the nearest zero crossings, where a cut makes no click"),
        (
            "envelope",
            "Envelope",
            66.0,
            &mut state.show_envelope,
            "Draw a gain envelope over the sample: click to add a point, drag one to move it, right-click to remove it",
        ),
    ];
    for (id, caption, w, on, hint) in toggles {
        if widgets::text_button(app, ui, &format!("audioedit.{id}"), row.take(w), caption, *on, hint) {
            *on = !*on;
        }
    }
    let pencil_hint = "The pencil: zoomed in until the samples show, drag over the waveform to draw them; Repair smooths a short selection";
    if widgets::icon_button(app, ui, "audioedit.pencil", row.take(30.0), Icon::Draw, state.pencil, t::TEXT(), pencil_hint).clicked() {
        state.pencil = !state.pencil;
    }
    if widgets::text_button(
        app,
        ui,
        "audioedit.marker",
        row.take(58.0),
        "Marker",
        false,
        "Put a marker at the cursor; right-click one in the ruler to remove it",
    ) {
        asked = Some(("audio.marker", json!({"at": state.cursor})));
    }
    let end = |w: f32, from_right: f32| Rect::from_min_size(pos2(bar.right() - from_right, bar.top()), vec2(w, ROW));
    if widgets::text_button(
        app,
        ui,
        "audioedit.apply",
        end(64.0, 64.0),
        "Apply",
        pending,
        "Write the edits, under the gain envelope, as one new file the channel plays: one step to undo",
    ) {
        asked = Some(("audio.commit", json!({})));
    }
    if widgets::text_button(app, ui, "audioedit.revert", end(64.0, 132.0), "Revert", false, "Drop the edits and the gain envelope: the sample as it was opened")
    {
        asked = Some(("audio.revert", json!({})));
    }

    // What is open, what is selected and how loud it is, and what has not been applied.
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
    // Measured once the selection is made, not while it is dragged, and only as much as a frame
    // can measure without a stall.
    let dragging = ui.input(|i| i.pointer.any_down());
    let measured = |(from, to): &(usize, usize)| to - from <= (MEASURED_SECS * rate) as usize;
    let levels = state.selection.filter(|_| !dragging).filter(measured).map(|(from, to)| {
        let key = (Arc::as_ptr(buf) as usize, frames, from, to);
        widgets::cached(ui.ctx(), "audioedit.levels", key, || (Arc::clone(buf), edit::levels(buf, from, to))).1
    });
    let levels = match (levels, state.selection) {
        (Some(Levels { peak, rms, lufs }), _) => {
            let lufs = if lufs.is_finite() { format!("{lufs:.1} LUFS") } else { "silent".into() };
            format!("  ·  peak {peak:.1} dB, RMS {rms:.1} dB, {lufs}")
        }
        (None, Some(chosen)) if !measured(&chosen) => "  ·  levels: select a minute or less".into(),
        _ => String::new(),
    };
    let edits = match state.edits.len() {
        0 => String::new(),
        1 => "  ·  1 edit to apply".into(),
        n => format!("  ·  {n} edits to apply"),
    };
    let tempo = state.tempo.map_or(String::new(), |bpm| format!("  ·  {bpm:.1} BPM"));
    let sampler = channel.plugin.kind == PluginKind::Sampler;
    let room = if state.tempo.is_some() && sampler { 150.0 } else { 0.0 };
    let text = format!("{}  ·  {file}  ·  {} Hz  ·  {layout}  ·  {}{chosen}{levels}{edits}{tempo}", channel.name, buf.sample_rate, secs_label(frames, rate));
    let about = Rect::from_min_max(info.min, pos2(info.right() - room, info.bottom()));
    widgets::readout(app, ui, "audioedit.info", about, "Sample", &text, "The sample, the selection and how loud it is, and the edits not yet applied");
    widgets::label(&p, about, &text, 12.0, if state.edits.is_empty() { t::TEXT() } else { t::ACCENT() });
    if room > 0.0 {
        let set = Rect::from_min_size(pos2(info.right() - room + 6.0, info.top() - 4.0), vec2(room - 6.0, INFO_H + 8.0));
        if widgets::text_button(
            app,
            ui,
            "audioedit.setTempo",
            set,
            "Use as stretch tempo",
            false,
            "Make the tempo found the sampler's own: with stretch on, it follows the song's",
        ) {
            asked = Some(("audio.tempo", here(json!({"set": true}))));
        }
    }

    // The well: the ruler, the song's bars, the channels' traces or spectra under it.
    widgets::sunken(&p, well, 3.0, t::INSET_DARK());
    let r = p.with_clip_rect(ruler);
    r.rect_filled(ruler, 0.0, t::RULER());
    let bar_frames = f64::from(project.bar_ticks()) * 60.0 / (f64::from(project.tempo.max(1.0)) * f64::from(PPQ)) * rate;
    let bar_px = (bar_frames / fpp) as f32;
    if state.bars {
        // Bars and beats at the song's tempo: beats where there is room for them.
        let beats = (project.bar_ticks() / PPQ).max(1);
        let (step, per) = if bar_px / beats as f32 >= LABEL_PX as f32 { (bar_frames / f64::from(beats), beats) } else { (bar_frames, 1) };
        let every = ((LABEL_PX / (step / fpp)).ceil() as u64).max(1);
        for n in ((scroll / step) as u64..).step_by(every as usize) {
            let x = x_of(n as f64 * step);
            if x > ruler.right() || n as f64 * step > frames as f64 {
                break;
            }
            r.vline(x, ruler.y_range(), line(t::GRID_BAR()));
            let label = if per > 1 { format!("{}.{}", n / u64::from(per) + 1, n % u64::from(per) + 1) } else { format!("{}", n + 1) };
            r.text(pos2(x + 3.0, ruler.center().y), Align2::LEFT_CENTER, label, font(10.0), t::TEXT_DIM());
        }
    } else {
        let step = STEPS.into_iter().find(|step| step * rate / fpp >= LABEL_PX).unwrap_or(600.0);
        let decimals = STEPS.iter().position(|s| *s == step).map_or(0, |n| 3usize.saturating_sub(n / 3));
        for n in (scroll / rate / step) as u64.. {
            let secs = n as f64 * step;
            let x = x_of(secs * rate);
            if x > ruler.right() || secs * rate > frames as f64 {
                break;
            }
            r.vline(x, ruler.y_range(), line(t::GRID_BAR()));
            r.text(pos2(x + 3.0, ruler.center().y), Align2::LEFT_CENTER, format!("{secs:.decimals$}"), font(10.0), t::TEXT_DIM());
        }
    }
    let w = p.with_clip_rect(wave);
    if bar_px >= BAR_PX.0 {
        for n in (scroll / bar_frames) as u64.. {
            let x = x_of(n as f64 * bar_frames);
            if x > wave.right() || n as f64 * bar_frames > frames as f64 {
                break;
            }
            w.vline(x, wave.y_range(), line(t::GRID_LINE()));
            if bar_px >= BAR_PX.1 && !state.bars {
                w.text(pos2(x + 3.0, wave.top() + 2.0), Align2::LEFT_TOP, format!("bar {}", n + 1), font(9.0), t::TEXT_DIM());
            }
        }
    }
    let lanes = if state.summed { 1 } else { buf.channels.len().clamp(1, 2) };
    let lane_h = wave.height() / lanes as f32;
    let lane_of = |n: usize| Rect::from_min_size(pos2(wave.left(), wave.top() + lane_h * n as f32), vec2(wave.width(), lane_h));
    if state.spectrogram {
        let mut budget = COLUMNS_A_FRAME;
        for n in 0..lanes {
            let what = if state.summed { None } else { Some(n) };
            spectrum(ui, &w, lane_of(n), buf, what, (scroll, fpp, width), &mut budget);
            if n > 0 {
                w.hline(wave.x_range(), lane_of(n).top(), line(t::BORDER()));
            }
        }
    } else {
        let traces = peaks(ui, buf, scroll, fpp, wave.width() as usize, state.summed);
        for (n, trace) in traces.iter().enumerate() {
            let lane = lane_of(n);
            let y = |v: f32| lane.center().y - v.clamp(-1.0, 1.0) * (lane_h / 2.0 - 2.0);
            w.hline(lane.x_range(), lane.center().y, line(t::GRID_BAR()));
            if n > 0 {
                w.hline(lane.x_range(), lane.top(), line(t::BORDER()));
            }
            let shapes = trace.iter().enumerate().take_while(|(x, _)| scroll + *x as f64 * fpp < frames as f64).map(|(x, (lo, hi))| {
                let px = lane.left() + x as f32 + 0.5;
                Shape::line_segment([pos2(px, y(*hi) - 0.5), pos2(px, y(*lo) + 0.5)], Stroke::new(1.0, t::LED()))
            });
            w.extend(shapes);
        }
    }

    // The Slicer's cuts of this file, while it is as the Slicer has it; the editor's own markers.
    if !pending {
        let file = file_of(&channel.plugin, state.pad).unwrap_or("");
        for slicer in project.channels.iter().filter(|c| c.plugin.kind == PluginKind::Slicer && c.plugin.sample == file) {
            for (from, _) in app.session.slice_frames(&slicer.plugin).into_iter().skip(1) {
                let x = x_of(from as f64);
                if wave.x_range().contains(x) {
                    w.vline(x, wave.y_range(), Stroke::new(1.0, t::TEXT_DIM().gamma_multiply(0.5)));
                }
            }
        }
    }
    for at in &state.markers {
        let x = x_of(*at as f64);
        if wave.x_range().contains(x) {
            w.vline(x, wave.y_range(), Stroke::new(1.0, t::ACCENT().gamma_multiply(0.8)));
            r.add(Shape::convex_polygon(vec![pos2(x, ruler.top()), pos2(x + 7.0, ruler.top()), pos2(x, ruler.top() + 8.0)], t::ACCENT(), Stroke::NONE));
        }
    }
    if let Some((from, to)) = state.selection {
        let band = Rect::from_min_max(pos2(x_of(from as f64), wave.top()), pos2(x_of(to as f64), wave.bottom()));
        w.rect_filled(band, 0.0, t::ACCENT().gamma_multiply(0.22));
        for edge in [band.left(), band.right()] {
            w.vline(edge, wave.y_range(), line(t::ACCENT()));
        }
    } else {
        w.vline(x_of(state.cursor as f64), wave.y_range(), Stroke::new(1.0, t::TEXT()));
    }

    // The gain envelope: straight in decibels from point to point, flat beyond the first and last.
    let y_of_db = |db: f32| wave.top() + (ENVELOPE_DB.1 - db) / (ENVELOPE_DB.1 - ENVELOPE_DB.0) * wave.height();
    let db_of_y = |y: f32| (ENVELOPE_DB.1 - (y - wave.top()) / wave.height() * (ENVELOPE_DB.1 - ENVELOPE_DB.0)).clamp(ENVELOPE_DB.0, ENVELOPE_DB.1);
    if state.show_envelope || !state.envelope.is_empty() {
        let tone = if state.show_envelope { t::ACCENT() } else { t::TEXT_DIM() };
        let at = |(frame, db): (usize, f32)| pos2(x_of(frame as f64), y_of_db(db));
        let first = state.envelope.first().map_or(0.0, |p| p.1);
        let last = state.envelope.last().map_or(0.0, |p| p.1);
        let mut points = vec![pos2(wave.left(), y_of_db(first))];
        points.extend(state.envelope.iter().copied().map(at));
        points.push(pos2(wave.right(), y_of_db(last)));
        w.add(Shape::line(points, Stroke::new(1.5, tone)));
        for point in &state.envelope {
            w.circle_filled(at(*point), 3.5, tone);
        }
    }
    if let Some(at) = playing {
        let x = x_of(state.preview_from as f64 + at);
        if wave.x_range().contains(x) {
            p.vline(x, ruler.top()..=wave.bottom(), Stroke::new(1.0, t::PLAYHEAD()));
        }
        ui.ctx().request_repaint();
    }

    // The ruler: the cursor where it is clicked, a scrub where it is dragged; a marker goes with a right-click.
    let resp = widgets::hit(
        app,
        ui,
        "audioedit.ruler",
        ruler,
        Sense::click_and_drag(),
        "Click to put the cursor there, drag to scrub; right-click a marker to remove it",
    );
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
        let frame = frame_of(pos.x) as usize;
        state.cursor = frame;
        let heard = resp.id.with("scrub");
        let last = ui.data(|d| d.get_temp::<usize>(heard));
        if resp.dragged() && last.is_none_or(|last| last.abs_diff(frame) as f64 >= 3.0 * fpp) {
            ui.data_mut(|d| d.insert_temp(heard, frame));
            asked = Some(("audio.preview", here(json!({"from": frame, "to": frame + (SCRUB_SECS * rate) as usize}))));
        }
    }
    if resp.secondary_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some(n) = state.markers.iter().position(|at| (x_of(*at as f64) - pos.x).abs() < NEAR_PX)
    {
        asked = Some(("audio.marker", json!({"remove": n})));
    }

    // The waveform: select, draw, or shape the envelope.
    let drawing = state.pencil && fpp <= 1.0;
    let hint = if drawing {
        "Drag to draw the samples (over one channel, or every one when they are summed)"
    } else if state.show_envelope {
        "Click to add an envelope point, drag one to move it, right-click one to remove it"
    } else if state.pencil {
        "Zoom in until the samples show to draw them; select a short stretch and Repair to smooth a click"
    } else {
        "Drag to select, click to put the cursor there, double-click to select everything. Scroll to move along, Ctrl+scroll to zoom"
    };
    let resp = widgets::hit(app, ui, "audioedit.wave", wave, Sense::click_and_drag(), hint);
    if drawing {
        let lane = |y: f32| if state.summed { None } else { Some((((y - wave.top()) / lane_h).max(0.0) as usize).min(lanes - 1)) };
        if let Some(drawn) = pencil(ui, &resp, &w, (lane, &lane_of, lane_h), (&frame_of, &x_of), frames) {
            asked = Some(("audio.op", here(drawn)));
        }
    } else if state.show_envelope {
        shape_envelope(ui, &resp, state, (&frame_of, &x_of), (&y_of_db, &db_of_y));
    } else {
        let (reach, snapping) = ((rate / 100.0) as usize, state.snap);
        let snap = |frame: f64| {
            let frame = frame.round() as usize;
            if snapping { edit::zero_crossing(buf, frame, reach) } else { frame }
        };
        let anchor = resp.id.with("anchor");
        if resp.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            ui.data_mut(|d| d.insert_temp(anchor, frame_of(origin.x)));
        }
        if let (Some(pos), Some(from)) = (resp.interact_pointer_pos().filter(|_| resp.dragged()), ui.data(|d| d.get_temp::<f64>(anchor))) {
            let to = frame_of(pos.x);
            let (from, to) = (snap(from.min(to)), snap(from.max(to)));
            state.selection = (from < to).then_some((from, to));
        }
        if resp.double_clicked() {
            state.selection = Some((0, frames));
        } else if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
            (state.selection, state.cursor) = (None, frame_of(pos.x).round() as usize);
        }
    }
    if let Some(pos) = resp.hover_pos() {
        let (delta, by) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        if by != 1.0 {
            zoom(state, fpp / f64::from(by), fit, frame_of(pos.x), f64::from(pos.x - wave.left()));
        } else if delta != egui::Vec2::ZERO {
            state.scroll = (scroll - f64::from(delta.x + delta.y) * fpp).max(0.0);
        }
        ui.ctx().set_cursor_icon(if drawing { egui::CursorIcon::Crosshair } else { egui::CursorIcon::Text });
    }

    // The keys: two rows, an edit each, and what the second row ends with.
    let extra = [
        ("tempo", "Tempo", "Find the tempo of the selection, or of the whole sample, from its hits"),
        ("pads", "To pads", "Make a Drum Pads channel with a pad for each stretch between the markers"),
        ("slicer", "To slicer", "Make a Slicer channel that starts a slice at each marker"),
        (
            "playlist",
            "To playlist",
            "Put the selection, or the whole sample, in the playlist as a new audio clip at the song position, as it is heard here (Shift+C)",
        ),
    ];
    let first = EDITS.to_vec();
    let second: Vec<_> = PROCESSES.iter().copied().chain(extra).collect();
    for (keys, ops) in [(keys1, first), (keys2, second)] {
        let pitch = (keys.width() + 4.0) / ops.len().max(1) as f32;
        for (n, (op, caption, hint)) in ops.into_iter().enumerate() {
            let key = Rect::from_min_size(keys.min + vec2(pitch * n as f32, 0.0), vec2(pitch - 4.0, ROW));
            if !widgets::text_button(app, ui, &format!("audioedit.op.{op}"), key, caption, false, hint) {
                continue;
            }
            if state.selection.is_none() && matches!(op, "trim" | "delete" | "cut" | "copy" | "repair") {
                app.status = format!("{caption}: drag over the waveform first to select what to {}", caption.to_lowercase());
                continue;
            }
            let mut params = here(edit_params(state, op));
            if let Some((from, to)) = state.selection {
                (params["from"], params["to"]) = (json!(from), json!(to));
            }
            asked = Some(match op {
                "tempo" => ("audio.tempo", params),
                "pads" => ("audio.markersToPads", json!({})),
                "slicer" => ("audio.markersToSlicer", json!({})),
                "playlist" => ("audio.toPlaylist", params),
                _ => ("audio.op", params),
            });
        }
    }

    // What the keys are set to.
    let mut row = Row { x: settings1.left(), top: settings1.top() };
    let curves: Vec<usize> = (0..CURVES.len()).collect();
    let current = CURVES.iter().position(|c| c.1 == state.curve).unwrap_or(0);
    let caption = |n: usize| CURVES.get(n).map_or("", |c| c.2).to_string();
    if let Some(n) = pick(app, ui, &mut row, "curve", "Fades", 96.0, current, &curves, caption, "The shape the fade keys fade along")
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
        if let Some(v) = pick(app, ui, &mut row, key, caption, 84.0, *level, levels, label, hint) {
            *level = v;
        }
    }
    let secs = |v: f32| format!("{v} s");
    if let Some(v) = pick(app, ui, &mut row, "silence", "Silence", 70.0, state.silence_secs, &SILENCES, secs, "How much silence the Insert silence key puts in")
    {
        state.silence_secs = v;
    }

    let mut row = Row { x: settings2.left(), top: settings2.top() };
    if let Some(v) = pick(
        app,
        ui,
        &mut row,
        "ratio",
        "Stretch",
        62.0,
        state.ratio,
        &RATIOS,
        |v| format!("× {v}"),
        "How many times as long the Stretch key makes the selection",
    ) {
        state.ratio = v;
    }
    if let Some(v) = pick(
        app,
        ui,
        &mut row,
        "semitones",
        "Pitch",
        62.0,
        state.semitones,
        &SEMITONES,
        |v| format!("{v:+} st"),
        "How far the Pitch key moves the selection, in semitones",
    ) {
        state.semitones = v;
    }
    let quality = |rhythmic: bool| if rhythmic { "Rhythmic".to_string() } else { "Tonal".to_string() };
    if let Some(v) = pick(
        app,
        ui,
        &mut row,
        "quality",
        "Quality",
        80.0,
        state.rhythmic,
        &[false, true],
        quality,
        "Tonal keeps notes whole; Rhythmic keeps the attack of every hit",
    ) {
        state.rhythmic = v;
    }
    if let Some(v) =
        pick(app, ui, &mut row, "rate", "Rate", 74.0, state.rate, &RATES, |v| format!("{v} Hz"), "The sample rate the Resample key converts the sample to")
    {
        state.rate = v;
    }
    let choices = effects(project);
    let chosen = choices.iter().position(|(slot, kind, _)| match state.effect_slot {
        Some(at) => *slot == Some(at),
        None => slot.is_none() && kind.id() == state.effect_kind,
    });
    let numbers: Vec<usize> = (0..choices.len()).collect();
    let name = |n: usize| choices.get(n).map_or_else(|| "Choose".to_string(), |c| c.2.clone());
    let effect_hint = "The effect the Effect key runs: a mixer slot's as it is set, or an effect with a preset";
    if let Some(n) = pick(app, ui, &mut row, "effect", "Effect", 132.0, chosen.unwrap_or(usize::MAX), &numbers, name, effect_hint)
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
    if let Some(n) = pick(app, ui, &mut row, "preset", "Preset", 96.0, current, &numbers, |n| named(presets.get(n).copied().unwrap_or("")), preset_hint) {
        state.effect_preset = presets.get(n).copied().unwrap_or("").to_string();
    }
    let tail = |v: f32| if v == 0.0 { "None".to_string() } else { format!("{v} s") };
    if let Some(v) =
        pick(app, ui, &mut row, "tail", "Tail", 60.0, state.tail_secs, &TAILS, tail, "How long the effect may ring on past the selection, over what follows")
    {
        state.tail_secs = v;
    }
    asked
}

/// The parameters of the key `op`, as the editor is set (an effect renders in the background).
fn edit_params(state: &State, op: &str) -> Value {
    let mut params = state.params(op);
    params["cursor"] = json!(state.cursor);
    params
}

/// A stroke of the pencil: the channel it draws on (every one when `None`), the samples drawn by
/// frame, and the last point the pointer was at.
type Stroke2 = (Option<usize>, BTreeMap<usize, f32>, Option<(usize, f32)>);

/// The pencil over the waveform: while dragged, the samples under the pointer follow it; when
/// let go, what was drawn as the parameters of `audio.op`.
#[allow(clippy::type_complexity)]
fn pencil(
    ui: &Ui,
    resp: &egui::Response,
    w: &egui::Painter,
    (lane_at, lane_of, lane_h): (impl Fn(f32) -> Option<usize>, &dyn Fn(usize) -> Rect, f32),
    (frame_of, x_of): (&dyn Fn(f32) -> f64, &dyn Fn(f64) -> f32),
    frames: usize,
) -> Option<Value> {
    let key = resp.id.with("stroke");
    if resp.drag_started()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        ui.data_mut(|d| d.insert_temp::<Stroke2>(key, (lane_at(origin.y), BTreeMap::new(), None)));
    }
    let mut stroke = ui.data(|d| d.get_temp::<Stroke2>(key))?;
    let lane = lane_of(stroke.0.unwrap_or(0));
    let half = (if stroke.0.is_some() { lane_h } else { lane.height() } / 2.0 - 2.0).max(1.0);
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
        let frame = (frame_of(pos.x).floor() as usize).min(frames.saturating_sub(1));
        let value = ((lane.center().y - pos.y) / half).clamp(-1.0, 1.0);
        // From the last point to this one, every frame between: the stroke has no gaps.
        let (from, was) = stroke.2.unwrap_or((frame, value));
        let (lo, hi) = (from.min(frame), from.max(frame));
        for at in lo..=hi {
            let t = if hi > lo { (at - lo) as f32 / (hi - lo) as f32 } else { 1.0 };
            let (a, b) = if from <= frame { (was, value) } else { (value, was) };
            stroke.1.insert(at, a + (b - a) * t);
        }
        stroke.2 = Some((frame, value));
        ui.data_mut(|d| d.insert_temp(key, stroke.clone()));
    }
    let points: Vec<egui::Pos2> = stroke.1.iter().map(|(at, v)| pos2(x_of(*at as f64 + 0.5), lane.center().y - v * half)).collect();
    w.add(Shape::line(points, Stroke::new(1.5, t::ACCENT())));
    if !resp.drag_stopped() {
        return None;
    }
    ui.data_mut(|d| d.remove::<Stroke2>(key));
    let from = *stroke.1.keys().next()?;
    Some(json!({"op": "draw", "from": from, "values": stroke.1.values().collect::<Vec<_>>(), "lane": stroke.0}))
}

/// The gain envelope under the pointer: a click adds a point, a drag moves the point it starts on
/// (or one it adds there) between its neighbours, a right-click removes the point it is on.
#[allow(clippy::type_complexity)]
fn shape_envelope(
    ui: &Ui,
    resp: &egui::Response,
    state: &mut State,
    (frame_of, x_of): (&dyn Fn(f32) -> f64, &dyn Fn(f64) -> f32),
    (y_of_db, db_of_y): (&dyn Fn(f32) -> f32, &dyn Fn(f32) -> f32),
) {
    let near = |state: &State, pos: egui::Pos2| state.envelope.iter().position(|(at, db)| (x_of(*at as f64) - pos.x).hypot(y_of_db(*db) - pos.y) < NEAR_PX);
    let add = |state: &mut State, pos: egui::Pos2| {
        let point = (frame_of(pos.x).round() as usize, db_of_y(pos.y));
        let at = state.envelope.partition_point(|(frame, _)| *frame <= point.0);
        state.envelope.insert(at, point);
        at
    };
    let held = resp.id.with("point");
    if resp.drag_started()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        let n = near(state, origin).unwrap_or_else(|| add(state, origin));
        ui.data_mut(|d| d.insert_temp(held, n));
    }
    if let (Some(pos), Some(n)) = (resp.interact_pointer_pos().filter(|_| resp.dragged()), ui.data(|d| d.get_temp::<usize>(held))) {
        let lo = n.checked_sub(1).and_then(|i| state.envelope.get(i)).map_or(0, |p| p.0);
        let hi = state.envelope.get(n + 1).map_or(usize::MAX, |p| p.0);
        if let Some(point) = state.envelope.get_mut(n) {
            *point = ((frame_of(pos.x).round() as usize).clamp(lo, hi), db_of_y(pos.y));
        }
    }
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked())
        && near(state, pos).is_none()
    {
        add(state, pos);
    }
    if resp.secondary_clicked()
        && let Some(n) = resp.interact_pointer_pos().and_then(|pos| near(state, pos))
    {
        state.envelope.remove(n);
    }
}

/// The spectrogram of a texture's worth of columns, made a few at a time.
struct Chunk {
    /// Kept so that the address the cache knows it by cannot pass to other audio.
    _audio: Arc<AudioBuffer>,
    spectrogram: Spectrogram,
    image: egui::ColorImage,
    next: usize,
    texture: Option<egui::TextureHandle>,
}

/// The spectrum over time of `lane`: of channel `what` of `buf`, or of the mean of its channels.
/// Each texture holds [`CHUNK`] columns of `hop` frames, a power of two near a pixel's worth;
/// what is not yet made is made here, `budget` columns at most, and the frame after is asked for.
fn spectrum(ui: &Ui, w: &egui::Painter, lane: Rect, buf: &Arc<AudioBuffer>, what: Option<usize>, (scroll, fpp, width): (f64, f64, f64), budget: &mut usize) {
    let hop = (fpp.max(1.0).ceil() as usize).next_power_of_two().max(16);
    let frames = buf.frames();
    let span = CHUNK * hop;
    let (first, last) = ((scroll as usize) / span, ((scroll + width * fpp) as usize) / span);
    // The palette, from the floor to full scale: the well's own colour up through the trace's,
    // on a square law so that the quiet half of the range stays dark and the loud parts stand out.
    let stops = [t::INSET_DARK(), widgets::mix(t::INSET_DARK(), t::LED(), 0.45), t::LED(), t::METER_HIGH(), t::TEXT()];
    let colour = |db: f32| {
        let at = ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0).powi(2) * (stops.len() - 1) as f32;
        let n = (at as usize).min(stops.len() - 2);
        widgets::mix(stops[n], stops[n + 1], at - n as f32)
    };
    let key_of = |chunk: usize| (Arc::as_ptr(buf) as usize, frames, hop, chunk, what, t::LED().to_array());
    for chunk in first..=last.min(frames / span) {
        let make = || {
            let image = egui::ColorImage::new([CHUNK, SPECTRUM_ROWS], vec![colour(FLOOR_DB); CHUNK * SPECTRUM_ROWS]);
            Arc::new(Mutex::new(Chunk {
                _audio: Arc::clone(buf),
                spectrogram: Spectrogram::new(buf.sample_rate, SPECTRUM_ROWS),
                image,
                next: 0,
                texture: None,
            }))
        };
        let held = widgets::cached(ui.ctx(), "audioedit.spectrum", key_of(chunk), make);
        let mut c = held.lock().unwrap_or_else(PoisonError::into_inner);
        let made = c.next;
        let (mut window, mut column) = (vec![0.0f32; Spectrogram::SIZE], [0.0f32; SPECTRUM_ROWS]);
        while c.next < CHUNK && *budget > 0 {
            let centre = (chunk * CHUNK + c.next) * hop + hop / 2;
            if centre >= frames {
                c.next = CHUNK;
                break;
            }
            let start = centre as i64 - (Spectrogram::SIZE / 2) as i64;
            for (k, s) in window.iter_mut().enumerate() {
                let at = usize::try_from(start + k as i64).ok();
                let sample = |c: &Vec<f32>| at.and_then(|at| c.get(at)).copied().unwrap_or(0.0);
                *s = match what {
                    Some(n) => buf.channels.get(n).map_or(0.0, sample),
                    None => buf.channels.iter().map(sample).sum::<f32>() / buf.channels.len().max(1) as f32,
                };
            }
            c.spectrogram.column(&window, Spectrogram::SIZE / 2, &mut column);
            let x = c.next;
            for (row, db) in column.iter().enumerate() {
                if let Some(pixel) = c.image.pixels.get_mut((SPECTRUM_ROWS - 1 - row) * CHUNK + x) {
                    *pixel = colour(*db);
                }
            }
            c.next += 1;
            *budget -= 1;
        }
        if c.next != made || c.texture.is_none() {
            let image = c.image.clone();
            match &mut c.texture {
                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                None => c.texture = Some(ui.ctx().load_texture("audioedit.spectrum", image, egui::TextureOptions::LINEAR)),
            }
        }
        if c.next < CHUNK {
            ui.ctx().request_repaint();
        }
        let x = |frame: usize| lane.left() + ((frame as f64 - scroll) / fpp) as f32;
        let place = Rect::from_min_max(pos2(x(chunk * span), lane.top()), pos2(x((chunk + 1) * span), lane.bottom()));
        if let Some(texture) = &c.texture {
            w.image(texture.id(), place, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }
    // A few frequencies up the side.
    for hz in [100.0f32, 1000.0, 10000.0] {
        let nyquist = (buf.sample_rate / 2) as f32;
        if hz < nyquist {
            let up = (hz / LOWEST_HZ).ln() / (nyquist / LOWEST_HZ).ln();
            let y = lane.bottom() - up * lane.height();
            let label = if hz >= 1000.0 { format!("{}k", hz / 1000.0) } else { format!("{hz}") };
            w.text(pos2(lane.left() + 3.0, y), Align2::LEFT_CENTER, label, font(9.0), t::TEXT_DIM());
        }
    }
}

/// The batch dialog: a folder's audio files, each edited as ticked and written into another folder.
fn batch_window(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    let Some(shown) = app.session.view.audio_editor.batch.clone() else { return };
    const BATCH: egui::Vec2 = vec2(560.0, 196.0);
    let (mut batch, mut go) = (shown.clone(), false);
    let open = widgets::window(app, ctx, egui::Id::unique("audiobatch"), "Process folder", workspace.center() - BATCH / 2.0, workspace, frame, |app, ui| {
        let (rect, _) = ui.allocate_exact_size(BATCH, Sense::hover());
        let p = ui.painter().clone();
        p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
        let inner = rect.shrink(PAD + 2.0);
        let line_at = |n: f32| Rect::from_min_size(pos2(inner.left(), inner.top() + n * (ROW + 8.0)), vec2(inner.width(), ROW));
        let text = |rect: Rect, caption: &str, value: &str| {
            let at = p.text(rect.left_center(), Align2::LEFT_CENTER, caption, font(12.0), t::TEXT_DIM());
            widgets::label(&p, Rect::from_min_max(pos2(at.right() + 8.0, rect.top()), rect.max), value, 12.0, t::TEXT());
        };
        text(line_at(0.0), "Every audio file of", &batch.folder);
        let into = line_at(1.0);
        text(Rect::from_min_max(into.min, pos2(into.right() - 96.0, into.bottom())), "Written into", &batch.out);
        let choose = Rect::from_min_max(pos2(into.right() - 88.0, into.top()), into.max);
        if widgets::text_button(
            app,
            ui,
            "audiobatch.out",
            choose,
            "Choose…",
            false,
            "Choose the folder the processed files go into: never the folder they come from",
        ) && let Some(path) = app.pick(FileDialog::ExportFolder)
        {
            batch.out = path;
        }
        let mut row = Row { x: inner.left(), top: line_at(2.0).top() };
        for (id, caption, on, hint) in [
            ("trim", "Trim silence", &mut batch.trim, "Drop the silence at both ends of each file"),
            ("mono", "To mono", &mut batch.mono, "Mix each file's channels into one"),
            ("normalize", "Normalise", &mut batch.normalize, "Bring each file's peak to the audio editor's Normalise level"),
        ] {
            if widgets::text_button(app, ui, &format!("audiobatch.{id}"), row.take(96.0), caption, *on, hint) {
                *on = !*on;
            }
        }
        row.x += 8.0;
        let rates: Vec<u32> = std::iter::once(0).chain(RATES).collect();
        let rate = |v: u32| if v == 0 { "Keep the rate".to_string() } else { format!("{v} Hz") };
        if let Some(v) = pick(app, ui, &mut row, "batchRate", "Rate", 112.0, batch.rate, &rates, rate, "The sample rate each file is converted to") {
            batch.rate = v;
        }
        let last = line_at(3.0);
        let go_rect = Rect::from_min_max(pos2(last.right() - 96.0, last.top()), last.max);
        go = widgets::text_button(
            app,
            ui,
            "audiobatch.go",
            go_rect,
            "Process",
            true,
            "Process every file, in the background: the originals are never written over",
        );
        if widgets::text_button(app, ui, "audiobatch.cancel", go_rect.translate(vec2(-104.0, 0.0)), "Cancel", false, "Close without processing anything") {
            app.session.view.audio_editor.batch = None;
        }
    });
    if app.session.view.audio_editor.batch.is_none() {
        return;
    }
    if !open {
        app.session.view.audio_editor.batch = None;
        return;
    }
    if batch != shown {
        app.session.view.audio_editor.batch = Some(batch);
    }
    if go {
        app.exec("audio.batch", json!({"background": true}));
    }
}

/// The batch dialog on `folder`, as the browser's folder menu opens it.
pub(crate) fn process(app: &mut LoopcraftApp, folder: &str) {
    app.session.view.audio_editor.batch = Some(Batch::new(folder));
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use loopcraft_engine::Session;

    use super::*;

    /// The app with a sampler channel playing a one-second stereo sample, "saved" in `dir`.
    fn harness(dir: &std::path::Path) -> (Harness<'static, LoopcraftApp>, usize) {
        let mut session = Session::default();
        session.path = Some(dir.join("song.loopproj").to_str().unwrap().to_string());
        session.view.browser = false;
        session.jobs.sliced = true;
        let wave = |phase: f32| (0..8000).map(|i| (i as f32 * 0.02 + phase).sin() * 0.5).collect();
        session.add_sample("pad.wav", AudioBuffer { sample_rate: 8000, channels: vec![wave(0.0), wave(1.0)] });
        let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).build_eframe(|_| LoopcraftApp::new(session));
        // The sample is in the bank already: nothing is read from disk.
        let added = h.state_mut().exec("channel.add", json!({"kind": "sampler", "name": "Pad", "sample": "pad.wav"})).unwrap();
        (h, added["channel"].as_u64().unwrap() as usize)
    }

    fn rect_of(h: &Harness<'_, LoopcraftApp>, id: &str) -> Rect {
        h.state().widgets.iter().rev().find(|w| w.0 == id).unwrap_or_else(|| panic!("no control '{id}' on screen")).1
    }

    fn press(h: &mut Harness<'_, LoopcraftApp>, at: egui::Pos2, pressed: bool) {
        h.event(egui::Event::PointerMoved(at));
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.run_steps(2);
    }

    fn drag(h: &mut Harness<'_, LoopcraftApp>, from: egui::Pos2, to: egui::Pos2) {
        press(h, from, true);
        h.event(egui::Event::PointerMoved(from.lerp(to, 0.5)));
        h.run_steps(2);
        press(h, to, false);
    }

    fn click(h: &mut Harness<'_, LoopcraftApp>, id: &str) {
        let at = rect_of(h, id).center();
        press(h, at, true);
        press(h, at, false);
        h.run_steps(2);
    }

    fn key(h: &mut Harness<'_, LoopcraftApp>, key: egui::Key, modifiers: egui::Modifiers) {
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.event(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        h.event(egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers });
        h.run_steps(2);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.run_steps(1);
    }

    fn editor<'a>(h: &'a Harness<'_, LoopcraftApp>) -> &'a State {
        &h.state().session.view.audio_editor
    }

    #[test]
    fn the_effect_list_offers_only_the_shown_effects_the_favourites_first() {
        crate::rig::scratch_data();
        let mut s = Session::default();
        s.execute("options.plugins", &json!({"kind": "reverb", "hidden": true})).unwrap();
        s.execute("options.plugins", &json!({"kind": "limiter", "favorite": true})).unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb"})).unwrap();
        let choices = effects(&s.project);
        // A mixer slot stays on offer as it is set, even with its kind hidden.
        assert!(choices.iter().any(|(slot, kind, _)| *slot == Some((1, 0)) && *kind == PluginKind::Reverb), "{choices:?}");
        let kinds: Vec<PluginKind> = choices.into_iter().filter(|(slot, ..)| slot.is_none()).map(|(_, kind, _)| kind).collect();
        assert!(!kinds.contains(&PluginKind::Reverb), "{kinds:?}");
        assert!(kinds.iter().all(|k| !k.is_generator()), "{kinds:?}");
        assert_eq!(kinds.first(), Some(&PluginKind::Limiter), "{kinds:?}");
    }

    #[test]
    fn the_editor_selects_by_dragging_and_its_keys_edit_the_selection_until_applied() {
        let dir = std::env::temp_dir().join(format!("loopcraft-audioedit-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut h, index) = harness(&dir);
        h.state_mut().exec("audio.edit", json!({"channel": index})).unwrap();
        h.run_steps(3);

        // A drag across the middle half of the waveform selects the middle half of the file.
        let wave = rect_of(&h, "audioedit.wave");
        let at = |fraction: f32| pos2(wave.left() + wave.width() * fraction, wave.center().y);
        drag(&mut h, at(0.25), at(0.75));
        let (from, to) = editor(&h).selection.expect("a selection");
        assert!(from.abs_diff(2000) < 40 && to.abs_diff(6000) < 40, "{from}..{to}");
        assert!(h.state().status.is_empty() && rect_of(&h, "audioedit.info").width() > 100.0);

        // The settings are the session's, and a key edits what is selected: in the editor only.
        click(&mut h, "audioedit.zoomIn");
        assert!(editor(&h).zoom > 0.0);
        click(&mut h, "audioedit.fit");
        assert_eq!(editor(&h).zoom, 0.0);
        click(&mut h, "audioedit.op.trim");
        let session = &h.state().session;
        assert_eq!((session.editor_audio().unwrap().frames(), &editor(&h).edits[..]), (to - from, &["Trim".to_string()][..]), "{}", h.state().status);
        assert!(session.project.channels[index].plugin.sample == "pad.wav" && !session.history().0.contains(&"Apply edits"), "nothing written yet");

        // Ctrl+Z over the window steps back in the editor's own edits; its redo key steps on.
        h.event(egui::Event::PointerMoved(at(0.5)));
        h.run_steps(2);
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!((h.state().session.editor_audio().unwrap().frames(), editor(&h).undone.len()), (8000, 1));
        click(&mut h, "audioedit.redo");
        assert_eq!(h.state().session.editor_audio().unwrap().frames(), to - from);

        // Apply: one file, one step of the project's undo.
        click(&mut h, "audioedit.apply");
        let session = &h.state().session;
        let sample = &session.project.channels[index].plugin.sample;
        assert!(sample.ends_with("pad edit 1.wav"), "{sample} ({})", h.state().status);
        assert_eq!((session.history().0.last(), editor(&h).edits.len()), (Some(&"Apply edits"), 0));

        // Trim wants a selection and says so; play auditions from the cursor; the close button closes.
        click(&mut h, "audioedit.op.trim");
        assert!(h.state().status.contains("select") && editor(&h).edits.is_empty());
        click(&mut h, "audioedit.play");
        assert!(h.state().session.with_renderer(|r| r.preview_pos()).is_some());
        click(&mut h, "audioedit.stop");
        assert!(h.state().session.with_renderer(|r| r.preview_pos()).is_none());
        h.state_mut().exec("audio.edit", json!({"open": false}));
        h.run_steps(2);
        assert!(!h.state().widgets.iter().any(|w| w.0 == "audioedit.wave"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shift_c_over_the_editor_or_its_key_sends_the_selection_to_the_playlist() {
        let dir = std::env::temp_dir().join(format!("loopcraft-audioedit-send-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut h, index) = harness(&dir);
        h.state_mut().exec("audio.edit", json!({"channel": index})).unwrap();
        h.run_steps(3);
        let wave = rect_of(&h, "audioedit.wave");
        let at = |fraction: f32| pos2(wave.left() + wave.width() * fraction, wave.center().y);
        drag(&mut h, at(0.25), at(0.75));
        let (from, to) = editor(&h).selection.expect("a selection");
        let sent = |h: &Harness<'_, LoopcraftApp>| {
            h.state().session.project.clips.iter().filter(|c| matches!(c.source, loopcraft_project::ClipSource::Audio { .. })).count()
        };

        // Shift+C is the editor's only while the pointer is over it.
        h.event(egui::Event::PointerMoved(pos2(5.0, 890.0)));
        h.run_steps(2);
        key(&mut h, egui::Key::C, egui::Modifiers::SHIFT);
        assert_eq!(sent(&h), 0);
        h.event(egui::Event::PointerMoved(at(0.5)));
        h.run_steps(2);
        key(&mut h, egui::Key::C, egui::Modifiers::SHIFT);
        let session = &h.state().session;
        let made = &session.project.channels[session.channel];
        assert_eq!((sent(&h), session.sample(&made.plugin.sample).map(|b| b.frames())), (1, Some(to - from)), "{}", h.state().status);
        assert_eq!((session.project.channels[index].plugin.sample.as_str(), session.history().0.last()), ("pad.wav", Some(&"Send to playlist")));

        // The key, with nothing selected: the whole sample.
        press(&mut h, at(0.5), true);
        press(&mut h, at(0.5), false);
        assert_eq!(editor(&h).selection, None);
        click(&mut h, "audioedit.op.playlist");
        let session = &h.state().session;
        let made = &session.project.channels[session.channel];
        assert_eq!((sent(&h), session.sample(&made.plugin.sample).map(|b| b.frames())), (2, Some(8000)), "{}", h.state().status);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// In a text field Ctrl/Cmd+X is the field's, also with the pointer over the editor and its
    /// key coming with the cut (a browser sends both): the field's selected text goes and is
    /// what the system clipboard gets; the editor's selection stays.
    #[test]
    fn a_cut_in_a_text_field_leaves_the_editor_s_selection() {
        use egui::{Event, Key, Modifiers};
        let dir = std::env::temp_dir().join(format!("loopcraft-audioedit-field-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut h, index) = harness(&dir);
        h.state_mut().exec("audio.edit", json!({"channel": index})).unwrap();
        h.run_steps(3);
        let wave = rect_of(&h, "audioedit.wave");
        let at = |fraction: f32| pos2(wave.left() + wave.width() * fraction, wave.center().y);
        drag(&mut h, at(0.25), at(0.75));
        assert!(editor(&h).selection.is_some());
        h.state_mut().ask("Rename pattern", "Verse", "pattern.set", json!({"pattern": 0}));
        h.run_steps(3);
        assert!(h.ctx.text_edit_focused());
        // (Beside the prompt, which opens over the middle of the window.)
        let beside = [0.02, 0.98].map(at).into_iter().find(|p| !rect_of(&h, "prompt.text").expand(200.0).contains(*p)).unwrap_or(at(0.02));
        h.event(Event::PointerMoved(beside));
        h.run_steps(2);
        let cmd = Modifiers::COMMAND;
        let press = Event::Key { key: Key::X, physical_key: Some(Key::X), pressed: true, repeat: false, modifiers: cmd };
        for event in [Event::ModifiersChanged(cmd), press, Event::Cut] {
            h.event(event);
        }
        h.run_steps(1);
        let copied: Vec<String> = h
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|c| if let egui::OutputCommand::CopyText(text) = c { Some(text.clone()) } else { None })
            .collect();
        h.event(Event::Key { key: Key::X, physical_key: Some(Key::X), pressed: false, repeat: false, modifiers: cmd });
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
        assert_eq!(h.state().session.editor_audio().unwrap().frames(), 8000, "the editor's audio is whole");
        assert!(editor(&h).edits.is_empty(), "{:?}", editor(&h).edits);
        assert_eq!(h.state().prompt.as_ref().map(|p| p.text.as_str()), Some(""));
        assert_eq!(copied, ["Verse"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pencil_envelope_markers_spectrum_and_effect_are_at_hand() {
        let dir = std::env::temp_dir().join(format!("loopcraft-audioedit-ui2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut h, index) = harness(&dir);
        h.state_mut().exec("audio.edit", json!({"channel": index})).unwrap();
        h.run_steps(3);
        let wave = rect_of(&h, "audioedit.wave");
        let at = |x: f32, y: f32| pos2(wave.left() + wave.width() * x, wave.top() + wave.height() * y);

        // A click puts the cursor; the Marker key marks it; a right-click in the ruler takes it away.
        press(&mut h, at(0.5, 0.5), true);
        press(&mut h, at(0.5, 0.5), false);
        let cursor = editor(&h).cursor;
        assert!(cursor.abs_diff(4000) < 20 && editor(&h).selection.is_none(), "{cursor}");
        click(&mut h, "audioedit.marker");
        assert_eq!(editor(&h).markers, [cursor]);
        let ruler = rect_of(&h, "audioedit.ruler");
        let flag = pos2(at(0.5, 0.0).x, ruler.center().y);
        h.event(egui::Event::PointerMoved(flag));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: flag, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        }
        h.run_steps(3);
        assert!(editor(&h).markers.is_empty());

        // The envelope: a click adds a point where it is.
        click(&mut h, "audioedit.envelope");
        press(&mut h, at(0.25, 0.5), true);
        press(&mut h, at(0.25, 0.5), false);
        let points = editor(&h).envelope.clone();
        assert!(points.len() == 1 && points[0].0.abs_diff(2000) < 20 && points[0].1 < 0.0, "{points:?}");
        click(&mut h, "audioedit.envelope");

        // The pencil, zoomed in until the samples show: a stroke is one edit of the chain.
        h.state_mut().session.view.audio_editor.zoom = 0.25;
        click(&mut h, "audioedit.pencil");
        let wave = rect_of(&h, "audioedit.wave");
        let lane = wave.top() + wave.height() / 4.0;
        drag(&mut h, pos2(wave.left() + 20.0, lane - 30.0), pos2(wave.left() + 60.0, lane - 30.0));
        assert_eq!(editor(&h).edits, ["draw"], "{}", h.state().status);
        let drawn = h.state().session.editor_audio().unwrap();
        let scroll = editor(&h).scroll as usize;
        assert!(drawn.channels[0][scroll + 10] > 0.1 && drawn.channels[1][scroll + 10] != drawn.channels[0][scroll + 10]);
        click(&mut h, "audioedit.pencil");
        click(&mut h, "audioedit.fit");

        // The spectrum fills in over a few frames, then asks for none.
        click(&mut h, "audioedit.spectrogram");
        h.run_steps(30);
        assert!(editor(&h).spectrogram);

        // The effect key renders in the background; the job puts it in.
        h.state_mut().session.view.audio_editor.selection = Some((0, 2000));
        click(&mut h, "audioedit.op.effect");
        while !h.state().session.jobs().is_empty() {
            h.state_mut().session.poll_jobs();
        }
        assert_eq!(h.state().session.jobs.finished.last().map(|job| job.label.as_str()), Some("Effect: Reverb"), "{}", h.state().status);
        assert_eq!(editor(&h).edits.last().map(String::as_str), Some("Effect: Reverb"));
        h.state_mut().exec("audio.revert", json!({}));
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
        let dir = std::env::temp_dir().join(format!("loopcraft-audioedit-batch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("hits");
        std::fs::create_dir_all(&folder).unwrap();
        let tone = AudioBuffer { sample_rate: 8000, channels: vec![(0..4000).map(|i| (i as f32 * 0.1).sin() * 0.3).collect()] };
        std::fs::write(folder.join("hit.wav"), wav(&tone)).unwrap();
        let (mut h, _) = harness(&dir);
        process(h.state_mut(), folder.to_str().unwrap());
        h.run_steps(3);
        click(&mut h, "audiobatch.mono");
        assert!(editor(&h).batch.as_ref().is_some_and(|b| b.mono));
        click(&mut h, "audiobatch.go");
        while !h.state().session.jobs().is_empty() {
            h.state_mut().session.poll_jobs();
        }
        assert!(editor(&h).batch.is_none() && dir.join("hits processed").join("hit.wav").is_file(), "{}", h.state().status);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
