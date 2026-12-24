//! The automation editor: one automation clip's curve at full size, with a pencil and a line
//! tool, a selection that moves as one, and a key for every edit; and the automation clip
//! properties, which hold the clip's output range and LFO.
//!
//! What both show is `Session::view.automation` (so `inspect` shows it too), and every edit is an
//! `automation.*` command. The curve is the track line of a framework clip lane over
//! [`crate::autocurve`]'s data, with the target's level names in the view's level scale, run
//! through the same [`autocurve::apply_as`] as the playlist's clips.

use std::cell::Cell;
use std::sync::Arc;

use craft::behavior::{ColumnWidth, EditEvents, SelectionChange};
use craft::time::Tick;
use craft::timeline::ui::{ClipLane, ContextTarget, Overlay, PressView, RulerLook, TimelineRuler, TimelineTool, TimelineView, ValueTool};
use craft::timeline::{ClipId, FollowMode, TimeDivisions, TimeView, TrackId, ValueLineInfo};
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::choice::{Switch, SwitchLook};
use craft::ui::contract::overlay::Anchor;
use craft::ui::contract::{
    Bind, BodyCx, Commands as _, Entry, FooterSlot, LeastHeight, LeastWidth, PopupKind, Props as _, Show as _, ShowContainer as _, Sizing, Trigger,
};
use craft::ui::dialog::ButtonPlace;
use craft::ui::display::{Elide, Shade, Text};
use craft::ui::layout::{CellAlign, RowAlign};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::Select;
use craft::ui::runtime::commands::{CommandState, EditCommands};
use craft::ui::runtime::env::Label;
use craft::ui::style::{SurfaceKind, TypeRole};
use craft::ui::value_drag::{AngleDial, DialDrag, DialFill};
use egui::Ui;
use loopcraft_engine::autoedit::{Tool, readout};
use loopcraft_project::{AutomationClip, ClipSource, LFO_BEATS, LFO_HZ_RANGE, LfoShape, Project, STEP};
use serde_json::{Value, json};

use crate::autocurve::{self, LineHost};
use crate::glyphs::Icon;
use crate::grid::{self, MusicGrid};
use crate::widgets::{fine, percent, tool_window};
use crate::{LoopcraftApp, gesture};

/// How far apart the pencil's points are with snap off.
pub(crate) const PENCIL_STEP: u32 = STEP / 4;

/// What Simplify may be set to let a point be off by, and what Scale levels offers.
const TOLERANCES: [f32; 5] = [0.005, 0.01, 0.02, 0.05, 0.1];
const SCALES: [f32; 6] = [0.25, 0.5, 0.75, 1.25, 1.5, 2.0];
/// The levels the editor names in the target's own units.
const LEVELS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];
/// The merge key of the editor's line edits and of the LFO dials' drags.
const CURVE_DRAG: &str = "autoedit";
const LFO_DRAG: &str = "lfo";
/// The width of the editor's body, in points, where the window has the room.
const EDITOR_WIDTH: u16 = 940;
/// Room for the three LFO controls and the two output dials, with the target's readouts.
const PROPERTIES_WIDTH: u16 = 640;
static DIALS: [ColumnWidth; 5] = [ColumnWidth::fill(1.0); 5];
/// The editor's 312-point range below the music ruler and lane header, with both margins.
const WELL_HEIGHT: f32 = 366.0;
/// The height of the clip properties' preview well, in points.
const PREVIEW_HEIGHT: f32 = 72.0;
/// The one track of the lane the curve is the line of.
const CURVE_TRACK: TrackId = TrackId(0);

/// The snapped time and optional level under the pointer in this showing of the editor.
type Reading = Cell<Option<(u32, Option<f32>)>>;

/// The automation editor and the automation clip properties, each a tool window over the
/// workspace while the session names a clip for it.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let shown = app.session.view.automation.clone();
    let windows = [(shown.clip, "autoedit", "Automation editor", "automation.edit"), (shown.props, "autoprops", "Automation clip", "automation.props")];
    for (clip, key, title, command) in windows {
        let Some(clip) = clip else { continue };
        // The engine closes both with their clip; this is for a clip that went some other way.
        let Some(auto) = project.automation.get(clip) else {
            app.exec(command, json!({"open": false}));
            continue;
        };
        let title = format!("{title}: {}", auto.name);
        let mut open = true;
        let reading = Reading::default();
        let window = tool_window(key, &title, &mut open);
        let shown = if key == "autoedit" {
            // The slot in the tool row is filled after the lane has reported this pass's pointer.
            window
                .button_place(ButtonPlace::Body)
                .footer(|ui, _| show_reading(ui, &project, auto, &reading))
                .show(ui, |ui, cx| drop(fine().show(ui, |ui, _| editor(app, ui, cx, &project, clip, auto, &reading))))
        } else {
            window.show(ui, |ui, cx| {
                fine().show(ui, |ui, _| properties(app, ui, &project, clip, auto));
                publish_history(app, cx);
                while let Some((_, taken)) = cx.take_command::<EditCommands>() {
                    app.run_fired(&taken);
                }
            })
        };
        open &= !app.escaped(ui.ctx(), shown.output.response.id);
        if !open {
            if key == "autoedit" {
                app.curves.point = None;
            }
            app.exec(command, json!({"open": false}));
        }
    }
}

/// A modeless window owns the edit keys while focused. Both windows edit the project's history.
fn publish_history(app: &LoopcraftApp, cx: &mut BodyCx<'_>) {
    cx.publish(EditCommands::Undo, CommandState::new().enabled(app.session.can_undo()));
    cx.publish(EditCommands::Redo, CommandState::new().enabled(app.session.can_redo()));
}

/// `params` with the clip they are for.
fn of(clip: usize, mut params: Value) -> Value {
    params["automation"] = json!(clip);
    params
}

/// A tick as the song counts it: `bar 2 · beat 3 · +12`.
fn position(project: &Project, tick: u32) -> String {
    let (bar, beat) = (project.bar_ticks().max(1), project.beat_ticks().max(1));
    format!("bar {} · beat {} · +{}", tick / bar + 1, tick % bar / beat + 1, tick % bar % beat)
}

/// The value line's tool for the editor's: the editor has no plain Edit tool, since its line keeps
/// its keys and bend handles draggable under every tool.
fn line_tool(tool: Tool) -> ValueTool {
    match tool {
        Tool::Draw => ValueTool::Draw,
        Tool::Line => ValueTool::Line,
        Tool::Select => ValueTool::Select,
    }
}

/// The curve's lane has no clips, so no clip line: the curve is the lane's track line.
fn no_clip_line<'a>(_: ClipId) -> Option<ValueLineInfo<'a>> {
    None
}

