//! Plugin editor windows. One generic editor serves every instrument and effect: it lays out a
//! knob (or a stepped selector) per entry of the plugin's parameter table. A plugin that plays a
//! file adds a display of it to click on: the sampler its waveform with the play and loop regions,
//! the slicer its waveform with the cuts, the SoundFont player the preset it plays. The parametric
//! equalizer adds its response curve with a handle per band, the spectrum analyser what it measures,
//! the loudness meter and the tuner what they read. A plugin with more parameters than fit one
//! window names pages ([`PluginKind::pages`]): a row of tabs then picks which of them the knobs show,
//! and the sampler draws its envelopes beside the knobs that shape them. The Drum Pads show their
//! pads and the knobs of one pad at a time ([`crate::pads`]).
//! An instrument's window ends in a strip that opens on its channel's note settings (polyphony, cut
//! groups, arpeggiator, echoes, timing, tuning and levels), laid out from their table the same way.

use std::sync::Arc;

use egui::{Align2, Key, Modifiers, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use loopcraft_dsp::{AudioBuffer, gain_to_db};
use loopcraft_project::{
    ChannelSettings, Hosted, ParamDesc, Plugin, PluginKind, Project, analyser, envelope_controller, loudness, parametric_eq as peq, sampler, soundfont, tuner,
};
use serde_json::{Value, json};

use crate::theme::{self as t, font, line};
use crate::{FileDialog, LoopcraftApp, PluginTarget, mixer, pads, widgets};
use loopcraft_engine::userpresets;

const CELL: egui::Vec2 = vec2(74.0, 76.0);
const COLUMNS: usize = 6;
const PRESET_ROW: f32 = 28.0;
/// The row of tabs of a plugin with pages.
const TAB_ROW: f32 = 26.0;
/// The bar that opens and closes a channel's settings.
const STRIP_ROW: f32 = 28.0;
const WAVE_H: f32 = 66.0;
const EQ_H: f32 = 150.0;
/// The equalizer display's axes: 20 Hz–20 kHz on a logarithmic scale, ±18 dB.
const EQ_HZ: (f32, f32) = (20.0, 20000.0);
const EQ_DB: f32 = 18.0;
/// The sample rate the curve is drawn for: across the audible band it looks alike at any real one.
const EQ_RATE: f32 = 48000.0;

/// Where a window's plugin is in the project as it is now: a channel by its row, an effect by its
/// mixer track and slot. The commands and the controls' automation ids go by this.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Place {
    Channel(usize),
    Effect(usize, usize),
}

/// The plugin an open window showed in the project `then`, in the project as it is `now`; `None`
/// when it is gone or the plugin there is of another kind, and the window closes. A channel is
/// known by its id. An effect is the one in its slot if that is unchanged, else the one that has
/// turned up as it was in a slot that did not hold it (it was moved, or its mixer track was),
/// else the one in its slot, edited, as long as the track's effects are of the kinds they were.
/// A window on a plugin the project did not have `then` was opened on it since (an instrument or
/// an effect just added): it stays.
/// shortcut: two tracks with the same effects at the same settings cannot be told apart when
/// one of them is moved; give mixer tracks ids if a window is ever seen on the wrong one.
fn follow(then: &Project, now: &Project, target: PluginTarget) -> Option<PluginTarget> {
    fn slots(project: &Project, insert: usize) -> &[loopcraft_project::EffectSlot] {
        project.mixer.get(insert).map_or(&[], |track| &track.effects)
    }
    let (i, s) = match target {
        PluginTarget::Channel(id) => {
            let kind = |project: &Project| project.channels.iter().find(|c| c.id == id).map(|c| c.plugin.kind);
            return match (kind(then), kind(now)) {
                (None, Some(_)) => Some(target),
                (was, is) => was.filter(|was| is == Some(*was)).map(|_| target),
            };
        }
        PluginTarget::Effect(i, s) => (i, s),
    };
    let Some(was) = slots(then, i).get(s) else { return slots(now, i).get(s).map(|_| target) };
    if slots(now, i).get(s) == Some(was) {
        return Some(target);
    }
    let places = (0..now.mixer.len()).flat_map(|i| (0..slots(now, i).len()).map(move |s| (i, s)));
    let mut moved = places.filter(|&(i, s)| slots(now, i).get(s) == Some(was) && slots(then, i).get(s) != Some(was));
    let kinds = |project: &Project| slots(project, i).iter().map(|fx| fx.plugin.kind).collect::<Vec<_>>();
    match (moved.next(), moved.next()) {
        (Some((i, s)), None) => Some(PluginTarget::Effect(i, s)),
        (None, _) if then.mixer.len() == now.mixer.len() && kinds(then) == kinds(now) => Some(target),
        _ => None,
    }
}

pub fn show_windows(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    let project = app.session.project.clone();
    // The project changed, by whatever path: every window follows its plugin or closes with it.
    // One that follows an effect to another slot stays where it stood.
    let mut stood = Vec::new();
    if let Some(then) = app.plugins_held.changed(&project) {
        app.plugin_windows.retain_mut(|window| {
            let Some(now) = follow(&then, &project, *window) else { return false };
            if let Some(rect) = ctx.memory(|m| m.area_rect(window_id(*window))).filter(|_| now != *window) {
                stood.push((now, rect.min));
            }
            *window = now;
            true
        });
    }
    for (n, target) in app.plugin_windows.clone().into_iter().enumerate() {
        let shown = match target {
            PluginTarget::Channel(id) => project
                .channels
                .iter()
                .enumerate()
                .find(|(_, c)| c.id == id)
                .map(|(i, c)| (Place::Channel(i), &c.plugin, format!("{} ({})", c.name, c.plugin.kind.label()))),
            PluginTarget::Effect(i, s) => project
                .mixer
                .get(i)
                .and_then(|ins| ins.effects.get(s))
                .map(|fx| (Place::Effect(i, s), &fx.plugin, format!("{} ({})", fx.plugin.kind.label(), mixer::insert_name(&app.session, i)))),
        };
        let Some((place, plugin, title)) = shown else {
            app.plugin_windows.retain(|w| *w != target);
            continue;
        };
        let mut open = true;
        app.focus.window(window_id(target));
        let mut window = egui::Window::new(title)
            .id(window_id(target))
            .open(&mut open)
            .default_pos(workspace.center() - vec2(220.0, 150.0) + vec2(24.0, 24.0) * n as f32)
            .constrain_to(workspace)
            .collapsible(false)
            .resizable(false)
            .frame(frame);
        if let Some((_, at)) = stood.iter().find(|(moved, _)| *moved == target) {
            window = window.current_pos(*at);
        }
        window.show(ctx, |ui| editor(app, ui, &project, place, plugin));
        if !open || app.escaped(ctx, window_id(target)) {
            app.plugin_windows.retain(|w| *w != target);
        }
    }
}

/// The egui id of a plugin's editor window.
pub(crate) fn window_id(target: PluginTarget) -> egui::Id {
    egui::Id::unique(("plugin", format!("{target:?}")))
}

/// The command that sets a parameter of `target`, without the `param`/`value` fields.
fn param_command(target: Place) -> (&'static str, Value) {
    match target {
        Place::Channel(i) => ("channel.param", json!({"channel": i})),
        Place::Effect(i, s) => ("mixer.effect", json!({"insert": i, "slot": s})),
    }
}

/// What an automation clip of the parameter `id` of the installed plugin in `target` drives.
fn plugin_param_target(project: &Project, target: Place, id: u32) -> Value {
    match target {
        Place::Channel(i) => json!({"type": "channel-plugin-param", "channel": project.channels.get(i).map(|c| c.id), "id": id}),
        Place::Effect(i, s) => json!({"type": "effect-plugin-param", "insert": i, "slot": s, "id": id}),
    }
}

/// What an automation clip of parameter `param` (its index) of `target` drives.
fn automation_target(project: &Project, target: Place, param: usize) -> Value {
    match target {
        Place::Channel(i) => json!({"type": "channel-param", "channel": project.channels.get(i).map(|c| c.id), "param": param}),
        Place::Effect(i, s) => json!({"type": "effect-param", "insert": i, "slot": s, "param": param}),
    }
}

/// Sets one parameter of `target` through its command; `id` names the control, so a drag on it
/// is one undo step.
fn set_param(app: &mut LoopcraftApp, target: Place, id: &str, param: &str, value: f32) {
    let (command, mut params) = param_command(target);
    params["param"] = json!(param);
    params["value"] = json!(value);
    params["drag"] = json!(app.drag_key(id));
    app.exec(command, params);
}

/// Column and row of each of `count` knobs: rows as long as `shape` says, and where it says
/// nothing (or no more), rows of `columns`.
fn grid(shape: &[usize], columns: usize, count: usize) -> Vec<(usize, usize)> {
    let mut lengths = shape.iter().copied().chain(std::iter::repeat(columns));
    let mut cells = Vec::with_capacity(count);
    for row in 0.. {
        let Some(length) = lengths.next().filter(|_| cells.len() < count) else { break };
        cells.extend((0..length.max(1).min(count - cells.len())).map(|column| (column, row)));
    }
    cells
}

