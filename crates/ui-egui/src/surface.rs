//! Tools ▸ Control creator: the user's own control surface. Knobs, sliders and buttons are added
//! from the row along the top, laid out in a grid in the order they were added, and each one's
//! right-click menu links it to the last tweaked parameter, unlinks, renames, changes its kind or
//! removes it. What the surface holds is the project's (`loopcraft_engine::surface`); every change
//! goes through a command.

use craft::behavior::{Axis, ColumnWidth, EditEvents};
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::contract::{Bind, Gap, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::layout::{CellAlign, GridFit};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::value_drag::{AngleDial, DialDrag, DialFill, Slider, SliderThumb};
use egui::{Align2, Response, Ui, vec2};
use loopcraft_engine::Session;
use loopcraft_engine::surface::{kind_name, level, linked_name, steps};
use loopcraft_project::{ControlKind, SurfaceControl};
use serde_json::{Value, json};

use crate::{LoopcraftApp, gesture, widgets};

/// Controls in a row of the grid.
const COLUMNS: usize = 5;
/// Where the window opens, from the workspace's top left corner.
const OPEN_AT: egui::Vec2 = vec2(120.0, 90.0);
/// The window's first size, in controls.
const OPEN_SIZE: egui::Vec2 = vec2(18.5, 7.5);
/// What a key moves a control over a parameter that goes smoothly: a hundredth of its travel.
const SMOOTH_STEP: f64 = 0.01;

/// The buttons along the top: the kind each adds, its key, its caption and its hint.
const ADD: [(&str, &str, &str, &str); 3] = [
    ("knob", "surface.addKnob", "Add knob", "Add a knob to the surface: it sweeps the parameter it is linked to"),
    ("slider", "surface.addSlider", "Add slider", "Add a slider to the surface: it sweeps the parameter it is linked to"),
    ("button", "surface.addButton", "Add button", "Add a button to the surface: it switches the parameter it is linked to off and on"),
];

/// The window (`surface`), while the view has it open; closing it writes that back.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    if !app.session.view.control_creator {
        return;
    }
    let room = ui.max_rect();
    let mut open = true;
    let window = widgets::tool_window("surface", "Control creator", &mut open).first_place(room.min + OPEN_AT, Align2::LEFT_TOP);
    let shown = widgets::opening(window, ui, OPEN_SIZE).show(ui, |ui, _| widgets::inset().fill().show(ui, |ui, _| body(app, ui)));
    open &= !app.escaped(ui.ctx(), shown.output.response.id);
    if !open {
        app.session.view.control_creator = false;
    }
}

