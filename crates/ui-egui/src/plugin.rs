//! Plugin editors. One generic editor body serves every instrument and effect, in the floating dock
//! group of its `Panel::Plugin`: a cell (a dial, or a button stepping through choices) per entry of
//! the plugin's parameter table, in rows of six unless the table has its own shape. A plugin that
//! plays a file adds its sample well above the cells, the parametric equalizer its response curve,
//! the spectrum analyser what it measures, the loudness meter and the tuner what they read, the
//! Peak Controller what it drives ([`crate::plots`]). A plugin with more parameters than fit one
//! window names pages ([`PluginKind::pages`]): a row of tabs then picks which of them the cells
//! show, and the sampler draws the envelope a page shapes beside its cells. The Drum Pads show
//! their pads and the cells of one pad at a time ([`crate::pads`]).
//! An instrument's editor ends in a strip that opens on its channel's note settings (polyphony, cut
//! groups, arpeggiator, echoes, timing, tuning and levels), laid out from their table the same way.

use craft::audio::ui::controls::{ParamCell, ParamControl, ParamLayout};
use craft::behavior::{ColumnWidth, SelectionChange, keyed};
use craft::theme::Variant;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{
    Bind, CollectionEvent, Entry, Gap, LeastWidth, MemoProps, MemoView, Pad, PopupKind, Props as _, Show as _, ShowCollection as _, ShowContainer as _, Sizing,
    Trigger,
};
use craft::ui::display::{Divider, Elide, Picture, PictureSize, Shade, Text};
use craft::ui::layout::{CellAlign, GridFit, RowAlign, empty_cell};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::{ChosenOption, ThumbAspect};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::Select;
use craft::ui::primitives::{HAlign, PaintShape, StrokeWidth};
use craft::ui::runtime::env::{Env, Label, with_env};
use craft::ui::runtime::focus::FocusRequest;
use craft::ui::style::{SurfaceKind, TypeRole};
use craft::ui::tabs::{Tab, TabKind, TabStrip, TabWidth};
use craft::ui::text::TextField;
use craft::ui::value_drag::{DialFill, DialSize};
use egui::{CornerRadius, Rect, Response, Ui, pos2, vec2};
use loopcraft_project::{
    ChannelSettings, Hosted, ParamDesc, Plugin, PluginKind, Project, envelope_controller, loudness, parametric_eq as peq, soundfont, tuner,
};
use serde_json::{Value, json};

use crate::glyphs::Icon;
use crate::{LoopcraftApp, PluginTarget, gesture, mixer, pads, plots, widgets};
use loopcraft_engine::userpresets;

/// The cells of a row where the plugin's table names no shape of its own.
const COLUMNS: usize = 6;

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

/// Where `target`'s plugin is in `project`, and the plugin; `None` when it is gone. The one
/// resolution of an open editor: its body, its title and the follow step go by it.
fn located(project: &Project, target: PluginTarget) -> Option<(Place, &Plugin)> {
    match target {
        PluginTarget::Channel(id) => project.channels.iter().enumerate().find(|(_, c)| c.id == id).map(|(i, c)| (Place::Channel(i), &c.plugin)),
        PluginTarget::Effect(i, s) => project.mixer.get(i).and_then(|track| track.effects.get(s)).map(|fx| (Place::Effect(i, s), &fx.plugin)),
    }
}

/// Runs the follow and retain step of the open plugin windows without drawing, once per frame
/// before the desk and again in each pass of the desk (`dock::follow_view`), which a command run in
/// an earlier pass of the frame may have changed: when the project changed, by whatever path, every window follows its plugin
/// or closes with it, and a window whose plugin has gone closes. The page an editor shows moves
/// with it. The dock group follows its panel, `Panel::Plugin(target)`, so no position is kept here.
pub(crate) fn follow_windows(app: &mut LoopcraftApp) {
    let project = app.session.project.clone();
    if let Some(then) = app.plugins_held.changed(&project) {
        let mut moved = Vec::new();
        app.plugin_windows.retain_mut(|window| {
            let Some(now) = follow(&then, &project, *window) else { return false };
            if now != *window {
                moved.push((*window, now));
            }
            *window = now;
            true
        });
        let pages: Vec<(PluginTarget, usize)> = moved.iter().filter_map(|(was, now)| app.plugin_pages.remove(was).map(|page| (*now, page))).collect();
        app.plugin_pages.extend(pages);
    }
    app.plugin_windows.retain(|window| located(&project, *window).is_some());
    let open = &app.plugin_windows;
    app.plugin_pages.retain(|target, _| open.contains(target));
}

/// The title of the plugin's window: `"{name} ({kind})"` for a channel's instrument and
/// `"{kind} ({mixer track})"` for an effect; `None` when the target is gone.
pub(crate) fn title(app: &LoopcraftApp, target: PluginTarget) -> Option<String> {
    let project = &app.session.project;
    let (place, plugin) = located(project, target)?;
    Some(match place {
        Place::Channel(i) => format!("{} ({})", project.channels.get(i)?.name, plugin.kind.label()),
        Place::Effect(i, _) => format!("{} ({})", plugin.kind.label(), mixer::insert_name(&app.session, i)),
    })
}

/// The floating-group body of `Panel::Plugin(target)`: the preset button, the plugin's own display,
/// the page tabs, the parameter cells and, for an instrument, its channel's settings. A target
/// whose plugin is not there shows nothing until the follow step moves or closes its window.
pub(crate) fn editor_body(app: &mut LoopcraftApp, ui: &mut Ui, target: PluginTarget) {
    let project = app.session.project.clone();
    // A command earlier in this pass moved or removed the plugin: the follow step (`follow_windows`) moves the window
    // with it or closes it.
    let Some((place, plugin)) = located(&project, target) else { return };
    let tag = format!("plugin.{place:?}");
    if let Some(hosted) = plugin.hosted.as_deref() {
        return installed(app, ui, place, &tag, hosted);
    }
    // Simultaneous editors have separate measurements even when both open on their first page.
    let _ = widgets::built_apart(|| Stack::new().id_salt(("plugin", target)).gap(Gap::Stack)).show(ui, |ui, _| {
        presets(app, ui, place, plugin, &tag);
        display(app, ui, &project, place, plugin, &tag);
        with_env(
            ui,
            |env| {
                env.values.set(DialSize::Panel);
            },
            |ui| {
                editor_parameters(app, ui, &project, target, place, plugin, &tag);
                if let Place::Channel(index) = place {
                    channel_settings(app, ui, &project, index, &tag);
                }
            },
        );
    });
}

/// Editors whose parameter tables have a fixed set of controls. Tabs, pad selection,
/// metering, file pickers and hosted editors keep their usual passes.
fn fixed_grids(kind: PluginKind) -> bool {
    kind.pages().is_empty() && matches!(kind, PluginKind::DrumSynth | PluginKind::TripleOsc | PluginKind::Pluck | PluginKind::Maximizer)
}

#[derive(MemoProps)]
struct ParameterInputs<'a> {
    tag: &'a str,
    kind: &'static str,
    values: &'a [f32],
    menu_pass: Option<u64>,
    #[memo_props(
        covered_by = "values",
        reason = "the view id names the target, tag names its row or slot, kind selects the table, values cover every cell and app receives edits"
    )]
    editor: (&'a mut LoopcraftApp, &'a Project, PluginTarget, Place, &'a Plugin),
}

/// Keep only the parameter row. The preset bar and displays run independently.
/// The key reads the same project snapshot as the cells even during a preset change.
fn editor_parameters(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, target: PluginTarget, place: Place, plugin: &Plugin, tag: &str) {
    if !fixed_grids(plugin.kind) {
        return parameters(app, ui, project, target, place, plugin, tag);
    }
    let values = plugin.params.get(..plugin.kind.params().len()).unwrap_or(&plugin.params);
    let menu_pass = crate::widgets::menu_or_modal_open(ui.ctx()).then(|| ui.ctx().cumulative_pass_nr());
    let inputs = ParameterInputs { tag, kind: plugin.kind.id(), values, menu_pass, editor: (app, project, target, place, plugin) };
    MemoView::new(("plugin.parameters", target), inputs, |inputs, ui| {
        let (app, project, target, place, plugin) = &mut inputs.editor;
        parameters(app, ui, project, *target, *place, plugin, inputs.tag);
    })
    .shown_out_of_view()
    .show(ui);
}