fn editor(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, target: Place, plugin: &Plugin) {
    if let Some(hosted) = plugin.hosted.as_deref() {
        return installed(app, ui, target, hosted);
    }
    let params = plugin.kind.params();
    let (filed, eq, measured) = (plugin.kind.takes_file(), plugin.kind == PluginKind::ParametricEq, plugin.kind == PluginKind::Analyser);
    let tag = format!("plugin.{target:?}");
    // The page in sight, of a plugin that has pages: which one is the window's own business.
    let (pages, turned) = (plugin.kind.pages(), egui::Id::unique((&tag, "page")));
    let page = ui.data(|d| d.get_temp::<usize>(turned)).unwrap_or(0).min(pages.len().saturating_sub(1));
    // A kit shows one pad's knobs, the pad that was last touched, and its own.
    let kit = plugin.kind == PluginKind::DrumPads;
    let shown: Vec<usize> = match pages.get(page) {
        _ if kit => pads::shown(pads::selected(ui, &tag)),
        Some((_, on)) => on.to_vec(),
        None => (0..params.len()).collect(),
    };
    let tabs = if pages.is_empty() { 0.0 } else { TAB_ROW };
    // The equalizer's table is a row per property, so each column of knobs is a band.
    let cells = grid(if kit { pads::ROWS } else { plugin.kind.rows() }, if eq { peq::BANDS } else { COLUMNS }, shown.len());
    let (columns, rows) = cells.iter().fold((0, 0), |(columns, rows), (column, row)| (columns.max(column + 1), rows.max(row + 1)));
    // A page stands in the window its plugin's widest page makes.
    let columns = if pages.is_empty() { columns } else { COLUMNS };
    let metered = matches!(plugin.kind, PluginKind::Loudness | PluginKind::Tuner);
    // A controller (Peak or Envelope), where it is, and what it drives.
    let link = match target {
        Place::Effect(insert, slot) if plugin.kind.controller().is_some() => {
            Some(((insert, slot), project.mixer.get(insert).and_then(|m| m.effects.get(slot)?.link.as_ref())))
        }
        _ => None,
    };
    // What sits between the preset row and the knobs.
    let display = if filed || metered {
        WAVE_H + 6.0
    } else if eq || measured {
        EQ_H + 6.0
    } else if link.is_some() {
        PRESET_ROW
    } else if kit {
        pads::HEIGHT + 6.0
    } else {
        0.0
    };
    // An instrument's window ends in its channel's settings: a bar, and under it, when open, their knobs.
    let channel = match target {
        Place::Channel(i) => project.channels.get(i).map(|ch| (i, &ch.settings)),
        Place::Effect(..) => None,
    };
    let open = channel.is_some() && app.session.view.channel_settings;
    let settings = ChannelSettings::FIELDS;
    let strip = match channel {
        Some(_) if open => STRIP_ROW + CELL.y * settings.len().div_ceil(COLUMNS) as f32,
        Some(_) => STRIP_ROW,
        None => 0.0,
    };
    let width = CELL.x * if open { columns.max(COLUMNS) } else { columns.max(4) } as f32 + 12.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, CELL.y * rows as f32 + PRESET_ROW + display + tabs + strip + 12.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let mut top = rect.top() + 6.0;

    // Preset row: a menu of the factory presets for this kind of plugin, then the user's own
    // (each a submenu: load, rename, delete), then the entry that saves the settings as one.
    let (kind, menu) = (plugin.kind, format!("{tag}.presets.menu"));
    let presets: Vec<&'static str> = loopcraft_engine::presets::of(kind).map(|pr| pr.name).collect();
    // Listed when they change, not every frame.
    let own = widgets::cached(ui.ctx(), "plugin.presets", (kind, userpresets::revision()), || Arc::new(userpresets::of(kind)));
    let button = Rect::from_min_size(pos2(rect.left() + 6.0, top), vec2(rect.width() - 12.0, PRESET_ROW - 6.0));
    let resp = widgets::hit(app, ui, &format!("{tag}.presets"), button, Sense::click(), "Presets: click to choose one, or to save these settings as your own");
    widgets::button_face(&p, button, &resp, t::BUTTON(), false);
    p.text(button.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, "PRESETS", t::display(10.5), t::TEXT_DIM());
    let count = format!("{} to choose from", presets.len() + own.len());
    p.text(button.right_center() - vec2(24.0, 0.0), Align2::RIGHT_CENTER, count, font(10.5), t::TEXT());
    widgets::caret(&p, button.right_center() - vec2(12.0, 0.0), t::TEXT());
    // What was picked: a preset to load, or one of the user's to rename or delete, or to save one.
    let (mut chosen, mut renamed, mut deleted, mut save) = (None, None, None, false);
    egui::Popup::menu(&resp).show(|ui| {
        for name in &presets {
            if widgets::menu_item(app, ui, &menu, &widgets::menu_id(name), name, true) {
                chosen = Some(*name);
            }
        }
        if !presets.is_empty() {
            ui.separator();
        }
        for (n, name) in own.iter().enumerate() {
            let item = format!("own{n}");
            let entry = widgets::sub_menu(ui, name.as_str(), |ui| {
                if widgets::menu_item(app, ui, &menu, &format!("{item}.load"), "Load", true) {
                    chosen = Some(name.as_str());
                }
                if widgets::menu_item(app, ui, &menu, &format!("{item}.rename"), "Rename…", true) {
                    renamed = Some(name.as_str());
                }
                if widgets::menu_item(app, ui, &menu, &format!("{item}.delete"), "Delete", true) {
                    deleted = Some(name.as_str());
                }
            });
            widgets::submenu(app, ui, &format!("{menu}.{item}"), name, &entry);
        }
        if !own.is_empty() {
            ui.separator();
        }
        save = widgets::menu_item(app, ui, &menu, "save", "Save preset…", true);
    });
    let (_, here) = param_command(target);
    if let Some(name) = chosen {
        let mut params = here.clone();
        params["name"] = json!(name);
        app.exec("preset.apply", params);
    }
    if let Some(name) = renamed {
        app.ask("Rename preset", name, "preset.rename", json!({"kind": kind.id(), "from": name}));
    }
    if let Some(name) = deleted {
        app.exec("preset.delete", json!({"kind": kind.id(), "name": name}));
    }
    if save {
        app.ask("Save preset", "", "preset.save", here);
    }
    top += PRESET_ROW;

    if filed {
        let wave = Rect::from_min_size(pos2(rect.left() + 6.0, top), vec2(rect.width() - 12.0, WAVE_H));
        // A host without a file picker (the web app) has no files to give an effect.
        let pickable = app.picker.is_some();
        let (what, a, tip) = match plugin.kind {
            PluginKind::SoundFont => ("SoundFont", "a SoundFont", "SoundFont: click to load an .sf2 file"),
            PluginKind::Convolution if pickable => (
                "Impulse response",
                "an impulse response",
                "Impulse response: click to load an audio file, or drop one from the browser; right-click to go back to the synthesised space",
            ),
            PluginKind::Convolution => (
                "Impulse response",
                "an impulse response",
                "Impulse response: loading one from a file is in the desktop app; right-click to go back to the synthesised space",
            ),
            _ => ("Sample", "a sample", "Sample: click to load an audio file"),
        };
        // Keep the file name clickable above a loaded SoundFont's preset selector.
        let loaded = match plugin.kind {
            PluginKind::SoundFont => app.session.soundfont(&plugin.sample).filter(|sf| !sf.presets.is_empty()).cloned(),
            _ => None,
        };
        let load = if loaded.is_some() { wave.with_max_y(wave.top() + 24.0) } else { wave };
        let resp = widgets::hit(app, ui, &format!("{tag}.sample"), load, Sense::click(), tip);
        widgets::lcd(&p, wave, "", 10.0, t::TEXT(), Align2::LEFT_TOP);
        // An audio file from the browser, let go over an effect's display, becomes its file.
        if let Place::Effect(insert, slot) = target
            && app.drag.is_some()
            && ui.rect_contains_pointer(wave)
            && app.offer_drop(|payload| payload.on_effect(plugin.kind, insert, slot))
        {
            p.rect_stroke(wave, 3.0, egui::Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
        }
        let inner = wave.shrink(3.0);
        let shown = if plugin.kind == PluginKind::SoundFont {
            loaded.map(|sf| {
                let selector = inner.with_min_y(load.bottom());
                soundfont_picker(app, ui, selector, &format!("{tag}.instrument"), target, plugin, &sf);
            })
        } else {
            // A response the reverb cannot play is not drawn as if it played: the hint says so.
            let playable = |buf: &&std::sync::Arc<AudioBuffer>| plugin.kind != PluginKind::Convolution || loopcraft_audio::unplayable_impulse(buf).is_none();
            app.session.sample(&plugin.sample).filter(playable).map(|buf| {
                waveform(&p, inner, buf);
                match plugin.kind {
                    PluginKind::Sampler => sample_regions(&p, inner, plugin, buf.frames() as f32 / buf.sample_rate.max(1) as f32),
                    PluginKind::Convolution => {}
                    _ => slice_marks(&p, inner, &app.session.slice_frames(plugin), buf.frames()),
                }
            })
        };
        if shown.is_none() {
            let hint = match (plugin.sample.is_empty(), target) {
                (true, Place::Effect(..)) if pickable => format!("Synthesised space — click to load {a}"),
                (true, Place::Effect(..)) => format!("Synthesised space — {a} loads from a file in the desktop app"),
                (true, _) => format!("Click to load {a}"),
                (false, Place::Effect(..)) if app.session.sample(&plugin.sample).is_some() => {
                    format!("{what} cannot be played — the synthesised space plays")
                }
                (false, Place::Effect(..)) => format!("{what} not found — the synthesised space plays"),
                (false, _) => format!("{what} not found — click to replace"),
            };
            p.text(wave.center(), Align2::CENTER_CENTER, hint, font(11.0), t::TEXT_DIM());
        }
        let file = std::path::Path::new(&plugin.sample).file_name().and_then(|f| f.to_str()).unwrap_or("");
        p.text(wave.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, file, font(10.0), t::ACCENT());
        // An effect's file goes back to none with a right-click.
        let picked = if resp.secondary_clicked() && matches!(target, Place::Effect(..)) {
            Some(String::new())
        } else if resp.clicked() {
            app.pick(FileDialog::ImportAudio)
        } else {
            None
        };
        if let Some(path) = picked {
            let _ = match target {
                Place::Channel(i) => app.exec("channel.sample", json!({"channel": i, "path": path})),
                Place::Effect(insert, slot) => app.exec("mixer.effect", json!({"insert": insert, "slot": slot, "sample": path})),
            };
        }
        // The sampler's region, and its loop while it loops, are dragged by their handles.
        if let (PluginKind::Sampler, Some(())) = (plugin.kind, shown) {
            let looped = plugin.get(sampler::LOOP) > 0.0;
            wave_handles(app, ui, &format!("{tag}.wave"), inner, target, plugin, &SAMPLER_HANDLES[..if looped { 4 } else { 2 }]);
        }
        // A sampler's sample opens in the audio editor.
        let edit = Rect::from_min_size(wave.right_top() + vec2(-46.0, 4.0), vec2(42.0, 18.0));
        if let (PluginKind::Sampler, Place::Channel(i), Some(())) = (plugin.kind, target, shown)
            && widgets::text_button(
                app,
                ui,
                &format!("{tag}.edit"),
                edit,
                "Edit",
                false,
                "Open the sample in the audio editor: trim, fade, reverse, normalise…",
            )
        {
            app.exec("audio.edit", json!({"channel": i}));
        }
    }
    let plot = Rect::from_min_size(pos2(rect.left() + 6.0, top), vec2(rect.width() - 12.0, EQ_H));
    if kit && let Place::Channel(i) = target {
        pads::section(app, ui, Rect::from_min_size(plot.min, vec2(plot.width(), pads::HEIGHT)), i, plugin, &tag);
    }
    if eq {
        equalizer(app, ui, plot, target, &tag, plugin);
    }
    if measured && let Place::Effect(insert, slot) = target {
        spectrum(app, ui, plot, (insert, slot), plugin);
    }
    if metered && let Place::Effect(insert, slot) = target {
        readings(app, ui, Rect::from_min_size(plot.min, vec2(plot.width(), WAVE_H)), (insert, slot), plugin);
    }
    if let Some(((insert, slot), driven)) = link {
        // Like linking a hardware controller, the other way round: it waits, and takes the next knob that moves.
        let row = Rect::from_min_size(plot.min, vec2(plot.width(), PRESET_ROW - 6.0));
        let waiting = app.session.controllers.linking == Some((insert, slot));
        let hint = "Link to…: click, then move a knob or fader. Right-click unlinks";
        let resp = widgets::hit(app, ui, &format!("{tag}.link"), row, Sense::click(), hint);
        widgets::button_face(&p, row, &resp, t::BUTTON(), false);
        p.text(row.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, "LINK TO…", t::display(10.5), t::TEXT_DIM());
        let (what, color) = match driven {
            _ if waiting => ("Move a knob or fader".to_string(), t::ACCENT()),
            Some(driven) => (loopcraft_engine::controllers::target_name(&app.session, driven), t::TEXT()),
            None => ("Nothing yet".to_string(), t::TEXT_DIM()),
        };
        p.with_clip_rect(row).text(row.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, what, font(10.5), color);
        if resp.clicked() {
            app.exec("mixer.linkEffect", json!({"insert": insert, "slot": slot, "learn": !waiting}));
        } else if resp.secondary_clicked() {
            app.exec("mixer.linkEffect", json!({"insert": insert, "slot": slot, "clear": true}));
        }
    }
    top += display;

    let span = (rect.width() - 12.0) / pages.len().max(1) as f32;
    for (n, (name, _)) in pages.iter().enumerate() {
        let tab = Rect::from_min_size(pos2(rect.left() + 6.0 + span * n as f32, top), vec2(span - 2.0, TAB_ROW - 6.0));
        let id = format!("{tag}.page.{}", name.to_lowercase());
        if widgets::text_button(app, ui, &id, tab, name, n == page, &format!("{name}: show these settings")) {
            ui.data_mut(|d| d.insert_temp(turned, n));
        }
    }
    top += tabs;

    let cell_at = |column: usize, row: usize| Rect::from_min_size(pos2(rect.left() + 6.0 + CELL.x * column as f32, top + CELL.y * row as f32), CELL);
    // The page in sight is a group to a screen reader, named as its tab is, its knobs within it.
    let knobs = Rect::from_min_size(pos2(rect.left() + 6.0, top), vec2(rect.width() - 12.0, CELL.y * rows as f32));
    let mut paged = pages.get(page).map(|(name, _)| widgets::group(app, ui, egui::Id::unique((&tag, "page", page)), knobs, || (*name).to_string()));
    let knob_ui = match paged.as_mut() {
        Some(page_ui) => page_ui,
        None => &mut *ui,
    };
    for (i, (column, row)) in shown.iter().copied().zip(cells.iter().copied()) {
        let Some(listed) = params.get(i) else { continue };
        let (id, d) = if kit { pads::knob(&tag, i, listed) } else { (format!("{tag}.{}", listed.id), *listed) };
        // An Envelope Controller's channel is picked from the rack by name, not turned to.
        let picked = if plugin.kind == PluginKind::EnvelopeController && i == envelope_controller::CHANNEL {
            channel_picker(app, knob_ui, cell_at(column, row), &id, &d, project, plugin.get(i), automation_target(project, target, i))
        } else {
            control(app, knob_ui, cell_at(column, row), &id, &d, plugin.get(i), false, Some(automation_target(project, target, i)))
        };
        if let Some(v) = picked {
            set_param(app, target, &id, listed.id, v);
        }
    }
    // An envelope the page's knobs shape is drawn in what they leave of their last row.
    if let (Some((name, _)), Some((column, row))) = (pages.get(page), cells.last().copied())
        && let Some(stages) = envelope_of(plugin, name)
        && column + 1 < COLUMNS
    {
        let room = Rect::from_min_max(cell_at(column + 1, row).min + vec2(4.0, 6.0), pos2(rect.right() - 10.0, top + CELL.y * (row + 1) as f32 - 8.0));
        envelope_curve(&p, room, stages);
    }

    let Some((index, channel)) = channel else { return };
    top += CELL.y * rows as f32;
    let bar = Rect::from_min_size(pos2(rect.left() + 6.0, top + 4.0), vec2(rect.width() - 12.0, STRIP_ROW - 6.0));
    let hint = "Channel settings: polyphony, cut groups, arpeggiator, echoes, timing, tuning and levels. Click to show or hide";
    let resp = widgets::hit(app, ui, &format!("{tag}.channel"), bar, Sense::click(), hint);
    widgets::button_face(&p, bar, &resp, t::BUTTON(), false);
    p.text(bar.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, "CHANNEL", t::display(10.5), t::TEXT_DIM());
    // What the bar says while closed: the layer, if the channel is one, else what is in there.
    let layered: Vec<&str> = channel.layer.iter().filter_map(|id| project.channels.iter().find(|c| c.id == *id)).map(|c| c.name.as_str()).collect();
    let summary = match (layered.is_empty(), open) {
        (false, _) => format!("Layer: {}", layered.join(", ")),
        (true, true) => "Hide".to_string(),
        (true, false) => "Polyphony, cut, arpeggio, echo, time, tuning".to_string(),
    };
    p.with_clip_rect(bar).text(bar.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, summary, font(10.5), t::TEXT());
    if resp.clicked() {
        app.exec("view.channelSettings", json!({}));
    }
    if !open {
        return;
    }
    top += STRIP_ROW;
    for (n, field) in settings.iter().enumerate() {
        let cell = Rect::from_min_size(pos2(rect.left() + 6.0 + CELL.x * (n % COLUMNS) as f32, top + CELL.y * (n / COLUMNS) as f32), CELL);
        let id = format!("{tag}.channel.{}", field.desc.id);
        if let Some(v) = control(app, ui, cell, &id, &field.desc, (field.get)(channel), field.whole, None) {
            app.exec("channel.settings", json!({"channel": index, field.desc.id: v, "drag": app.drag_key(&id)}));
        }
    }
}

/// The SoundFont preset list while it is open: what is typed in its search field, the row (of
/// those the search leaves) the arrow keys are on and the rows laid out last frame.
#[derive(Clone, Default)]
struct PresetSearch {
    query: String,
    at: usize,
    /// How far the rows were scrolled last frame and how tall their view was.
    top: f32,
    view: f32,
    /// Each laid-out row's widget and its place among the matches.
    rows: Vec<(egui::Id, usize)>,
    /// The preset whose row was drawn highlighted last frame: the only one Enter chooses.
    shown: Option<usize>,
}

/// A SoundFont's own instruments, in the same order as the preset knob: a selector that shows
/// the preset playing and drops down the presets the player reaches, each as `bank:program name`,
/// under a search field that has the keyboard. Typing narrows the list as `soundfont.presets`
/// does; Up, Down, Home, End, Page Up and Page Down walk it; Enter or a click chooses (one undo
/// step); Esc closes it and gives the selector the keyboard back. A row given the keyboard (Tab)
/// is the highlighted row: every key walks the whole list from it, scrolls the row reached into
/// sight and gives it the keyboard, and Enter chooses it. Registers `<id>`, `<id>.search` and
/// `<id>.<index>` for every match, so a click by id scrolls a row out of sight into it.
fn soundfont_picker(app: &mut LoopcraftApp, ui: &mut Ui, rect: Rect, id: &str, target: Place, plugin: &Plugin, sf: &loopcraft_dsp::SoundFont) {
    let Some(d) = plugin.kind.params().get(soundfont::PRESET) else { return };
    let count = sf.presets.len();
    let knob = plugin.get(soundfont::PRESET);
    // The preset the player plays: the knob held to the font's last preset, as playback holds it.
    let current = (knob.round() as usize).min(count.saturating_sub(1));
    let Some(preset) = sf.preset(current) else { return };
    let value = format!("{} / {count}  {} ({}:{})", current + 1, preset.name, preset.bank, preset.program);
    let resp = widgets::hit(app, ui, id, rect, Sense::click(), "SoundFont preset: search the instruments by name or bank:program and choose one");
    widgets::button_face(ui.painter(), rect, &resp, t::BUTTON(), false);
    widgets::label(ui.painter(), rect.shrink2(vec2(18.0, 0.0)), &format!("SoundFont preset  {value}"), t::BODY, t::TEXT());
    widgets::caret(ui.painter(), rect.right_center() - vec2(10.0, 0.0), t::TEXT());
    let limit = d.max as usize + 1;
    let (kept, field) = (egui::Id::unique((id, "kept")), egui::Id::unique((id, "search")));
    let opening = resp.clicked();
    let mut picked = None;
    // A click in the search field (to move the caret or select) keeps the list open.
    let popup = egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let menu = popup.show(|ui| {
        ui.set_min_width(260.0);
        let mut st: PresetSearch = if opening { PresetSearch::default() } else { ui.data(|d| d.get_temp(kept)).unwrap_or_default() };
        // Use up Escape here before the player window checks it too.
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            ui.close();
            resp.request_focus();
            return;
        }
        // The list owns its highlighted row, the keyboard on its rows and what is scrolled into
        // sight: a row given the keyboard (Tab, a screen reader) is the highlighted row, and the
        // keys the list walks with are taken here while the field, a row (or nothing) has the
        // keyboard, so the popup never moves it only through the rows laid out. Another control
        // keeps its own keys. The key that opened the list is not one of them.
        let focused = ui.memory(|m| m.focused());
        let on_row = focused.and_then(|f| st.rows.iter().find(|(row, _)| *row == f)).map(|(_, k)| *k);
        let row_gained = on_row.is_some_and(|k| k != st.at);
        if let Some(k) = on_row {
            st.at = k;
        }
        let keys = [Key::ArrowDown, Key::ArrowUp, Key::Home, Key::End, Key::PageDown, Key::PageUp, Key::Enter];
        let taken: &[Key] = if focused.is_none_or(|f| f == field) || on_row.is_some() { &keys[..] } else { &[] };
        let key = ui.input_mut(|i| taken.iter().copied().find(|key| i.consume_key(Modifiers::NONE, *key)));
        let key = key.filter(|_| !opening);
        // Walked from a row, the keyboard goes along to the row reached.
        let from_row = on_row.is_some() && key.is_some();
        if from_row {
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        let edit = egui::TextEdit::singleline(&mut st.query).id(field).hint_text("Search presets…").font(font(13.0)).desired_width(250.0);
        let edit = ui.add(edit);
        app.register_in(ui, &format!("{id}.search"), edit.rect);
        if opening {
            edit.request_focus();
        }
        if count > limit {
            ui.label(format!("The player can select the first {limit} presets"));
        }
        let found = loopcraft_engine::sfpresets::matching(sf, &st.query);
        if opening {
            st.at = found.iter().position(|(n, _)| *n == current).unwrap_or(0);
        } else if edit.changed() {
            st.at = 0;
        }
        let last = found.len().saturating_sub(1);
        const PAGE: usize = 12;
        st.at = match key {
            Some(Key::ArrowDown) => st.at + 1,
            Some(Key::ArrowUp) => st.at.saturating_sub(1),
            Some(Key::Home) => 0,
            Some(Key::End) => last,
            Some(Key::PageDown) => st.at + PAGE,
            Some(Key::PageUp) => st.at.saturating_sub(PAGE),
            _ => st.at,
        }
        .min(last);
        // The row the keys, a new search or the keyboard landing on a row put the list on is
        // brought into sight.
        let walked = matches!(key, Some(k) if k != Key::Enter) || opening || edit.changed() || row_gained;
        // Enter chooses the row drawn highlighted. A highlight the wheel has just moved onto a row
        // not drawn yet chooses nothing: that row is shown first.
        if key == Some(Key::Enter) {
            picked = found.get(st.at).map(|(n, _)| *n).filter(|n| st.shown == Some(*n));
        }
        if found.is_empty() {
            ui.label(egui::RichText::new("No preset matches").font(font(12.0)).color(t::TEXT_DIM()));
        }
        const ROWS_H: f32 = 320.0;
        let mut area = egui::ScrollArea::vertical().id_salt((id, "rows")).max_height(ROWS_H);
        // Only the rows in view are built, so a row is found by its place.
        let stride = widgets::MENU_ROW_H + ui.spacing().item_spacing.y;
        if walked {
            // Just opened, the rows have what room the window leaves them, which may be less than their most.
            let view = if st.view > 0.0 { st.view } else { ui.available_height().clamp(widgets::MENU_ROW_H, ROWS_H) };
            let (row_top, row_bottom) = (st.at as f32 * stride, st.at as f32 * stride + widgets::MENU_ROW_H);
            let top = if row_top < st.top {
                row_top
            } else if row_bottom > st.top + view {
                row_bottom - view
            } else {
                st.top
            };
            area = area.vertical_scroll_offset(top.max(0.0));
        }
        let (mut active, mut shown) = (None, None);
        let mut laid = Vec::new();
        let rows = area.show_rows(ui, widgets::MENU_ROW_H, found.len(), |ui, range| {
            // The rows out of sight are registered where they would be, so a click by id on one
            // scrolls it into sight first, as the scrolling menus do.
            let first = ui.max_rect().top() - range.start as f32 * stride;
            for (k, (n, _)) in found.iter().enumerate().filter(|(k, _)| !range.contains(k)) {
                let rect = Rect::from_min_size(pos2(ui.max_rect().left(), first + k as f32 * stride), vec2(ui.max_rect().width(), widgets::MENU_ROW_H));
                app.register_in(ui, &format!("{id}.{n}"), rect);
            }
            for k in range {
                let Some(&(n, preset)) = found.get(k) else { continue };
                let label = format!("{}  {}", loopcraft_engine::sfpresets::number(preset), preset.name);
                let row =
                    ui.push_id(n, |ui| widgets::menu_row(ui, widgets::MenuRow::new(label).mark(widgets::Mark::Radio(n == current)), Sense::click())).inner;
                app.register_in(ui, &format!("{id}.{n}"), row.rect);
                widgets::access(app, ui, row.id, |node| {
                    node.set_role(egui::accesskit::Role::MenuItemRadio);
                    node.set_toggled((n == current).into());
                    node.set_selected(k == st.at);
                });
                if k == st.at {
                    ui.painter().rect_stroke(row.rect, 3.0, Stroke::new(1.0, t::ACCENT()), egui::StrokeKind::Inside);
                    (active, shown) = (Some(row.id), Some(n));
                    if from_row {
                        row.request_focus();
                    }
                }
                if row.clicked() {
                    picked = Some(n);
                }
                laid.push((row.id, k));
            }
        });
        (st.top, st.view, st.rows, st.shown) = (rows.state.clamped_offset().y, rows.inner_rect.height(), laid, shown);
        // Scrolled away (by the wheel, say), the highlight goes along to the nearest row wholly in
        // sight, so Enter never chooses a row that is out of sight; a row with the keyboard hands it on.
        if !walked && st.view > 0.0 {
            let shown = ((st.top - 0.5) / stride).ceil().max(0.0) as usize;
            let lowest = ((st.top + st.view - widgets::MENU_ROW_H + 0.5) / stride).floor().max(0.0) as usize;
            st.at = st.at.max(shown).min(lowest.max(shown)).min(last);
            active = st.rows.iter().find(|(_, k)| *k == st.at).map(|(row, _)| *row);
            if let Some(row) = active.filter(|_| on_row.is_some_and(|k| k != st.at)) {
                ui.memory_mut(|m| m.request_focus(row));
            }
        }
        // Walked from a row the keys left unlaid (no room at all), the search field takes the keyboard.
        if from_row && active.is_none() && key != Some(Key::Enter) {
            edit.request_focus();
        }
        // The search field keeps the keyboard; a screen reader follows the row the keys are on.
        if let Some(row) = active {
            widgets::access(app, ui, edit.id, |node| node.set_active_descendant(row.accesskit_id()));
        }
        if picked.is_some() {
            ui.close();
            // Chosen with the keyboard, the keyboard goes back to the selector, as on Escape.
            if key == Some(Key::Enter) || on_row.is_some() {
                resp.request_focus();
            }
        }
        ui.data_mut(|d| d.insert_temp(kept, st));
    });
    // Without a drag key, so each choice is its own undo step; a channel's is recorded as its
    // Preset automation.
    if let Some(n) = picked.filter(|n| *n as f32 != knob) {
        let (command, params) = match target {
            Place::Channel(i) => ("soundfont.preset", json!({"channel": i, "index": n})),
            Place::Effect(..) => {
                let (command, mut params) = param_command(target);
                params["param"] = json!(d.id);
                params["value"] = json!(n);
                (command, params)
            }
        };
        app.exec(command, params);
    }
    widgets::access(app, ui, resp.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(menu.is_some_and(|m| !m.response.should_close()));
        node.set_value(value);
    });
}