/// What the window asked for this pass: the commands to run, and the control to rename.
#[derive(Default)]
struct Asked {
    runs: Vec<(&'static str, Value)>,
    rename: Option<usize>,
}

fn body(app: &mut LoopcraftApp, ui: &mut Ui) {
    let mut asked = Asked::default();
    let _ = Row::new().show(ui, |ui, _| {
        // A body may run twice in a pass: only the last run's presses count.
        asked = Asked::default();
        for (kind, key, caption, hint) in ADD {
            if Button::new(caption).automation_key(key).tooltip(hint).show(ui).clicks > 0 {
                asked.runs.push(("surface.add", json!({"kind": kind})));
            }
        }
    });
    let session = &app.session;
    if session.project.surface.is_empty() {
        Text::new("Add a control, then right-click it to link it to the last parameter you tweaked").shade(Shade::Muted).show(ui);
    } else {
        let tweaked = session.controllers.last_tweaked.as_ref().map(|tweak| tweak.label.clone());
        let grid = Grid::of_columns(vec![ColumnWidth::Content; COLUMNS]).fit(GridFit::Fixed).cells(CellAlign::Top).label("Controls");
        let mut cells = Asked::default();
        let _ = grid.show(ui, |ui, _| {
            cells = Asked::default();
            for (n, control) in session.project.surface.iter().enumerate() {
                let one = cell(ui, session, tweaked.as_deref(), n, control);
                cells.runs.extend(one.runs);
                cells.rename = one.rename.or(cells.rename);
            }
        });
        asked.runs.extend(cells.runs);
        asked.rename = cells.rename;
    }
    if let Some(n) = asked.rename {
        let name = app.session.project.surface.get(n).map(|control| control.name.clone()).unwrap_or_default();
        app.ask("Rename control", &name, "surface.set", json!({"control": n}));
    }
    for (command, params) in asked.runs {
        app.exec(command, params);
    }
}

/// One control (`surface.<n>`): its face, what it is called and what it moves, and its right-click
/// menu (`surface.<n>.menu`). Unlinked, it moves nothing.
fn cell(ui: &mut Ui, session: &Session, tweaked: Option<&str>, n: usize, control: &SurfaceControl) -> Asked {
    let key = format!("surface.{n}");
    let linked = linked_name(session, control);
    let at = f64::from(level(session, control));
    let hint = match &linked {
        Some(target) => format!("{}: moves {target}. Right-click to link, rename or remove", control.name),
        None => format!("{}: linked to nothing. Tweak a parameter, then right-click this and link it", control.name),
    };
    // A key goes a choice at a time on a parameter of choices: a choice is the step.
    let choices = steps(session, control);
    let step = choices.map_or(SMOOTH_STEP, |intervals| 1.0 / intervals.max(1) as f64);
    let mut asked = Asked::default();
    let _ = Stack::new().gap(Gap::Tight).show(ui, |ui, _| {
        asked = Asked::default();
        let moved = |events: &EditEvents<f64>| -> Vec<(&'static str, Value)> {
            if linked.is_none() {
                return Vec::new();
            }
            // A drag is one undo step; each click and each key is a step of its own.
            let moves = gesture::steps(events, &key).into_iter().map(|(value, drag)| {
                let mut params = json!({"control": n, "value": value.clamp(0.0, 1.0)});
                if let Some(drag) = drag {
                    params["drag"] = json!(drag);
                }
                ("surface.move", params)
            });
            moves.collect()
        };
        let percent = format!("{:.0}%", at * 100.0);
        let response: Response = match control.kind {
            ControlKind::Knob => {
                let out = AngleDial::new(Bind::given(at))
                    .label(control.name.clone())
                    .range(0.0..=1.0)
                    .step(step)
                    .shift_fine_arrows(choices.is_none())
                    .drag(DialDrag::Relative)
                    .sweep(135.0)
                    .fill(DialFill::FromStart)
                    .value_text(percent)
                    .automation_key(key.clone())
                    .tooltip(hint.clone())
                    .show(ui);
                asked.runs = moved(&out.events);
                out.response
            }
            ControlKind::Slider => {
                let slider = Slider::new(Bind::given(at), 0.0..=1.0);
                // Fine key turns on a smooth control can land between the pointer's stops.
                let slider = if choices.is_some() { slider.step(step) } else { slider.pointer_model_step(step).shift_fine_arrows(true) };
                let out = slider
                    .label(control.name.clone())
                    .axis(Axis::Y)
                    .thumb(SliderThumb::Cap)
                    .value_text(percent)
                    .automation_key(key.clone())
                    .tooltip(hint.clone())
                    .show(ui);
                asked.runs = moved(&out.events);
                out.response
            }
            ControlKind::Button => {
                let was = at >= 0.5;
                let mut on = was;
                let out = ToggleButton::new(control.name.clone(), Bind::bound(&mut on))
                    .painted(if was { "On" } else { "Off" })
                    .automation_key(key.clone())
                    .tooltip(hint.clone())
                    .show(ui);
                if on != was && linked.is_some() {
                    asked.runs.push(("surface.move", json!({"control": n, "value": if on { 1.0 } else { 0.0 }})));
                }
                out.edit.response
            }
        };
        Text::new(control.name.clone()).show(ui);
        match &linked {
            Some(target) => Text::new(target.clone()).tone(Tone::Accent).show(ui),
            None => Text::new("Not linked").shade(Shade::Muted).show(ui),
        };
        let menu = format!("{key}.menu");
        let picked = Menu::context(control.name.clone(), &response)
            .automation_key(menu.clone())
            .show(ui, |ui, _| control_menu(ui, tweaked, &menu, n, control))
            .inner
            .flatten();
        match picked {
            Some(Pick::Run(command, params)) => asked.runs.push((command, params)),
            Some(Pick::Rename) => asked.rename = Some(n),
            None => {}
        }
    });
    asked
}

/// What a control's menu picked.
enum Pick {
    Run(&'static str, Value),
    Rename,
}

/// The rows of control `n`'s menu `menu`: link to the last tweaked parameter (named), unlink,
/// rename, the other kinds it can be made, and remove.
fn control_menu(ui: &mut Ui, tweaked: Option<&str>, menu: &str, n: usize, control: &SurfaceControl) -> Option<Pick> {
    let item =
        |ui: &mut Ui, key: &str, label: String, enabled: bool| MenuItem::new(label).enabled(enabled).automation_key(format!("{menu}.{key}")).show(ui).ran;
    let mut picked = None;
    let link = tweaked.map_or_else(|| "Link to last tweaked parameter".to_string(), |label| format!("Link to {label}"));
    if item(ui, "link", link, tweaked.is_some()) {
        picked = Some(Pick::Run("surface.link", json!({"control": n})));
    }
    if item(ui, "unlink", "Unlink".to_string(), control.target.is_some()) {
        picked = Some(Pick::Run("surface.unlink", json!({"control": n})));
    }
    let _ = Divider::horizontal().show(ui);
    if item(ui, "rename", "Rename…".to_string(), true) {
        picked = Some(Pick::Rename);
    }
    for (kind, made) in [("knob", ControlKind::Knob), ("slider", ControlKind::Slider), ("button", ControlKind::Button)] {
        let label = format!("Make it a {}", kind_name(made).to_lowercase());
        if item(ui, kind, label, control.kind != made) {
            picked = Some(Pick::Run("surface.set", json!({"control": n, "kind": kind})));
        }
    }
    let _ = Divider::horizontal().show(ui);
    if item(ui, "remove", "Remove".to_string(), true) {
        picked = Some(Pick::Run("surface.remove", json!({"control": n})));
    }
    picked
}

#[cfg(test)]
mod tests {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use loopcraft_project::{PluginKind, Target, drum};