/// The page the editor of `target` shows, of a plugin with pages: the one last picked, clamped to
/// the pages there are.
fn page_of(app: &LoopcraftApp, target: PluginTarget, plugin: &Plugin) -> usize {
    app.plugin_pages.get(&target).copied().unwrap_or(0).min(plugin.kind.pages().len().saturating_sub(1))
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

/// Sets one parameter of the plugin at `place`; the one way to set a plugin parameter. `drag` is
/// the undo merge key of the gesture the value came from ([`gesture::steps`]), so a drag is one
/// undo step; `None` makes a step of its own.
pub(crate) fn set_param(app: &mut LoopcraftApp, place: Place, param: &str, value: f32, drag: Option<String>) {
    let (command, mut params) = param_command(place);
    params["param"] = json!(param);
    params["value"] = json!(value);
    if let Some(drag) = drag {
        params["drag"] = json!(drag);
    }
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

/// The preset button and its menu: the factory presets of this kind of plugin, then the user's own
/// (each a submenu: load, rename, delete), then the entry that saves the settings as one.
fn presets(app: &mut LoopcraftApp, ui: &mut Ui, place: Place, plugin: &Plugin, tag: &str) {
    let kind = plugin.kind;
    let factory: Vec<&'static str> = loopcraft_engine::presets::of(kind).map(|preset| preset.name).collect();
    let count = factory.len() + userpresets::of(kind, app.session.viewer()).len();
    // The entire bar opens the menu, including its caption. Its centre follows the centre of the plot below.
    let value = format!("{count} to choose from");
    let opener = Button::new("Presets")
        .painted(format!("PRESETS  {value}"))
        .value(value)
        .align(HAlign::Start)
        .trailing_icon(Icon::Down.id())
        .sizing(Sizing::FillWidth)
        .automation_key(format!("{tag}.presets"))
        .popup(PopupKind::Menu)
        .tooltip("Presets: click to choose one, or to save these settings as your own")
        .show(ui);
    // What was picked: a preset to load, or one of the user's to rename or delete, or to save one.
    let (mut chosen, mut renamed, mut deleted, mut save) = (None::<String>, None::<String>, None::<String>, false);
    let menu = format!("{tag}.presets.menu");
    let _ = Menu::new("Presets").automation_key(menu.clone()).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
        for name in &factory {
            if MenuItem::new(*name).automation_key(format!("{menu}.{}", widgets::menu_id(name))).show(ui).ran {
                chosen = Some(name.to_string());
            }
        }
        if !factory.is_empty() {
            Divider::horizontal().show(ui);
        }
        // The engine keeps the listing and refreshes it when a preset is saved, renamed or deleted.
        let own = widgets::listed_once(ui, &format!("{menu}.{}", kind.id()), || userpresets::of(kind, app.session.viewer()));
        for (n, name) in own.iter().enumerate() {
            let _ = Menu::submenu_row_keyed(ui, name.clone(), format!("{menu}.own{n}"), true, None, |ui, _| {
                if MenuItem::new("Load").automation_key(format!("{menu}.own{n}.load")).show(ui).ran {
                    chosen = Some(name.clone());
                }
                if MenuItem::new("Rename…").automation_key(format!("{menu}.own{n}.rename")).show(ui).ran {
                    renamed = Some(name.clone());
                }
                if MenuItem::new("Delete").automation_key(format!("{menu}.own{n}.delete")).show(ui).ran {
                    deleted = Some(name.clone());
                }
            });
        }
        if !own.is_empty() {
            Divider::horizontal().show(ui);
        }
        save |= MenuItem::new("Save preset…").automation_key(format!("{menu}.save")).show(ui).ran;
    });
    let (_, here) = param_command(place);
    if let Some(name) = chosen {
        let mut params = here.clone();
        params["name"] = json!(name);
        app.exec("preset.apply", params);
    }
    if let Some(name) = renamed {
        app.ask("Rename preset", &name, "preset.rename", json!({"kind": kind.id(), "from": name}));
    }
    if let Some(name) = deleted {
        app.exec("preset.delete", json!({"kind": kind.id(), "name": name}));
    }
    if save {
        app.ask("Save preset", "", "preset.save", here);
    }
}

/// Matches a SoundFont preset when every whitespace-separated word appears in its name or
/// `bank:program` number (unpadded or zero-padded to three digits, e.g. `128:` or `000:012`).
fn preset_matches(preset: &loopcraft_dsp::Preset, words: &[&str]) -> bool {
    if words.is_empty() {
        return true;
    }
    let name = preset.name.to_lowercase();
    let num = format!("({}:{})", preset.bank, preset.program);
    let padded = format!("{:03}:{:03}", preset.bank, preset.program);
    words.iter().all(|word| name.contains(word) || num.contains(word) || padded.contains(word))
}

/// The player's named presets follow the knob order. Bank and program distinguish namesakes.
pub(crate) fn soundfont_picker(app: &mut LoopcraftApp, ui: &mut Ui, channel: usize, plugin: &Plugin, tag: &str) {
    let Some(sf) = app.session.soundfont(&plugin.sample).cloned() else { return };
    let Some(d) = plugin.kind.params().get(soundfont::PRESET) else { return };
    let count = sf.presets.len();
    let knob = plugin.get(soundfont::PRESET);
    let current = (knob.round() as usize).min(count.saturating_sub(1));
    let Some(preset) = sf.preset(current) else { return };
    let label = |p: &loopcraft_dsp::Preset| format!("{} ({}:{})", p.name, p.bank, p.program);
    let value = format!("{} / {count}  {}", current + 1, label(preset));
    let id = format!("{tag}.instrument");
    let was_open = app.soundfont_menu == Some(channel);
    let opener = Button::new("SoundFont preset")
        .painted(format!("SoundFont preset  {value}"))
        .value(value)
        .trailing_icon(Icon::Down.id())
        .automation_key(id.clone())
        .popup(PopupKind::Menu)
        .expanded(was_open)
        .tooltip("SoundFont preset: choose an instrument by name, bank and program")
        .sizing(Sizing::FillWidth)
        .show(ui);
    let limit = d.max as usize + 1;
    let mut picked = None;
    let menu = Menu::new("Instruments").automation_key(format!("{id}.menu")).opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
        if !was_open {
            app.soundfont_search.clear();
        }
        // The search box opens ready to type into: Enter chooses the first match, and
        // Up/Down move real keyboard focus into the menu rows so the menu reveals focused
        // rows and exposes them to assistive technology.
        let field = TextField::search("Search presets", Bind::bound(&mut app.soundfont_search))
            .placeholder("Search name or bank:program…")
            .submits()
            .up_down_reports()
            .automation_key(format!("{id}.search"))
            .sizing(Sizing::FillWidth)
            .default_stop()
            .show(ui);
        Divider::horizontal().show(ui);
        if count > limit {
            Text::new(format!("The player can select the first {limit} presets")).show(ui);
        }
        let query = app.soundfont_search.trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches: Vec<(usize, &loopcraft_dsp::Preset)> = sf.presets.iter().take(limit).enumerate().filter(|(_, p)| preset_matches(p, &words)).collect();
        if field.submitted
            && let Some(&(first, _)) = matches.first()
        {
            picked = Some(first);
            // The field is no menu row: its pick closes the list as a row's would.
            Menu::close_after_pick(ui);
        }
        let focus_row = match field.up_down {
            Some(false) => matches.first().map(|&(i, _)| i),
            Some(true) => matches.last().map(|&(i, _)| i),
            None => None,
        };
        for &(i, preset) in &matches {
            let mut row = MenuItem::new(craft::keymap::mnemonic::literal(&label(preset))).radio_mark(i == current).automation_key(format!("{id}.{i}"));
            if focus_row == Some(i) {
                row = row.request_focus(FocusRequest::Take);
            }
            if row.show(ui).ran {
                picked = Some(i);
            }
        }
        if matches.is_empty() {
            Text::new("No preset matches that search.").shade(Shade::Muted).show(ui);
        }
    });
    // The stack also measures the player without opening any overlays. Only a
    // real menu pass or an explicit close changes the button's expanded state.
    if menu.inner.is_some() && menu.output.closed.is_none() {
        app.soundfont_menu = Some(channel);
    } else if menu.output.closed.is_some() && app.soundfont_menu == Some(channel) {
        app.soundfont_menu = None;
        app.soundfont_search.clear();
    }
    if let Some(i) = picked.filter(|&i| knob != i as f32) {
        // A menu choice is one undo step, independent of any knob gesture.
        app.exec("channel.param", json!({"channel": channel, "param": d.id, "value": i}));
    }
}

