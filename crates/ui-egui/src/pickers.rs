//! The pickers and the small tool windows of the View and Options menus: the plugin and project
//! pickers (one host over the whole window), the generators and effects in use, the performance
//! monitor, the toolbar list, the debugging log and the script output (bodies in `in_use.rs` and
//! `scripts.rs`).
//!
//! Which of them is open is the engine's to say (`view.tools` in `engine.inspect`, see
//! `loopcraft_engine::views`); nothing here keeps state of its own.

use std::borrow::Cow;

use craft::audio::ui::meter::{LevelMeter, MeterZones};
use craft::behavior::{Axis, ColumnKey, ColumnWidth, DisplayOrder, ItemSource, SelectionChange};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::overlay::{Dismiss, Outside, OverlayFit, layer_room};
use craft::ui::contract::{
    Bind, CollectionEvent, ColumnSpec, LeastWidth, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, ToggleColumn,
};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::Row;
use craft::ui::list::{CellStatus, List, ListRow, RowEvent, ToggleCell, ToggleFace, ToggleState};
use craft::ui::runtime::env::{Label, with_env};
use craft::ui::runtime::focus::Initial;
use craft::ui::runtime::overlay::Backdrop;
use craft::ui::style::ModalBackdrop;
use craft::ui::text::TextField;
use egui::{Align2, Ui, vec2};
use loopcraft_engine::views::{self, Arrange, Picker, Tools};
use serde_json::{Value, json};

use crate::toolbar::WARN;
use crate::{LoopcraftApp, in_use, mixer, plugin_picker, project_picker, scripts, widgets};

/// Where the first tool window opens, from the workspace's top left corner.
const CASCADE_AT: egui::Vec2 = vec2(36.0, 36.0);
/// The first size of the script prompt and of the log, in controls.
const SCRIPTS_SIZE: egui::Vec2 = vec2(24.0, 16.0);
const LOG_SIZE: egui::Vec2 = vec2(22.0, 12.5);
/// The share of a read-out line its caption takes; the value has the rest.
const CAPTION_SHARE: f32 = 0.56;

const CAPTION: ColumnKey = ColumnKey::new("caption");
const VALUE: ColumnKey = ColumnKey::new("value");
const COMMAND: ColumnKey = ColumnKey::new("command");
const PARAMS: ColumnKey = ColumnKey::new("params");
const OUTCOME: ColumnKey = ColumnKey::new("outcome");
const SHOWN: ColumnKey = ColumnKey::new("shown");

/// The tool windows, in the order they cascade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Generators,
    Effects,
    Performance,
    Toolbars,
    Log,
    Scripts,
}

impl Tool {
    const ALL: [Tool; 6] = [Tool::Generators, Tool::Effects, Tool::Performance, Tool::Toolbars, Tool::Log, Tool::Scripts];

    /// The window's automation prefix: its window is `tool.<id>`, its controls `<id>.…`.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Tool::Generators => "generators",
            Tool::Effects => "effects",
            Tool::Performance => "performance",
            Tool::Toolbars => "toolbars",
            Tool::Log => "log",
            Tool::Scripts => "scripts",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Tool::Generators => "Generators in use",
            Tool::Effects => "Effects in use",
            Tool::Performance => "Performance monitor",
            Tool::Toolbars => "Toolbars",
            Tool::Log => "Debugging log",
            Tool::Scripts => "Script output",
        }
    }

    fn open(self, tools: &mut Tools) -> &mut bool {
        match self {
            Tool::Generators => &mut tools.generators,
            Tool::Effects => &mut tools.effects,
            Tool::Performance => &mut tools.performance,
            Tool::Toolbars => &mut tools.toolbars,
            Tool::Log => &mut tools.log,
            Tool::Scripts => &mut tools.script_output,
        }
    }
}