    use super::*;
    use crate::rig::Rig;

    /// The app with the Control creator open.
    fn rig() -> Rig {
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.run("tools.controlCreator", json!({}));
        rig
    }

    fn secondary(rig: &mut Rig, key: &str) {
        let at = rig.rect(key).center();
        rig.click_at(at, json!({"button": "secondary"}));
    }

    /// Guards building a surface in the window: the row adds each kind; an unlinked control moves
    /// nothing and says nothing went wrong; the menu links a control to the last tweaked parameter,
    /// which a click in a slider's slot then moves, each click an undo step of its own; a button
    /// links to an effect's switch and switches it; the menu removes a control.
    #[test]
    fn controls_are_built_linked_and_moved_in_the_window() {
        let mut rig = rig();
        for key in ["surface.addKnob", "surface.addSlider", "surface.addButton"] {
            rig.click(key);
        }
        let kinds: Vec<_> = rig.app().session.project.surface.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [ControlKind::Knob, ControlKind::Slider, ControlKind::Button]);

        // Unlinked, a slider moves nothing and says nothing went wrong.
        rig.click("surface.1");
        assert!(rig.app().status.is_empty(), "{}", rig.app().status);

        // Its menu links it to the last tweaked parameter; a click in its slot moves that.
        rig.run("mixer.set", json!({"insert": 4, "volume": 0.2}));
        secondary(&mut rig, "surface.1");
        rig.click("surface.1.menu.link");
        assert_eq!(rig.app().session.project.surface[1].target, Some(Target::InsertVolume { insert: 4 }));
        let slot = rig.rect("surface.1");
        rig.click_at(slot.center_top() + vec2(0.0, 2.0), json!({}));
        let first = rig.app().session.project.mixer[4].volume;
        assert!(first > 1.0, "near the top of the slot: above unity");
        // Each click is an undo step of its own.
        rig.click_at(slot.center(), json!({}));
        assert!(rig.app().session.project.mixer[4].volume < first);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[4].volume, first, "undo goes back to the first click");