/// What a plugin shows between its preset button and its cells: the pads of a kit, the sample of a
/// plugin that plays a file, the equalizer's curve, the analyser's spectrum, the meters' readings,
/// what a Peak Controller drives.
fn display(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, place: Place, plugin: &Plugin, tag: &str) {
    match (plugin.kind, place) {
        (PluginKind::DrumPads, Place::Channel(i)) => pads::section(app, ui, i, plugin, tag),
        (PluginKind::Convolution, Place::Effect(..)) => plots::impulse_well(app, ui, place, plugin, tag),
        (PluginKind::ParametricEq, _) => plots::equalizer(app, ui, place, plugin, tag),
        (PluginKind::Analyser, Place::Effect(..)) => plots::spectrum(app, ui, place, plugin, tag),
        (PluginKind::Loudness | PluginKind::Tuner, Place::Effect(insert, slot)) => readings(app, ui, (insert, slot), plugin),
        (PluginKind::PeakController, Place::Effect(insert, slot)) => link_row(app, ui, project, (insert, slot), tag),
        (kind, _) if kind.takes_sample() => plots::sample_well(app, ui, place, plugin, tag),
        _ => {}
    }
}

/// A Peak Controller's link: like linking a hardware controller, the other way round, it waits and
/// takes the next knob that moves; a secondary click unlinks. Beside it, what it drives.
fn link_row(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, (insert, slot): (usize, usize), tag: &str) {
    let driven = project.mixer.get(insert).and_then(|track| track.effects.get(slot)?.link.as_ref());
    let waiting = app.session.controllers.linking == Some((insert, slot));
    // A bar across the window: the key at the start, what it drives at the end.
    let _ = widgets::built_apart(|| Stack::new().surface(SurfaceKind::Raised).fill_width()).show(ui, |ui, _| {
        let _ = widgets::built_apart(|| Row::new().fill_width().align(RowAlign::SpaceBetween)).show(ui, |ui, _| {
            let button = Button::new("Link to…")
                .painted("LINK TO…")
                .automation_key(format!("{tag}.link"))
                .variant(Variant::GHOST)
                .tooltip("Link to…: click, then move a knob or fader. Right-click unlinks")
                .show(ui);
            // The row can run again after measuring. Build its label on every pass.
            let what = match driven {
                _ if waiting => Text::new("Move a knob or fader").tone(Tone::Accent),
                Some(driven) => Text::new(loopcraft_engine::controllers::target_name(&app.session, driven)),
                None => Text::new("Nothing yet").shade(Shade::Muted),
            };
            what.show(ui);
            if button.clicked() {
                app.exec("mixer.linkEffect", json!({"insert": insert, "slot": slot, "learn": !waiting}));
            } else if button.context {
                app.exec("mixer.linkEffect", json!({"insert": insert, "slot": slot, "clear": true}));
            }
        });
    });
}

/// The parameter cells: the page tabs of a plugin with pages, then the cells of the page shown (of
/// a kit, the selected pad's and the kit's own), laid out as the plugin's table shapes them, and
/// beside them the envelope the page shapes.
fn parameters(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, target: PluginTarget, place: Place, plugin: &Plugin, tag: &str) {
    let (pages, page) = (plugin.kind.pages(), page_of(app, target, plugin));
    let kit = plugin.kind == PluginKind::DrumPads;
    let shown: Vec<usize> = match pages.get(page) {
        _ if kit => {
            let channel = match place {
                Place::Channel(i) => project.channels.get(i).map_or(0, |c| c.id),
                Place::Effect(..) => 0,
            };
            pads::shown(pads::selected(app, channel))
        }
        Some((_, on)) => on.to_vec(),
        None => (0..plugin.kind.params().len()).collect(),
    };
    if !pages.is_empty() {
        let order: Vec<usize> = (0..pages.len()).collect();
        // The active page uses the desk accent. Keep the radio marks in the preset menu.
        let strip = with_env(
            ui,
            |overrides| {
                overrides.values.set(ChosenOption::Accent);
            },
            |ui| {
                TabStrip::new("Pages").kind(TabKind::Filled).width(TabWidth::Even).shown(page).show_items(ui, &keyed(&order, |n| *n), &mut |n, _| {
                    let name = pages.get(*n).map_or("", |(name, _)| *name);
                    Tab::new(name).automation_key(format!("{tag}.page.{}", name.to_lowercase())).tooltip(format!("{name}: show these settings"))
                })
            },
        );
        for event in strip.response.events {
            let picked = match event {
                CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.last().copied(),
                CollectionEvent::Selection { change: SelectionChange::Toggle(key), .. } => Some(key),
                _ => None,
            };
            if let Some(page) = picked {
                app.plugin_pages.insert(target, page);
            }
        }
    }
    // The equalizer's table is a row per property, so each column of cells is a band.
    let columns = if plugin.kind == PluginKind::ParametricEq { peq::BANDS } else { COLUMNS };
    let cells = grid(if kit { pads::ROWS } else { plugin.kind.rows() }, columns, shown.len());
    let used = cells.iter().map(|(column, _)| column + 1).max().unwrap_or(0);
    // A page stands in the window its plugin's widest page makes.
    let used = if pages.is_empty() { used } else { used.max(COLUMNS) };
    let named = pages.get(page).map(|(name, _)| *name);
    // The preset bar, meters and channel summary fill the width this row measures. Even an effect
    // with one dial needs a dialog's room for the readings above it.
    let least = LeastWidth::Dialog.points(&Env::of(ui).tokens);
    let _ = widgets::built_apart(|| Row::new().least_points(least).align(RowAlign::Center).gap(Gap::Section)).show(ui, |ui, _| {
        knob_grid(app, ui, project, (place, plugin, tag), named, &shown, &cells, used);
        if !pages.is_empty() {
            plots::envelope(app, ui, place, plugin, tag);
        }
    });
}

/// Dials and choice buttons share the same top line. A dial's value below its caption
/// must not push a neighbouring choice button down.
fn parameter_grid(columns: usize, width: ColumnWidth) -> Grid {
    Grid::of_columns(vec![width; columns]).fit(GridFit::Fixed).cells(CellAlign::Top).gap(Gap::Stack)
}

/// The cells of `shown` (indices into the plugin's table) at the column and row `cells` gives each,
/// in a grid of `columns`: a cell the shape leaves out of a row stays empty. Each cell sets its
/// parameter; a dial's secondary click offers its automation clip and controller link. The cells of
/// the page `named` are a group to a screen reader, named as its tab is.
fn knob_grid(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    project: &Project,
    (place, plugin, tag): (Place, &Plugin, &str),
    named: Option<&str>,
    shown: &[usize],
    cells: &[(usize, usize)],
    columns: usize,
) {
    let kit = plugin.kind == PluginKind::DrumPads;
    let params = plugin.kind.params();
    // A long channel picker should widen only its own column.
    let width = if plugin.kind == PluginKind::EnvelopeController { ColumnWidth::Content } else { ColumnWidth::Even };
    // The equalizer has a dial per band in every row, with no choice buttons. Include the grid gap in
    // its pitch so the five bands do not push the master strip out of view. Longer captions can still grow.
    let tokens = &Env::of(ui).tokens;
    let pitch = LeastWidth::StripLarge.points(tokens);
    let cell_width = if plugin.kind == PluginKind::ParametricEq { pitch - tokens.space.gap.stack } else { pitch };
    let grid = parameter_grid(columns, width);
    let grid = match named {
        Some(name) => grid.label(name.to_string()),
        None => grid,
    };
    let _ = grid.show(ui, |ui, _| {
        // The grid places its cells row-major: the cell at (column, row) is the `row * columns + column`th.
        let mut placed = 0;
        for (&i, &(column, row)) in shown.iter().zip(cells) {
            let Some(listed) = params.get(i) else { continue };
            let at = row * columns + column;
            for _ in placed..at {
                empty_cell(ui);
            }
            placed = at + 1;
            let (id, d) = if kit { pads::knob(tag, i, listed) } else { (format!("{tag}.{}", listed.id), *listed) };
            // An Envelope Controller's channel is picked from the rack by name, not turned to.
            let turned = if plugin.kind == PluginKind::EnvelopeController && i == envelope_controller::CHANNEL {
                channel_picker(ui, &id, &d, project, plugin.get(i))
            } else {
                cell(ui, &id, &d, plugin.get(i), false, cell_width)
            };
            if d.choices.is_empty()
                && let Some(response) = &turned.response
            {
                let mut picked = None;
                let _ = Menu::context(d.name, response).show(ui, |ui, _| picked = mixer::target_menu(ui, &id, automation_target(project, place, i)));
                if let Some((command, params)) = picked {
                    app.exec(command, params);
                }
            }
            for (value, drag) in turned.steps {
                set_param(app, place, listed.id, value, drag);
            }
        }
    });
}

/// How a dial turns over a parameter's range: a range of many octaves (a frequency in Hz)
/// logarithmically, any other in a straight line. The dial turns from 0 to 1.
#[derive(Clone, Copy)]
struct Taper {
    min: f32,
    max: f32,
    /// The octaves of a logarithmic range; 0 for a straight one.
    octaves: f32,
}