/// The selection after `change`, each point by its index (the line's keys are in time order, as
/// the clip's points are).
fn selection(selected: &[usize], change: SelectionChange<usize>) -> Option<Vec<usize>> {
    match change {
        SelectionChange::Set(points) => Some(points),
        SelectionChange::Toggle(point) => {
            let mut now = selected.to_vec();
            match now.iter().position(|s| *s == point) {
                Some(place) => drop(now.remove(place)),
                None => now.push(point),
            }
            Some(now)
        }
        SelectionChange::Clear => Some(Vec::new()),
        _ => None,
    }
}

fn show_reading(ui: &mut Ui, project: &Project, auto: &AutomationClip, reading: &Reading) {
    let text = match reading.get() {
        Some((tick, Some(level))) => format!("{}  ·  {}", position(project, tick), readout(project, &auto.target, level)),
        Some((tick, None)) => position(project, tick),
        None => format!("{} points", auto.points.len()),
    };
    // The dialog measures this slot with unbounded width. Report the text's natural size
    // directly and keep the trailing value visible when the toolbar is narrow.
    Text::new(text).automation_key("autoedit.readout").elide(Elide::Start).show(ui);
}

fn editor(app: &mut LoopcraftApp, ui: &mut Ui, cx: &mut BodyCx<'_>, project: &Project, clip: usize, auto: &AutomationClip, reading: &Reading) {
    let state = app.session.view.automation.clone();
    // An undo may have left the selection naming points that are gone.
    let selected: Vec<usize> = state.selected.iter().copied().filter(|i| *i < auto.points.len()).collect();
    let bar_ticks = project.bar_ticks().max(1);
    let grid_ticks = if state.snap { app.snap_grid(STEP, bar_ticks) } else { 1 };

    // The tools, snap and slide leave the rest of the line for the readout.
    let _ = Row::new().sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(EDITOR_WIDTH))).show(ui, |ui, _| {
        for (tool, id, caption, tip) in Tool::ALL {
            let pressed = ToggleButton::new(caption, Bind::given(state.tool == tool)).automation_key(format!("autoedit.tool.{id}")).tooltip(tip).show(ui);
            if pressed.clicks > 0 && state.tool != tool {
                app.exec("automation.edit", json!({"tool": id}));
            }
        }
        let snap = ToggleButton::new("Snap", Bind::given(state.snap))
            .automation_key("autoedit.snap")
            .tooltip("Points land on the grid the snap setting names")
            .show(ui);
        if let Some(on) = snap.value() {
            app.exec("automation.edit", json!({"snap": on}));
        }
        let slide = ToggleButton::new("Slide", Bind::given(state.slide))
            .automation_key("autoedit.slide")
            .tooltip("A dragged point takes the later ones along")
            .show(ui);
        if let Some(on) = slide.value() {
            app.exec("automation.edit", json!({"slide": on}));
        }
        let _ = FooterSlot::new().show(ui);
    });

    // The well: the whole curve fits at first, as far as its last point or the longest clip that plays it, and no less
    // than four bars; the view keeps its zoom and scroll per clip from there.
    let played = project.clips.iter().filter(|c| c.source == ClipSource::Automation { index: clip }).map(|c| c.offset.saturating_add(c.len)).max();
    let total = auto.end().max(played.unwrap_or(0)).max(4 * bar_ticks) as f32 * 1.03;
    let line = autocurve::line(project, clip, "autoedit.curve", Tick::ZERO).held_to(grid::tick(total), auto, project.tempo);
    let info = line.info().ink(craft::timeline::LineInk::Text).selected(&selected);
    let levels: Vec<(f32, Label)> = LEVELS.iter().map(|level| (*level, Label::from(readout(project, &auto.target, *level)))).collect();
    // The playhead, while the song is inside a clip that plays this curve.
    let song = app.transport.tick;
    let under = project.clips.iter().find(|c| c.source == ClipSource::Automation { index: clip } && f64::from(c.start) <= song && song < f64::from(c.end()));
    let playhead = under.filter(|_| app.session.song_mode).map(|c| grid::tick((song - f64::from(c.start) + f64::from(c.offset)) as f32));
    let divisions: Arc<dyn TimeDivisions> = Arc::new(MusicGrid::pattern(project, app.session.view.snap));
    let tool = line_tool(state.tool);
    let tip = Tool::ALL.iter().find(|(t, ..)| *t == state.tool).map_or("", |(.., tip)| *tip);
    let curve_hint = format!("{tip}. Drag a stretch's handle to bend it. Right-click a point for its menu, a handle to straighten it. Ctrl+scroll zooms");
    // The view draws the playhead over the curve's time area, which the lane reports.
    let overlay = Overlay::default();
    // The window is as wide as its content, which a filling lane does not give: the well names its width.
    // Nor does it give a height: the line the well stands in is as high as the well should be.
    let row = Row::new().least_height(LeastHeight::Points(WELL_HEIGHT)).show(ui, |ui, _| {
        Stack::new().sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(EDITOR_WIDTH))).show(ui, |ui, _| {
            // A kept view reads as nothing until it has a value, and a view with none neither fits nor zooms.
            TimelineView::new("Automation", Bind::kept().reset(TimeView::default()), grid::format(), grid::tick(total))
                .sizing(Sizing::Fill)
                .fitted(Bind::kept().reset(true))
                .fit_origin(Tick::ZERO)
                // A slid point lengthens the curve, and the refit would move the axis under the held pointer.
                .press_view(PressView::Held)
                .divisions(divisions.clone())
                .level_scale(&levels)
                .follow(FollowMode::None, false, playhead)
                .overlay(&overlay)
                .id_salt(("autoedit", clip))
                .show(ui, |ui, _| {
                    let _ = TimelineRuler::new("Bars", Bind::given(playhead.unwrap_or(Tick::ZERO)))
                        .look(RulerLook::Music)
                        .hide_playhead(playhead.is_none())
                        .show(ui);
                    let lane = ClipLane::new(&[])
                        .track(CURVE_TRACK)
                        .tool(TimelineTool::Selection)
                        .line_tool(tool)
                        .lines(&no_clip_line, Some(info.clone()))
                        .inset_lines(true)
                        .label("Automation curve")
                        .tooltip(curve_hint.clone())
                        .sizing(Sizing::Fill)
                        .show(ui);
                    overlay.panes(lane.time_area, lane.time_area.left());
                    lane
                })
        })
    });
    let Some(lane) = row.inner.and_then(|well| well.inner).and_then(|shown| shown.inner) else {
        return;
    };

    reading.set(lane.hover.map(|hover| (autocurve::nearest(grid::app_tick(hover.at), grid_ticks), hover.level)));

    // What the line reported: a selection change first, since a drag of a key it picks moves the selection it makes.
    let events = lane.events;
    if let Some(now) = events.line_select.and_then(|(_, change)| selection(&selected, change)) {
        app.exec("automation.edit", json!({"select": now}));
    }
    if let Some((_, edit)) = &events.line {
        let _ = autocurve::apply_as(app, clip, edit, CURVE_DRAG, Tick::ZERO, LineHost::Editor { tool: state.tool, selected: &selected });
    }
    match events.context {
        Some((ContextTarget::Key { at, .. }, ..)) => app.curves.point = auto.points.iter().position(|point| grid::tick(point.tick as f32) == at),
        Some((ContextTarget::Bend { segment, .. }, ..)) => autocurve::straighten(app, clip, segment),
        _ => {}
    }
    // A point's menu, opened by its key's context request only.
    let point = app.curves.point;
    let mut open = point.is_some();
    let _ = Menu::new("Point").opened_by(&lane.response, Trigger::Manual).anchor(Anchor::Pointer).open(Bind::bound(&mut open)).show(ui, |ui, _| {
        if let Some(index) = point {
            autocurve::point_menu(app, ui, "autoedit.point", clip, index);
        }
    });
    if !open {
        app.curves.point = None;
    }

    publish_history(app, cx);
    // Select All and Delete reach the editor through its window's scope, on the whole curve and on the selection.
    cx.publish(EditCommands::SelectAll, CommandState::new().enabled(!auto.points.is_empty()));
    cx.publish(EditCommands::Delete, CommandState::new().enabled(!selected.is_empty()));
    while let Some((command, taken)) = cx.take_command::<EditCommands>() {
        match command {
            EditCommands::SelectAll => drop(app.exec("automation.edit", json!({"select": (0..auto.points.len()).collect::<Vec<_>>()}))),
            EditCommands::Delete if !selected.is_empty() => drop(app.exec("automation.removePoints", of(clip, json!({})))),
            // Undo, Redo and the rest are the app's.
            _ => app.run_fired(&taken),
        }
    }

    // Each edit applies to the selected points or, with none selected, to the whole curve.
    let edits = [
        (
            "simplify",
            "Simplify",
            "Drops the points a straight line between their neighbours already says, within the tolerance",
            "automation.simplify",
            json!({}),
        ),
        ("flipV", "Flip vertically", "Turns the levels over: what was high is low", "automation.flip", json!({"axis": "vertical"})),
        ("flipH", "Flip horizontally", "Turns the curve around in time, shapes and all", "automation.flip", json!({"axis": "horizontal"})),
        ("copy", "Copy", "Copies the points", "automation.copyPoints", json!({})),
        ("paste", "Paste", "Pastes the copied points after the curve's end, and selects them", "automation.pastePoints", json!({})),
        ("delete", "Delete", "Deletes the selected points (Delete)", "automation.removePoints", json!({})),
    ];
    let tolerances: Vec<Entry<usize>> = TOLERANCES.iter().enumerate().map(|(n, tolerance)| Entry::new(n, format!("Within {}", percent(*tolerance)))).collect();
    let tolerance = TOLERANCES.iter().position(|tolerance| *tolerance == state.tolerance).unwrap_or_default();
    // The edits from the start and the LFO key at the end.
    let _ = Row::new().sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(EDITOR_WIDTH))).align(RowAlign::SpaceBetween).show(ui, |ui, _| {
        let _ = Row::new().show(ui, |ui, _| {
            for (id, caption, tip, command, params) in &edits {
                if Button::new(*caption).automation_key(format!("autoedit.{id}")).tooltip(*tip).show(ui).clicked() {
                    app.exec(command, of(clip, params.clone()));
                }
            }
            let picked = Select::new("Simplify tolerance", Bind::given(tolerance), &tolerances)
                .automation_key("autoedit.tolerance")
                .tooltip("How far off the curve Simplify lets a point be")
                .show(ui);
            if let Some(tolerance) = picked.value().and_then(|n| TOLERANCES.get(*n)) {
                app.exec("automation.edit", json!({"tolerance": tolerance}));
            }
            let scale = Button::new("Scale levels")
                .trailing_icon(Icon::Down.id())
                .popup(PopupKind::Menu)
                .automation_key("autoedit.scale")
                .tooltip("Scale levels: makes the curve's swings about its middle larger or smaller")
                .show(ui);
            let _ = Menu::new("Scale levels").opened_by(&scale.response, Trigger::Press).show(ui, |ui, _| {
                for (n, levels) in SCALES.iter().enumerate() {
                    if MenuItem::new(percent(*levels)).automation_key(format!("autoedit.scale.{n}")).show(ui).ran {
                        app.exec("automation.scale", of(clip, json!({"levels": levels})));
                    }
                }
            });
        });
        let lfo = ToggleButton::new("LFO…", Bind::given(auto.lfo.on)).automation_key("autoedit.lfo").tooltip("The clip's output range and LFO").show(ui);
        if lfo.clicks > 0 {
            app.exec("automation.props", of(clip, json!({})));
        }
    });
}