/// The channel an Envelope Controller listens to, in a cell of its grid: a selector that shows
/// the channel's number in the rack and its name, and opens a scrolling menu of them all with
/// None (0) at the top; right-click has the menu of what drives it (`driven`), as a knob's has.
/// Returns the number picked.
fn channel_picker(app: &mut LoopcraftApp, ui: &mut Ui, cell: Rect, id: &str, d: &ParamDesc, project: &Project, value: f32, driven: Value) -> Option<f32> {
    let p = ui.painter().clone();
    let number = if value.is_finite() { value.round().max(0.0) as usize } else { 0 };
    let named = number.checked_sub(1).and_then(|row| project.channels.get(row)).map(|ch| format!("{number} {}", ch.name));
    let text = named.unwrap_or_else(|| "None".to_string());
    let selector = Rect::from_center_size(pos2(cell.center().x, cell.top() + 22.0), vec2(CELL.x - 8.0, 22.0));
    let resp = widgets::hit(
        app,
        ui,
        id,
        selector,
        Sense::click(),
        "Channel: click to choose the channel whose notes start the envelope (with Trigger set to Channel), right-click to automate or link a controller",
    );
    mixer::target_menu(app, ui, id, driven);
    widgets::access(app, ui, resp.id, |node| {
        node.set_label(d.name);
        node.set_value(text.as_str());
    });
    widgets::lcd(&p, selector, &text, 10.0, t::ACCENT(), Align2::LEFT_CENTER);
    // (`{id}.menu` is the right-click menu, as on a knob.)
    let (menu, mut picked) = (format!("{id}.list"), None);
    // A popup of its own: the right-click menu has the control's.
    egui::Popup::menu(&resp).id(egui::Id::unique((id, "list"))).show(|ui| {
        // As tall as a mixer menu at most: a long rack scrolls, and only the rows in sight are
        // made, however long it is. None is the first row, then each channel by its number.
        let rows = 1 + project.channels.len().min(d.max as usize);
        ui.set_min_width(CELL.x * 2.0);
        // The keyboard goes along the whole list, not only the rows in sight: the row it is on
        // (known by the rows laid out last frame) and the row it is going to are kept here.
        let kept = egui::Id::unique((id, "list", "keyboard"));
        let (laid, mut going): (Vec<(egui::Id, usize)>, Option<usize>) = ui.data(|d| d.get_temp(kept)).unwrap_or_default();
        let focused = ui.memory(|m| m.focused());
        let on = focused.and_then(|at| laid.iter().find(|(row, _)| *row == at)).map(|(_, number)| *number);
        let spacing = ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical().max_height(320.0).show_rows(ui, widgets::MENU_ROW_H, rows, |ui, range| {
            let last = rows.saturating_sub(1);
            if let Some(on) = on {
                let page = range.len().saturating_sub(1).max(1);
                let keys = [Key::ArrowDown, Key::ArrowUp, Key::Home, Key::End, Key::PageDown, Key::PageUp];
                if let Some(key) = ui.input_mut(|i| keys.into_iter().find(|key| i.consume_key(Modifiers::NONE, *key))) {
                    going = Some(match key {
                        Key::ArrowDown => (on + 1).min(last),
                        Key::ArrowUp => on.saturating_sub(1),
                        Key::Home => 0,
                        Key::End => last,
                        Key::PageDown => (on + page).min(last),
                        _ => on.saturating_sub(page),
                    });
                    ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                }
            }
            // The row it goes to is brought into sight, laid out yet or not, and takes it once it is.
            if let Some(to) = going {
                let top = ui.max_rect().top() + (to as f32 - range.start as f32) * (widgets::MENU_ROW_H + spacing);
                ui.scroll_to_rect(Rect::from_min_size(pos2(ui.max_rect().left(), top), vec2(1.0, widgets::MENU_ROW_H)), None);
                ui.ctx().request_repaint();
            }
            let mut laid = Vec::with_capacity(range.len());
            for number in range {
                let ch = number.checked_sub(1).and_then(|row| project.channels.get(row));
                let (item, label) = ch.map_or_else(|| ("none".to_string(), "None".to_string()), |ch| (format!("ch{number}"), format!("{number} {}", ch.name)));
                let row = ui.push_id(number, |ui| widgets::list_item(app, ui, &menu, &item, &label)).inner;
                if row.clicked() {
                    picked = Some(number as f32);
                }
                // In sight from top to bottom: a long name may run past the side, and it is the
                // row all the same.
                let clip = ui.clip_rect();
                if going == Some(number) && row.rect.top() >= clip.top() && row.rect.bottom() <= clip.bottom() {
                    row.request_focus();
                    going = None;
                }
                laid.push((row.id, number));
            }
            ui.data_mut(|d| d.insert_temp(kept, (laid, going)));
        });
    });
    p.text(pos2(cell.center().x, cell.top() + 48.0), Align2::CENTER_CENTER, d.name, font(10.0), t::TEXT());
    picked
}

