//! The smaller windows of the View and Options menus: the plugin and project pickers, what the
//! project has in use, the performance monitor, the toolbar list and the debugging log. Also what
//! the menus ask of the windows that are open, and the project's time signature.

use std::collections::VecDeque;

use loopcraft_project::{BEAT_UNITS, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, need, num, text, toggle};
use crate::library::{self, Place};
use crate::{Error, Result, Session, bounce};

pub const COMMANDS: &[Command] = &[
    cmd("view.pluginPicker", "Plugin picker", "View/Plugin picker", "F8", "open? (toggles when omitted), search?", |s, p| pick(s, p, Picker::Plugin)),
    cmd("view.projectPicker", "Project picker", "View/Project picker", "Ctrl+F8", "open? (toggles when omitted), search?", |s, p| pick(s, p, Picker::Project)),
    cmd("view.generatorsInUse", "Generators in use", "View/Generators in use", "", "open? (toggles when omitted)", |s, p| {
        in_use(s, p, true, |v| &mut v.tools.generators)
    }),
    cmd("view.effectsInUse", "Effects in use", "View/Effects in use", "", "open? (toggles when omitted)", |s, p| in_use(s, p, false, |v| &mut v.tools.effects)),
    cmd("view.pluginDatabase", "Plugin database", "View/Plugin database", "", "", |s, _| library::open_at(s, Place::Plugins)),
    cmd("view.presets", "Browse presets", "Add/Browse presets", "", "", |s, _| library::open_at(s, Place::Presets)),
    cmd("view.performanceMonitor", "Plugin performance monitor", "View/Plugin performance monitor", "", "open? (toggles when omitted)", performance),
    cmd("view.closeUnfocused", "Close all unfocused windows", "View/Close all unfocused windows", "Ctrl+F12", "", |s, _| ask(s, Arrange::CloseUnfocused)),
    cmd("view.alignEditors", "Align all channel editors", "View/Align all channel editors", "Shift+F12", "", |s, _| ask(s, Arrange::AlignEditors)),
    cmd(
        "view.toolbars",
        "Toolbars",
        "View/Toolbars",
        "",
        "open? (toggles when omitted) | group (a toolbar group's id), shown? (toggles when omitted)",
        toolbars,
    ),
    cmd("view.layout", "Tiled layout", "View/Layout/Tiled", "", "tiled? (toggles when omitted)", layout),
    cmd("options.log", "Debugging log", "Options/Debugging log", "", "open? (toggles when omitted), clear?", log),
    cmd(
        "pattern.timeSignature",
        "Set time signature",
        "Patterns/Set time signature",
        "",
        "numerator (1–32), denominator? (1, 2, 4, 8 or 16) | name (both, written like 6/8)",
        time_signature,
    ),
];

/// An overlay over the whole window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Picker {
    /// Every instrument and effect.
    Plugin,
    /// The project's patterns, channels and mixer tracks.
    Project,
}

/// Which pickers and tool windows are open. Serde data, as the rest of [`crate::View`] is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub picker: Option<Picker>,
    /// What the open picker's search box narrows it to.
    pub search: String,
    pub generators: bool,
    pub effects: bool,
    pub performance: bool,
    pub toolbars: bool,
    pub log: bool,
    /// View ▸ Script output: what scripts answered, and a prompt that runs a line at a time.
    pub script_output: bool,
    /// What the menus asked of the open windows (`view.closeUnfocused`, `view.alignEditors`,
    /// `view.closePlugins`), until the UI takes it.
    #[serde(skip)]
    pub arrange: Option<Arrange>,
    /// The search the browser should show and put the caret in (`tools.browserFind`), until the UI takes it.
    #[serde(skip)]
    pub find: Option<String>,
    /// The part of the plugin database the browser should open on (`view.pluginDatabase`,
    /// `view.presets`), until the UI takes it.
    #[serde(skip)]
    pub place: Option<Place>,
    /// File ▸ Exit was run, until the UI takes it (and asks about unsaved changes).
    #[serde(skip)]
    pub exit: bool,
}

/// The narrowest cell of the playlist's Line grid, in points: a beat at the usual zoom, an eighth one too.
pub const PLAYLIST_LINE_PX: f32 = 7.0;