/// The open tool windows over the workspace `ui` has (its `max_rect`), each cascading from the
/// workspace's corner until it is moved, then the open picker. View ▸ Close all plugin editors is
/// taken here; aligning the editors and closing the unfocused windows are the desk's (`dock.rs`).
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    if app.session.view.tools.arrange == Some(Arrange::ClosePlugins) {
        app.session.view.tools.arrange = None;
        app.plugin_windows.clear();
    }
    let workspace = ui.max_rect();
    for (n, tool) in Tool::ALL.into_iter().enumerate() {
        let mut open = *tool.open(&mut app.session.view.tools);
        if !open {
            continue;
        }
        let step = craft::ui::runtime::env::Env::of(ui).tokens.size.control.md;
        let at = workspace.min + CASCADE_AT + egui::Vec2::splat(step) * n as f32;
        let window = widgets::tool_window(&format!("tool.{}", tool.id()), tool.title(), &mut open).first_place(at, Align2::LEFT_TOP);
        // The script prompt takes the focus as the window opens; the other bodies ask for none.
        let window = match tool {
            Tool::Scripts => widgets::opening(window.initial_focus(Initial::Field), ui, SCRIPTS_SIZE),
            Tool::Log => widgets::opening(window, ui, LOG_SIZE),
            _ => window,
        };
        let shown = window.show(ui, |ui, _| body(app, ui, tool));
        open &= !app.escaped(ui.ctx(), shown.output.response.id);
        if !open {
            *tool.open(&mut app.session.view.tools) = false;
        }
    }
    overlay(app, ui);
}

fn body(app: &mut LoopcraftApp, ui: &mut Ui, tool: Tool) {
    match tool {
        Tool::Generators | Tool::Effects => {
            widgets::fine().show(ui, |ui, _| in_use::body(app, ui, tool));
        }
        Tool::Performance => performance(app, ui),
        Tool::Toolbars => toolbars(app, ui),
        Tool::Log => log(app, ui),
        Tool::Scripts => {
            widgets::fine().fill().show(ui, |ui, _| scripts::body(app, ui));
        }
    }
}

/// The lines of a list, keyed by their place.
struct Lines<'a>(&'a [String]);

impl DisplayOrder<usize> for Lines<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.0.get(at).map(|line| Cow::Borrowed(line.as_str()))
    }
}

impl ItemSource<usize> for Lines<'_> {}

/// The line a click, a key or Enter picked in a single-selection list: what `Set` leads with, the
/// line `Toggle` names, the line clicked again; `Clear` picks none.
fn picked(events: &[CollectionEvent<usize, RowEvent>]) -> Option<usize> {
    events.iter().rev().find_map(|event| match event {
        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.last().copied(),
        CollectionEvent::Selection { change: SelectionChange::Toggle(key), .. } => Some(*key),
        CollectionEvent::Picked { key, .. } | CollectionEvent::Activate(key) => Some(*key),
        _ => None,
    })
}