/// A cycle length in beats as its drop-down names it.
fn beats_label(beats: f32) -> String {
    if beats < 1.0 {
        format!("1/{} beat", (1.0 / beats).round())
    } else if beats == 1.0 {
        "1 beat".into()
    } else {
        format!("{beats} beats")
    }
}

/// Where a rate in Hz sits on its knob (the knob's travel is even in octaves), and back.
fn hz_knob(hz: f32) -> f32 {
    (hz.clamp(LFO_HZ_RANGE.0, LFO_HZ_RANGE.1) / LFO_HZ_RANGE.0).ln() / (LFO_HZ_RANGE.1 / LFO_HZ_RANGE.0).ln()
}

fn knob_hz(at: f32) -> f32 {
    LFO_HZ_RANGE.0 * (LFO_HZ_RANGE.1 / LFO_HZ_RANGE.0).powf(at.clamp(0.0, 1.0))
}

/// One of the LFO's dials, under its name and over its value: the edits of a turn from `at` (0 to 1), which a
/// double click sets back to `default`.
fn dial(ui: &mut Ui, key: &str, name: &str, at: f32, default: f32, shown: &str, tip: &str) -> EditEvents<f64> {
    dial_cell(ui, key, name, shown, tip, || {
        AngleDial::new(Bind::given(f64::from(at)).reset(f64::from(default)))
            .label(name.to_owned())
            .range(0.0..=1.0)
            .step(0.001)
            .key_step(0.01)
            .shift_fine_arrows(true)
            .drag(DialDrag::Relative)
            .sweep(135.0)
            .fill(DialFill::FromStart)
    })
}