/// What edits in the playlist and the piano roll snap to (the toolbar's Snap display).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Snap {
    /// Each editor's own grid, which follows its zoom (see [`Snap::line`]): steps in the piano
    /// roll and beats in the playlist at their usual zoom, finer zoomed in, coarser zoomed out.
    #[default]
    Auto,
    SixthStep,
    QuarterStep,
    ThirdStep,
    HalfStep,
    Step,
    SixthBeat,
    QuarterBeat,
    ThirdBeat,
    HalfBeat,
    Beat,
    Bar,
    None,
}

impl Snap {
    pub fn label(self) -> &'static str {
        match self {
            Snap::Auto => "Line",
            Snap::SixthStep => "1/6 step",
            Snap::QuarterStep => "1/4 step",
            Snap::ThirdStep => "1/3 step",
            Snap::HalfStep => "1/2 step",
            Snap::Step => "Step",
            Snap::SixthBeat => "1/6 beat",
            Snap::QuarterBeat => "1/4 beat",
            Snap::ThirdBeat => "1/3 beat",
            Snap::HalfBeat => "Half beat",
            Snap::Beat => "Beat",
            Snap::Bar => "Bar",
            Snap::None => "(none)",
        }
    }

    /// The ticks between its lines, where `auto` is the editor's own grid and `beat` and `bar` the
    /// signature's in force.
    pub fn cell(self, auto: u32, beat: u32, bar: u32) -> u32 {
        let step = loopcraft_project::STEP;
        match self {
            Snap::Auto => auto,
            Snap::SixthStep => (step / 6).max(1),
            Snap::QuarterStep => (step / 4).max(1),
            Snap::ThirdStep => (step / 3).max(1),
            Snap::HalfStep => (step / 2).max(1),
            Snap::Step => step,
            Snap::SixthBeat => (beat / 6).max(1),
            Snap::QuarterBeat => (beat / 4).max(1),
            Snap::ThirdBeat => (beat / 3).max(1),
            Snap::HalfBeat => (beat / 2).max(1),
            Snap::Beat => beat,
            Snap::Bar => bar.max(1),
            Snap::None => 1,
        }
    }

    /// An editor's adaptive grid at a zoom (what [`Snap::Auto`] snaps to): the finest of quarter
    /// steps, half steps, steps, beats, bars and runs of 2, 4, 8… bars whose cells are at least
    /// `min_px` wide at `px_per_tick`, where `beat` and `bar` are the signature's in force.
    pub fn line(px_per_tick: f32, min_px: f32, beat: u32, bar: u32) -> u32 {
        let step = loopcraft_project::STEP;
        let wide = |cell: &u32| *cell as f32 * px_per_tick >= min_px;
        let bars = |k: u32| bar.max(1).saturating_mul(1 << k);
        [step / 4, step / 2, step, beat.max(1)].into_iter().filter(wide).min().or_else(|| (0..16).map(bars).find(wide)).unwrap_or(bars(15))
    }

    /// The playlist's adaptive grid ([`PLAYLIST_LINE_PX`]) at `zoom` points a tick in a signature section.
    pub fn playlist_line(zoom: f32, s: &loopcraft_project::Section) -> u32 {
        Snap::line(zoom, PLAYLIST_LINE_PX, s.beat, s.len)
    }

    pub fn next(self) -> Self {
        match self {
            Snap::Auto => Snap::Step,
            Snap::Step => Snap::HalfBeat,
            Snap::HalfBeat => Snap::Beat,
            Snap::Beat => Snap::Bar,
            Snap::Bar => Snap::None,
            Snap::None => Snap::SixthStep,
            Snap::SixthStep => Snap::QuarterStep,
            Snap::QuarterStep => Snap::ThirdStep,
            Snap::ThirdStep => Snap::HalfStep,
            Snap::HalfStep => Snap::SixthBeat,
            Snap::SixthBeat => Snap::QuarterBeat,
            Snap::QuarterBeat => Snap::ThirdBeat,
            Snap::ThirdBeat => Snap::Auto,
        }
    }
}

/// What the pointer does on an editor's grid: the playlist's clips, the piano roll's notes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    #[default]
    Draw,
    Paint,
    Delete,
    Mute,
    Slice,
    Select,
}

/// Which of the workspace windows float over the desk instead of sitting docked in it: in the
/// windows layout, a window that does not float fills the workspace (it is maximised in it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Floating {
    pub playlist: bool,
    pub piano_roll: bool,
    pub channel_rack: bool,
    pub mixer: bool,
}