        // A button links to an effect's switch flicked in the mixer, and switches it.
        rig.run("mixer.select", json!({"insert": 1}));
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "reverb"}));
        rig.h.state_mut().plugin_windows.clear();
        rig.frames(3);
        rig.click("mixer.slot0.enabled");
        let fx = |rig: &Rig| rig.app().session.project.mixer[1].effects[0].enabled;
        assert!(!fx(&rig), "the mixer's switch put it off");
        secondary(&mut rig, "surface.2");
        rig.click("surface.2.menu.link");
        assert_eq!(rig.app().session.project.surface[2].target, Some(Target::EffectEnabled { insert: 1, slot: 0 }));
        rig.click("surface.2");
        assert!(fx(&rig));
        rig.click("surface.2");
        assert!(!fx(&rig));

        // Removed from its menu.
        secondary(&mut rig, "surface.0");
        rig.click("surface.0.menu.remove");
        assert_eq!(rig.app().session.project.surface.len(), 2);
    }

    #[test]
    fn smooth_surface_knobs_and_sliders_take_fine_shift_and_large_command_steps() {
        for kind in ["knob", "slider"] {
            let mut rig = rig();
            rig.run("channel.set", json!({"channel": 0, "volume": 0.5}));
            rig.run("surface.add", json!({"kind": kind, "target": {"type": "channel-volume", "channel": 1}}));
            rig.send("ui.focus", json!({"id": "surface.0"}));
            let volume = |rig: &Rig| rig.app().session.project.channels[0].volume;
            let start = volume(&rig);
            rig.key("ArrowUp");
            let plain = volume(&rig);
            rig.send("ui.key", json!({"key": "ArrowUp", "shift": true}));
            let fine = volume(&rig);
            rig.send("ui.key", json!({"key": "ArrowUp", "ctrl": true}));
            let large = volume(&rig);
            assert!(fine > plain && fine - plain < plain - start && large - fine > plain - start, "{kind}");
            assert_eq!(rig.focused().as_deref(), Some("surface.0"));
            rig.run("edit.undo", json!({}));
            assert_eq!(volume(&rig), fine, "one undo returns to the fine adjustment on the {kind}");
        }
    }

    /// Guards the keys on a parameter of choices going a choice a press (a knob up two from Kick, a
    /// slider down one from the fourth row's Snare), and each press on a smooth one being an undo
    /// step of its own.
    #[test]
    fn keys_step_a_knob_and_a_slider_through_choices_one_undo_step_a_press() {
        let mut rig = rig();
        let kind = |channel| json!({"type": "channel-param", "channel": channel, "param": drum::KIND});
        rig.run("surface.add", json!({"target": kind(1)}));
        rig.run("surface.add", json!({"kind": "slider", "target": kind(4)}));
        rig.run("surface.add", json!({"target": {"type": "channel-volume", "channel": 3}}));
        let press = |rig: &mut Rig, key: &str, name: &str, times: usize| {
            // The control takes the keyboard, as Tab brings it there.
            rig.send("ui.focus", json!({"id": key}));
            for _ in 0..times {
                rig.key(name);
            }
        };
        let choice = |rig: &Rig, at: usize| rig.app().session.project.channels[at].plugin.get(drum::KIND);

        let snare = choice(&rig, 3);
        press(&mut rig, "surface.0", "ArrowUp", 2);
        assert_eq!(choice(&rig, 0), 2.0);
        press(&mut rig, "surface.1", "ArrowDown", 1);
        assert_eq!(choice(&rig, 3), snare - 1.0);

        // On a parameter that goes smoothly, each press is an undo step of its own.
        let volume = |rig: &Rig| rig.app().session.project.channels[2].volume;
        let was = volume(&rig);
        press(&mut rig, "surface.2", "ArrowUp", 1);
        let first = volume(&rig);
        press(&mut rig, "surface.2", "ArrowUp", 1);
        assert!(volume(&rig) > first && first > was, "{was} {first} {}", volume(&rig));
        rig.run("edit.undo", json!({}));
        assert_eq!(volume(&rig), first, "undo goes back to the first press");
    }

    /// Guards the step assistive technology is told: a choice of the parameter, an effect's switch
    /// the whole travel, a smooth parameter a smaller step than either; and the step told is the one
    /// an Increment or a Decrement makes.
    #[test]
    fn assistive_technology_is_told_a_choice_is_the_step_and_takes_it() {
        use egui::accesskit::{Action, ActionRequest};

        let mut rig = rig();
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "reverb"}));
        let kind = json!({"type": "channel-param", "channel": 1, "param": drum::KIND});
        rig.run("surface.add", json!({"name": "Choice knob", "target": kind}));
        rig.run("surface.add", json!({"kind": "slider", "name": "Switch slider", "target": {"type": "effect-enabled", "insert": 1, "slot": 0}}));
        rig.run("surface.add", json!({"name": "Smooth knob", "target": {"type": "channel-volume", "channel": 3}}));
        rig.frames(4);
        let choices = steps(&rig.app().session, &rig.app().session.project.surface[0]).unwrap_or_default();
        assert!(choices > 1, "the drum's kind is a choice of {choices}");
        let step = |rig: &Rig, name: &str| rig.h.get_by_role_and_label(Role::Slider, name).accesskit_node().numeric_value_step().unwrap_or_default();

        let (choice, switch, smooth) = (step(&rig, "Choice knob"), step(&rig, "Switch slider"), step(&rig, "Smooth knob"));
        assert!(switch > choice && choice > smooth && smooth > 0.0, "switch {switch}, choice {choice}, smooth {smooth}");

        let act = |rig: &mut Rig, name: &str, action: Action| {
            let (target_node, target_tree) = rig.h.get_by_role_and_label(Role::Slider, name).accesskit_node().locate();
            rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_node, target_tree, data: None }));
            rig.frames(3);
        };
        act(&mut rig, "Choice knob", Action::Increment);
        assert_eq!(rig.app().session.project.channels[0].plugin.get(drum::KIND), 1.0);
        assert!(rig.app().session.project.mixer[1].effects[0].enabled);
        act(&mut rig, "Switch slider", Action::Decrement);
        assert!(!rig.app().session.project.mixer[1].effects[0].enabled);
    }

    /// Guards a slow drag over a parameter of choices: moves each far smaller than half a choice,
    /// the length of the knob's travel in all, take it the whole way round, as one undo step.
    #[test]
    fn a_slow_drag_steps_a_knob_through_a_parameter_of_choices() {
        let mut rig = rig();
        rig.run("surface.add", json!({"target": {"type": "channel-param", "channel": 1, "param": drum::KIND}}));
        let kind = |rig: &Rig| rig.app().session.project.channels[0].plugin.get(drum::KIND);
        assert_eq!(kind(&rig), 0.0);
        let steps_before = rig.app().session.history().0.len();
        let mut at = rig.rect("surface.0").center();
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        rig.h.event(egui::Event::PointerMoved(at));
        rig.h.event(button(at, true));
        rig.frames(1);
        for _ in 0..50 {
            at.y -= 3.0;
            rig.h.event(egui::Event::PointerMoved(at));
            rig.frames(1);
        }
        rig.h.event(button(at, false));
        rig.frames(2);
        assert_eq!(kind(&rig), PluginKind::DrumSynth.params()[drum::KIND].max, "the knob went the whole way round");
        assert_eq!(rig.app().session.history().0.len(), steps_before + 1, "the one drag");
    }
}