/// One cell of a grid of parameters: a knob (for a stepped parameter, a selector) over its name
/// and value. Returns the new value while it is being changed. `whole` values show and step as
/// whole numbers; `driven` is what an automation clip of the parameter would drive, if it can
/// have one.
/// An installed plugin's window: what it is, whether it plays, the parameters it lets automation
/// drive (a pick makes a clip of one, on the playlist) and the button that shows its own editor,
/// where its knobs are.
fn installed(app: &mut LoopcraftApp, ui: &mut Ui, target: Place, hosted: &Hosted) {
    let tag = format!("plugin.{target:?}");
    let (rect, _) = ui.allocate_exact_size(vec2(CELL.x * 4.0 + 12.0, 146.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(rect, egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 }, t::RACK());
    let inner = rect.shrink(10.0);
    p.text(inner.left_top(), Align2::LEFT_TOP, &hosted.name, t::display(t::TITLE), t::TEXT());
    let made = if hosted.vendor.is_empty() { hosted.format.label().to_string() } else { format!("{} · {}", hosted.vendor, hosted.format.label()) };
    p.text(inner.left_top() + vec2(0.0, 22.0), Align2::LEFT_TOP, made, font(11.5), t::TEXT_DIM());
    // The copy the song plays, and what became of it.
    let hosts = app.session.with_renderer(|r| r.hosts());
    let handle = hosts.get(hosted.uid).and_then(|shared| shared.try_lock().ok().map(|plugin| plugin.handle())).filter(|handle| *handle != 0);
    let status = match (handle, hosts.failure(hosted.uid)) {
        (Some(handle), _) => {
            app.plugin_host.as_ref().and_then(|host| host.stopped(handle)).map_or_else(|| "Loaded".to_string(), |why| format!("Stopped after {why}"))
        }
        (None, Some(why)) => why.to_string(),
        (None, None) => "Loading…".to_string(),
    };
    p.text(inner.left_top() + vec2(0.0, 40.0), Align2::LEFT_TOP, status, font(11.5), t::TEXT_DIM());
    // Those of the copy of this very plugin: until it is loaded, none (not the parameters of one
    // the channel or slot had before under the same uid).
    let params = hosts.params_of(hosted).unwrap_or_default().iter().filter(|param| param.automatable);
    let (ids, names): (Vec<u32>, Vec<&str>) = params.map(|param| (param.id, param.name.as_str())).unzip();
    let automate = Rect::from_min_size(pos2(inner.left(), inner.bottom() - 60.0), vec2(inner.width(), 26.0));
    if names.is_empty() {
        p.text(automate.left_center(), Align2::LEFT_CENTER, "No parameters to automate", font(11.5), t::TEXT_DIM());
    } else {
        // However many it lists, each can be reached: the list scrolls ([`widgets::menu_scroll`]).
        let id = format!("{tag}.automate");
        let resp = widgets::hit(app, ui, &id, automate, Sense::click(), "Make an automation clip of one of the plugin's parameters");
        widgets::button_face(&p, automate, &resp, t::BUTTON(), false);
        widgets::label(&p, automate, "Automate a parameter…", 12.5, t::TEXT());
        let mut picked = None;
        egui::Popup::menu(&resp).show(|ui| {
            widgets::menu_scroll(ui, &id, |ui| {
                for (n, name) in names.iter().enumerate() {
                    if widgets::menu_item(app, ui, &id, &n.to_string(), name, true) {
                        picked = Some(n);
                    }
                }
            });
        });
        if let Some(&param) = picked.and_then(|n| ids.get(n)) {
            let target = plugin_param_target(&app.session.project, target, param);
            app.exec("automation.add", json!({"target": target, "place": true}));
        }
    }
    let button = Rect::from_min_size(pos2(inner.left(), inner.bottom() - 26.0), vec2(inner.width(), 26.0));
    let open = handle.is_some_and(|handle| app.plugin_host.as_ref().is_some_and(|host| host.editor_open(handle)));
    let resp = widgets::hit(app, ui, &format!("{tag}.editor"), button, Sense::click(), "Show the plugin's own editor, where its controls are");
    widgets::button_face(&p, button, &resp, t::BUTTON(), open);
    widgets::label(&p, button, if open { "Editor shown" } else { "Show editor" }, 12.5, t::TEXT());
    if resp.clicked() {
        let shown = match (handle, app.plugin_host.as_mut()) {
            (Some(handle), Some(host)) => host.open_editor(handle, &hosted.name),
            (None, _) => Err(format!("{} is not loaded", hosted.name)),
            (_, None) => Err("this build of LoopCraft does not show plugin editors".to_string()),
        };
        if let Err(why) = shown {
            app.status = why;
        }
    }
}

fn control(app: &mut LoopcraftApp, ui: &mut Ui, cell: Rect, id: &str, d: &ParamDesc, value: f32, whole: bool, driven: Option<Value>) -> Option<f32> {
    let p = ui.painter().clone();
    let mut new = None;
    let shown = if d.choices.is_empty() {
        // A range of many octaves (a frequency in Hz) turns logarithmically.
        let octaves = if d.min > 0.0 && d.max / d.min >= 500.0 { (d.max / d.min).log2() } else { 0.0 };
        let norm = |v: f32| if octaves > 0.0 { (v / d.min).log2() / octaves } else { (v - d.min) / (d.max - d.min).max(1e-9) };
        let knob = Rect::from_center_size(pos2(cell.center().x, cell.top() + 22.0), vec2(34.0, 34.0));
        let automate = if driven.is_some() { ", right-click to automate or link a controller" } else { "" };
        new = widgets::knob(app, ui, id, knob, norm(value), norm(d.default), &format!("{}: drag, double-click to reset{automate}", d.name))
            .map(|n| if octaves > 0.0 { d.min * 2f32.powf(n * octaves) } else { d.min + n * (d.max - d.min) });
        if let Some(driven) = driven {
            mixer::target_menu(app, ui, id, driven);
        }
        let shown = if whole || value.abs() >= 100.0 { format!("{value:.0}") } else { format!("{value:.2}") };
        widgets::access(app, ui, egui::Id::unique(id), |node| node.set_value(shown.as_str()));
        shown
    } else {
        let selector = Rect::from_center_size(pos2(cell.center().x, cell.top() + 22.0), vec2(CELL.x - 8.0, 22.0));
        let resp = widgets::hit(app, ui, id, selector, Sense::click(), "Click for the next choice, right-click for the previous");
        let (count, value) = (d.choices.len() as f32, if whole { value.round() } else { value });
        if resp.clicked() {
            new = Some((value + 1.0) % count);
        }
        if resp.secondary_clicked() {
            new = Some((value + count - 1.0) % count);
        }
        let text = d.choices.get(value as usize).copied().unwrap_or("?");
        widgets::access(app, ui, resp.id, |node| {
            node.set_label(d.name);
            node.set_value(text);
        });
        widgets::lcd(&p, selector, text, 10.0, t::ACCENT(), Align2::CENTER_CENTER);
        String::new()
    };
    p.text(pos2(cell.center().x, cell.top() + 48.0), Align2::CENTER_CENTER, d.name, font(10.0), t::TEXT());
    p.text(pos2(cell.center().x, cell.top() + 61.0), Align2::CENTER_CENTER, shown, font(9.0), t::TEXT_DIM());
    new
}

/// The envelope the knobs of the sampler's page `page` shape, if they shape one.
fn envelope_of(plugin: &Plugin, page: &str) -> Option<Stages> {
    let g = |index: usize| plugin.get(index);
    match (plugin.kind, page) {
        (PluginKind::Sampler, "Amp") => Some(Stages {
            times: [g(sampler::ENV_DELAY), g(sampler::ATTACK), g(sampler::HOLD), g(sampler::DECAY), g(sampler::RELEASE)],
            sustain: g(sampler::SUSTAIN),
            linear: g(sampler::CURVE) >= 0.5,
        }),
        (PluginKind::Sampler, "Filter") => Some(Stages {
            times: [0.0, g(sampler::FILTER_ATTACK), 0.0, g(sampler::FILTER_DECAY), g(sampler::FILTER_RELEASE)],
            sustain: g(sampler::FILTER_SUSTAIN),
            linear: false,
        }),
        _ => None,
    }
}

/// An envelope to draw: its delay, attack, hold, decay and release in seconds, its sustain level
/// (0..1), and whether the decay and the release are straight lines rather than exponential.
struct Stages {
    times: [f32; 5],
    sustain: f32,
    linear: bool,
}

/// Draws an envelope across `rect`: time runs to the right, each stage as wide as it is long,
/// with the note held for a quarter of the picture between the decay and the release.
fn envelope_curve(p: &egui::Painter, rect: Rect, Stages { times: [delay, attack, hold, decay, release], sustain, linear }: Stages) {
    widgets::lcd(p, rect, "", 10.0, t::TEXT(), Align2::LEFT_TOP);
    let plot = rect.shrink2(vec2(6.0, 7.0));
    let held = (delay + attack + hold + decay + release).max(0.05) / 3.0;
    let total = delay + attack + hold + decay + held + release;
    let at = |secs: f32, level: f32| pos2(plot.left() + plot.width() * secs / total, plot.bottom() - plot.height() * level.clamp(0.0, 1.0));
    // A fall from `from` to `to` over `secs` from `start`, as the envelope's curve has it.
    let fall = |start: f32, secs: f32, from: f32, to: f32| {
        (1..=12)
            .map(move |n| n as f32 / 12.0)
            .map(move |u| at(start + secs * u, if linear { from + (to - from) * u } else { to + (from - to) * (-5.0 * u).exp() }))
    };
    let (peak, rest) = (delay + attack, delay + attack + hold + decay);
    let mut curve = vec![at(0.0, 0.0), at(delay, 0.0), at(peak, 1.0), at(peak + hold, 1.0)];
    curve.extend(fall(peak + hold, decay, 1.0, sustain));
    curve.push(at(rest + held, sustain));
    curve.extend(fall(rest + held, release, sustain, 0.0));
    // Where the note is let go.
    p.vline(at(rest + held, 0.0).x, plot.y_range(), grid_line(0.3));
    p.hline(plot.x_range(), plot.bottom(), grid_line(0.3));
    p.add(Shape::line(curve, Stroke::new(1.5, t::ACCENT())));
}

/// The sampler's regions over its waveform (`secs` long): what lies outside start–end is dimmed,
/// the loop is a tinted band, and its crossfade a cross at its end. The edges are the handles
/// ([`wave_handles`]).
fn sample_regions(p: &egui::Painter, rect: Rect, plugin: &Plugin, secs: f32) {
    let ((start, end), (from, to)) = sampler::regions(plugin);
    let x = |fraction: f32| rect.left() + rect.width() * fraction;
    let band = |a: f32, b: f32| Rect::from_min_max(pos2(x(a), rect.top()), pos2(x(b), rect.bottom()));
    for outside in [band(0.0, start), band(end, 1.0)] {
        p.rect_filled(outside, 0.0, t::INSET_DARK().gamma_multiply(0.8));
    }
    let mode = plugin.get(sampler::LOOP) as usize;
    if mode > 0 {
        let looped = band(from, to);
        p.rect_filled(looped, 0.0, t::ACCENT().gamma_multiply(0.2));
        // The crossfade: the end of the loop going out over the start of it coming in.
        let cross = (plugin.get(sampler::CROSSFADE) / 1000.0 / secs.max(1e-6)).min((to - from) / 2.0);
        if mode == 1 && cross > 0.0 {
            let (out, into) = (band(to - cross, to), band(from, from + cross));
            p.rect_filled(out, 0.0, t::ACCENT().gamma_multiply(0.25));
            p.line_segment([out.left_top(), out.right_bottom()], line(t::ACCENT()));
            for coming in [out, into] {
                p.line_segment([coming.left_bottom(), coming.right_top()], line(t::ACCENT()));
            }
        }
        let label = if mode == 2 { "PING-PONG" } else { "LOOP" };
        p.with_clip_rect(rect).text(looped.center_bottom() - vec2(0.0, 1.0), Align2::CENTER_BOTTOM, label, font(8.5), t::ACCENT());
    }
}

/// A handle on a sample's waveform: the parameter it sets (a share of the sample), the last part
/// of its automation id, the letter it wears (before the line, `before`), and whether it is the
/// loop's (in the accent).
pub(crate) struct Handle {
    pub param: usize,
    pub name: &'static str,
    pub letter: &'static str,
    pub before: bool,
    pub accent: bool,
}

/// The sampler's: its start and end, then its loop's.
const SAMPLER_HANDLES: [Handle; 4] = [
    Handle { param: sampler::START, name: "start", letter: "S", before: false, accent: false },
    Handle { param: sampler::END, name: "end", letter: "E", before: true, accent: false },
    Handle { param: sampler::LOOP_START, name: "loopStart", letter: "", before: false, accent: true },
    Handle { param: sampler::LOOP_END, name: "loopEnd", letter: "", before: true, accent: true },
];

/// The handles over a waveform drawn in `inner`, each a parameter of `plugin` in `target`: a line
/// with its letter, and a control of its own, `<id>.<name>`. A drag takes it to the pointer (with
/// Alt, a tenth as far as the pointer goes) as one undo step; a double-click puts it back where it
/// starts out; with the keyboard on it the arrows move it, as they turn a knob.
pub(crate) fn wave_handles(app: &mut LoopcraftApp, ui: &Ui, id: &str, inner: Rect, target: Place, plugin: &Plugin, handles: &[Handle]) {
    let width = inner.width().max(1.0);
    for handle in handles {
        let Some(d) = plugin.kind.params().get(handle.param) else { continue };
        let (at, control) = (plugin.get(handle.param).clamp(0.0, 1.0), format!("{id}.{}", handle.name));
        let edge = inner.left() + width * at;
        let grip = Rect::from_center_size(pos2(edge, inner.center().y), vec2(12.0, inner.height()));
        let hint = format!("{}: drag (Alt for fine), double-click to reset", d.name);
        let resp = widgets::hit(app, ui, &control, grip, Sense::click_and_drag(), &hint);
        widgets::access(app, ui, resp.id, |node| crate::focus::slider(node, at, Some(format!("{:.1}%", at * 100.0))));
        let p = ui.painter();
        let ink = if handle.accent { t::ACCENT() } else { t::TEXT() };
        p.vline(edge, inner.y_range(), Stroke::new(1.0 + widgets::hover(p, &resp), ink));
        p.rect_filled(Rect::from_center_size(pos2(edge, inner.top() + 3.0), vec2(7.0, 6.0)), 1.0, ink);
        let (side, align) = if handle.before { (-3.0, Align2::RIGHT_BOTTOM) } else { (3.0, Align2::LEFT_BOTTOM) };
        p.text(pos2(edge + side, inner.bottom() - 1.0), align, handle.letter, font(8.5), ink);
        let alt = ui.input(|i| i.modifiers.alt);
        let to = if resp.double_clicked() {
            Some(d.default)
        } else if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
            Some(if alt { at + resp.drag_delta().x / width * 0.1 } else { (pos.x - inner.left()) / width })
        } else {
            app.focus.nudge(ui, &resp).map(|nudge| nudge.of(at, d.default))
        };
        if let Some(to) = to.map(|to| to.clamp(0.0, 1.0)).filter(|to| (to - at).abs() > f32::EPSILON) {
            set_param(app, target, &control, d.id, to);
        }
    }
}