impl Floating {
    /// As the windows layout starts out: the channel rack floats over the others, maximised.
    pub const WINDOWS: Floating = Floating { playlist: false, piano_roll: false, channel_rack: true, mixer: false };
}

/// How the workspace windows are laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Windows over the workspace, each floating or maximised in it, the one clicked in front.
    Windows,
    /// The playlist and piano roll as tabs on the left, the channel rack over the mixer in a column
    /// on the right.
    #[default]
    Tiled,
}

/// Where a floating workspace window sits, in points from the workspace's top left corner (`None`:
/// where it starts out), and whether it is folded to its title bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    pub rect: Option<[f32; 4]>,
    pub minimised: bool,
}

/// The frames of the four workspace windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frames {
    pub playlist: Frame,
    pub piano_roll: Frame,
    pub channel_rack: Frame,
    pub mixer: Frame,
}

/// Switches the layout (`tiled` given, or the other one), and keeps the choice in the preferences.
fn layout(s: &mut Session, p: &Value) -> Result<Value> {
    let tiled = flag(p, "tiled")?.unwrap_or(s.view.layout == Layout::Windows);
    let layout = if tiled { Layout::Tiled } else { Layout::Windows };
    crate::prefs::set(s, &json!({"layout": layout}))?;
    Ok(json!({"layout": layout}))
}

/// Puts the desk in `layout`, every window in its place there: docked, tiled; the channel rack
/// floating over the others, as windows.
pub(crate) fn arrange(view: &mut crate::View, layout: Layout) {
    if layout != view.layout {
        view.layout = layout;
        view.floating = if layout == Layout::Tiled { Floating::default() } else { Floating::WINDOWS };
        view.frames = Frames::default();
    }
}

/// Longest search kept.
pub const MAX_SEARCH: usize = 64;

/// Opens or closes a picker. One shows at a time, and it opens with the search it is given.
fn pick(s: &mut Session, p: &Value, picker: Picker) -> Result<Value> {
    let tools = &mut s.view.tools;
    let open = flag(p, "open")?.unwrap_or(tools.picker != Some(picker));
    tools.picker = open.then_some(picker);
    tools.search = text(p, "search").unwrap_or_default().chars().take(MAX_SEARCH).collect();
    Ok(json!({"open": open}))
}

/// The instruments (channel and kind) or the effects (mixer track, slot and kind) of `project`.
fn used(project: &Project, generators: bool) -> Vec<Value> {
    if generators {
        project.channels.iter().enumerate().map(|(i, ch)| json!({"channel": i, "name": ch.name, "kind": ch.plugin.kind.id()})).collect()
    } else {
        let slots = |i: usize, insert: &loopcraft_project::Insert| -> Vec<Value> {
            insert.effects.iter().enumerate().map(|(slot, fx)| json!({"insert": i, "slot": slot, "kind": fx.plugin.kind.id(), "enabled": fx.enabled})).collect()
        };
        project.mixer.iter().enumerate().flat_map(|(i, insert)| slots(i, insert)).collect()
    }
}

fn in_use(s: &mut Session, p: &Value, generators: bool, window: fn(&mut crate::View) -> &mut bool) -> Result<Value> {
    let mut out = toggle(s, p, window)?;
    out["plugins"] = json!(used(&s.project, generators));
    Ok(out)
}

fn performance(s: &mut Session, p: &Value) -> Result<Value> {
    let mut out = toggle(s, p, |v| &mut v.tools.performance)?;
    let (load, voices, sample_rate) = s.with_renderer(|r| (r.load, r.voice_count(), r.sample_rate()));
    let effects: Vec<Value> =
        s.project.mixer.iter().enumerate().filter(|(_, m)| !m.effects.is_empty()).map(|(i, m)| json!({"insert": i, "effects": m.effects.len()})).collect();
    out["audio"] = json!({"load": load.average, "peak": load.peak, "block": load.block, "voices": voices, "sample_rate": sample_rate, "contended": load.contended, "allocations": load.allocations});
    out["effects"] = json!(effects);
    Ok(out)
}

/// What the menus ask of the windows that are open. Which window is in front and where each one
/// sits is the frontend's to know, so the engine only passes the request on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Arrange {
    /// Close every floating window but the one in front.
    CloseUnfocused,
    /// Tile the open plugin editors.
    AlignEditors,
    /// Close every plugin editor.
    ClosePlugins,
}