/// How busy the audio thread is, what it is playing through, and where the effects are. The load
/// is the audio meter the desk's load well shows (1 is the whole of the time a block has), with
/// the same warning zone; each read-out is a line keyed `performance.<id>`, and each mixer track
/// with effects a line that selects it.
fn performance(app: &mut LoopcraftApp, ui: &mut Ui) {
    let (load, voices, rate) = (app.heard.load, app.heard.voices, app.heard.sample_rate);
    let average = format!("{:.0}%", load.average * 100.0);

    let block_ms = load.block as f32 * 1000.0 / rate.max(1.0);
    let output = if load.block == 0 { format!("{rate:.0} Hz") } else { format!("{rate:.0} Hz, {} frames ({block_ms:.1} ms)", load.block) };
    // The last two stand still on a healthy engine once it is warm: a block the callback could not
    // render because the renderer was held, and memory asked for on the render path, can each be heard.
    let read_outs = [
        ("load", "Audio load", average, "Audio load: the share of its time the engine takes to make the sound"),
        ("peak", "Peak load", format!("{:.0}%", load.peak * 100.0), "Peak load: the most a block has taken; at 100% it came late and can be heard"),
        ("voices", "Voices", voices.to_string(), "Voices: the notes and audio clips sounding now"),
        ("output", "Output", output, "Output: the device's sample rate and the size of the blocks it asks for"),
        (
            "contended",
            "Contended blocks",
            load.contended.to_string(),
            "Contended blocks: blocks left silent because the engine was held; it stands still on a healthy engine",
        ),
        (
            "allocations",
            "Allocation events",
            load.allocations.to_string(),
            "Allocation events: memory asked for while making sound; it stands still once the engine is warm",
        ),
    ];
    let captions: Vec<String> = read_outs.iter().map(|(_, caption, _, _)| (*caption).to_string()).collect();
    let columns = vec![
        ColumnSpec::new(CAPTION, Label::Empty, ColumnWidth::fill(CAPTION_SHARE)),
        ColumnSpec::new(VALUE, Label::Empty, ColumnWidth::fill(1.0 - CAPTION_SHARE)),
    ];
    let project = app.session.project.clone();
    let busy: Vec<(usize, usize)> = project.mixer.iter().enumerate().filter(|(_, m)| !m.effects.is_empty()).map(|(i, m)| (i, m.effects.len())).collect();
    let names: Vec<String> = busy.iter().map(|(insert, _)| mixer::insert_name(&app.session, *insert)).collect();
    let current = busy.iter().position(|(insert, _)| *insert == app.session.insert);
    let selection = craft::behavior::Selection::new(current.into_iter().collect(), current, current);
    let mut chosen = None;
    // The load bar, the read-outs and the effects by mixer track, in one inset.
    widgets::inset().sizing(Sizing::RoleWidth(LeastWidth::Dialog)).show(ui, |ui, _| {
        let _ = LevelMeter::new("Audio load", load.average).range(0.0..=1.0).zones(MeterZones::new(WARN, 1.0)).axis(Axis::X).show(ui);
        let _ = List::<usize>::new("Read-outs")
            .columns(columns.clone())
            .tooltip("How hard the engine is working")
            .automation_key("performance.readouts")
            .show_items(ui, &Lines(&captions), &mut |key, icx| {
                let (id, caption, value, hint) =
                    read_outs.get(*key).map_or(("", "", String::new(), ""), |(id, caption, value, hint)| (*id, *caption, value.clone(), *hint));
                ListRow::new(caption).cells(icx.cells()).cell(VALUE, value).tooltip(hint).automation_key(format!("performance.{id}"))
            });
        if !busy.is_empty() {
            let _ = Text::new("Effects by mixer track").show(ui);
        }
        let shown = List::<usize>::new("Effects by mixer track")
            .select(SelectMode::Single)
            .selection(Bind::given(selection.clone()))
            .columns(columns.clone())
            .empty("No effects in the mixer")
            .tooltip("The mixer tracks that hold effects: click one to select it")
            .automation_key("performance.list")
            .show_items(ui, &Lines(&names), &mut |key, icx| {
                let (insert, count) = busy.get(*key).copied().unwrap_or_default();
                let effects = format!("{count} effect{}", if count == 1 { "" } else { "s" });
                ListRow::new(names.get(*key).cloned().unwrap_or_default())
                    .cells(icx.cells())
                    .state(icx.row.clone())
                    .cell(VALUE, effects)
                    .cell_muted(VALUE)
                    .tooltip("Select this mixer track")
                    .automation_key(format!("performance.insert{insert}"))
            });
        chosen = picked(&shown.events).and_then(|key| busy.get(key).copied()).or(chosen);
    });
    if let Some((insert, _)) = chosen {
        app.exec("mixer.select", json!({"insert": insert}));
    }
    // The read-outs move while nothing else does.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
}

/// The toolbar's groups, each with whether it shows: the lamp column reads it.
struct Groups {
    names: Vec<String>,
    shown: Vec<bool>,
}

impl DisplayOrder<usize> for Groups {
    fn len(&self) -> usize {
        self.names.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.names.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.names.get(at).map(|name| Cow::Borrowed(name.as_str()))
    }
}

impl ItemSource<usize> for Groups {
    fn toggled(&self, at: usize, _column: &ColumnKey) -> bool {
        self.shown.get(at).copied().unwrap_or(false)
    }