impl Taper {
    fn of(d: &ParamDesc) -> Self {
        let octaves = if d.min > 0.0 && d.max / d.min >= 500.0 { (d.max / d.min).log2() } else { 0.0 };
        Taper { min: d.min, max: d.max, octaves }
    }

    /// How far round the dial `value` stands.
    fn turn(self, value: f32) -> f32 {
        if self.octaves > 0.0 { (value / self.min).log2() / self.octaves } else { (value - self.min) / (self.max - self.min).max(1e-9) }
    }

    /// The value the dial `turn` round stands for.
    fn value(self, turn: f32) -> f32 {
        if self.octaves > 0.0 { self.min * 2f32.powf(turn * self.octaves) } else { self.min + turn * (self.max - self.min) }
    }
}

/// A cell's edit this pass: its control's response, for the menu that hangs from it (none when the
/// cell repainted its last paint), and each value it set, in the parameter's own units, with the
/// undo merge key of its gesture.
struct Turned {
    response: Option<Response>,
    steps: Vec<(f32, Option<String>)>,
}

/// The units a dial's 0..1 turn is given in: the dial snaps to whole units.
const TURN_UNITS: f64 = 1000.0;

/// One parameter's cell, `id` naming its gesture: a dial over its range, its value under it, or
/// for a parameter with choices a button showing the chosen one that steps through them. `whole`
/// values show and step as whole numbers.
fn cell(ui: &mut Ui, id: &str, d: &ParamDesc, value: f32, whole: bool, width: f32) -> Turned {
    widgets::built_apart(|| Row::new().theme(crate::theme::Part::Cell.scope(ui)).least_points(width).align(RowAlign::Center))
        .show(ui, |ui, _| parameter(ui, id, d, value, whole))
        .inner
        .unwrap_or_else(|| Turned { response: None, steps: Vec::new() })
}

fn parameter(ui: &mut Ui, id: &str, d: &ParamDesc, value: f32, whole: bool) -> Turned {
    if d.choices.is_empty() {
        let taper = Taper::of(d);
        let text = if whole || value.abs() >= 100.0 { format!("{value:.0}") } else { format!("{value:.2}") };
        // The framework's cell snaps its dial to whole units of the range, so the 0..1 turn is given in
        // thousandths: a unit is a thousandth of the dial's travel.
        let reset = f64::from(taper.turn(d.default)) * TURN_UNITS;
        let turn = Bind::given(f64::from(taper.turn(value)) * TURN_UNITS).reset(reset);
        // A bipolar knob rests at twelve o'clock. Compare after applying the taper, within one dial step.
        let fill = if (reset - TURN_UNITS / 2.0).abs() < 1.0 { DialFill::FromCentre } else { DialFill::FromStart };
        let edit = ParamCell::new(d.name, ParamControl::Dial(turn, 0.0..=TURN_UNITS))
            .dial_fill(fill)
            .shift_fine_arrows(true)
            .dial_key_step(TURN_UNITS * craft::behavior::nav::STEP_SHARE)
            .gap(Gap::Tight)
            .layout(ParamLayout::CaptionBelow)
            .value_text(text)
            .tooltip(format!("{}: drag, double-click to reset", d.name))
            .automation_key(id)
            .show(ui);
        let steps = gesture::steps::<f64>(&edit.events, id).into_iter().map(|(turn, key)| (taper.value((turn / TURN_UNITS) as f32), key)).collect();
        Turned { response: Some(edit.response), steps }
    } else {
        let choices: Vec<Label> = d.choices.iter().map(|choice| Label::from(*choice)).collect();
        let at = (if whole { value.round() } else { value }).max(0.0) as usize;
        let edit = ParamCell::new(d.name, ParamControl::Steps(Bind::given(at), &choices))
            .step_well(LeastWidth::StripLarge)
            .gap(Gap::Tight)
            .layout(ParamLayout::CaptionBelow)
            .tooltip("Click for the next choice, right-click for the previous")
            .automation_key(id)
            .show(ui);
        // A `Steps` edit reports the chosen index as a number.
        let steps = gesture::steps::<f64>(&edit.events, id).into_iter().map(|(at, key)| (at as f32, key)).collect();
        Turned { response: Some(edit.response), steps }
    }
}

/// The channel an Envelope Controller listens to, in a cell of its grid: a select of None (0), then
/// each channel of the rack by its number and name, over the parameter's name. Its open list lays
/// out only the rows in sight, however long the rack is. The pick is the channel's number.
fn channel_picker(ui: &mut Ui, id: &str, d: &ParamDesc, project: &Project, value: f32) -> Turned {
    let held = if value.is_finite() { value.round().max(0.0) as usize } else { 0 };
    let rows = project.channels.len().min(d.max as usize);
    let entries: Vec<Entry<usize>> = std::iter::once(Entry::new(0, "None").key("none"))
        .chain(project.channels.iter().take(rows).enumerate().map(|(row, ch)| {
            let number = row + 1;
            Entry::new(number, format!("{number} {}", ch.name)).key(format!("ch{number}"))
        }))
        .collect();
    let mut chosen = held;
    let mut response = None;
    let _ = widgets::built_apart(|| Stack::new().gap(Gap::Tight)).show(ui, |ui, _| {
        let edit = Select::new(d.name, Bind::bound(&mut chosen), &entries)
            .automation_key(id)
            .tooltip("Channel: the channel whose notes start the envelope (with Trigger set to Channel); right-click to automate or link a controller")
            .show(ui);
        Text::new(d.name).show(ui);
        response = Some(edit.response);
    });
    let steps = if chosen == held { Vec::new() } else { vec![(chosen as f32, None)] };
    Turned { response, steps }
}

/// An instrument's channel settings: a disclosure that shows or hides them (what is set in there,
/// or the layer the channel is, beside it), and under it, while open, a cell per setting.
fn channel_settings(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, index: usize, tag: &str) {
    let Some(channel) = project.channels.get(index) else { return };
    let open = app.session.view.channel_settings;
    // What the bar says: the layer, if the channel is one, else what is in there.
    let layered: Vec<&str> = channel.settings.layer.iter().filter_map(|id| project.channels.iter().find(|c| c.id == *id)).map(|c| c.name.as_str()).collect();
    let summary = match (layered.is_empty(), open) {
        (false, _) => format!("Layer: {}", layered.join(", ")),
        (true, true) => "Hide".to_string(),
        (true, false) => "Polyphony, cut, arpeggio, echo, time, tuning".to_string(),
    };
    // A bar across the foot of the window, which shows or hides them: its name at the start, what is in there at the end.
    let _ = widgets::built_apart(|| Stack::new().surface(SurfaceKind::Raised).fill_width()).show(ui, |ui, _| {
        let _ = widgets::built_apart(|| Row::new().fill_width().align(RowAlign::SpaceBetween)).show(ui, |ui, _| {
            let edit = Button::new("Channel settings")
                .painted("CHANNEL")
                .expanded(open)
                .automation_key(format!("{tag}.channel"))
                .variant(Variant::GHOST)
                .tooltip("Channel settings: polyphony, cut groups, arpeggiator, echoes, timing, tuning and levels. Click to show or hide")
                .show(ui);
            if edit.clicked() {
                app.exec("view.channelSettings", json!({}));
            }
            Text::new(summary.clone()).role(TypeRole::Label).elide(Elide::End).show(ui);
        });
    });
    if !open {
        return;
    }
    let values = std::array::from_fn(|i| (ChannelSettings::FIELDS[i].get)(&channel.settings));
    let mut inputs = SettingsInputs { index, tag, values, app };
    if fixed_grids(channel.plugin.kind) {
        MemoView::new(("plugin.channel.settings", channel.id), inputs, settings_grid).shown_out_of_view().show(ui);
    } else {
        settings_grid(&mut inputs, ui);
    }
}

#[derive(MemoProps)]
struct SettingsInputs<'a> {
    index: usize,
    tag: &'a str,
    values: [f32; ChannelSettings::FIELDS.len()],
    #[memo_props(covered_by = "values", reason = "the cells read only their input values and send edits to the app")]
    app: &'a mut LoopcraftApp,
}

/// The disclosure and the layer names stay live above the settings grid.
fn settings_grid(inputs: &mut SettingsInputs<'_>, ui: &mut Ui) {
    let width = LeastWidth::StripLarge.points(&Env::of(ui).tokens);
    let _ = parameter_grid(COLUMNS, ColumnWidth::Even).show(ui, |ui, _| {
        for (field, &current) in ChannelSettings::FIELDS.iter().zip(&inputs.values) {
            let id = format!("{}.channel.{}", inputs.tag, field.desc.id);
            for (value, drag) in cell(ui, &id, &field.desc, current, field.whole, width).steps {
                let mut params = json!({"channel": inputs.index, field.desc.id: value});
                if let Some(drag) = drag {
                    params["drag"] = json!(drag);
                }
                inputs.app.exec("channel.settings", params);
            }
        }
    });
}