pub(crate) fn ask(s: &mut Session, arrange: Arrange) -> Result<Value> {
    s.view.tools.arrange = Some(arrange);
    Ok(json!({"windows": arrange}))
}

/// The toolbar's groups, left to right and top row first: the id the preferences hide each one
/// under, and its name in View ▸ Toolbars.
pub const TOOLBARS: &[(&str, &str)] = &[
    ("transport", "Transport"),
    ("tempo", "Tempo"),
    ("metronome", "Metronome, recording switches and stop sound"),
    ("position", "Song position"),
    ("monitor", "Output monitor, engine load and memory"),
    ("history", "Undo and redo"),
    ("actions", "Quick actions"),
    ("volume", "Master volume and pitch"),
    ("seek", "Song position slider"),
    ("modes", "Typing keyboard and step edit"),
    ("snap", "Snap"),
    ("patterns", "Pattern selector"),
    ("windows", "Window buttons"),
];

/// With a `group`, shows or hides it (a preference, so it is remembered); without, the list window.
fn toolbars(s: &mut Session, p: &Value) -> Result<Value> {
    let Some(group) = text(p, "group") else { return toggle(s, p, |v| &mut v.tools.toolbars) };
    if !TOOLBARS.iter().any(|known| known.0 == group) {
        let known: Vec<&str> = TOOLBARS.iter().map(|known| known.0).collect();
        return Err(Error::BadParam(format!("group '{group}' is not one of {}", known.join(", "))));
    }
    let mut hidden = s.prefs().hidden_toolbars;
    let shown = flag(p, "shown")?.unwrap_or(hidden.contains(group));
    if shown {
        hidden.remove(group);
    } else {
        hidden.insert(group.to_string());
    }
    let saved = bounce::sub(s, "options.set", &json!({"hidden_toolbars": hidden}))?;
    Ok(json!({"group": group, "shown": shown, "hidden": saved["hidden_toolbars"]}))
}

/// One line of the debugging log: a command that ran, what it was given and how it ended.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LogEntry {
    pub command: String,
    /// The parameters as JSON, cut short.
    pub params: String,
    /// Why it failed; `None` when it did not.
    pub error: Option<String>,
    /// How many steps of one gesture the line stands for: a knob drag is one line.
    pub count: u32,
}

/// Lines kept; the oldest go first.
const LOG_LIMIT: usize = 200;
/// Characters of a command's parameters kept.
const LOG_PARAMS: usize = 160;

/// Notes a command that just ran (see [`Session::execute`]).
pub(crate) fn record(log: &mut VecDeque<LogEntry>, id: &str, params: &Value, error: Option<&Error>) {
    // shortcut: the parameters are written out whole before they are cut, so a command given
    // thousands of points pays for all of them; write through a bounded writer if that shows.
    let entry =
        LogEntry { command: id.to_string(), params: params.to_string().chars().take(LOG_PARAMS).collect(), error: error.map(Error::to_string), count: 1 };
    match log.back_mut() {
        Some(last) if params.get("drag").is_some() && last.command == entry.command && last.error == entry.error => {
            *last = LogEntry { count: last.count.saturating_add(1), ..entry };
        }
        _ => {
            if log.len() >= LOG_LIMIT {
                log.pop_front();
            }
            log.push_back(entry);
        }
    }
}

impl Session {
    /// The commands that ran last, oldest first, failed ones included.
    pub fn log(&self) -> &VecDeque<LogEntry> {
        &self.log
    }
}

fn log(s: &mut Session, p: &Value) -> Result<Value> {
    let mut out = if flag(p, "clear")? == Some(true) {
        s.log.clear();
        json!({"open": s.view.tools.log})
    } else {
        toggle(s, p, |v| &mut v.tools.log)?
    };
    out["entries"] = json!(s.log);
    Ok(out)
}

/// The time signature a command names: `name` typed like "3/4" (what a prompt hands over), else
/// `numerator` and `denominator`, each the one of `kept` (beats, unit) when it is not given.
pub(crate) fn signature(p: &Value, kept: (u32, u32)) -> Result<(u32, u32)> {
    let (beats, unit) = match text(p, "name") {
        Some(typed) => typed
            .split_once('/')
            .and_then(|(beats, unit)| Some((beats.trim().parse::<u32>().ok()?, unit.trim().parse::<u32>().ok()?)))
            .ok_or_else(|| Error::BadParam(format!("'{typed}' is not a time signature: write it like 3/4")))?,
        None => (num(p, "numerator").map_or(kept.0, |beats| beats as u32), num(p, "denominator").map_or(kept.1, |unit| unit as u32)),
    };
    if !BEAT_UNITS.contains(&unit) {
        return Err(Error::BadParam(format!("the denominator is a note value (1, 2, 4, 8, 16 or 32), not {unit}")));
    }
    Ok((beats, unit))
}