/// The slicer's cuts over its waveform: a line where every slice but the first starts.
fn slice_marks(p: &egui::Painter, rect: Rect, slices: &[(usize, usize)], frames: usize) {
    for (from, _) in slices.iter().skip(1) {
        p.vline(rect.left() + rect.width() * *from as f32 / frames.max(1) as f32, rect.y_range(), line(t::ACCENT()));
    }
}

fn grid_line(strength: f32) -> Stroke {
    line(t::TEXT_DIM().gamma_multiply(strength))
}

/// The frequency axis the equalizer and the analyser share: draws the display's face in `rect`
/// with a line and a label per decade, and returns the plot inside it and where a frequency
/// falls across that.
fn hz_axis(p: &egui::Painter, rect: Rect) -> (Rect, impl Fn(f32) -> f32) {
    widgets::lcd(p, rect, "", 10.0, t::TEXT(), Align2::LEFT_TOP);
    let plot = rect.shrink(9.0);
    let x_of = move |hz: f32| plot.left() + plot.width() * (hz / EQ_HZ.0).log2() / (EQ_HZ.1 / EQ_HZ.0).log2();
    for (hz, label) in [(100.0, "100"), (1000.0, "1k"), (10000.0, "10k")] {
        p.vline(x_of(hz), plot.y_range(), grid_line(0.22));
        p.text(pos2(x_of(hz) + 3.0, rect.bottom() - 2.0), Align2::LEFT_BOTTOM, label, font(8.5), t::TEXT_DIM());
    }
    (plot, x_of)
}

/// What the measuring effect in a slot of a mixer track measured, as it came with the frame's
/// [`loopcraft_engine::Snapshot`]. The first time there is nothing yet: it is asked for from the
/// next frame on, for as long as the effect's window is open: no hold of the renderer of its own,
/// and room for `room` numbers made here, once, not while the renderer is held.
fn heard<'a>(app: &'a mut LoopcraftApp, ui: &Ui, (insert, slot): (usize, usize), room: usize) -> Option<&'a [f32]> {
    match app.heard.spectra.iter().position(|(i, s, _)| (*i, *s) == (insert, slot)) {
        Some(found) => app.heard.spectra.get(found).map(|(.., measured)| &measured[..]),
        None => {
            app.heard.spectra.push((insert, slot, Vec::with_capacity(room)));
            ui.ctx().request_repaint();
            None
        }
    }
}