/// An installed plugin's editor: what it is, whether it plays, the parameters it lets automation
/// drive (a pick makes a clip of one, on the playlist) and the button that shows its own editor,
/// where its knobs are.
fn installed(app: &mut LoopcraftApp, ui: &mut Ui, place: Place, tag: &str, hosted: &Hosted) {
    let made = if hosted.vendor.is_empty() { hosted.format.label().to_string() } else { format!("{} · {}", hosted.vendor, hosted.format.label()) };
    // The copy the song plays, and what became of it.
    let hosts = app.session.with_renderer(|r| r.hosts());
    let handle = hosts.get(hosted.uid).and_then(|shared| shared.try_lock().ok().map(|plugin| plugin.handle())).filter(|handle| *handle != 0);
    let (status, open) = {
        let host = app.plugin_host.as_ref();
        let status = match (handle, hosts.failure(hosted.uid)) {
            (Some(handle), _) => host.and_then(|host| host.stopped(handle)).map_or_else(|| "Loaded".to_string(), |why| format!("Stopped after {why}")),
            (None, Some(why)) => why.to_string(),
            (None, None) => "Loading…".to_string(),
        };
        (status, handle.is_some_and(|handle| host.is_some_and(|host| host.editor_open(handle))))
    };
    // Those of the copy of this very plugin: until it is loaded, none (not the parameters of one the channel or slot
    // had before under the same uid).
    let (ids, names): (Vec<u32>, Vec<String>) =
        hosts.params_of(hosted).unwrap_or_default().iter().filter(|param| param.automatable).map(|param| (param.id, param.name.clone())).unzip();
    let automate = format!("{tag}.automate");
    let _ = widgets::built_apart(|| Stack::new().pad(Pad::Regular)).show(ui, |ui, _| {
        Text::new(hosted.name.clone()).role(TypeRole::Title).show(ui);
        Text::new(made.clone()).shade(Shade::Muted).show(ui);
        Text::new(status.clone()).shade(Shade::Muted).show(ui);
        if names.is_empty() {
            Text::new("No parameters to automate").shade(Shade::Muted).show(ui);
        } else {
            let list = Button::new("Automate a parameter…")
                .trailing_icon(Icon::Down.id())
                .popup(PopupKind::Menu)
                .automation_key(automate.clone())
                .sizing(Sizing::FillWidth)
                .tooltip("Make an automation clip of one of the plugin's parameters")
                .show(ui);
            // However many it lists, each can be reached: the menu scrolls.
            let mut picked = None;
            let _ = Menu::new("Automate a parameter").opened_by(&list.response, Trigger::Press).show(ui, |ui, _| {
                for (n, name) in names.iter().enumerate() {
                    if MenuItem::new(name.clone()).automation_key(format!("{automate}.{n}")).show(ui).ran {
                        picked = Some(n);
                    }
                }
            });
            if let Some(&param) = picked.and_then(|n| ids.get(n)) {
                let target = plugin_param_target(&app.session.project, place, param);
                app.exec("automation.add", json!({"target": target, "place": true}));
            }
        }
        let button = Button::new(if open { "Editor shown" } else { "Show editor" })
            .automation_key(format!("{tag}.editor"))
            .sizing(Sizing::FillWidth)
            .tooltip("Show the plugin's own editor, where its controls are")
            .show(ui);
        if button.clicked() {
            let shown = match (handle, app.plugin_host.as_mut()) {
                (Some(handle), Some(host)) => host.open_editor(handle, &hosted.name),
                (None, _) => Err(format!("{} is not loaded", hosted.name)),
                (_, None) => Err("this build of LoopCraft does not show plugin editors".to_string()),
            };
            match shown {
                Ok(()) => app.session.plugin_editor_shown(hosted.uid),
                Err(why) => app.status = why,
            }
        }
    });
}

/// What the measuring effect in a slot of a mixer track measured, as it came with the frame's
/// [`loopcraft_engine::Snapshot`]. The first time there is nothing yet: it is asked for from the
/// next frame on, for as long as the effect's window is open: no hold of the renderer of its own,
/// and room for `room` numbers made here, once, not while the renderer is held.
pub(crate) fn heard<'a>(app: &'a mut LoopcraftApp, ui: &Ui, (insert, slot): (usize, usize), room: usize) -> Option<&'a [f32]> {
    match app.heard.spectra.iter().position(|(i, s, _)| (*i, *s) == (insert, slot)) {
        Some(found) => app.heard.spectra.get(found).map(|(.., measured)| &measured[..]),
        None => {
            app.heard.spectra.push((insert, slot, Vec::with_capacity(room)));
            ui.ctx().request_repaint();
            None
        }
    }
}