    fn toggle_enabled(&self, at: usize, _column: &ColumnKey) -> bool {
        at < self.shown.len()
    }
}

/// A lamp before each toolbar group's name, in an inset: the ones lit are on the toolbar.
fn toolbars(app: &mut LoopcraftApp, ui: &mut Ui) {
    let groups = Groups {
        names: views::TOOLBARS.iter().map(|(_, name)| (*name).to_string()).collect(),
        shown: views::TOOLBARS.iter().map(|(id, _)| loopcraft_engine::prefs::toolbar_shown(id)).collect(),
    };
    let columns = vec![ColumnSpec::toggle(SHOWN, Label::Empty, ToggleColumn::default()), ColumnSpec::new(CAPTION, Label::Empty, ColumnWidth::fill(1.0))];
    let mut flipped = None;
    widgets::inset().sizing(Sizing::RoleWidth(LeastWidth::Dialog)).show(ui, |ui, _| {
        let shown = List::<usize>::new("Toolbars")
            .select(SelectMode::None)
            .header(false)
            .columns(columns.clone())
            .tooltip("The toolbar's groups: light one to show it")
            .automation_key("toolbars.list")
            .show_items(ui, &groups, &mut |key, icx| {
                let (id, name) = views::TOOLBARS.get(*key).copied().unwrap_or(("", ""));
                let on = groups.shown.get(*key).copied().unwrap_or(false);
                let lamp = ToggleCell::new(SHOWN, ToggleFace::Lamp, ToggleState::of(on), "Show {row} on the toolbar")
                    .tooltip("Show this group on the toolbar")
                    .key(format!("toolbars.{id}"));
                ListRow::new(name).cells(icx.cells()).state(icx.row.clone()).toggle(lamp)
            });
        for event in &shown.events {
            if let CollectionEvent::Toggle(edit) = event
                && let Some(cell) = edit.landed()
            {
                flipped = views::TOOLBARS.get(cell.key).map(|(id, _)| *id);
            }
        }
    });
    if let Some(group) = flipped {
        app.exec("view.toolbars", json!({"group": group}));
    }
}

/// The commands that ran last, newest first: what each was given and how it ended, then how many
/// there are and a key that forgets them.
fn log(app: &mut LoopcraftApp, ui: &mut Ui) {
    let entries: Vec<views::LogEntry> = app.session.log().iter().rev().cloned().collect();
    let commands: Vec<String> =
        entries.iter().map(|entry| if entry.count > 1 { format!("{} ×{}", entry.command, entry.count) } else { entry.command.clone() }).collect();
    let columns = vec![
        ColumnSpec::new(COMMAND, Label::Empty, ColumnWidth::Content),
        ColumnSpec::new(PARAMS, Label::Empty, ColumnWidth::fill(1.0)),
        ColumnSpec::new(OUTCOME, Label::Empty, ColumnWidth::fill(1.0)),
    ];
    // A scripted click on a line scrolled out of sight scrolls the list to it first.
    let reveal = app.control.as_ref().and_then(|control| control.revealing()).and_then(|id| id.strip_prefix("log.")?.parse::<usize>().ok());
    let failed = entries.iter().filter(|e| e.error.is_some()).count();
    let count = format!("{} command{}, {failed} failed", entries.len(), if entries.len() == 1 { "" } else { "s" });
    let mut clear = false;
    // The lines and, under them, how many there are and Clear at the end, in one inset.
    widgets::inset().fill().show(ui, |ui, _| {
        let list = List::<usize>::new("Debugging log")
            .columns(columns.clone())
            .empty("No command has run yet.")
            .tooltip("The commands that ran last, newest first")
            .automation_key("log.list");
        let list = if let Some(key) = reveal { list.reveal(key) } else { list };
        let _ = list.sizing(Sizing::Fill).show_items(ui, &Lines(&commands), &mut |key, icx| {
            let Some(entry) = entries.get(*key) else { return ListRow::new("") };
            // The whole of a line that does not fit reads in its tip.
            let outcome = entry.error.clone().unwrap_or_else(|| "ok".to_string());
            let whole = format!("{} {}: {outcome}", entry.command, entry.params);
            let row = ListRow::new(commands.get(*key).cloned().unwrap_or_default())
                .cells(icx.cells())
                .cell(PARAMS, entry.params.clone())
                .cell_muted(PARAMS)
                .cell(OUTCOME, outcome)
                .cell_tip(PARAMS, whole.clone())
                .tooltip(whole)
                .automation_key(format!("log.{key}"));
            match &entry.error {
                Some(error) => row.cell_status(OUTCOME, CellStatus::new(Tone::Bad, error.clone())),
                None => row,
            }
        });
        Row::new().fill_width().show(ui, |ui, _| {
            Text::new(count.clone()).shade(Shade::Muted).sizing(Sizing::FillWidth).show(ui);
            clear |= Button::new("Clear").tooltip("Forget the commands listed here").automation_key("log.clear").show(ui).clicked();
        });
    });
    if clear {
        app.exec("options.log", json!({"clear": true}));
    }
}