/// Sets the project's own signature: the one the song starts in and every pattern is written in.
fn time_signature(s: &mut Session, p: &Value) -> Result<Value> {
    if text(p, "name").is_none() {
        need(p, "numerator")?;
    }
    let (beats, unit) = signature(p, (0, s.project.beat_unit))?;
    let project = s.edit();
    (project.beats_per_bar, project.beat_unit) = (beats.clamp(1, 32), unit);
    // The bars before each signature marker are other bars now.
    project.settle_signatures();
    Ok(json!({"numerator": project.beats_per_bar, "denominator": unit, "bar_ticks": project.bar_ticks()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    #[test]
    fn pickers_and_tool_windows_open_close_and_show_in_inspect() {
        let mut s = Session::default();
        assert_eq!(s.inspect()["view"]["tools"], json!(Tools::default()));

        assert_eq!(run(&mut s, "view.pluginPicker", json!({"search": "x".repeat(500)}))["open"], true);
        assert_eq!((s.view.tools.picker, s.view.tools.search.len()), (Some(Picker::Plugin), MAX_SEARCH));
        // One overlay at a time, each starting from an empty search.
        run(&mut s, "view.projectPicker", json!({}));
        assert_eq!((&s.inspect()["view"]["tools"]["picker"], s.view.tools.search.as_str()), (&json!("project"), ""));
        assert_eq!(run(&mut s, "view.projectPicker", json!({}))["open"], false);
        assert_eq!(run(&mut s, "view.pluginPicker", json!({"open": false}))["open"], false);
        assert_eq!(s.view.tools.picker, None);

        let windows: [(&str, fn(&Tools) -> bool); 6] = [
            ("view.generatorsInUse", |t| t.generators),
            ("view.effectsInUse", |t| t.effects),
            ("view.performanceMonitor", |t| t.performance),
            ("view.toolbars", |t| t.toolbars),
            ("options.log", |t| t.log),
            ("view.scriptOutput", |t| t.script_output),
        ];
        for (id, open) in windows {
            assert_eq!(run(&mut s, id, json!({}))["open"], true, "{id}");
            assert!(open(&s.view.tools), "{id}");
            assert_eq!(run(&mut s, id, json!({"open": true}))["open"], true, "{id}");
            assert_eq!(run(&mut s, id, json!({}))["open"], false, "{id}");
            assert!(!open(&s.view.tools), "{id}");
        }

        // Closing and docking all windows take these along.
        run(&mut s, "view.pluginPicker", json!({}));
        run(&mut s, "options.log", json!({}));
        run(&mut s, "view.closeAll", json!({}));
        assert_eq!(s.view.tools, Tools::default());
        run(&mut s, "view.toolbars", json!({}));
        run(&mut s, "view.arrange", json!({}));
        assert_eq!(s.view.tools, Tools::default());
        assert!(!s.can_undo() && !s.dirty, "windows are not project edits");
    }

    #[test]
    fn plugins_in_use_and_the_performance_read_out() {
        let mut s = Session::default();
        let generators = run(&mut s, "view.generatorsInUse", json!({}));
        assert_eq!(generators["plugins"].as_array().unwrap().len(), s.project.channels.len());
        assert_eq!(generators["plugins"][0], json!({"channel": 0, "name": "Kick", "kind": "drum-synth"}));
        assert_eq!(run(&mut s, "view.effectsInUse", json!({}))["plugins"], json!([]));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "reverb"}));
        run(&mut s, "mixer.addEffect", json!({"insert": 0, "kind": "limiter"}));
        let effects = run(&mut s, "view.effectsInUse", json!({}));
        assert_eq!(effects["plugins"][2], json!({"insert": 2, "slot": 1, "kind": "reverb", "enabled": true}));

        s.with_renderer(|r| r.took(0.005, 480));
        let out = run(&mut s, "view.performanceMonitor", json!({}));
        assert_eq!(out["effects"], json!([{"insert": 0, "effects": 1}, {"insert": 2, "effects": 2}]));
        assert_eq!((&out["audio"]["block"], &out["audio"]["sample_rate"], &out["audio"]["voices"]), (&json!(480), &json!(48000.0), &json!(0)));
        assert!((out["audio"]["peak"].as_f64().unwrap() - 0.5).abs() < 1e-6 && out["audio"]["load"].as_f64().unwrap() > 0.0);
    }

    /// (Toolbar groups are a preference: see the test in `prefs`.)
    #[test]
    fn requests_wait_for_the_windows_to_take_them() {
        let mut s = Session::default();
        s.view.browser = false;
        run(&mut s, "view.pluginDatabase", json!({}));
        assert!(s.view.browser && s.view.tools.place.take() == Some(Place::Plugins));
        run(&mut s, "view.presets", json!({}));
        assert_eq!(s.view.tools.place.take(), Some(Place::Presets));

        assert_eq!(run(&mut s, "view.closePlugins", json!({}))["windows"], "closePlugins");
        assert_eq!(run(&mut s, "view.closeUnfocused", json!({}))["windows"], "closeUnfocused");
        assert_eq!(run(&mut s, "view.alignEditors", json!({}))["windows"], "alignEditors");
        assert_eq!(
            (s.view.tools.arrange.take(), &s.inspect()["view"]["tools"]),
            (Some(Arrange::AlignEditors), &json!(Tools::default())),
            "the last request stands"
        );
    }

    #[test]
    fn the_log_keeps_the_last_commands_with_their_outcome() {
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 90}));
        assert!(s.execute("channel.select", &json!({"channel": 99})).is_err());
        assert!(s.execute("no.such", &json!({})).is_err());
        for volume in [0.1, 0.2, 0.3] {
            run(&mut s, "channel.set", json!({"volume": volume, "drag": "vol"}));
        }
        let entries = run(&mut s, "options.log", json!({}))["entries"].clone();
        let line = |i: usize| (entries[i]["command"].as_str().unwrap(), entries[i]["error"].as_str(), entries[i]["count"].as_u64().unwrap());
        assert_eq!(line(0), ("transport.tempo", None, 1));
        assert_eq!(entries[0]["params"], r#"{"bpm":90}"#);
        assert_eq!(line(1), ("channel.select", Some("not found: channel 99"), 1));
        assert_eq!(line(2), ("no.such", Some("unknown command 'no.such'"), 1));
        assert_eq!(line(3), ("channel.set", None, 3), "a drag is one line");
        assert_eq!((entries[3]["params"].as_str().unwrap().contains("0.3"), entries.as_array().unwrap().len()), (true, 4));
        assert!(s.view.tools.log && s.log().back().unwrap().command == "options.log");

        // Bounded, and long parameters are cut.
        for i in 0..LOG_LIMIT + 50 {
            run(&mut s, "channel.set", json!({"name": format!("{i} {}", "x".repeat(400))}));
        }
        assert_eq!(s.log().len(), LOG_LIMIT);
        assert!(s.log().iter().all(|e| e.params.chars().count() <= LOG_PARAMS));
        let cleared = run(&mut s, "options.log", json!({"clear": true}));
        assert_eq!((&cleared["entries"], &cleared["open"], s.log().len()), (&json!([]), &json!(true), 1));
    }

    #[test]
    fn the_time_signature_sets_the_length_of_a_bar_everywhere() {
        let mut s = Session::default();
        assert_eq!((s.project.beat_ticks(), s.project.bar_ticks()), (96, 384));
        for step in [0, 15] {
            run(&mut s, "channel.step", json!({"step": step}));
        }
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 1152}));
        let bars = |s: &Session| (s.project.pattern_len(0) / s.project.bar_ticks(), s.project.song_len().div_ceil(s.project.bar_ticks()));
        assert_eq!(bars(&s), (1, 3));

        // 3/4: three quarters to the bar, so sixteen steps are two bars and the song is four.
        assert_eq!(run(&mut s, "pattern.timeSignature", json!({"numerator": 3})), json!({"numerator": 3, "denominator": 4, "bar_ticks": 288}));
        assert_eq!((bars(&s), s.inspect()["transport"]["pattern_ticks"].as_u64()), ((2, 4), Some(576)));
        // 6/8: six eighths, the same bar counted in shorter beats.
        assert_eq!(run(&mut s, "pattern.timeSignature", json!({"name": " 6 / 8 "}))["bar_ticks"], 288);
        assert_eq!((s.project.beat_ticks(), bars(&s)), (48, (2, 4)));
        assert_eq!((&s.inspect()["project"]["beats_per_bar"], &s.inspect()["project"]["beat_unit"]), (&json!(6), &json!(8)));
        assert_eq!(run(&mut s, "pattern.timeSignature", json!({"numerator": 7, "denominator": 8}))["bar_ticks"], 336);
        assert_eq!(bars(&s), (2, 4));
        run(&mut s, "pattern.timeSignature", json!({"numerator": 3, "denominator": 4}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.beats_per_bar, s.project.beat_unit), (7, 8), "an undo step like any edit");

        assert_eq!(run(&mut s, "pattern.timeSignature", json!({"numerator": 900, "denominator": 16}))["numerator"], 32);
        let kept = s.project.clone();
        for bad in [json!({}), json!({"numerator": 3, "denominator": 3}), json!({"name": "waltz"}), json!({"name": "3/0"}), json!({"name": "-3/4"})] {
            assert!(matches!(s.execute("pattern.timeSignature", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
        // A file with a beat unit that is no note value plays in quarters.
        let odd: Project = serde_json::from_str(r#"{"beats_per_bar": 5, "beat_unit": 3}"#).unwrap();
        assert_eq!((odd.beat_ticks(), odd.bar_ticks(), Project::default().beat_unit), (96, 480, 4));
    }

    #[test]
    fn fine_snap_subdivisions_scale_with_step_and_active_beat_length() {
        let step = loopcraft_project::STEP;
        // 4/4: beat = 96 ticks, bar = 384 ticks.
        assert_eq!(Snap::SixthStep.cell(step, 96, 384), step / 6);
        assert_eq!(Snap::QuarterStep.cell(step, 96, 384), step / 4);
        assert_eq!(Snap::ThirdStep.cell(step, 96, 384), step / 3);
        assert_eq!(Snap::HalfStep.cell(step, 96, 384), step / 2);
        assert_eq!(Snap::SixthBeat.cell(step, 96, 384), 16);
        assert_eq!(Snap::QuarterBeat.cell(step, 96, 384), 24);
        assert_eq!(Snap::ThirdBeat.cell(step, 96, 384), 32);
        // Non-quarter-note 6/8: beat = 48 ticks (eighth note), bar = 288 ticks.
        assert_eq!(Snap::SixthBeat.cell(step, 48, 288), 8);
        assert_eq!(Snap::QuarterBeat.cell(step, 48, 288), 12);
        assert_eq!(Snap::ThirdBeat.cell(step, 48, 288), 16);
        // Cycling covers every subdivision and returns to Auto without skipping any.
        let mut cur = Snap::Auto;
        let mut seen = Vec::new();
        for _ in 0..13 {
            seen.push(cur);
            cur = cur.next();
        }
        assert_eq!(cur, Snap::Auto);
        assert_eq!(seen[1], Snap::Step);
        for expected in [Snap::SixthStep, Snap::QuarterStep, Snap::ThirdStep, Snap::HalfStep, Snap::SixthBeat, Snap::QuarterBeat, Snap::ThirdBeat] {
            assert!(seen.contains(&expected), "missing {expected:?} in toolbar cycle");
        }
    }

    #[test]
    fn the_line_grid_subdivides_zoomed_in_and_thins_out_zoomed_out() {
        let step = loopcraft_project::STEP;
        let line = |ppt: f32| Snap::line(ppt, 20.0, 96, 384);
        // The cell is the finest one at least 20 points wide.
        assert_eq!([line(8.0), line(1.0), line(0.5), line(0.1), line(0.05), line(0.01)], [step / 4, step, 96, 384, 768, 3072]);
        assert_eq!(line(2.0), step / 2);
        // In 6/8 a beat is an eighth, and a bar six of them.
        assert_eq!([Snap::line(0.3, 14.0, 48, 288), Snap::line(0.04, 14.0, 48, 288)], [48, 576]);
        // Never zero, and no zoom is so far out that it runs past the last run of bars.
        assert_eq!([Snap::line(0.0, 20.0, 0, 0), Snap::line(f32::NAN, 20.0, 96, 384)], [1 << 15, 384 << 15]);
        // Line snaps to it; the other settings keep their own cells whatever the zoom.
        assert_eq!([Snap::Auto.cell(line(0.1), 96, 384), Snap::Step.cell(line(0.1), 96, 384)], [384, step]);
    }
}