/// Keep the whole readout on the dial even if the target's units overflow the caption.
fn dial_cell(ui: &mut Ui, key: &str, name: &str, shown: &str, tip: &str, dial: impl Fn() -> AngleDial<'static>) -> EditEvents<f64> {
    let cell = Stack::new().show(ui, |ui, _| {
        let _ = Text::new(name.to_owned()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        let turned = dial().value_text(shown.to_owned()).automation_key(key.to_owned()).tooltip(tip.to_owned()).show(ui);
        let _ = Text::new(shown.to_owned()).role(TypeRole::Caption).elide(Elide::End).show(ui);
        turned.events
    });
    cell.inner.unwrap_or_else(EditEvents::new)
}

fn properties(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, clip: usize, auto: &AutomationClip) {
    let lfo = auto.lfo;
    let set = |app: &mut LoopcraftApp, params: Value| app.exec("automation.lfo", of(clip, params));

    // The LFO over the drawn curve, before the output range.
    let line = autocurve::line(project, clip, "autoprops.preview", Tick::ZERO);
    let length = auto.end().max(project.bar_ticks());
    // In a recessed well across the window, as the editor's own well.
    let well = Stack::new().surface(SurfaceKind::Well).fill_width();
    let _ = well.show(ui, |ui, _| {
        Row::new().fill_width().least_height(LeastHeight::Points(PREVIEW_HEIGHT)).show(ui, |ui, _| {
            TimelineView::new("Preview", Bind::kept().reset(TimeView::default()), grid::format(), grid::tick(length as f32))
                .plain()
                .sizing(Sizing::Fill)
                .fitted(Bind::given(true))
                .fit_origin(Tick::ZERO)
                .id_salt(("autoprops", clip))
                .show(ui, |ui, _| {
                    ClipLane::new(&[])
                        .track(CURVE_TRACK)
                        .tool(None)
                        .lines(&no_clip_line, Some(line.info()))
                        .label("Automation curve")
                        .tooltip("The drawn curve with the LFO applied, before the output range")
                        .sizing(Sizing::Fill)
                        .show(ui)
                })
        })
    });

    // The LFO: its lamp and wave, and how it is timed.
    let _ = Row::new().show(ui, |ui, _| {
        let on = Switch::new(Bind::given(lfo.on))
            .look(SwitchLook::FieldLamp)
            .label("LFO")
            .automation_key("autoprops.lfo.on")
            .tooltip("LFO: an oscillation on top of the drawn curve")
            .show(ui);
        if let Some(on) = on.value() {
            set(app, json!({"on": on}));
        }
        // The lamp shows no text of its own.
        let _ = Text::new("LFO").show(ui);
        let shapes: Vec<Entry<usize>> = LfoShape::ALL.iter().enumerate().map(|(n, shape)| Entry::new(n, shape.label()).key(n.to_string())).collect();
        let current = LfoShape::ALL.iter().position(|shape| *shape == lfo.shape).unwrap_or_default();
        let picked = Select::new("LFO shape", Bind::given(current), &shapes).automation_key("autoprops.lfo.shape").tooltip("The LFO's wave").show(ui);
        if let Some(shape) = picked.value().and_then(|n| LfoShape::ALL.get(*n)) {
            set(app, json!({"shape": shape}));
        }
        let sync = ToggleButton::new("Sync", Bind::given(lfo.sync))
            .automation_key("autoprops.lfo.sync")
            .tooltip("Timed by the song's beats; off, by the clock in Hz")
            .show(ui);
        if let Some(sync) = sync.value() {
            set(app, json!({"sync": sync}));
        }
        let multiply = ToggleButton::new("Multiply", Bind::given(lfo.multiply))
            .automation_key("autoprops.lfo.multiply")
            .tooltip("Multiply: the LFO takes away from the drawn curve instead of swinging about it")
            .show(ui);
        if let Some(multiply) = multiply.value() {
            set(app, json!({"multiply": multiply}));
        }
    });

    // Equal cells keep the output dials still as the readouts change.
    let _ = Grid::new(&DIALS).sizing(Sizing::RoleWidthAtMost(LeastWidth::Points(PROPERTIES_WIDTH))).cells(CellAlign::Top).show(ui, |ui, _| {
        if lfo.sync {
            let beats: Vec<Entry<usize>> = LFO_BEATS.iter().enumerate().map(|(n, beats)| Entry::new(n, beats_label(*beats)).key(n.to_string())).collect();
            let current = LFO_BEATS.iter().position(|beats| *beats == lfo.beats).unwrap_or_default();
            let picked = Stack::new().show(ui, |ui, _| {
                let _ = Text::new("Rate").role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                Select::new("Rate", Bind::given(current), &beats).automation_key("autoprops.lfo.beats").tooltip("How long one cycle of the LFO takes").show(ui)
            });
            if let Some(beats) = picked.inner.as_ref().and_then(|picked| picked.value()).and_then(|n| LFO_BEATS.get(*n)) {
                set(app, json!({"beats": beats}));
            }
        } else {
            let turned = dial(ui, "autoprops.lfo.hz", "Rate", hz_knob(lfo.hz), hz_knob(2.0), &format!("{:.2} Hz", lfo.hz), "How fast the LFO runs");
            for (at, drag) in gesture::steps(&turned, LFO_DRAG) {
                set(app, autocurve::merged(json!({"hz": knob_hz(at as f32)}), &drag));
            }
        }
        let turned = dial(ui, "autoprops.lfo.depth", "Depth", lfo.depth, 0.5, &format!("{:.0}%", lfo.depth * 100.0), "How far the LFO swings");
        for (depth, drag) in gesture::steps(&turned, LFO_DRAG) {
            set(app, autocurve::merged(json!({"depth": depth}), &drag));
        }
        let turned = dial(ui, "autoprops.lfo.phase", "Phase", lfo.phase, 0.0, &format!("{:.0}°", lfo.phase * 360.0), "Where in its cycle the LFO starts");
        for (phase, drag) in gesture::steps(&turned, LFO_DRAG) {
            set(app, autocurve::merged(json!({"phase": phase}), &drag));
        }

        // The accessible numeric travel is percent. The engine takes normalized levels and
        // allows either end to cross the other to invert the output.
        for (id, name, value, default, hint) in
            [("min", "Min", auto.min, 0.0, "Min: output at the bottom of the curve"), ("max", "Max", auto.max, 100.0, "Max: output at the top of the curve")]
        {
            let key = format!("autoprops.{id}");
            let shown = readout(project, &auto.target, value);
            let turned = dial_cell(ui, &key, name, &shown, hint, || {
                AngleDial::new(Bind::given(f64::from(value * 100.0)).reset(default))
                    .label(name.to_owned())
                    .range(0.0..=100.0)
                    .step(0.1)
                    .key_step(1.0)
                    .shift_fine_arrows(true)
                    .drag(DialDrag::Relative)
                    .sweep(135.0)
                    .fill(DialFill::FromStart)
            });
            for (at, drag) in gesture::steps(&turned, &key) {
                app.exec("automation.range", of(clip, autocurve::merged(json!({(id): at / 100.0}), &drag)));
            }
        }
    });
}

/// What a stretch of the pencil's stroke writes, from where it last wrote to where it is: a point
/// on every grid line `step` apart it crosses along the straight way, and one where it is. No more
/// than `room(from, to)` allows over the stretch it replaces: it stops at the last that fits.
/// Answers the points, where the stroke got to, and whether it was stopped short.
pub(crate) fn pencil(from: (u32, f32), to: (u32, f32), step: u32, room: impl Fn(u32, u32) -> usize) -> (Vec<[f64; 2]>, (u32, f32), bool) {
    let crossed = autocurve::crossings((from.0 as f32, from.1), (to.0 as f32, to.1), autocurve::every(step));
    let mut way: Vec<(u32, f32)> = crossed.into_iter().filter(|(on, _)| *on != to.0).collect();
    way.push(to);
    let whole = way.len();
    // With the point it starts from, unless the way ends on its tick.
    let fits = |way: &[(u32, f32)]| way.last().is_some_and(|end| way.len() + usize::from(end.0 != from.0) <= room(from.0, end.0));
    while !way.is_empty() && !fits(&way) {
        way.pop();
    }
    let end = way.last().copied().unwrap_or(from);
    let mut points: Vec<[f64; 2]> = way.iter().map(|(on, at)| [f64::from(*on), f64::from(*at)]).collect();
    if !points.is_empty() && end.0 != from.0 {
        points.push([f64::from(from.0), f64::from(from.1)]);
    }
    (points, end, way.len() < whole)
}

#[cfg(test)]
mod tests {
    use egui::{Modifiers, PointerButton, Pos2, pos2, vec2};
    use loopcraft_engine::Session;
    use loopcraft_project::{AutoPoint, CurveMode};

    use super::*;
    use crate::rig::Rig;

    /// The app on a tempo curve from 0.2 up to 0.8 and down to 0.4 over two bars, placed at the
    /// start of the first playlist track.
    trait Curve: Sized {
        fn new() -> Self {
            Self::paced(0.25)
        }
        /// As [`Curve::new`], with `step` seconds from one frame to the next.
        fn paced(step: f32) -> Self;
        fn clip(&self) -> &AutomationClip;
        fn ticks(&self) -> Vec<u32>;
        fn state(&self) -> &loopcraft_engine::autoedit::State;
    }

    impl Curve for Rig {
        fn paced(step: f32) -> Rig {
            let mut session = Session::default();
            session.view.browser = false;
            session.execute("automation.add", &json!({"target": {"type": "tempo"}, "place": true, "points": [[0, 0.2], [384, 0.8], [768, 0.4]]})).unwrap();
            Rig::with(session, step)
        }

        fn clip(&self) -> &AutomationClip {
            &self.h.state().session.project.automation[0]
        }

        fn ticks(&self) -> Vec<u32> {
            self.clip().points.iter().map(|pt| pt.tick).collect()
        }

        fn state(&self) -> &loopcraft_engine::autoedit::State {
            &self.h.state().session.view.automation
        }
    }

    /// Where the playlist draws a tick and a level, read off the clip on the starting curve: the clip spans the
    /// curve's two bars, and the line's first and second keys (levels 0.2 and 0.8) give the levels, which lie
    /// under the clip's name.
    struct Clip {
        left: f32,
        per_tick: f32,
        low: f32,
        per_level: f32,
    }

    impl Clip {
        fn of(rig: &Rig) -> Clip {
            let clip = rig.rect("playlist.clip.0");
            let [first, second] = ["kf.0", "kf.1"].map(|key| rig.rect(&format!("playlist.clip0.curve.{key}")).center());
            Clip { left: clip.left(), per_tick: clip.width() / 768.0, low: first.y, per_level: (second.y - first.y) / 0.6 }
        }

        fn at(&self, tick: f32, level: f32) -> Pos2 {
            pos2(self.left + tick * self.per_tick, self.low + (level - 0.2) * self.per_level)
        }
    }

    /// Where the editor draws a tick and a level, read off the open editor on the starting curve:
    /// the line's first and third keys (ticks 0 and 768) give the time axis, its first and second
    /// keys (levels 0.2 and 0.8) the levels.
    struct Place {
        zero: f32,
        per_tick: f32,
        low: f32,
        per_level: f32,
    }

    impl Place {
        fn of(rig: &Rig) -> Place {
            Place::by(rig, 2, 768.0)
        }

        /// As [`Place::of`] on a curve whose first two keys are at levels 0.2 and 0.8, its time axis given by the
        /// first key, at tick 0, and key `n`, at `tick`.
        fn by(rig: &Rig, n: usize, tick: f32) -> Place {
            let [first, second, last] = [0, 1, n].map(|key| rig.rect(&format!("autoedit.curve.kf.{key}")).center());
            Place { zero: first.x, per_tick: (last.x - first.x) / tick, low: first.y, per_level: (second.y - first.y) / 0.6 }
        }

        fn at(&self, tick: f32, level: f32) -> Pos2 {
            pos2(self.zero + tick * self.per_tick, self.low + (level - 0.2) * self.per_level)
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.02
    }

    #[test]
    fn the_editor_keeps_the_vertical_travel_of_a_rising_bend() {
        let mut rig = Rig::new();
        rig.run("automation.edit", json!({"automation": 0}));
        // A quarter of the way up the keys' range is a quarter on the hover scale too.
        let quarter = Place::of(&rig).at(192.0, 0.25);
        rig.h.event(egui::Event::PointerMoved(quarter));
        rig.frames(2);
        let expected = readout(&rig.app().session.project, &rig.clip().target, 0.25);
        let reading = rig.value("autoedit.readout").unwrap();
        assert!(reading.contains(&expected), "{reading} at the quarter level, expected {expected}");
        let handle = rig.rect("autoedit.curve.bend.0").center();
        rig.drag(handle, handle + vec2(0.0, 35.0));
        // A 35-point pull from the midpoint leaves the handle about 39% up the scale.
        let level = rig.clip().curve_at(192.0).unwrap();
        assert!((0.38..0.40).contains(&level), "the bend landed at {level}");
    }

    #[test]
    fn the_curve_readout_follows_the_pointer_beside_the_tools() {
        for width in [1280.0, 800.0] {
            let mut rig = Rig::new();
            rig.set_size(vec2(width, 640.0));
            rig.run("automation.edit", json!({"automation": 0}));
            let idle = rig.value("autoedit.readout").unwrap();
            let bend = rig.rect("autoedit.curve.bend.0").center();
            rig.h.event(egui::Event::PointerMoved(bend));
            rig.frames(1);
            let reading = rig.value("autoedit.readout").unwrap();
            assert!(reading.contains("BPM") && reading != idle, "{reading}");
            let text = rig.rect("autoedit.readout");
            let slide = rig.rect("autoedit.slide");
            assert!(slide.right() <= text.left() && slide.y_range().contains(text.center().y) && text.height() <= slide.height(), "{slide:?} {text:?}");
            assert!(text.right() <= rig.size().x && text.width() > slide.width(), "{width}: {text:?}");
            rig.h.event(egui::Event::PointerMoved(slide.center()));
            rig.frames(1);
            assert_eq!(rig.value("autoedit.readout"), Some(idle));
        }
    }

    /// A held Select drag of a lone point with Slide on lengthens the curve past the view's fit: the axis keeps still
    /// under the pointer until the release, so the point lands where the pointer is; one undo step takes it back.
    #[test]
    fn select_slides_a_single_point_without_refitting_under_the_held_pointer() {
        let mut rig = Rig::new();
        rig.run("automation.points", json!({"automation": 0, "points": [[0, 0.2], [768, 0.8], [1536, 0.4]]}));
        rig.run("automation.edit", json!({"automation": 0, "tool": "select"}));
        rig.click("autoedit.slide");
        assert!(rig.state().slide);
        let place = Place::by(&rig, 2, 1536.0);
        let (from, to) = (place.at(768.0, 0.8), place.at(1152.0, 0.8));
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event(button(from, true));
        rig.frames(1);
        rig.h.event(egui::Event::PointerMoved(to));
        rig.frames(4);
        assert_eq!(rig.ticks(), [0, 1152, 1920]);
        assert_eq!(rig.state().selected, [1]);
        rig.h.event(button(to, false));
        rig.frames(2);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.ticks(), [0, 768, 1536]);
    }

    /// An undo that takes away a selected point leaves one selected point standing: a drag of it slides, as a lone
    /// point's does.
    #[test]
    fn select_slides_the_remaining_selected_point_after_undo() {
        let mut rig = Rig::new();
        rig.run("automation.points", json!({"automation": 0, "points": [[0, 0.2], [48, 0.8], [96, 0.4], [144, 0.6]]}));
        rig.run("automation.point", json!({"automation": 0, "tick": 192, "value": 0.3}));
        rig.run("automation.edit", json!({"automation": 0, "tool": "select", "slide": true, "select": [1, 4]}));
        let place = Place::by(&rig, 4, 192.0);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.state().selected, [1, 4]);
        rig.drag(place.at(48.0, 0.8), place.at(72.0, 0.8));
        assert_eq!(rig.ticks(), [0, 72, 120, 168]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.ticks(), [0, 48, 96, 144]);
    }

    #[test]
    fn lfo_dials_step_by_a_percent_and_keep_shift_finer_than_command() {
        let mut rig = Rig::new();
        rig.run("automation.edit", json!({"automation": 0}));
        rig.click("autoedit.lfo");
        rig.run("automation.lfo", json!({"automation": 0, "on": true, "depth": 0.5}));
        rig.send("ui.focus", json!({"id": "autoprops.lfo.depth"}));
        let start = rig.clip().lfo.depth;
        rig.key("ArrowUp");
        let plain = rig.clip().lfo.depth;
        // A normal turn changes the displayed whole percent.
        assert!((plain * 100.0).round() > (start * 100.0).round());
        rig.send("ui.key", json!({"key": "ArrowUp", "shift": true}));
        let fine = rig.clip().lfo.depth;
        rig.send("ui.key", json!({"key": "ArrowUp", "ctrl": true}));
        let large = rig.clip().lfo.depth;
        assert!(fine > plain && fine - plain < plain - start && large - fine > plain - start);
        rig.key("PageDown");
        assert!((rig.clip().lfo.depth - fine).abs() < 1e-5);
        assert_eq!(rig.focused().as_deref(), Some("autoprops.lfo.depth"));
    }

    #[test]
    fn undo_and_redo_follow_curve_and_lfo_edits_with_focus_in_each_window() {
        let mut rig = Rig::new();
        rig.run("automation.edit", json!({"automation": 0}));
        let place = Place::of(&rig);
        let original = rig.clip().points[0].tension;
        rig.drag(rig.rect("autoedit.curve.bend.0").center(), place.at(192.0, 0.25));
        let bent = rig.clip().points[0].tension;
        assert_ne!(bent, original);
        rig.send("ui.focus", json!({"id": "autoedit.tool.draw"}));
        rig.send("ui.key", json!({"key": "Z", "ctrl": true}));
        assert_eq!(rig.clip().points[0].tension, original);
        rig.send("ui.key", json!({"key": "Z", "ctrl": true, "shift": true}));
        assert_eq!(rig.clip().points[0].tension, bent);

        rig.click("autoedit.lfo");
        let on = rig.clip().lfo.on;
        rig.click("autoprops.lfo.on");
        assert_ne!(rig.clip().lfo.on, on);
        rig.send("ui.focus", json!({"id": "autoprops.lfo.on"}));
        rig.send("ui.key", json!({"key": "Z", "ctrl": true}));
        assert_eq!(rig.clip().lfo.on, on);
        assert_eq!(rig.clip().points[0].tension, bent);
        rig.send("ui.key", json!({"key": "Z", "ctrl": true, "shift": true}));
        assert_ne!(rig.clip().lfo.on, on);
    }

    #[test]
    fn flat_bends_have_the_same_travel_in_a_clip_and_the_editor_even_past_the_lane() {
        let mut rig = Rig::new();
        for host in ["playlist.clip0.curve", "autoedit.curve"] {
            if host == "autoedit.curve" {
                rig.run("automation.edit", json!({"automation": 0}));
            }
            // A press on the lowest handle used to place a clip in the following row.
            for level in [0.5, 0.1, 0.0, 1.0] {
                rig.run("automation.points", json!({"automation": 0, "points": [[0, level], [384, level], [768, 0.4]]}));
                let original = rig.clip().points.clone();
                let clips = rig.app().session.project.clips.clone();
                let handle = rig.rect(&format!("{host}.bend.0")).center();
                let (dy, mid) = if level > 0.9 { (-8.0, 0.4) } else { (8.0, 0.6) };
                rig.drag(handle, handle + vec2(0.0, dy));
                assert_eq!(rig.app().session.project.clips, clips, "a bend leaves all clips in place");
                let bent = rig.clip().points[0].tension;
                assert!((bent - AutoPoint::tension_for(mid)).abs() < 0.001, "{host} at {level}: {bent}");
                rig.run("edit.undo", json!({}));
                assert_eq!(rig.clip().points, original, "one undo restores the points");
            }
        }
    }

    #[test]
    fn the_editor_draws_bends_selects_and_types_levels() {
        let mut rig = Rig::new();
        rig.run("automation.edit", json!({"automation": 0}));
        let place = Place::of(&rig);
        // The pencil: a click adds a point on the grid, a drag on a point moves it.
        rig.click_at(place.at(1150.0, 0.6), json!({}));
        assert!(rig.ticks() == [0, 384, 768, 1152] && close(rig.clip().points[3].value, 0.6), "{:?}", rig.clip().points);
        rig.drag(place.at(384.0, 0.8), place.at(470.0, 0.5));
        assert!(rig.ticks()[1] == 480 && close(rig.clip().points[1].value, 0.5), "{:?}", rig.clip().points);
        // Slide: the points after a dragged one go along with it.
        rig.click("autoedit.slide");
        rig.drag(place.at(480.0, 0.5), place.at(576.0, 0.5));
        assert_eq!((rig.ticks(), rig.state().slide), (vec![0, 576, 864, 1248], true));
        rig.run("edit.undo", json!({}));
        rig.click("autoedit.slide");
        assert!(rig.ticks() == [0, 480, 768, 1152] && !rig.state().slide, "{:?}", rig.ticks());

        // The handle half way along a stretch bends it: the curve follows the pointer. A right-click straightens it.
        let (from, to) = (rig.rect("autoedit.curve.bend.0").center(), place.at(240.0, 0.25));
        rig.drag(from, to);
        assert!(rig.clip().points[0].tension > 0.2 && close(rig.clip().curve_at(240.0).unwrap(), 0.25), "{:?}", rig.clip().points[0]);
        rig.click_at(to, json!({"button": "secondary"}));
        assert_eq!(rig.clip().points[0].tension, 0.0);

        // A point's menu: the shape of the stretch after it, its level typed in the target's units, copied and pasted.
        let (first, second) = (place.at(0.0, 0.2), place.at(480.0, 0.5));
        rig.pick(second, "autoedit.point", "mode.hold");
        assert_eq!(rig.clip().points[1].mode, CurveMode::Hold);
        rig.pick(second, "autoedit.point", "typeValue");
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        rig.send("ui.text", json!({"text": "138 BPM"}));
        rig.send("ui.key", json!({"key": "Enter"}));
        assert!(close(rig.clip().points[1].value, 0.25), "{:?} ({})", rig.clip().points[1], rig.h.state().status);
        let second = place.at(480.0, 0.25);
        rig.pick(second, "autoedit.point", "copyValue");
        rig.pick(first, "autoedit.point", "pasteValue");
        assert_eq!(rig.clip().points[0].value, rig.clip().points[1].value);
        rig.pick(place.at(0.0, 0.25), "autoedit.point", "delete");
        assert_eq!(rig.ticks(), [480, 768, 1152]);

        // The line tool lays a straight line over what was under it.
        rig.click("autoedit.tool.line");
        rig.drag(place.at(600.0, 0.9), place.at(1000.0, 0.1));
        assert_eq!((rig.ticks(), rig.state().tool), (vec![480, 600, 1008, 1152], Tool::Line));
        // The pencil writes a point on every grid line it passes, as one step to undo.
        rig.click("autoedit.tool.draw");
        let steps = rig.h.state().session.history().0.len();
        rig.drag(place.at(1200.0, 0.2), place.at(1400.0, 0.6));
        let drawn: Vec<AutoPoint> = rig.clip().points.iter().copied().filter(|pt| pt.tick >= 1200).collect();
        assert_eq!(drawn.iter().map(|pt| pt.tick).collect::<Vec<_>>(), (1200..=1392).step_by(24).collect::<Vec<_>>());
        assert!(drawn.windows(2).all(|w| w[0].value < w[1].value) && close(drawn[0].value, 0.2) && close(drawn[8].value, 0.6), "{drawn:?}");
        assert_eq!(rig.h.state().session.history().0.len(), steps + 1);

        // Select: a box takes the points inside it, and a drag on one of them moves them all.
        rig.click("autoedit.tool.select");
        rig.drag(place.at(550.0, 1.0), place.at(1050.0, 0.0));
        assert_eq!(rig.state().selected, [1, 2]);
        rig.drag(place.at(600.0, 0.9), place.at(650.0, 0.85));
        let moved = &rig.clip().points;
        assert!((moved[1].tick, moved[2].tick) == (648, 1056) && close(moved[1].value, 0.85) && close(moved[2].value, 0.05), "{moved:?}");
        // The keys work on the selection: Delete takes it away, Ctrl+A takes everything.
        rig.send("ui.key", json!({"key": "Delete"}));
        assert_eq!((rig.ticks().len(), rig.state().selected.len()), (11, 0));
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        assert_eq!(rig.state().selected.len(), 11);
        let before: Vec<f32> = rig.clip().points.iter().map(|pt| pt.value).collect();
        rig.click("autoedit.flipV");
        assert!(rig.clip().points.iter().zip(&before).all(|(now, was)| close(now.value, 1.0 - was)));
        rig.click("autoedit.simplify");
        assert!(rig.ticks().len() < 6, "the pencil's ramp is two points again: {:?}", rig.ticks());
        rig.click("autoedit.snap");
        assert!(!rig.state().snap);

        // The LFO key opens the clip's properties, where the LFO is set.
        rig.click("autoedit.lfo");
        assert_eq!(rig.state().props, Some(0));
        let points = rig.clip().points.clone();
        let min = rig.rect("autoprops.min").center();
        rig.drag(min, min - vec2(0.0, 40.0));
        let max = rig.rect("autoprops.max").center();
        rig.drag(max, max + vec2(0.0, 40.0));
        assert!(rig.clip().min > 0.0 && rig.clip().max < 1.0);
        assert_eq!(rig.clip().points, points);
        for key in ["on", "sync", "multiply"] {
            rig.click(&format!("autoprops.lfo.{key}"));
        }
        rig.click("autoprops.lfo.shape");
        rig.click("autoprops.lfo.shape.3");
        let lfo = rig.clip().lfo;
        assert!(lfo.on && !lfo.sync && lfo.multiply && lfo.shape == LfoShape::Square, "{lfo:?}");
        // Unsynced, the rate is a dial in Hz; synced, a choice of beats.
        let knob = rig.rect("autoprops.lfo.hz").center();
        rig.drag(knob, knob - vec2(0.0, 40.0));
        assert!(rig.clip().lfo.hz > 2.5);
        rig.click("autoprops.lfo.sync");
        rig.click("autoprops.lfo.beats");
        rig.click("autoprops.lfo.beats.0");
        assert_eq!(rig.clip().lfo.beats, LFO_BEATS[0]);
        for command in ["automation.props", "automation.edit"] {
            rig.run(command, json!({"open": false}));
        }
        assert!(!rig.has("autoedit.curve") && rig.keys("autoedit.").is_empty() && rig.keys("autoprops.").is_empty());
    }

    #[test]
    fn output_knobs_expose_the_fader_readout_and_numeric_travel() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = Rig::with(Session::default(), 0.25);
        rig.run("automation.add", json!({"target": {"type": "insert-volume", "insert": 1}}));
        rig.run("automation.props", json!({"automation": 0}));
        for (min, max) in [(0.4, 0.8), (0.8, 0.4)] {
            rig.run("automation.range", json!({"automation": 0, "min": min, "max": max}));
            for (name, level) in [("Min", min), ("Max", max)] {
                let knob = rig.h.get_by_role_and_label(Role::Slider, name);
                assert_eq!(knob.value().as_deref(), Some(if level == 0.4 { "-12.0 dB" } else { "+0.0 dB" }));
                assert_eq!(knob.accesskit_node().numeric_value(), Some(level * 100.0));
            }
        }
    }

    #[test]
    fn double_clicking_after_the_last_point_restores_the_whole_placement() {
        let mut rig = Rig::paced(1.0 / 60.0);
        rig.run("automation.point", json!({"automation": 0, "index": 2, "tick": 1536, "value": 0.4, "slide": true}));
        rig.run("automation.point", json!({"automation": 0, "index": 2, "tick": 768, "value": 0.4, "slide": false}));
        let before = rig.app().session.project.clone();
        assert_eq!(before.clips[0].len, 1536);
        let history = rig.app().session.history();
        let clip = rig.rect("playlist.clip.0");
        let at = pos2(clip.left() + clip.width() * 0.75, clip.bottom() - 6.0);
        for first in [true, false] {
            rig.h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                rig.h.event(egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            }
            rig.h.step();
            if first {
                assert_eq!(rig.ticks().len(), 4);
                assert!(rig.app().session.project.clips[0].len < 1536);
            }
        }
        rig.h.run_steps(3);
        assert_eq!(rig.state().clip, Some(0));
        assert_eq!(rig.app().session.project, before);
        assert_eq!(rig.app().session.history(), history);
    }

    #[test]
    fn the_playlist_bends_curves_opens_point_menus_and_the_editor() {
        // At a screen's pace: a double-click is two clicks within a third of a second.
        let mut rig = Rig::paced(1.0 / 60.0);
        // A point's menu opens on a right-click; Delete is in it.
        let clip = Clip::of(&rig);
        let top = clip.at(384.0, 0.8);
        rig.click_at(top, json!({"button": "secondary"}));
        rig.click("playlist.point.mode");
        rig.click("playlist.point.mode.smooth");
        assert_eq!(rig.clip().points[1].mode, CurveMode::Smooth);
        rig.pick(top, "playlist.point", "delete");
        assert_eq!(rig.ticks(), [0, 768]);
        // The handle of the stretch that is left bends it; a right-click on it straightens it.
        let (from, to) = (clip.at(384.0, 0.3), clip.at(384.0, 0.95));
        rig.drag(from, to);
        assert!(rig.clip().points[0].tension < -0.2, "{:?}", rig.clip().points[0]);
        let handle = clip.at(384.0, rig.clip().curve_at(384.0).unwrap());
        rig.click_at(handle, json!({"button": "secondary"}));
        assert_eq!((rig.clip().points[0].tension, rig.h.state().session.project.clips.len()), (0.0, 1));

        // The clip menu leads to the properties and the editor.
        let empty = clip.at(192.0, 0.9);
        rig.click_at(empty, json!({"button": "secondary", "alt": true}));
        rig.click("playlist.menu.properties");
        assert_eq!(rig.state().props, Some(0));
        rig.run("automation.props", json!({"open": false}));
        // A click on the clip adds a point; a double-click opens the editor instead, and leaves none behind.
        rig.click_at(empty, json!({}));
        assert_eq!(rig.ticks().len(), 3);
        let history = rig.app().session.history();
        let other = clip.at(576.0, 0.9);
        for click in 0..2 {
            // Each event takes a frame: the clicks are a twentieth of a second apart.
            rig.h.event(egui::Event::PointerMoved(other));
            for pressed in [true, false] {
                rig.h.event(egui::Event::PointerButton { pos: other, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            }
            rig.h.step();
            assert_eq!(rig.ticks().len(), 4 - click, "the first click adds a point, the second takes it back");
        }
        rig.h.run_steps(3);
        assert_eq!((rig.ticks().len(), rig.state().clip), (3, Some(0)));
        assert_eq!(rig.app().session.history(), history);
        assert!(rig.has("autoedit.curve"));
    }
    /// The pencil writes every grid line it crosses, however many in one move, and where it is;
    /// short of room it writes what fits and stops at the last of it.
    #[test]
    fn the_pencil_writes_each_line_crossed_as_far_as_the_curve_has_room() {
        let all = |_: u32, _: u32| loopcraft_project::MAX_POINTS;
        let ticks = |points: &[[f64; 2]]| points.iter().map(|p| p[0] as u32).collect::<Vec<_>>();
        let (points, end, short) = pencil((0, 0.0), (96, 1.0), 24, all);
        assert_eq!((ticks(&points), end, short), (vec![24, 48, 72, 96, 0], (96, 1.0), false));
        assert_eq!(points[1], [48.0, 0.5]);
        // Far more than a frame used to take.
        let (points, end, short) = pencil((0, 0.0), (2000, 1.0), 1, all);
        assert_eq!((points.len(), end, short), (2001, (2000, 1.0), false));
        // Room for three points over the stretch: two lines and the start; the stroke goes on from there.
        let (points, end, short) = pencil((0, 0.0), (96, 1.0), 24, |a, b| if (a, b) == (0, 48) { 3 } else { 2 });
        assert_eq!((ticks(&points), end, short), (vec![24, 48, 0], (48, 0.5), true));
        let (points, end, short) = pencil((0, 0.0), (96, 1.0), 24, |_, _| 0);
        assert_eq!((points.len(), end, short), (0, (0, 0.0), true));
    }
}