/// The loudness meter's and the tuner's display: a row of readings in a well, each a caption over
/// its value. The loudness meter shows how far the song's loudness is off its target; the tuner
/// the note, and under the row a needle for the cents it is off. A reading on its mark is in the
/// good tone, one off it in the accent, a true peak over full scale in the bad tone.
fn readings(app: &mut LoopcraftApp, ui: &mut Ui, at: (usize, usize), plugin: &Plugin) {
    let tuning = plugin.kind == PluginKind::Tuner;
    let count = if tuning { tuner::READINGS } else { loudness::READINGS };
    let read: Vec<f32> = heard(app, ui, at, count).filter(|read| read.len() == count).map_or_else(Vec::new, <[f32]>::to_vec);
    // Until the first readings come the cells show dashes, so the display keeps its size.
    let there = !read.is_empty();
    let value = |n: usize| read.get(n).copied().unwrap_or(0.0);
    let level = |n: usize| if !there || value(n) <= loudness::FLOOR { "–".to_string() } else { format!("{:.1}", value(n)) };
    let tint = |measured: bool, on: bool| match (measured, on) {
        (false, _) => Tone::Neutral,
        (true, true) => Tone::Good,
        (true, false) => Tone::Accent,
    };
    let (cells, needle, note, live) = if tuning {
        let (hz, cents) = (value(0), value(2));
        let sounding = hz > 0.0;
        let good = tint(sounding, cents.abs() < 5.0);
        let shown = |text: String| if sounding { text } else { "–".to_string() };
        let key = shown(crate::piano::key_name(value(1).clamp(0.0, 127.0) as u8));
        let cells = vec![("PITCH (Hz)", shown(format!("{hz:.1}")), Tone::Neutral), ("NOTE", key, good), ("CENTS", shown(format!("{cents:+.0}")), good)];
        (cells, sounding.then_some((cents, good)), None, sounding)
    } else {
        let off = value(2) - plugin.get(loudness::TARGET);
        let measured = there && value(2) > loudness::FLOOR;
        let good = tint(measured, off.abs() <= 1.0);
        let over = if there && value(3) > 0.0 { Tone::Bad } else { Tone::Neutral };
        let cells = vec![
            ("MOMENTARY", level(0), Tone::Neutral),
            ("SHORT-TERM", level(1), Tone::Neutral),
            ("INTEGRATED", level(2), good),
            ("TRUE PEAK (dB)", level(3), over),
        ];
        (cells, None, measured.then(|| (format!("{off:+.1} LU against the target"), good)), there && value(0) > loudness::FLOOR)
    };
    let _ = widgets::built_apart(|| Stack::new().surface(SurfaceKind::Well).pad(Pad::Control).fill_width()).show(ui, |ui, _| {
        let _ = widgets::built_apart(|| Row::new().fill_width().align(RowAlign::SpaceBetween)).show(ui, |ui, _| {
            for (name, text, tone) in &cells {
                let _ = Stack::new().gap(Gap::None).show(ui, |ui, _| {
                    Text::new(*name).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                    Text::new(text.clone()).role(TypeRole::Title).tone(*tone).show(ui);
                });
            }
        });
        if let Some((cents, tone)) = needle {
            tuning_needle(ui, cents, tone);
        }
        if let Some((text, tone)) = &note {
            Text::new(text.clone()).role(TypeRole::Caption).tone(*tone).show(ui);
        }
    });
    // The readings move for as long as there is sound: keep drawing until it has gone.
    if live {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// The tuner's needle across the well: the middle is in tune, the ends half a semitone off; the
/// dot is in the good tone on the mark, else in the accent.
fn tuning_needle(ui: &mut Ui, cents: f32, tone: Tone) {
    let off = cents.clamp(-50.0, 50.0) / 50.0;
    let good = matches!(tone, Tone::Good);
    let _ = Picture::painter("Tuning", ThumbAspect::new(24, 1), move |cx, rect: Rect| {
        cx.with_draw(|draw| {
            let track = Rect::from_center_size(rect.center(), vec2(rect.width(), rect.height() / 3.0));
            draw.fill(&PaintShape::Rect(track, CornerRadius::ZERO), draw.role(|c| c.line.divider));
            draw.stroke(&PaintShape::Path(vec![rect.center_top(), rect.center_bottom()]), StrokeWidth::Thin, draw.role(|c| c.line.mark));
            // The dot stays whole inside the track at either end.
            let reach = (rect.width() - rect.height()) / 2.0;
            let dot = pos2(rect.center().x + off * reach, rect.center().y);
            draw.fill(&PaintShape::Circle(dot, rect.height() / 2.0), draw.role(|c| if good { c.status.good.text } else { c.accent.indicator }));
        });
    })
    .extent(PictureSize::Fill)
    .show(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;
    use loopcraft_dsp::AudioBuffer;
    use loopcraft_project::sampler;

    #[test]
    fn dragging_a_band_to_the_presets_bar_centre_uses_the_middle_of_the_log_scale() {
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("mixer.select", json!({"insert": 1}));
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "parametric-eq"}));
        rig.h.state_mut().open_plugin(PluginTarget::Effect(1, 0));
        rig.frames(4);
        let tag = "plugin.Effect(1, 0)";
        let bar = rig.rect(&format!("{tag}.presets"));
        let node = rig.rect(&format!("{tag}.band1"));
        let before = rig.app().session.project.mixer[1].effects[0].plugin.clone();
        rig.drag(node.center(), bar.center());
        let edited = &rig.app().session.project.mixer[1].effects[0].plugin;
        let freq = &before.kind.params()[peq::FREQ];
        let middle = (freq.min * freq.max).sqrt();
        assert!((edited.get(peq::FREQ) - middle).abs() < 1.0, "the centre lands within a hertz of {middle}");
        assert_eq!(edited.get(peq::GAIN), before.kind.params()[peq::GAIN].max);
        assert_eq!(edited.get(peq::Q), before.get(peq::Q));
        rig.send("ui.key", json!({"key": "Z", "ctrl": true}));
        assert_eq!(rig.app().session.project.mixer[1].effects[0].plugin, before);

        // Both outer dials line up under the opener. A click on the caption side opens the same menu.
        let left = rig.rect(&format!("{tag}.band1_freq"));
        let right = rig.rect(&format!("{tag}.band5_freq"));
        let bottom = rig.rect(&format!("{tag}.band1_q"));
        assert!(bar.left() <= left.left() && bar.right() >= right.right());
        let span = right.center().x - left.center().x;
        let height = bottom.center().y - left.center().y;
        assert!((span - 2.0 * height).abs() < left.width(), "five bands by three rows keep a roughly square pitch");
        rig.click_at(pos2(left.center().x, bar.center().y), json!({}));
        assert!(rig.has(&format!("{tag}.presets.menu.save")));
    }

    #[test]
    fn a_channel_click_brings_its_open_editor_back_in_front_of_the_floating_rack() {
        use crate::rig::Rig;
        let mut session = loopcraft_engine::Session::default();
        session.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
        session.execute("view.layout", &json!({"tiled": false})).unwrap();
        session.execute("view.arrange", &json!({})).unwrap();
        let mut rig = Rig::windows(session, 1.0 / 60.0, |app| app);
        let id = rig.app().session.project.channels[0].id;
        let editor = crate::Panel::Plugin(PluginTarget::Channel(id));
        let front = |rig: &Rig| rig.app().desk.front();
        rig.click("rack.0.name");
        assert_eq!((rig.app().plugin_windows.as_slice(), front(&rig)), ([PluginTarget::Channel(id)].as_slice(), Some(editor)));
        // A press on the rack brings the rack in front of the editor, which stays open behind it.
        rig.click("panel.channelRack.titlebar");
        assert!(rig.app().plugin_windows.len() == 1 && front(&rig) != Some(editor));
        // The channel clicked again: its editor comes back in front.
        rig.click("rack.0.name");
        assert_eq!((rig.app().plugin_windows.as_slice(), front(&rig)), ([PluginTarget::Channel(id)].as_slice(), Some(editor)));
        // Minimised from its menu, clicking the channel again restores it and brings it back in front.
        let panel_key = format!("plugin.{:?}", PluginTarget::Channel(id));
        crate::tests_journeys::panel_row(&mut rig, &panel_key, "minimize");
        assert!(!rig.has("plugin.Channel(0).presets"));
        rig.click("rack.0.name");
        assert_eq!((rig.app().plugin_windows.as_slice(), front(&rig)), ([PluginTarget::Channel(id)].as_slice(), Some(editor)));
        assert!(rig.has("plugin.Channel(0).presets"));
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
    fn the_soundfont_player_picks_a_named_preset_with_the_keyboard() {
        use crate::rig::Rig;
        use egui::accesskit::Role;
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut session = loopcraft_engine::Session::default();
        let presets = [(0, "Piano"), (8, "Piano"), (9, "Piano & Strings")].map(|(bank, name)| loopcraft_dsp::Preset {
            name: name.into(),
            bank,
            program: 5,
            regions: Vec::new(),
        });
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
        press(&mut rig, Key::Enter);
        assert_eq!(rig.h.get_by_label("SoundFont preset").accesskit_node().data().is_expanded(), Some(true));
        assert!(rig.h.query_by_label("Piano & Strings (9:5)").is_some());
        assert!(rig.h.get_by_label("Search presets").accesskit_node().is_focused());
        press(&mut rig, Key::ArrowDown);
        assert!(rig.h.get_by_label("Piano (0:5)").accesskit_node().is_focused());
        press(&mut rig, Key::ArrowDown);
        assert!(rig.h.get_by_label("Piano (8:5)").accesskit_node().is_focused());
        press(&mut rig, Key::Escape);
        let selector = rig.h.get_by_role_and_label(Role::Button, "SoundFont preset").accesskit_node();
        assert!(selector.is_focused());
        assert_eq!(selector.data().is_expanded(), Some(false));
        assert_eq!(current(&rig), 0.0);
        press(&mut rig, Key::Enter);
        press(&mut rig, Key::ArrowDown);
        press(&mut rig, Key::ArrowDown);
        press(&mut rig, Key::Enter);
        assert_eq!(current(&rig), 1.0);
        assert_eq!(rig.h.get_by_role_and_label(Role::Button, "SoundFont preset").accesskit_node().data().value(), Some("2 / 3  Piano (8:5)"));
        rig.run("edit.undo", json!({}));
        assert_eq!(current(&rig), 0.0);
        assert_eq!(rig.h.get_by_role_and_label(Role::Button, "SoundFont preset").accesskit_node().data().value(), Some("1 / 3  Piano (0:5)"));
    }

    #[test]
    fn the_soundfont_player_filters_presets_by_name_and_number() {
        use crate::rig::Rig;
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut session = loopcraft_engine::Session::default();
        let presets = [(0, 0, "Grand Piano"), (0, 12, "Marimba"), (8, 5, "Piano & Strings"), (128, 0, "Standard Kit")]
            .map(|(bank, program, name)| loopcraft_dsp::Preset { name: name.into(), bank, program, regions: Vec::new() });
        session.add_soundfont("gm.sf2", loopcraft_dsp::SoundFont { presets: presets.into(), ..Default::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "gm.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let tag = format!("plugin.Channel({channel})");
        let opener = format!("{tag}.instrument");
        let search = format!("{opener}.search");
        let current = |rig: &Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);

        // Name search narrows rows while keeping original indices; arrows + Enter pick the second match.
        rig.click(&opener);
        assert!(rig.has(&search));
        rig.text("piano");
        assert!(rig.has(&format!("{opener}.0")) && rig.has(&format!("{opener}.2")));
        assert!(!rig.has(&format!("{opener}.1")) && !rig.has(&format!("{opener}.3")));
        rig.key("Down");
        assert!(rig.h.get_by_label("Grand Piano (0:0)").accesskit_node().is_focused());
        rig.key("Down");
        assert!(rig.h.get_by_label("Piano & Strings (8:5)").accesskit_node().is_focused());
        rig.key("Enter");
        assert_eq!(current(&rig), 2.0);
        assert!(!rig.has(&search));

        // Reopening clears the previous query and bank:program filtering matches unpadded numbers.
        rig.click(&opener);
        assert_eq!(rig.app().soundfont_search, "");
        assert!(rig.has(&format!("{opener}.0")) && rig.has(&format!("{opener}.3")));
        rig.text("128:");
        assert!(rig.has(&format!("{opener}.3")) && !rig.has(&format!("{opener}.0")));
        rig.key("Enter");
        assert_eq!(current(&rig), 3.0);

        // Zero-padded GM numbers match the exact bank:program pair.
        rig.click(&opener);
        rig.text("000:012");
        assert!(rig.has(&format!("{opener}.1")) && !rig.has(&format!("{opener}.0")) && !rig.has(&format!("{opener}.3")));
        rig.key("Enter");
        assert_eq!(current(&rig), 1.0);

        // Multi-word matching requires every word across name and number.
        rig.click(&opener);
        rig.text("piano 8:");
        assert!(rig.has(&format!("{opener}.2")) && !rig.has(&format!("{opener}.0")));
        rig.key("Escape");
        assert_eq!(rig.app().soundfont_search, "");
        assert!(rig.has(&format!("{opener}.0")) && rig.has(&format!("{opener}.3")));

        // No matches shows an empty state and Enter leaves the preset and open menu intact.
        rig.text("zzznomatch");
        assert!(rig.h.query_by_label("No preset matches that search.").is_some());
        rig.key("Enter");
        assert_eq!(current(&rig), 1.0);
        assert!(rig.has(&search));

        // Escape clears the query, then closes the menu without closing the player window.
        rig.key("Escape");
        rig.key("Escape");
        assert!(!rig.has(&search));
        assert!(rig.has(&opener));
        assert!(rig.h.get_by_role_and_label(Role::Button, "SoundFont preset").accesskit_node().is_focused());
    }

    #[test]
    fn the_soundfont_player_scrolls_long_filtered_matches_into_view_and_focus() {
        use crate::rig::Rig;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut session = loopcraft_engine::Session::default();
        let mut presets: Vec<loopcraft_dsp::Preset> =
            (0..80u16).map(|program| loopcraft_dsp::Preset { name: format!("Lead {program:02}"), bank: 0, program, regions: Vec::new() }).collect();
        presets.push(loopcraft_dsp::Preset { name: "Bass 00".into(), bank: 0, program: 80, regions: Vec::new() });
        session.add_soundfont("long.sf2", loopcraft_dsp::SoundFont { presets, ..Default::default() });
        session.execute("channel.add", &json!({"kind": "sound-font", "sample": "long.sf2"})).unwrap();
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(800.0, 420.0), 1.0, |app| app);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        let tag = format!("plugin.Channel({channel})");
        let opener = format!("{tag}.instrument");
        let search = format!("{opener}.search");
        let current = |rig: &Rig| rig.app().session.project.channels[channel].plugin.get(soundfont::PRESET);
        let visible = |rig: &Rig, key: &str| {
            let tree = rig.tree();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, rig.size());
            tree.find_key(key).into_iter().any(|node| !tree.clipped(node) && tree.bounds_of(node).is_some_and(|rect| window.contains_rect(rect)))
        };

        rig.click(&opener);
        rig.text("lead");
        assert!(!rig.has(&format!("{opener}.80")));
        let target = (0..80).find(|&i| !visible(&rig, &format!("{opener}.{i}"))).expect("list overflows viewport");
        assert!(target > 0 && target < 80);
        assert!(!visible(&rig, &format!("{opener}.79")));

        // First Down enters row 0 from the search box; the next `target` presses reach row `target`.
        for _ in 0..=target {
            rig.key("Down");
        }
        let target_key = format!("{opener}.{target}");
        assert!(visible(&rig, &target_key), "active row {target} should scroll into view");
        assert_eq!(rig.focused().as_deref(), Some(target_key.as_str()));
        assert!(rig.h.get_by_label(&format!("Lead {target:02} (0:{target})")).accesskit_node().is_focused());

        // End jumps to the last match, reveals it, exposes it as focused, and Enter picks it.
        rig.key("End");
        let last_key = format!("{opener}.79");
        assert!(visible(&rig, &last_key), "last row should scroll into view on End");
        assert_eq!(rig.focused().as_deref(), Some(last_key.as_str()));
        assert!(rig.h.get_by_label("Lead 79 (0:79)").accesskit_node().is_focused());
        rig.key("Enter");
        assert_eq!(current(&rig), 79.0);
        assert!(!rig.has(&search));
    }

    #[test]
    fn an_envelope_controllers_channel_is_picked_from_the_whole_rack_by_name() {
        use crate::rig::Rig;
        let mut session = loopcraft_engine::Session::default();
        session.execute("mixer.addEffect", &json!({"insert": 1, "kind": "envelope-controller"})).unwrap();
        // A rack far longer than the window is tall, and than a thousand rows.
        let project = std::sync::Arc::make_mut(&mut session.project);
        while project.channels.len() < 1005 {
            let at = project.channels.len();
            project.add_channel(loopcraft_project::Channel { name: format!("Extra {at}"), ..loopcraft_project::Channel::default() }).unwrap();
        }
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Effect(1, 0));
        rig.frames(3);
        let picker = "plugin.Effect(1, 0).channel";
        let set = |rig: &Rig| rig.app().session.project.mixer[1].effects[0].plugin.get(envelope_controller::CHANNEL);
        assert_eq!(set(&rig), 1.0);
        // None, then the channels of the rack by number and name, the keys reaching every one.
        rig.click(picker);
        rig.send("ui.key", json!({"key": "End"}));
        rig.send("ui.key", json!({"key": "Enter"}));
        assert_eq!(set(&rig), 1005.0);
        rig.click(picker);
        rig.send("ui.key", json!({"key": "Home"}));
        rig.send("ui.key", json!({"key": "Enter"}));
        assert_eq!(set(&rig), 0.0, "None is the first row");
        rig.click(picker);
        for _ in 0..3 {
            rig.send("ui.key", json!({"key": "ArrowDown"}));
        }
        rig.send("ui.key", json!({"key": "Enter"}));
        assert_eq!(set(&rig), 3.0);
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
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        assert!(rig.app().heard.spectra.is_empty(), "nothing is asked for while no meter is shown");
        for slot in 0..3 {
            rig.h.state_mut().open_plugin(PluginTarget::Effect(0, slot));
        }
        rig.frames(3);
        // The reverb measures nothing and asks for nothing.
        let heard = &rig.app().heard.spectra;
        assert_eq!(
            heard.iter().map(|(insert, slot, read)| (*insert, *slot, read.len())).collect::<Vec<_>>(),
            [(0, 0, loudness::READINGS), (0, 1, tuner::READINGS)]
        );
        assert!(heard[0].2[2] > -60.0 && heard[0].2[2] < 0.0 && heard[0].2[3] > -30.0, "the drum's loudness and peak: {:?}", heard[0].2);
        // Closed, they are no longer asked for.
        rig.h.state_mut().plugin_windows.clear();
        rig.frames(2);
        assert!(rig.app().heard.spectra.is_empty());
    }

    #[test]
    fn the_single_dial_meters_keep_each_reading_visible_under_its_caption() {
        use craft::ui::runtime::access::Role;

        for (kind, captions) in
            [("tuner", &["PITCH (Hz)", "NOTE", "CENTS"][..]), ("loudness", &["MOMENTARY", "SHORT-TERM", "INTEGRATED", "TRUE PEAK (dB)"][..])]
        {
            let mut session = loopcraft_engine::Session::default();
            session.execute("mixer.addEffect", &json!({"insert": 0, "kind": kind})).unwrap();
            let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
            let target = PluginTarget::Effect(0, 0);
            rig.h.state_mut().open_plugin(target);
            rig.frames(3);
            let panel = rig.rect(&format!("panel.plugin.{target:?}"));
            let tree = rig.tree();
            let labels = tree.with_role(Role::LABEL);
            let mut previous = panel.left();
            for &caption in captions {
                let bounds = labels
                    .iter()
                    .copied()
                    .filter(|&node| tree.name_of(node) == Some(caption))
                    .filter_map(|node| tree.bounds_of(node))
                    .find(|rect| panel.contains_rect(*rect))
                    .expect("visible meter caption");
                assert!(bounds.left() > previous, "{caption} overlaps its neighbour in {panel:?}");
                previous = bounds.right();
                assert!(
                    labels
                        .iter()
                        .copied()
                        .filter(|&node| tree.name_of(node) == Some("–"))
                        .filter_map(|node| tree.bounds_of(node))
                        .any(|value| panel.contains_rect(value) && value.top() >= bounds.bottom() && bounds.x_range().contains(value.center().x)),
                    "{caption} has no visible reading"
                );
            }
        }
    }

    #[test]
    fn settled_editor_grids_follow_external_edits_and_still_take_input() {
        use crate::rig::Rig;

        let mut session = loopcraft_engine::Session::default();
        session.execute("channel.add", &json!({"kind": "drum-synth", "at": 0})).unwrap();
        session.view.channel_settings = true;
        let target = PluginTarget::Channel(session.project.channels[0].id);
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(target);
        rig.frames(6);

        let tune = "plugin.Channel(0).tune";
        let poly = "plugin.Channel(0).channel.max_voices";
        let before = rig.value(tune).unwrap();
        let voices = rig.value(poly).unwrap();
        rig.run("channel.param", json!({"channel": 0, "param": "tune", "value": 5.0}));
        assert_ne!(rig.value(tune).unwrap(), before);
        assert_eq!(rig.value(poly).unwrap(), voices);
        rig.run("channel.settings", json!({"channel": 0, "max_voices": 4}));
        assert_ne!(rig.value(poly).unwrap(), voices);

        let param = PluginKind::DrumSynth.param_index("tune").unwrap();
        let read = |rig: &Rig| rig.app().session.project.channels[0].plugin.get(param);
        let start = read(&rig);
        rig.send("ui.focus", json!({"id": tune}));
        rig.key("ArrowUp");
        assert!(read(&rig) > start);
        rig.run("edit.undo", json!({}));
        assert_eq!(read(&rig), start);

        let mono = |rig: &Rig| rig.app().session.project.channels[0].settings.mono();
        let original = mono(&rig);
        rig.click("plugin.Channel(0).channel.mono");
        assert_ne!(mono(&rig), original);
        rig.click("plugin.Channel(0).channel");
        assert!(!rig.has(poly));
        rig.click("plugin.Channel(0).channel");
        assert!(rig.has(poly));
        assert_ne!(mono(&rig), original);
    }

    #[test]
    fn plugin_and_rack_dials_turn_the_same_fraction_on_each_key() {
        let mut session = loopcraft_engine::Session::default();
        session.execute("channel.add", &json!({"kind": "sampler", "at": 0})).unwrap();
        session.execute("channel.set", &json!({"channel": 0, "volume": 0.5})).unwrap();
        let target = PluginTarget::Channel(session.project.channels[0].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let turns = |rig: &mut crate::rig::Rig, key: &str, read: fn(&crate::rig::Rig) -> f32| {
            rig.send("ui.focus", json!({"id": key}));
            [egui::Modifiers::NONE, egui::Modifiers::ALT, egui::Modifiers::COMMAND, egui::Modifiers::SHIFT].map(|mods| {
                let before = read(rig);
                rig.h.key_press_modifiers(mods, egui::Key::ArrowUp);
                rig.frames(8);
                read(rig) - before
            })
        };
        let rack = turns(&mut rig, "rack.0.volume", |rig| rig.app().session.project.channels[0].volume);
        rig.h.state_mut().open_plugin(target);
        rig.frames(3);
        let plugin = turns(&mut rig, "plugin.Channel(0).gain", |rig| {
            let plugin = &rig.app().session.project.channels[0].plugin;
            Taper::of(&plugin.kind.params()[sampler::GAIN]).turn(plugin.get(sampler::GAIN))
        });
        assert!(0.0 < rack[1] && rack[1] < rack[0] && rack[0] < rack[2]);
        assert!((rack[3] - rack[1]).abs() < f32::EPSILON, "Shift and Alt both step finely");
        for (turn, expected) in plugin.into_iter().zip(rack) {
            assert!((turn - expected).abs() < f32::EPSILON, "plugin dial moved {turn} of its range, rack moved {expected}");
        }
    }

    #[test]
    fn the_sampler_filter_keeps_its_captions_with_their_knobs_in_a_small_room() {
        use craft::ui::runtime::access::Role;

        let mut session = loopcraft_engine::Session::default();
        session.execute("channel.add", &json!({"kind": "sampler"})).unwrap();
        let target = PluginTarget::Channel(session.project.channels[session.channel].id);
        let channel = session.channel;
        let key = |field: &str| format!("plugin.Channel({channel}).{field}");
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.set_size(vec2(960.0, 540.0));
        rig.h.state_mut().open_plugin(target);
        rig.frames(3);
        rig.click(&key("page.filter"));
        rig.frames(3);
        let panel = rig.rect(&format!("panel.plugin.{target:?}"));
        let tree = rig.tree();
        let caption = |name: &str, field: &str| {
            let knob = rig.rect(&key(field));
            let label = tree
                .with_role(Role::LABEL)
                .into_iter()
                .filter(|&node| tree.name_of(node) == Some(name))
                .filter_map(|node| tree.bounds_of(node))
                .find(|rect| panel.contains_rect(*rect))
                .expect("the caption is visible");
            assert!(label.top() > knob.bottom() && label.x_range().contains(knob.center().x), "{name}: {label:?} under {knob:?}");
            label
        };
        let choice = caption("Filter", "filter");
        let cutoff = caption("Cutoff", "cutoff");
        assert!((choice.center().y - cutoff.center().y).abs() < 1.0, "captions on one line: {choice:?} and {cutoff:?}");
        let resonance = caption("Resonance", "resonance");
        let track = caption("Key track", "key_track");
        assert!(track.left() - resonance.right() >= resonance.height() / 2.0, "separate captions: {resonance:?} and {track:?}");
        let plot = rig.rect(&key("envelope"));
        assert!(plot.left() > rig.rect(&key("filter_env")).right() && panel.contains_rect(plot));
        assert!(panel.contains_rect(rig.rect(&key("channel"))));

        // The short “Off” choice can be pressed beside the word, a quarter of the way to the next dial.
        let button = rig.rect(&key("filter"));
        let dial = rig.rect(&key("cutoff"));
        let press = button.center() + (dial.center() - button.center()) * 0.25;
        assert!(panel.contains_rect(button) && button.contains(press) && !button.intersects(dial));
        let param = PluginKind::Sampler.param_index("filter").unwrap();
        let before = rig.app().session.project.channels[channel].plugin.get(param);
        rig.click_at(press, json!({}));
        assert_ne!(rig.app().session.project.channels[channel].plugin.get(param), before);
        let changed = rig.rect(&key("filter"));
        assert!((changed.width() - button.width()).abs() < 1.0 && changed.contains(press), "a longer choice keeps the same target");
    }

    #[test]
    fn a_kit_opened_over_a_sampler_fits_both_channel_strips() {
        let mut session = loopcraft_engine::Session::default();
        session.add_sample("tone", AudioBuffer { sample_rate: 8000, channels: vec![vec![0.25; 800]] });
        session.execute("channel.add", &json!({"kind": "sampler", "sample": "tone"})).unwrap();
        let sampler = PluginTarget::Channel(session.project.channels[session.channel].id);
        session.execute("channel.add", &json!({"kind": "drum-pads"})).unwrap();
        session.execute("pads.load", &json!({"pad": 0, "path": "tone"})).unwrap();
        let kit = PluginTarget::Channel(session.project.channels[session.channel].id);
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        for target in [sampler, kit] {
            rig.h.state_mut().open_plugin(target);
            rig.frames(3);
        }
        for target in [sampler, kit] {
            let (place, _) = located(&rig.app().session.project, target).unwrap();
            let panel = rig.rect(&format!("panel.plugin.{target:?}"));
            let channel = rig.rect(&format!("plugin.{place:?}.channel"));
            assert!(panel.contains_rect(channel), "{target:?} clips its channel strip: {channel:?} in {panel:?}");
        }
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
        let grip = |name: &str| format!("plugin.Channel({channel}).wave.{name}");
        let get = |rig: &crate::rig::Rig, param: usize| rig.app().session.project.channels[channel].plugin.get(param);
        // No loop, no loop grips.
        assert!(rig.has(&grip("start")) && rig.has(&grip("end")), "the region's grips show");
        assert!(!rig.has(&grip("loopStart")) && !rig.has(&grip("loopEnd")), "no loop grips while the sampler does not loop");
        // The start dragged right moves right, as one undo step.
        let (start, end) = (rig.rect(&grip("start")).center(), rig.rect(&grip("end")).center());
        let (was, steps) = (get(&rig, sampler::START), rig.app().session.history().0.len());
        rig.drag(start, start + vec2((end.x - start.x) / 4.0, 0.0));
        assert!(get(&rig, sampler::START) > was, "the start moved right: {} from {was}", get(&rig, sampler::START));
        assert_eq!(rig.app().session.history().0.len(), steps + 1, "one drag is one undo step");
        // Looping, the loop's grips show; the end of the loop dragged left comes in.
        rig.run("channel.param", json!({"channel": channel, "param": "loop", "value": 1.0}));
        rig.frames(2);
        assert!(rig.has(&grip("loopStart")) && rig.has(&grip("loopEnd")), "the loop's grips show while it loops");
        let (loop_end, was) = (rig.rect(&grip("loopEnd")).center(), get(&rig, sampler::LOOP_END));
        rig.drag(loop_end, loop_end - vec2((end.x - start.x) / 2.0, 0.0));
        assert!(get(&rig, sampler::LOOP_END) < was, "the loop's end moved left: {} from {was}", get(&rig, sampler::LOOP_END));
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
}