/// The open picker, the one host of both: a modal panel in the middle of the window, the project
/// picker under its own search field (the plugin picker filters its own). A pick runs here and
/// closes the picker; Escape and a press beside the panel close it.
fn overlay(app: &mut LoopcraftApp, ui: &mut Ui) {
    let Some(picker) = app.session.view.tools.picker else { return };
    let title = if picker == Picker::Plugin { "Plugin picker" } else { "Project picker" };
    let mut open = true;
    // Keep the search field and the grid in place as matches come and go. The space
    // around the panel stays available to dismiss it, including on a compact desktop.
    let room = layer_room(ui.ctx()).size();
    let panel = vec2((room.x - 80.0).clamp(320.0, 980.0), (room.y - 100.0).clamp(240.0, 560.0)).min(room);
    let mut shown = with_env(
        ui,
        |overrides| {
            overrides.values.set(ModalBackdrop::Shade(150));
        },
        |ui| {
            Dialog::new(title)
                .opened(Bind::bound(&mut open))
                // The backdrop owns the press, even over a control like the File menu.
                .overlay(|overlay| overlay.fit(OverlayFit::Resizable).opening_size(panel).dismiss(Dismiss::new().outside(Outside::Absorb)))
                .backdrop(Backdrop::Scrim)
                .automation_key("picker.panel")
                .show(ui, |ui, _| match picker {
                    Picker::Plugin => widgets::plugin_inset(ui).fill().show(ui, |ui, _| plugin_picker::show(app, ui)).inner.flatten(),
                    Picker::Project => {
                        let _ = TextField::new("Search", Bind::bound(&mut app.session.view.tools.search))
                            .placeholder("Search…")
                            .limit(Some(views::MAX_SEARCH))
                            .show(ui);
                        let query = app.session.view.tools.search.trim().to_lowercase();
                        widgets::picker_inset(ui).fill().show(ui, |ui, _| project_picker::body(app, ui, &query)).inner.flatten()
                    }
                })
        },
    );
    // The body may run twice in a pass; the pick is the real run's, taken once.
    let pick: Option<(&'static str, Value)> = shown.settle(|_, pick| pick.take()).flatten();
    if let Some((command, params)) = pick {
        app.exec(command, params);
        open = false;
    }
    if !open {
        app.session.view.tools.picker = None;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rig::Rig;
    use crate::{Panel, PluginTarget};
    use loopcraft_engine::Session;
    use loopcraft_project::PluginKind;

    fn rig() -> Rig {
        // Without the browser: what a command asks of it (`tools.browserFind`) waits process-wide
        // for the first browser to draw, and the browser's own test must be the one to take it.
        let mut session = Session::default();
        session.view.browser = false;
        Rig::with(session, 0.25)
    }

    /// The installed plugins the tests see, the same in each (they share the list): Keys first,
    /// then more pads than a menu has room for.
    pub(crate) fn installed() {
        use loopcraft_engine::hosting::{Found, set_installed};
        let found = |n: usize, name: String| Found {
            format: loopcraft_project::Format::Clap,
            path: format!("c:/plugins/maker{n}.clap"),
            id: format!("maker.{n}"),
            name,
            vendor: "Maker".into(),
            instrument: true,
        };
        // One name shared across formats and by two entries in the same file, for the
        // Manage plugins tests. Keep the shared catalogue identical for all parallel tests.
        let echo = |format, path: &str, id: &str| Found { format, path: path.into(), id: id.into(), ..found(0, "Echo".into()) };
        set_installed(
            (0..60)
                .map(|n| match n {
                    0 => found(0, "Keys".into()),
                    5 => echo(loopcraft_project::Format::Vst3, "echo.vst3", "one"),
                    6 => echo(loopcraft_project::Format::Clap, "echo.clap", "one"),
                    7 => echo(loopcraft_project::Format::Clap, "echo.clap", "two"),
                    _ => found(n, format!("Pad {n}")),
                })
                .collect(),
        );
    }

    #[test]
    fn an_installed_plugin_is_picked_like_a_built_in_one_and_its_window_offers_its_editor() {
        installed();
        let mut rig = rig();
        rig.run("view.pluginPicker", json!({"search": "keys"}));
        rig.click("picker.installed.0");
        let session = &rig.app().session;
        let added = session.project.channels.last().unwrap();
        assert_eq!((added.plugin.kind, added.plugin.name(), session.view.tools.picker), (PluginKind::HostedInstrument, "Keys", None));
        // Its window opened on what it is; this build loads no plugins, and says so when asked for the editor.
        let editor = rig.keys("plugin.").into_iter().find(|key| key.ends_with(".editor")).unwrap();
        rig.click(&editor);
        assert!(rig.app().status.contains("not loaded"), "{}", rig.app().status);
    }

    #[test]
    fn an_installed_plugins_window_makes_an_automation_clip_of_a_parameter_picked_there() {
        use loopcraft_audio::hosted::{self, Loader, Note, Param, Transport};
        use loopcraft_project::{ClipSource, Target};
        /// A plugin of more parameters than a menu has room for (from 100 on), the second of
        /// which automation cannot drive.
        struct Knobs;
        impl hosted::Plugin for Knobs {
            fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
            fn params(&self) -> Vec<Param> {
                let param = |id, name: &str, automatable| Param {
                    id,
                    name: name.into(),
                    min: 0.0,
                    max: 10.0,
                    default: 2.5,
                    normal_default: 0.25,
                    steps: 0,
                    automatable,
                };
                let more = (100..160).map(|id| param(id, "Knob", true));
                [param(3, "Cutoff", true), param(8, "Meter", false), param(12, "Drive", true)].into_iter().chain(more).collect()
            }
        }
        struct Stand;
        impl Loader for Stand {
            fn load(&self, _: &loopcraft_project::Hosted, _: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
                Ok(Box::new(Knobs))
            }
        }
        // The only test of this process that loads plugins: the others see none loaded, as before.
        hosted::set_loader(Box::new(Stand));
        installed();
        let mut rig = rig();
        rig.run("plugin.addInstalled", json!({"plugin": 0}));
        let id = rig.app().session.project.channels.last().unwrap().id;
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        // Its parameters are listed once its copy is loaded, by another thread.
        let channel = rig.app().session.project.channels.len() - 1;
        let automate = format!("plugin.Channel({channel}).automate");
        for _ in 0..500 {
            rig.frames(1);
            if rig.has(&automate) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // The second listed is Drive: Meter is left out.
        rig.click(&automate);
        rig.click(&format!("{automate}.1"));
        let project = &rig.app().session.project;
        let curve = project.automation.last().unwrap();
        assert_eq!((curve.name.as_str(), &curve.target), ("Keys Drive", &Target::ChannelPluginParam { channel: id, id: 12 }));
        assert!(curve.points.iter().all(|point| point.value == 0.25), "it starts at the parameter's default: {:?}", curve.points);
        let index = project.automation.len() - 1;
        assert!(project.clips.iter().any(|clip| clip.source == ClipSource::Automation { index }), "and lies on the playlist");
        // The last of a list longer than the menu has room for is reached, and picked.
        rig.click(&automate);
        rig.click(&format!("{automate}.61"));
        let project = &rig.app().session.project;
        assert_eq!(project.automation.last().unwrap().target, Target::ChannelPluginParam { channel: id, id: 159 });
        let index = project.automation.len() - 1;
        assert!(project.clips.iter().any(|clip| clip.source == ClipSource::Automation { index }), "and lies on the playlist");
    }

    #[test]
    fn the_add_menus_offer_installed_instruments() {
        installed();
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = crate::rig::Rig::with(session, 0.25);
        // The last of a list longer than the menu has room for lies past its end, and is scrolled
        // to before it is clicked.
        for (menu, entry, name) in [("rack.add", "rack.add.menu.installed.0", "Keys"), ("menu.add", "menu.add.installed.59", "Pad 59")] {
            let channels = rig.app().session.project.channels.len();
            rig.click(menu);
            if name == "Pad 59" {
                let tree = rig.tree();
                let cut = tree.find_key(entry).into_iter().next().is_some_and(|node| tree.clipped(node));
                assert!(cut, "the list runs past the menu's room");
            }
            rig.click(entry);
            let project = &rig.app().session.project;
            let added = project.channels.last().unwrap();
            assert_eq!((project.channels.len(), added.plugin.kind, added.plugin.name()), (channels + 1, PluginKind::HostedInstrument, name), "{menu}");
            rig.key("Escape");
        }
    }

    /// Guards the Add menus in a window too short for them (1024 × 600 at 200 %: the built-in
    /// instruments alone are taller than the window): both still reach and add the last installed
    /// instrument.
    #[test]
    fn a_window_too_short_for_the_add_menus_still_reaches_every_instrument() {
        installed();
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, vec2(512.0, 300.0), 2.0, |app| app);
        for (menu, entry) in [("rack.add", "rack.add.menu.installed.59"), ("menu.add", "menu.add.installed.59")] {
            let channels = rig.app().session.project.channels.len();
            rig.click(menu);
            assert!(rig.has(entry), "{entry}");
            rig.click(entry);
            let project = &rig.app().session.project;
            assert_eq!((project.channels.len(), project.channels.last().map(|c| c.plugin.name())), (channels + 1, Some("Pad 59")), "{menu}");
            rig.key("Escape");
        }
    }

    #[test]
    fn the_picker_takes_the_backdrop_press_without_opening_the_menu_under_it() {
        let mut rig = rig();
        let file = rig.rect("menu.file").center();
        rig.run("view.pluginPicker", json!({"open": true}));
        assert!(!rig.rect("picker.panel").contains(file));
        rig.click_at(file, json!({}));
        assert_eq!(rig.app().session.view.tools.picker, None);
        assert!(!rig.has("menu.file.new"));
    }

    #[test]
    fn the_picker_dismisses_over_the_integrated_window_title_bar() {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::sized(session, 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        // The captured press falls in the drag band just above and left of File.
        let at = egui::pos2(10.0, 60.0);
        rig.run("view.pluginPicker", json!({"open": true}));
        assert!(!rig.rect("picker.panel").contains(at));
        rig.click_at(at, json!({}));
        assert_eq!(rig.app().session.view.tools.picker, None);
        assert!(!rig.has("picker.panel"));
        assert!(!rig.has("menu.file.new"));
    }

    #[test]
    fn the_pickers_add_plugins_select_things_and_close() {
        let mut rig = rig();
        let channels = rig.app().session.project.channels.len();

        // Typing narrows the picker and plays nothing; a click on an instrument adds it and closes.
        rig.run("view.pluginPicker", json!({}));
        let panel = rig.rect("picker.panel");
        rig.text("plu");
        assert!(rig.rect("picker.panel").contains_rect(panel.shrink(1.0)), "filtering must not shrink the picker under the pointer");
        rig.key("Z");
        assert!(rig.app().held.is_empty(), "no note while the search box has the caret");
        assert_eq!(rig.keys("picker.plugin."), ["picker.plugin.pluck"]);
        rig.click("picker.plugin.pluck");
        let session = &rig.app().session;
        assert_eq!(
            (session.project.channels.len(), session.project.channels[channels].plugin.kind, session.view.tools.picker),
            (channels + 1, PluginKind::Pluck, None)
        );

        // An effect goes to the selected mixer track.
        rig.run("mixer.select", json!({"insert": 3}));
        rig.run("view.pluginPicker", json!({}));
        rig.click("picker.plugin.delay");
        assert_eq!(rig.app().session.project.mixer[3].effects.len(), 1);
        // A search that finds nothing says so; Esc closes.
        rig.run("view.pluginPicker", json!({"search": "zzzz"}));
        assert!(rig.keys("picker.").iter().any(|key| key.ends_with(".empty")), "{:?}", rig.keys("picker."));
        rig.key("Escape");
        assert_eq!(rig.app().session.view.tools.picker, None);
    }

    #[test]
    fn tool_windows_open_plugin_editors_and_the_menus_arrange_them() {
        let mut rig = rig();
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "reverb"}));
        rig.run("view.generatorsInUse", json!({}));
        rig.click("generators.0");
        rig.click("generators.2");
        rig.run("view.effectsInUse", json!({}));
        rig.click("effects.0");
        // (Channels by id: the first and the third of the new project are 1 and 3.)
        let editors = [PluginTarget::Channel(1), PluginTarget::Channel(3), PluginTarget::Effect(1, 0)];
        assert_eq!(rig.app().plugin_windows, editors);

        // Aligned, the editors stand side by side from the workspace's corner, none over another.
        rig.run("view.alignEditors", json!({}));
        let [a, b, c] = editors.map(|target| rig.rect(&format!("panel.plugin.{target:?}")));
        assert!(a.top() == b.top() && a.right() <= b.left() && !c.intersects(a) && !c.intersects(b), "{a:?} {b:?} {c:?}");
        assert_eq!(rig.app().plugin_windows, editors);

        // The window in front (the effect's editor, opened last) is the one that stays.
        rig.run("view.performanceMonitor", json!({}));
        rig.run("options.audio", json!({}));
        // Those two opened in front of it: its window key brings it forward again.
        rig.h.state_mut().desk.show_window(Panel::Plugin(editors[2]));
        rig.frames(3);
        assert_eq!(rig.app().desk.front(), Some(Panel::Plugin(editors[2])));
        rig.run("view.closeUnfocused", json!({}));
        let app = rig.app();
        assert_eq!((app.plugin_windows.as_slice(), &app.session.view.tools, app.session.view.settings), (&editors[2..], &Tools::default(), None));
        assert!(app.session.view.playlist && app.session.view.mixer, "docked panels stay");

        // The editors close however the command arrives: here the way the control channel runs it.
        rig.run("view.closePlugins", json!({}));
        assert!(rig.app().plugin_windows.is_empty());
    }

    #[test]
    fn the_log_and_the_monitor_show_what_the_engine_holds() {
        let mut rig = rig();
        rig.run("transport.tempo", json!({"bpm": 99}));
        let failed = rig.request("engine.execute", json!({"command": "channel.select", "params": {"channel": 99}}));
        assert_ne!(failed["ok"], true, "{failed}");
        rig.run("options.log", json!({}));
        rig.run("view.performanceMonitor", json!({}));
        rig.h.state_mut().session.with_renderer(|r| r.took(0.02, 480));
        rig.frames(3);
        // A line per command the engine logged, the failing one among them, and the clearing key.
        let logged = rig.app().session.log().len();
        let lines = rig.keys("log.").into_iter().filter(|key| key.strip_prefix("log.").is_some_and(|n| n.parse::<usize>().is_ok())).count();
        assert_eq!(lines, logged);
        assert!(rig.app().session.log().iter().any(|entry| entry.error.is_some()), "the failing command is logged");
        assert!(rig.has("log.clear") && rig.has("performance.list"));
        rig.click("log.clear");
        assert_eq!(rig.app().session.log().len(), 1, "only the clearing itself is left");
    }
}