/// The loudness meter's and the tuner's display: a row of readings, each under its name. The
/// loudness meter shows how far the song's loudness is off its target; the tuner the note, and
/// under the row a needle for the cents it is off.
fn readings(app: &mut LoopcraftApp, ui: &Ui, rect: Rect, at: (usize, usize), plugin: &Plugin) {
    let p = ui.painter().clone();
    widgets::lcd(&p, rect, "", 10.0, t::TEXT(), Align2::LEFT_TOP);
    let tuning = plugin.kind == PluginKind::Tuner;
    let count = if tuning { tuner::READINGS } else { loudness::READINGS };
    let Some(read) = heard(app, ui, at, count).filter(|read| read.len() == count) else { return };
    let value = |n: usize| read.get(n).copied().unwrap_or(0.0);
    let level = |n: usize| if value(n) <= loudness::FLOOR { "–".to_string() } else { format!("{:.1}", value(n)) };
    // What a reading is drawn in: plain while there is none, green on the mark, the accent off it.
    let tint = |there: bool, on: bool| {
        if !there {
            t::TEXT()
        } else if on {
            t::LED()
        } else {
            t::ACCENT()
        }
    };
    let (cells, live) = if tuning {
        let (hz, cents) = (value(0), value(2));
        let good = tint(hz > 0.0, cents.abs() < 5.0);
        if hz > 0.0 {
            // The needle: the middle is in tune, the ends half a semitone off.
            let track = Rect::from_min_max(pos2(rect.left() + 12.0, rect.bottom() - 9.0), pos2(rect.right() - 12.0, rect.bottom() - 6.0));
            p.rect_filled(track, 1.0, t::TEXT_DIM().gamma_multiply(0.3));
            p.vline(track.center().x, track.y_range().expand(3.0), line(t::TEXT_DIM()));
            p.circle_filled(pos2(track.center().x + cents.clamp(-50.0, 50.0) / 50.0 * track.width() / 2.0, track.center().y), 4.0, good);
        }
        let shown = |text: String| if hz > 0.0 { text } else { "–".to_string() };
        let note = shown(crate::piano::key_name(value(1).clamp(0.0, 127.0) as u8));
        (vec![("PITCH (Hz)", shown(format!("{hz:.1}")), t::TEXT()), ("NOTE", note, good), ("CENTS", shown(format!("{cents:+.0}")), good)], hz > 0.0)
    } else {
        let off = value(2) - plugin.get(loudness::TARGET);
        let measured = value(2) > loudness::FLOOR;
        let good = tint(measured, off.abs() <= 1.0);
        if measured {
            let note = format!("{off:+.1} LU against the target");
            p.text(rect.center_bottom() - vec2(0.0, 3.0), Align2::CENTER_BOTTOM, note, font(9.0), good);
        }
        let over = if value(3) > 0.0 { t::RECORD() } else { t::TEXT() };
        let cells =
            vec![("MOMENTARY", level(0), t::TEXT()), ("SHORT-TERM", level(1), t::TEXT()), ("INTEGRATED", level(2), good), ("TRUE PEAK (dB)", level(3), over)];
        (cells, value(0) > loudness::FLOOR)
    };
    let width = rect.width() / cells.len() as f32;
    for (n, (name, text, colour)) in cells.into_iter().enumerate() {
        let centre = rect.left() + width * (n as f32 + 0.5);
        p.text(pos2(centre, rect.top() + 6.0), Align2::CENTER_TOP, name, font(8.5), t::TEXT_DIM());
        p.text(pos2(centre, rect.top() + 20.0), Align2::CENTER_TOP, text, t::display(17.0), colour);
    }
    // The readings move for as long as there is sound: keep drawing until it has gone.
    if live {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// The spectrum analyser's display: the level by frequency of what passes through the effect,
/// as the renderer last measured it, from full scale at the top down over the effect's range.
fn spectrum(app: &mut LoopcraftApp, ui: &Ui, rect: Rect, (insert, slot): (usize, usize), plugin: &Plugin) {
    let p = ui.painter().clone();
    let (plot, x_of) = hz_axis(&p, rect);
    let range = plugin.get(analyser::RANGE);
    let y_of = |db: f32| plot.top() - (db / range).clamp(-1.0, 0.0) * plot.height();
    for db in (1..).map(|n| n as f32 * -20.0).take_while(|db| *db > -range) {
        p.hline(plot.x_range(), y_of(db), grid_line(0.22));
        p.text(pos2(rect.left() + 3.0, y_of(db) - 1.0), Align2::LEFT_BOTTOM, format!("{db:.0}"), font(8.5), t::TEXT_DIM());
    }
    let rate = app.heard.sample_rate;
    let Some(levels) = heard(app, ui, (insert, slot), loopcraft_engine::SPECTRUM_BINS) else { return };
    let bin_hz = rate / 2.0 / levels.len().max(1) as f32;
    // A point per bin where the bins are sparse; where they crowd, the loudest of each pixel.
    let mut trace: Vec<Pos2> = Vec::new();
    for (bin, level) in levels.iter().enumerate().skip(1) {
        let at = pos2(x_of(bin as f32 * bin_hz), y_of(gain_to_db(*level)));
        match trace.last_mut() {
            _ if !plot.x_range().contains(at.x) => {}
            Some(last) if at.x - last.x < 1.0 => last.y = last.y.min(at.y),
            _ => trace.push(at),
        }
    }
    p.add(Shape::line(trace, Stroke::new(1.5, t::LED())));
    // The display falls back after the sound has stopped: keep drawing until it is down.
    if levels.iter().any(|level| gain_to_db(*level) > -range) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// The parametric equalizer's display: the summed response of its bands, and a handle per band
/// to drag (frequency across, gain up and down; the wheel or Shift+drag sets Q).
fn equalizer(app: &mut LoopcraftApp, ui: &Ui, rect: Rect, target: Place, tag: &str, plugin: &Plugin) {
    let p = ui.painter().clone();
    let (plot, x_of) = hz_axis(&p, rect);
    let octaves = (EQ_HZ.1 / EQ_HZ.0).log2();
    let hz_at = |fraction: f32| EQ_HZ.0 * 2f32.powf(octaves * fraction.clamp(0.0, 1.0));
    let y_of = |db: f32| plot.center().y - (db / EQ_DB).clamp(-1.0, 1.0) * plot.height() / 2.0;

    for db in [-12.0, 0.0, 12.0] {
        p.hline(plot.x_range(), y_of(db), grid_line(if db == 0.0 { 0.5 } else { 0.22 }));
        p.text(
            pos2(rect.left() + 3.0, y_of(db) - 1.0),
            Align2::LEFT_BOTTOM,
            if db == 0.0 { "0".to_string() } else { format!("{db:+.0}") },
            font(8.5),
            t::TEXT_DIM(),
        );
    }

    let response = loopcraft_engine::presets::eq_response(plugin, EQ_RATE);
    let steps = ((plot.width() / 2.0) as usize).max(1);
    let curve: Vec<Pos2> = (0..=steps).map(|i| i as f32 / steps as f32).map(|f| pos2(plot.left() + plot.width() * f, y_of(response(hz_at(f))))).collect();
    p.add(Shape::line(curve, Stroke::new(1.8, t::ACCENT())));

    let (shift, wheel) = ui.input(|i| (i.modifiers.shift, i.smooth_scroll_delta.y));
    for n in 0..peq::BANDS {
        let (freq, gain, q) = (peq::FREQ + n, peq::GAIN + n, peq::Q + n);
        let centre = pos2(x_of(plugin.get(freq)), y_of(plugin.get(gain)));
        let id = format!("{tag}.band{}", n + 1);
        let hint = "Drag: frequency and gain. Wheel or Shift+drag: Q. Double-click: reset the band";
        let resp = widgets::hit(app, ui, &id, Rect::from_center_size(centre, vec2(18.0, 18.0)), Sense::click_and_drag(), hint);
        let near = widgets::hover(&p, &resp);
        p.circle_filled(centre + vec2(0.0, 1.5), 7.5, t::BORDER().gamma_multiply(0.6));
        p.circle_filled(centre, 7.5, t::BORDER());
        p.circle_filled(centre, 6.5, widgets::tint(t::LED(), 0.35 * near));
        p.text(centre, Align2::CENTER_CENTER, (n + 1).to_string(), font(9.5), t::TEXT_DARK());

        let mut set = |index: usize, value: f32| {
            if let Some(d) = plugin.kind.params().get(index) {
                set_param(app, target, &id, d.id, value);
            }
        };
        let default = |index: usize| plugin.kind.params().get(index).map_or(0.0, |d| d.default);
        if resp.double_clicked() {
            for index in [freq, gain, q] {
                set(index, default(index));
            }
        } else if resp.dragged() && shift {
            if resp.drag_delta().y != 0.0 {
                set(q, plugin.get(q) * 2f32.powf(-resp.drag_delta().y / 40.0));
            }
        } else if resp.dragged()
            && let Some(at) = resp.interact_pointer_pos()
        {
            set(freq, hz_at((at.x - plot.left()) / plot.width()));
            set(gain, ((plot.center().y - at.y) / (plot.height() / 2.0)).clamp(-1.0, 1.0) * EQ_DB);
        } else if resp.hovered() && wheel != 0.0 {
            set(q, plugin.get(q) * 2f32.powf(wheel / 120.0));
        }
    }
}

/// Min/max envelope of the first channel of `buf` across `rect`.
pub fn waveform(p: &egui::Painter, rect: Rect, buf: &Arc<AudioBuffer>) {
    waveform_from(p, rect, buf, false);
}

/// The lowest and highest sample of `buf`'s first channel under each of `columns` pixel columns:
/// made when a sample is first drawn at a width, not every frame.
fn envelope(ctx: &egui::Context, buf: &Arc<AudioBuffer>, columns: usize) -> Arc<Vec<(f32, f32)>> {
    let made = || {
        let samples = buf.channels.first().map_or(&[][..], Vec::as_slice);
        let per = (samples.len() / columns).max(1);
        let column = |chunk: &[f32]| chunk.iter().fold((0.0f32, 0.0f32), |(lo, hi), s| (lo.min(*s), hi.max(*s)));
        (Arc::clone(buf), Arc::new(samples.chunks(per).take(columns).map(column).collect()))
    };
    widgets::cached(ctx, "waveform.envelope", (Arc::as_ptr(buf) as usize, columns), made).1
}

/// [`waveform`], drawn from the right edge back when `mirrored`: the samples as they play reversed.
pub fn waveform_from(p: &egui::Painter, rect: Rect, buf: &Arc<AudioBuffer>, mirrored: bool) {
    let envelope = envelope(p.ctx(), buf, rect.width().max(1.0) as usize);
    let seen = p.clip_rect().x_range().expand(1.0);
    let y = |v: f32| rect.center().y - v.clamp(-1.0, 1.0) * rect.height() / 2.0;
    // The columns in sight, in one go.
    p.extend(envelope.iter().enumerate().filter_map(|(x, (lo, hi))| {
        let px = if mirrored { rect.right() - 1.0 - x as f32 } else { rect.left() + x as f32 };
        seen.contains(px).then(|| Shape::line_segment([pos2(px, y(*hi) - 0.5), pos2(px, y(*lo) + 0.5)], Stroke::new(1.0, t::LED())))
    }));
}

impl LoopcraftApp {
    pub(crate) fn pick(&mut self, dialog: FileDialog) -> Option<String> {
        self.picker.as_mut().and_then(|pick| pick(dialog))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_soundfont_player_picks_a_named_preset_with_the_keyboard() {
        use crate::rig::Rig;
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut session = loopcraft_engine::Session::default();
        let presets = [0, 8].map(|bank| loopcraft_dsp::Preset { name: "Piano".into(), bank, program: 5, regions: Vec::new() });
        session.add_soundfont("keys.sf2", loopcraft_dsp::SoundFont { presets: presets.into(), ..Default::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "keys.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let tag = format!("plugin.Channel({channel})");
        let current = |rig: &Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
        assert!(rig.has(&format!("{tag}.preset")) && rig.has(&format!("{tag}.sample")));
        rig.h.get_by_role_and_label(Role::Button, "SoundFont preset").focus();
        rig.frames(3);
        let press = |rig: &mut Rig, key| {
            rig.h.key_press_modifiers(Modifiers::NONE, key);
            rig.frames(8);
        };
        let focused = |rig: &Rig| {
            let node = rig.h.query_by(|n| n.is_focused() && n.role() != Role::Window)?.accesskit_node();
            Some((node.role(), node.label().unwrap_or_default()))
        };
        let selected = |rig: &Rig, label: &str| rig.h.get_by_label(label).accesskit_node().data().is_selected() == Some(true);
        // The selector opens its list with the search field holding the keyboard.
        // (A screen reader is pointed from the field to the row the search is on.)
        press(&mut rig, Key::Enter);
        assert_eq!(rig.h.get_by_label("SoundFont preset").accesskit_node().data().is_expanded(), Some(true));
        let picker = format!("{tag}.instrument");
        let in_search = |rig: &Rig| rig.h.ctx.memory(|m| m.has_focus(egui::Id::unique((picker.as_str(), "search"))));
        assert!(in_search(&rig), "the search field does not have the keyboard");
        assert_eq!(focused(&rig), Some((Role::MenuItemRadio, "000:005  Piano".to_string())));
        assert!(rig.has(&format!("{tag}.instrument.search")) && selected(&rig, "000:005  Piano"));
        press(&mut rig, Key::ArrowDown);
        assert!(selected(&rig, "008:005  Piano") && !selected(&rig, "000:005  Piano"));
        press(&mut rig, Key::Escape);
        let selector = rig.h.get_by_role_and_label(Role::Button, "SoundFont preset").accesskit_node();
        assert!(selector.is_focused());
        assert_eq!(selector.data().is_expanded(), Some(false));
        assert_eq!(current(&rig), 0.0);
        press(&mut rig, Key::Enter);
        press(&mut rig, Key::ArrowDown);
        press(&mut rig, Key::Enter);
        assert_eq!(current(&rig), 1.0);
        // A row given the keyboard (Tab from the search field) is what Enter chooses, not the
        // row the search is on (the preset playing).
        press(&mut rig, Key::Enter);
        assert!(selected(&rig, "008:005  Piano"));
        press(&mut rig, Key::Tab);
        assert!(!in_search(&rig));
        assert_eq!(focused(&rig), Some((Role::MenuItemRadio, "000:005  Piano".to_string())), "Tab did not reach the first row");
        press(&mut rig, Key::Enter);
        assert_eq!(current(&rig), 0.0);
        // Tabbed past the rows to another control, Enter is that control's: the search's row is not chosen.
        press(&mut rig, Key::Enter);
        press(&mut rig, Key::ArrowDown);
        assert!(selected(&rig, "008:005  Piano"));
        for _ in 0..3 {
            press(&mut rig, Key::Tab);
        }
        assert!(!in_search(&rig) && !matches!(focused(&rig), Some((Role::MenuItemRadio, _))), "Tab did not leave the rows");
        press(&mut rig, Key::Enter);
        assert_eq!(current(&rig), 0.0, "Enter outside the list chose its highlighted row");
        rig.run("edit.undo", json!({}));
        assert_eq!(current(&rig), 1.0);
        rig.run("edit.undo", json!({}));
        assert_eq!(current(&rig), 0.0);
    }

    #[test]
    fn an_envelope_controllers_channel_is_picked_from_the_rack_by_name() {
        use crate::rig::Rig;
        let mut session = loopcraft_engine::Session::default();
        session.execute("mixer.addEffect", &json!({"insert": 1, "kind": "envelope-controller"})).unwrap();
        // A rack far longer than the window is tall, and than a thousand rows.
        let project = Arc::make_mut(&mut session.project);
        while project.channels.len() < 1005 {
            let at = project.channels.len();
            project.add_channel(loopcraft_project::Channel { name: format!("Extra {at}"), ..loopcraft_project::Channel::default() }).unwrap();
        }
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Effect(1, 0));
        rig.frames(3);
        let (picker, list) = ("plugin.Effect(1, 0).channel", "plugin.Effect(1, 0).channel.list");
        let set = |rig: &Rig| rig.app().session.project.mixer[1].effects[0].plugin.get(envelope_controller::CHANNEL);
        assert_eq!(set(&rig), 1.0);
        // None, then the channels of the rack by number and name: only the rows in sight are made.
        rig.click(picker);
        assert!(rig.has(&format!("{list}.none")) && rig.has(&format!("{list}.ch1")));
        let made = |rig: &Rig| rig.app().last_widgets.iter().filter(|(id, _)| id.starts_with(&format!("{list}."))).count();
        assert!(made(&rig) < 40, "{} rows made", made(&rig));
        assert!(!rig.has(&format!("{list}.ch1005")));
        // The list scrolls to the last, and back. (A row is picked in a frame after the click.)
        let over = rig.rect(&format!("{list}.ch3")).center();
        let pick = |rig: &mut Rig, item: &str, dy: f32| {
            if !rig.has(&format!("{list}.ch1")) && !rig.has(&format!("{list}.ch1000")) {
                rig.click(picker);
            }
            for _ in 0..200 {
                if rig.has(&format!("{list}.{item}")) {
                    break;
                }
                rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": dy}));
                rig.frames(2);
            }
            assert!(made(rig) < 40, "{} rows made", made(rig));
            rig.click(&format!("{list}.{item}"));
            rig.frames(3);
        };
        pick(&mut rig, "ch1005", -2000.0);
        assert_eq!(set(&rig), 1005.0);
        pick(&mut rig, "ch3", 2000.0);
        assert_eq!(set(&rig), 3.0);
        pick(&mut rig, "none", 2000.0);
        assert_eq!(set(&rig), 0.0);
        // Right-click has what every knob has: an automation clip of it, or a controller for it.
        let at = rig.rect(picker).center();
        rig.pick(at, &format!("{picker}.menu"), "createAutomationClip");
        let clips = &rig.app().session.project.automation;
        assert!(
            clips.iter().any(|clip| clip.target == loopcraft_project::Target::EffectParam { insert: 1, slot: 0, param: envelope_controller::CHANNEL }),
            "{}",
            rig.app().status
        );
    }

    #[test]
    fn an_envelope_controllers_channel_is_picked_from_the_whole_rack_with_the_keyboard() {
        use crate::rig::Rig;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut session = loopcraft_engine::Session::default();
        session.execute("mixer.addEffect", &json!({"insert": 1, "kind": "envelope-controller"})).unwrap();
        let project = Arc::make_mut(&mut session.project);
        // Channel 1003 has a name far wider than the window: its row runs past the side of the list.
        let long = format!("Extra 1002 {}", "with a very long name ".repeat(40));
        while project.channels.len() < 1005 {
            let at = project.channels.len();
            let name = if at == 1002 { long.clone() } else { format!("Extra {at}") };
            project.add_channel(loopcraft_project::Channel { name, ..loopcraft_project::Channel::default() }).unwrap();
        }
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Effect(1, 0));
        rig.frames(3);
        let set = |rig: &Rig| rig.app().session.project.mixer[1].effects[0].plugin.get(envelope_controller::CHANNEL);
        // (A key, and the frames the list takes to scroll to where it sends the keyboard.)
        let press = |rig: &mut Rig, key: Key| {
            rig.h.key_press_modifiers(Modifiers::NONE, key);
            rig.frames(40);
        };
        let focused = |rig: &Rig| {
            rig.h
                .query_by(|node| node.is_focused() && node.role() != egui::accesskit::Role::Window)
                .and_then(|node| node.accesskit_node().label())
                .unwrap_or_default()
        };
        // The selector opens its list with the keyboard on None.
        rig.h.get_by_label("Channel").focus();
        rig.frames(3);
        press(&mut rig, Key::Enter);
        assert_eq!(focused(&rig), "None");
        // Down goes along the rack, End to its last channel far out of sight, Up back from there,
        // Page Up a list's height up, and Home to None again.
        press(&mut rig, Key::ArrowDown);
        assert_eq!(focused(&rig), "1 Kick");
        press(&mut rig, Key::End);
        assert_eq!(focused(&rig), "1005 Extra 1004");
        press(&mut rig, Key::ArrowUp);
        assert_eq!(focused(&rig), "1004 Extra 1003");
        press(&mut rig, Key::PageUp);
        let paged = focused(&rig);
        let number: usize = paged.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        assert!((980..1004).contains(&number), "{paged}");
        press(&mut rig, Key::Home);
        assert_eq!(focused(&rig), "None");
        // Enter picks the row the keyboard is on.
        press(&mut rig, Key::End);
        press(&mut rig, Key::ArrowUp);
        press(&mut rig, Key::Enter);
        assert_eq!(set(&rig), 1004.0);
        // The row whose name runs past the side takes the keyboard too, and is picked.
        rig.h.get_by_label("Channel").focus();
        rig.frames(3);
        press(&mut rig, Key::Enter);
        press(&mut rig, Key::End);
        press(&mut rig, Key::ArrowUp);
        press(&mut rig, Key::ArrowUp);
        assert_eq!(focused(&rig), format!("1003 {long}"));
        let row = rig.rect("plugin.Effect(1, 0).channel.list.ch1003");
        assert!(row.width() > 1400.0, "wider than the window: {}", row.width());
        press(&mut rig, Key::Enter);
        assert_eq!(set(&rig), 1003.0);
    }

    #[test]
    fn a_window_follows_its_plugin_through_the_project_or_closes_with_it() {
        let mut s = loopcraft_engine::Session::default();
        // Runs a command and hands back the project as it was before.
        let run = |s: &mut loopcraft_engine::Session, id: &str, p: Value| {
            let then = s.project.clone();
            s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
            then
        };
        for kind in ["reverb", "delay"] {
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": kind}));
        }
        let (first, second) = (PluginTarget::Effect(2, 0), PluginTarget::Effect(2, 1));
        // A knob of its own turned: it is still the effect in that slot.
        let then = run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": "size", "value": 0.9}));
        assert_eq!(follow(&then, &s.project, first), Some(first));
        // Moved down its track, and back up by an undo.
        let then = run(&mut s, "mixer.moveEffect", json!({"insert": 2, "slot": 0, "to": 1}));
        assert_eq!((follow(&then, &s.project, first), follow(&then, &s.project, second)), (Some(second), Some(first)));
        let then = run(&mut s, "edit.undo", json!({}));
        assert_eq!(follow(&then, &s.project, second), Some(first));
        // Its track moves, and it with it.
        let then = run(&mut s, "mixer.moveInsert", json!({"insert": 2, "to": 4}));
        assert_eq!(follow(&then, &s.project, second), Some(PluginTarget::Effect(4, 1)));
        run(&mut s, "edit.undo", json!({}));
        // Another kind of effect takes its slot, or it is removed: its window closes, and the
        // window of the one after it moves up with that.
        let then = run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 0, "kind": "chorus"}));
        assert_eq!((follow(&then, &s.project, first), follow(&then, &s.project, second)), (None, Some(second)));
        let then = run(&mut s, "mixer.removeEffect", json!({"insert": 2, "slot": 0}));
        assert_eq!((follow(&then, &s.project, first), follow(&then, &s.project, second)), (None, Some(first)));
        // A channel is known by its id wherever its row is, and its window closes when it goes.
        let clap = PluginTarget::Channel(2);
        let then = run(&mut s, "channel.move", json!({"channel": 1, "to": 3}));
        assert_eq!(follow(&then, &s.project, clap), Some(clap));
        let then = run(&mut s, "channel.remove", json!({"channel": 3}));
        assert_eq!(follow(&then, &s.project, clap), None);
    }

    #[test]
    fn an_impulse_response_that_cannot_be_played_is_reported_in_the_hint_bar() {
        let mut app = LoopcraftApp::new(loopcraft_engine::Session::default());
        app.exec("mixer.addEffect", json!({"insert": 1, "kind": "convolution"}));
        app.exec("mixer.effect", json!({"insert": 1, "slot": 0, "sample": "no/such/room.wav"}));
        assert!(app.status.contains("room.wav"), "a missing file: {}", app.status);
        app.session.add_sample("odd.wav", AudioBuffer { sample_rate: 1, channels: vec![vec![0.5; 10]] });
        app.exec("mixer.effect", json!({"insert": 1, "slot": 0, "sample": "odd.wav"}));
        assert!(app.status.contains("odd.wav") && app.status.contains("sample rate"), "a cached file it cannot play: {}", app.status);
        app.exec("mixer.effect", json!({"insert": 1, "slot": 0, "sample": ""}));
        assert!(app.status.is_empty(), "the synthesised space: {}", app.status);
    }

    #[test]
    fn a_meter_asks_for_its_readings_when_its_editor_opens_and_has_them_with_the_next_frame() {
        let mut session = loopcraft_engine::Session::default();
        session.view.browser = false;
        for kind in ["loudness", "tuner", "reverb"] {
            session.execute("mixer.addEffect", &json!({"insert": 0, "kind": kind})).unwrap();
        }
        // A second of the first channel's drum through the master.
        session.with_renderer(|r| {
            r.note_on(0, 60, 1.0);
            r.render(&mut vec![0.0; 2 * r.sample_rate() as usize]);
        });
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        h.run_steps(3);
        assert!(h.state().heard.spectra.is_empty(), "nothing is asked for while no meter is shown");
        for slot in 0..3 {
            h.state_mut().open_plugin(PluginTarget::Effect(0, slot));
        }
        h.run_steps(3);
        // The reverb measures nothing and asks for nothing.
        let heard = &h.state().heard.spectra;
        assert_eq!(
            heard.iter().map(|(insert, slot, read)| (*insert, *slot, read.len())).collect::<Vec<_>>(),
            [(0, 0, loudness::READINGS), (0, 1, tuner::READINGS)]
        );
        assert!(heard[0].2[2] > -60.0 && heard[0].2[2] < 0.0 && heard[0].2[3] > -30.0, "the drum's loudness and peak: {:?}", heard[0].2);
        // Closed, they are no longer asked for.
        h.state_mut().plugin_windows.clear();
        h.run_steps(2);
        assert!(h.state().heard.spectra.is_empty());
    }

    #[test]
    fn the_samplers_region_and_loop_are_dragged_by_their_handles() {
        let mut session = loopcraft_engine::Session::default();
        session.add_sample("tone", AudioBuffer { sample_rate: 8000, channels: vec![(0..8000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()] });
        session.execute("channel.add", &json!({"kind": "sampler", "sample": "tone"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let tag = format!("plugin.Channel({channel}).wave");
        let get = |rig: &crate::rig::Rig, param: usize| rig.app().session.project.channels[channel].plugin.get(param);
        // No loop, no loop handles; the start goes where it is dragged, as one undo step.
        assert!(rig.has(&format!("{tag}.start")) && rig.has(&format!("{tag}.end")) && !rig.has(&format!("{tag}.loopStart")));
        let (wave, steps) = (rig.rect(&format!("{tag}.start")).center(), rig.app().session.history().0.len());
        let width = rig.rect(&format!("{tag}.end")).center().x - wave.x;
        rig.drag(wave, wave + vec2(width / 4.0, 0.0));
        assert!((get(&rig, sampler::START) - 0.25).abs() < 0.01 && rig.app().session.history().0.len() == steps + 1, "{}", get(&rig, sampler::START));
        // With Alt a tenth as far.
        let start = rig.rect(&format!("{tag}.start")).center();
        rig.send("ui.drag", json!({"from": [start.x, start.y], "to": [start.x + width / 4.0, start.y], "alt": true}));
        assert!((get(&rig, sampler::START) - 0.275).abs() < 0.01, "{}", get(&rig, sampler::START));
        // A double-click puts it back.
        rig.double_click(&format!("{tag}.start"));
        assert_eq!(get(&rig, sampler::START), 0.0);
        // Looping, the loop's handles show; the end of the loop is dragged in.
        rig.run("channel.param", json!({"channel": channel, "param": "loop", "value": 1.0}));
        let end = rig.rect(&format!("{tag}.loopEnd")).center();
        rig.drag(end, end - vec2(width / 2.0, 0.0));
        assert!((get(&rig, sampler::LOOP_END) - 0.5).abs() < 0.01, "{}", get(&rig, sampler::LOOP_END));
    }

    #[test]
    fn the_piano_is_found_in_the_picker_and_played_with_through_its_knobs() {
        use loopcraft_project::{Target, piano};
        let mut session = loopcraft_engine::Session::default();
        session.view.browser = false;
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.run("view.pluginPicker", json!({"search": "piano"}));
        rig.click("picker.plugin.piano");
        let channel = rig.app().session.project.channels.len() - 1;
        let get = |rig: &crate::rig::Rig| rig.app().session.project.channels[channel].plugin.get(piano::TONE);
        assert_eq!((rig.app().session.project.channels[channel].plugin.kind, get(&rig)), (PluginKind::Piano, 0.5));
        // Its window opened as it was added: a knob for each parameter, with what every knob does.
        rig.frames(3);
        let tag = format!("plugin.Channel({channel})");
        assert!(PluginKind::Piano.params().iter().all(|d| rig.has(&format!("{tag}.{}", d.id))) && rig.has(&format!("{tag}.presets")));
        let (knob, steps) = (rig.rect(&format!("{tag}.tone")).center(), rig.app().session.history().0.len());
        rig.drag(knob, knob - vec2(0.0, 40.0));
        assert!(get(&rig) > 0.5 && rig.app().session.history().0.len() == steps + 1, "{}", get(&rig));
        rig.double_click(&format!("{tag}.tone"));
        assert_eq!(get(&rig), 0.5);
        rig.pick(knob, &format!("{tag}.tone.menu"), "createAutomationClip");
        let id = rig.app().session.project.channels[channel].id;
        let target = Target::ChannelParam { channel: id, param: piano::TONE };
        assert!(rig.app().session.project.automation.iter().any(|clip| clip.target == target), "{}", rig.app().status);
    }

    #[test]
    fn knobs_fill_rows_of_six_unless_the_table_has_its_own_shape() {
        assert_eq!(grid(&[], 6, 8), [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (0, 1), (1, 1)]);
        assert!(grid(&[], 6, 0).is_empty());
        // Whatever a shape leaves out goes on in rows of the usual length; one it has too much of is cut.
        assert_eq!(grid(&[2, 0], 3, 6), [(0, 0), (1, 0), (0, 1), (0, 2), (1, 2), (2, 2)]);
        assert_eq!(grid(&[4, 4], 6, 5), [(0, 0), (1, 0), (2, 0), (3, 0), (0, 1)]);
        for kind in PluginKind::ALL {
            let (shape, count) = (kind.rows(), kind.params().len());
            assert!(shape.is_empty() || shape.iter().sum::<usize>() == count, "{kind:?}: the rows cover the table");
            // Pages, where there are any, show every parameter once, and none has more rows than the tallest window has room for.
            let mut paged: Vec<usize> = kind.pages().iter().flat_map(|(_, on)| on.iter().copied()).collect();
            paged.sort_unstable();
            assert!(kind.pages().is_empty() || paged == (0..count).collect::<Vec<_>>(), "{kind:?}: the pages cover the table");
            assert!(kind.pages().iter().all(|(name, on)| !name.is_empty() && on.len() <= 3 * COLUMNS), "{kind:?}");
            let cells = grid(shape, COLUMNS, count);
            assert_eq!(cells.len(), count, "{kind:?}");
            if shape.is_empty() {
                assert!(cells.iter().enumerate().all(|(i, cell)| *cell == (i % COLUMNS, i / COLUMNS)), "{kind:?}");
            }
        }
        // The multiband compressor: a row per band, then the crossovers and the timing.
        let cells = grid(PluginKind::Multiband.rows(), COLUMNS, PluginKind::Multiband.params().len());
        assert_eq!((cells[8], cells[9], cells[12]), ((2, 2), (0, 3), (3, 3)));
    }

    #[test]
    fn a_soundfont_preset_is_searched_for_and_chosen_from_the_list() {
        use loopcraft_dsp::{Preset, SoundFont};
        let mut session = loopcraft_engine::Session::default();
        let preset = |name: &str, bank, program| Preset { name: name.into(), bank, program, regions: Vec::new() };
        let presets =
            vec![preset("Grand Piano", 0, 0), preset("Bright Piano", 0, 1), preset("Marimba", 0, 12), preset("Strings", 0, 48), preset("Standard Kit", 128, 0)];
        session.add_soundfont("gm.sf2", SoundFont { name: "GM".into(), presets, ..SoundFont::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "gm.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let list = format!("plugin.Channel({channel}).instrument");
        let get = |rig: &crate::rig::Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
        // Every preset by bank and program; a click chooses one.
        rig.click(&list);
        assert!((0..5).all(|n| rig.has(&format!("{list}.{n}"))) && rig.has(&format!("{list}.search")));
        rig.click(&format!("{list}.2"));
        rig.frames(2);
        assert_eq!(get(&rig), 2.0);
        assert!(!rig.has(&format!("{list}.0")), "the list closes on a choice");
        // Typed into, the list narrows; the arrows walk what is left and Enter chooses, as one undo step.
        rig.click(&list);
        rig.frames(2);
        rig.text("piano");
        rig.frames(2);
        assert!(rig.has(&format!("{list}.0")) && rig.has(&format!("{list}.1")) && !rig.has(&format!("{list}.2")));
        let steps = rig.app().session.history().0.len();
        rig.key("ArrowDown");
        rig.key("Enter");
        rig.frames(2);
        assert_eq!((get(&rig), rig.app().session.history().0.len()), (1.0, steps + 1));
        // A bank:program number narrows it too; Esc closes it and changes nothing.
        rig.click(&list);
        rig.frames(2);
        rig.text("128:");
        rig.frames(2);
        assert!(rig.has(&format!("{list}.4")) && !rig.has(&format!("{list}.0")));
        rig.key("Escape");
        rig.frames(2);
        assert!(!rig.has(&format!("{list}.4")));
        assert_eq!(get(&rig), 1.0);
        rig.run("edit.undo", json!({}));
        assert_eq!(get(&rig), 2.0);
    }

    #[test]
    fn the_preset_list_stays_open_reveals_the_keyed_row_and_marks_what_plays() {
        use loopcraft_dsp::{Preset, SoundFont};
        let mut session = loopcraft_engine::Session::default();
        let presets = (0..60).map(|n| Preset { name: format!("Sound {n}"), bank: 0, program: n, regions: Vec::new() }).collect();
        session.add_soundfont("long.sf2", SoundFont { name: "Long".into(), presets, ..SoundFont::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "long.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let list = format!("plugin.Channel({channel}).instrument");
        let row = |n: usize| format!("{list}.{n}");
        let seen = |rig: &crate::rig::Rig, n: usize| rig.has(&row(n)) && !rig.app().out_of_sight(&row(n));
        let get = |rig: &crate::rig::Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
        // A click in the search field keeps the list open, and typing still narrows it.
        rig.click(&list);
        rig.frames(2);
        rig.text("sound");
        rig.frames(2);
        rig.click(&format!("{list}.search"));
        rig.frames(2);
        assert!(rig.has(&row(0)) && rig.has(&format!("{list}.search")), "the list closed on a click in its field");
        // (Wherever the click left the caret, an x makes a word no preset has.)
        rig.text("x");
        rig.frames(2);
        assert!(rig.has(&format!("{list}.search")) && !rig.has(&row(0)), "the edit did not reach the open list");
        rig.key("Escape");
        rig.frames(2);
        // End reaches a row far below the view and scrolls it into sight; Home goes back to the top.
        rig.click(&list);
        rig.frames(2);
        rig.key("End");
        rig.frames(3);
        assert!(seen(&rig, 59) && !seen(&rig, 0), "End left the last row out of sight");
        rig.key("Home");
        rig.frames(3);
        assert!(seen(&rig, 0) && !seen(&rig, 59), "Home left the first row out of sight");
        // A search typed from the bottom (every row still matches) goes back to the first match,
        // in sight, and that is what Enter chooses.
        rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 30}));
        rig.key("End");
        rig.frames(3);
        rig.text("sound");
        rig.frames(3);
        assert!(seen(&rig, 0) && !seen(&rig, 59), "the search left its first match out of sight");
        rig.key("Enter");
        rig.frames(2);
        assert_eq!(get(&rig), 0.0);
        rig.click(&list);
        rig.frames(2);
        rig.key("End");
        rig.frames(3);
        rig.key("Enter");
        rig.frames(2);
        assert_eq!(get(&rig), 59.0);
        // A knob past a short font's last preset plays the last one: the list starts on it.
        rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 200}));
        rig.click(&list);
        rig.frames(3);
        assert!(seen(&rig, 59), "the list did not open on the preset that plays");
        rig.key("Enter");
        rig.frames(2);
        assert_eq!(get(&rig), 59.0);
    }

    #[test]
    fn the_preset_list_opens_on_the_playing_preset_in_a_small_window() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        use loopcraft_dsp::{Preset, SoundFont};
        let mut session = loopcraft_engine::Session::default();
        let presets = (0..60).map(|n| Preset { name: format!("Sound {n}"), bank: 0, program: n, regions: Vec::new() }).collect();
        session.add_soundfont("long.sf2", SoundFont { name: "Long".into(), presets, ..SoundFont::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "long.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        session.execute("channel.param", &json!({"channel": channel, "param": "preset", "value": 59})).unwrap();
        // 1024 × 600 pixels at two pixels a point: the list has far less room than its usual height.
        let mut rig = crate::rig::Rig::sized(session, 1.0 / 60.0, egui::vec2(512.0, 300.0), 2.0, |app| app);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let list = format!("plugin.Channel({channel}).instrument");
        rig.click(&list);
        rig.frames(3);
        let last = format!("{list}.59");
        assert!(rig.has(&last), "the playing preset was not laid out");
        let screen = rig.h.ctx.content_rect();
        assert!(screen.contains_rect(rig.rect(&last)), "the playing preset is below the window: {:?} in {screen:?}", rig.rect(&last));
        let row = rig.h.get_by_role_and_label(Role::MenuItemRadio, "000:059  Sound 59").accesskit_node();
        assert_eq!(row.data().is_selected(), Some(true));
        let pointed = rig.h.query_all_by(|n| n.role() == Role::TextInput).filter_map(|n| n.accesskit_node().data().active_descendant());
        assert_eq!(pointed.collect::<Vec<_>>(), vec![row.locate().0], "the search field does not point at the playing preset");
    }

    #[test]
    fn the_preset_list_walks_from_a_row_never_chooses_a_hidden_row_and_reveals_a_row_clicked_by_id() {
        use loopcraft_dsp::{Preset, SoundFont};
        let mut session = loopcraft_engine::Session::default();
        let presets = (0..60).map(|n| Preset { name: format!("Sound {n}"), bank: 0, program: n, regions: Vec::new() }).collect();
        session.add_soundfont("long.sf2", SoundFont { name: "Long".into(), presets, ..SoundFont::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "long.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let list = format!("plugin.Channel({channel}).instrument");
        let row = |n: usize| format!("{list}.{n}");
        let seen = |rig: &crate::rig::Rig, n: usize| rig.has(&row(n)) && !rig.app().out_of_sight(&row(n));
        let get = |rig: &crate::rig::Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
        // End from a row given the keyboard (Tab) brings the last row into sight; Enter chooses it.
        rig.click(&list);
        rig.key("Tab");
        assert!(seen(&rig, 0) && !seen(&rig, 59));
        rig.key("End");
        assert!(seen(&rig, 59), "End from a row left the last row out of sight");
        rig.key("Enter");
        assert_eq!(get(&rig), 59.0);
        // The wheel takes the highlight out of sight: Enter chooses a row in sight, not the hidden one.
        rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 0}));
        rig.click(&list);
        rig.key("ArrowDown");
        rig.send("ui.scroll", json!({"id": row(1), "dy": -10000.0}));
        rig.frames(8);
        assert!(!seen(&rig, 1) && seen(&rig, 59), "the wheel did not scroll to the bottom");
        let in_sight: Vec<f32> = (0..60).filter(|n| seen(&rig, *n)).map(|n| n as f32).collect();
        rig.key("Enter");
        assert!(get(&rig) != 1.0 && in_sight.contains(&get(&rig)), "Enter chose {} with {in_sight:?} in sight", get(&rig));
        // A click by id on a row out of sight scrolls to it first, then chooses it.
        rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 0}));
        rig.click(&list);
        assert!(rig.app().out_of_sight(&row(59)), "the last row is not registered out of sight");
        rig.click(&row(59));
        assert_eq!(get(&rig), 59.0);
    }

    #[test]
    fn a_jump_past_the_preset_lists_view_stays_there_and_enter_chooses_only_a_row_shown_highlighted() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        use loopcraft_dsp::{Preset, SoundFont};
        let mut session = loopcraft_engine::Session::default();
        let presets = (0..60).map(|n| Preset { name: format!("Sound {n}"), bank: 0, program: n, regions: Vec::new() }).collect();
        session.add_soundfont("long.sf2", SoundFont { name: "Long".into(), presets, ..SoundFont::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "long.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let list = format!("plugin.Channel({channel}).instrument");
        let row = |n: usize| format!("{list}.{n}");
        let get = |rig: &crate::rig::Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
        let seen =
            |rig: &crate::rig::Rig, n: usize| rig.has(&row(n)) && !rig.app().out_of_sight(&row(n)) && rig.h.ctx.content_rect().contains_rect(rig.rect(&row(n)));
        let number = |label: Option<String>| label.and_then(|l| l.rsplit(' ').next()?.parse::<usize>().ok());
        let highlighted = |rig: &crate::rig::Rig| {
            let rows = rig.h.query_all_by(|n| n.role() == Role::MenuItemRadio).map(|n| n.accesskit_node());
            let rows: Vec<_> = rows.filter(|n| n.data().is_selected() == Some(true)).filter_map(|n| number(n.label())).collect();
            rows.first().copied()
        };
        let on_row = |rig: &crate::rig::Rig| {
            let node = rig.h.query_by(|n| n.is_focused() && n.role() == Role::MenuItemRadio)?;
            number(node.accesskit_node().label())
        };
        // One wheel jump far past the view, from a row with the keyboard (Tab) or from the search
        // field: the list stays where the jump took it, with the highlight on a row in sight.
        for (tab, dy) in [(true, 10000.0), (false, 10000.0), (true, 500.0), (true, -500.0), (false, -500.0)] {
            rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 30}));
            rig.click(&list);
            if tab {
                rig.key("Tab");
            }
            assert!(seen(&rig, 30) && !seen(&rig, 0), "tab {tab}: the list did not open on 30");
            rig.send("ui.scroll", json!({"id": row(30), "dy": dy}));
            rig.frames(8);
            assert!(!seen(&rig, 30), "tab {tab}, dy {dy}: the list went back to 30 after the jump");
            let at = highlighted(&rig);
            assert!(at.is_some_and(|n| seen(&rig, n)), "tab {tab}, dy {dy}: the highlight {at:?} is out of sight");
            if tab {
                assert_eq!(on_row(&rig), at, "tab {tab}, dy {dy}: the keyboard was left on another row than the highlight");
            }
            rig.key("Escape");
        }
        // Enter a frame or a few after the jump, before or after the row it highlights is drawn,
        // chooses only a row the list has shown highlighted, or nothing yet.
        for wait in 1..=4 {
            rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 30}));
            rig.click(&list);
            let _ = rig.post("ui.scroll", json!({"id": row(30), "dy": 10000.0}));
            let mut shown = Vec::new();
            for _ in 0..wait {
                rig.frames(1);
                shown.extend(highlighted(&rig));
            }
            let _ = rig.post("ui.key", json!({"key": "Enter"}));
            rig.frames(1);
            shown.extend(highlighted(&rig));
            rig.frames(23);
            let chose = get(&rig) as usize;
            assert!(chose == 30 || shown.contains(&chose), "after {wait} frames Enter chose {chose}, with {shown:?} shown highlighted");
            if rig.has(&format!("{list}.search")) {
                rig.key("Escape");
            }
        }
    }

    #[test]
    fn every_key_keeps_the_preset_lists_highlight_keyboard_and_view_on_one_row() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        use loopcraft_dsp::{Preset, SoundFont};
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Start {
            Search,
            Row,
            Scrolled,
            RowScrolled,
        }
        for (size, scale) in [(egui::vec2(1400.0, 900.0), 1.0), (egui::vec2(512.0, 300.0), 2.0)] {
            let mut session = loopcraft_engine::Session::default();
            let presets = (0..60).map(|n| Preset { name: format!("Sound {n}"), bank: 0, program: n, regions: Vec::new() }).collect();
            session.add_soundfont("long.sf2", SoundFont { name: "Long".into(), presets, ..SoundFont::default() });
            session.execute("channel.add", &json!({"kind": "sound-font", "sample": "long.sf2"})).unwrap();
            let (channel, id) = (session.channel, session.project.channels[session.channel].id);
            let mut rig = crate::rig::Rig::sized(session, 1.0 / 60.0, size, scale, |app| app);
            rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
            rig.frames(3);
            let list = format!("plugin.Channel({channel}).instrument");
            let row = |n: usize| format!("{list}.{n}");
            let get = |rig: &crate::rig::Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
            let seen = |rig: &crate::rig::Rig, n: usize| {
                rig.has(&row(n)) && !rig.app().out_of_sight(&row(n)) && rig.h.ctx.content_rect().contains_rect(rig.rect(&row(n)))
            };
            let number = |label: Option<String>| label.and_then(|l| l.rsplit(' ').next()?.parse::<usize>().ok());
            // The row marked selected for a screen reader, which the accent outline paints.
            let highlighted = |rig: &crate::rig::Rig| {
                let rows = rig.h.query_all_by(|n| n.role() == Role::MenuItemRadio).map(|n| n.accesskit_node());
                let rows: Vec<_> = rows.filter(|n| n.data().is_selected() == Some(true)).filter_map(|n| number(n.label())).collect();
                assert!(rows.len() <= 1, "more than one row is highlighted: {rows:?}");
                rows.first().copied()
            };
            let field = egui::Id::unique((list.as_str(), "search"));
            let in_search = |rig: &crate::rig::Rig| rig.h.ctx.memory(|m| m.has_focus(field));
            let on_row = |rig: &crate::rig::Rig| {
                let node = rig.h.query_by(|n| n.is_focused() && n.role() == Role::MenuItemRadio)?;
                number(node.accesskit_node().label())
            };
            for start in [Start::Search, Start::Row, Start::Scrolled, Start::RowScrolled] {
                for key in ["ArrowDown", "ArrowUp", "PageDown", "PageUp", "End", "Home", "Enter"] {
                    let case = format!("{start:?} then {key} at {scale}×");
                    rig.run("channel.param", json!({"channel": channel, "param": "preset", "value": 30}));
                    rig.click(&list);
                    if matches!(start, Start::Row | Start::RowScrolled) {
                        rig.key("Tab");
                        let at = highlighted(&rig);
                        assert!(
                            !in_search(&rig) && at.is_some() && on_row(&rig) == at,
                            "{case}: Tab gave the keyboard to {:?}, not the highlight {at:?}",
                            on_row(&rig)
                        );
                    }
                    if matches!(start, Start::Scrolled | Start::RowScrolled) {
                        let dy = if start == Start::Scrolled { -10000.0 } else { 10000.0 };
                        let shown = (0..60).find(|n| seen(&rig, *n)).unwrap_or(30);
                        rig.send("ui.scroll", json!({"id": row(shown), "dy": dy}));
                        rig.frames(8);
                    }
                    let from = highlighted(&rig).unwrap_or_else(|| panic!("{case}: nothing is highlighted"));
                    assert!(seen(&rig, from), "{case}: the highlight {from} starts out of sight");
                    let to = match key {
                        "ArrowDown" => (from + 1).min(59),
                        "ArrowUp" => from.saturating_sub(1),
                        "PageDown" => (from + 12).min(59),
                        "PageUp" => from.saturating_sub(12),
                        "End" => 59,
                        "Home" => 0,
                        _ => from,
                    };
                    if key != "Enter" {
                        rig.key(key);
                        assert_eq!(highlighted(&rig), Some(to), "{case}: from {from}");
                        assert!(seen(&rig, to), "{case}: {to} is highlighted out of sight");
                        // The keyboard stays where it was, in the field or on the highlighted row.
                        let keyboard = if on_row(&rig).is_some() && !in_search(&rig) { on_row(&rig) } else { None };
                        assert!(in_search(&rig) || keyboard == Some(to), "{case}: the keyboard is on {keyboard:?}, not {to}");
                        if start == Start::Row {
                            assert_eq!(keyboard, Some(to), "{case}: the keyboard did not go along with the highlight");
                        }
                    }
                    rig.key("Enter");
                    assert_eq!(get(&rig), to as f32, "{case}: Enter chose another row than the one highlighted in sight");
                    assert!(!rig.has(&row(to)), "{case}: the list stayed open");
                }
            }
        }
    }
}
