//! The desk behind the windows, and the windows over it that are not panels: the workspace's own
//! settings (file settings, the plugin manager, the background options), the Settings page, the
//! remote control and touch controller, and the performance pads.
//!
//! Which window is open is the engine's to say (`view.workspace`, `view.settings`,
//! `view.remote_control`, `view.touch_controller`, `perform.on` in `engine.inspect`), and what they
//! show are preferences (see `loopcraft_engine::workspace`); nothing here keeps state of its own.

use std::borrow::Cow;

use craft::theme::{ColorTokens, Srgba};
use craft::ui::choice::{RadioGroup, Swatch};
use craft::ui::contract::{Bind, LabelScheme, LeastWidth, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::Row;
use craft::ui::primitives::FacePaint;
use craft::ui::runtime::env::Env;
use egui::{Align2, Color32, Rect, Ui, vec2};
use loopcraft_engine::workspace::{self as engine, Backdrop, Tone, Window};
use loopcraft_project::PluginKind;
use serde_json::json;

use crate::{LoopcraftApp, controllers, file_settings, perform, plugin_manage, settings, widgets};

/// The desk's grid.
const CELL: f32 = 32.0;
/// The grid of a style swatch: the desk's, at the swatch's scale.
const SWATCH_CELL: f32 = 8.0;
/// Where the remote control opens, from the workspace's top left corner.
const REMOTE_AT: egui::Vec2 = vec2(60.0, 60.0);
/// The remote control's first size, in controls.
const REMOTE_SIZE: egui::Vec2 = vec2(20.5, 10.0);
/// Where the performance pads open, from the workspace's top left corner.
const PERFORM_AT: egui::Vec2 = vec2(90.0, 70.0);

/// How far the accent tone and the mint tone are the desk moved towards the accent.
const ACCENT_TINT: f32 = 0.16;
const MINT_TINT: f32 = 0.14;
/// How far the shade's top is lifted towards light and its foot lowered towards dark.
const SHADE_TOP: f32 = 0.06;
const SHADE_FOOT: f32 = 0.14;
/// How far the grid's lines are the desk moved towards the lettering: lighter on a dark desk,
/// darker on a light one, and brighter with high contrast's lettering.
const GRID_INK: f32 = 0.09;

/// A token as egui's colour.
fn color(rgba: craft::theme::Rgba) -> Color32 {
    Color32::from(Srgba::from(rgba))
}

/// The well takes the canvas tone and Deep the darker inset in both light and dark themes.
/// Accent and Mint tint the desk towards the accent, Mint more faintly.
fn tone_color(colors: &ColorTokens, tone: Tone) -> Color32 {
    let desk = color(colors.surface.background);
    match tone {
        Tone::Desk => desk,
        Tone::Panel => color(colors.surface.panel),
        Tone::Well => color(colors.surface.canvas),
        Tone::Deep => color(colors.surface.sunken),
        Tone::Accent => desk.lerp_to_gamma(color(colors.accent.indicator), ACCENT_TINT),
        Tone::Mint => desk.lerp_to_gamma(color(colors.accent.indicator), MINT_TINT),
    }
}

/// Fills `rect` with `base` in a style: shade is a gradient from `base` lifted at the top to
/// `base` lowered at the foot; the grid's lines are `cell` apart, `base` towards the lettering.
fn paint(p: &egui::Painter, colors: &ColorTokens, rect: Rect, style: Backdrop, base: Color32, cell: f32, line: f32) {
    if style == Backdrop::Shade {
        let top = base.lerp_to_gamma(color(colors.bevel.light), SHADE_TOP);
        let foot = base.lerp_to_gamma(color(colors.bevel.dark), SHADE_FOOT);
        let mut mesh = egui::Mesh::default();
        for (at, color) in [(rect.left_top(), top), (rect.right_top(), top), (rect.right_bottom(), foot), (rect.left_bottom(), foot)] {
            mesh.colored_vertex(at, color);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        p.add(egui::Shape::mesh(mesh));
        return;
    }
    p.rect_filled(rect, 0.0, base);
    if style == Backdrop::Grid {
        let ink = base.lerp_to_gamma(color(colors.text.normal), GRID_INK);
        let (p, ink) = (p.with_clip_rect(rect), egui::Stroke::new(line, ink));
        for n in 1..=(rect.width() / cell) as usize {
            p.vline(rect.left() + n as f32 * cell, rect.y_range(), ink);
        }
        for n in 1..=(rect.height() / cell) as usize {
            p.hline(rect.x_range(), rect.top() + n as f32 * cell, ink);
        }
    }
}

/// The desk behind the docked and floating windows, as View ▸ Background has it.
pub fn desk(ui: &Ui, rect: Rect) {
    let (style, tone) = engine::backdrop();
    let env = Env::of(ui);
    let colors = &env.tokens.color;
    paint(ui.painter(), colors, rect, style, tone_color(colors, tone), CELL, env.tokens.stroke.thin);
}

/// A plugin's name as the pickers, the browser and the menus show it: a favourite carries a star.
pub fn kind_label(kind: PluginKind) -> Cow<'static, str> {
    if engine::is_favorite(kind) { format!("★ {}", kind.label()).into() } else { kind.label().into() }
}

/// The windows over the workspace (beside the browser's docked column, `Desk::home`) that the
/// view has open: the workspace's own settings window, Settings, the remote control, the touch
/// controller and the performance pads. Each opens at production's first place (the middle of the
/// workspace unless said) and closing one writes its open state back.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    // Production's workspace: beside the browser's docked column, under the desk bar.
    let room = app.desk.home().unwrap_or_else(|| ui.max_rect());
    let middle = room.center();
    if let Some(window) = app.session.view.workspace {
        let (key, title) = match window {
            Window::Files => ("workspace.files", "File settings"),
            Window::Plugins => ("workspace.plugins", "Manage plugins"),
            Window::Background => ("workspace.background", "Background"),
        };
        let mut open = true;
        let window_shown = widgets::tool_window(key, title, &mut open).first_place(middle, Align2::CENTER_CENTER);
        let window_shown = if window == Window::Plugins { window_shown.least_width(LeastWidth::TableDialog) } else { window_shown };
        let shown = window_shown.show(ui, |ui, _| {
            let body = if window == Window::Plugins { widgets::fine().fill_width() } else { widgets::fine() };
            body.show(ui, |ui, _| match window {
                Window::Files => file_settings::body(app, ui),
                Window::Plugins => plugin_manage::body(app, ui),
                Window::Background => background(app, ui),
            })
        });
        open &= !app.escaped(ui.ctx(), shown.output.response.id);
        // A body that switched to another window leaves the switch standing.
        if !open && app.session.view.workspace == Some(window) {
            app.session.view.workspace = None;
        }
    }

    settings::show(app, ui, middle);

    if app.session.view.remote_control {
        let mut open = true;
        let window = widgets::tool_window("remote", "Remote control", &mut open).first_place(room.min + REMOTE_AT, Align2::LEFT_TOP);
        let window = if app.session.controllers.detected().is_some() { window.initial_focus(craft::ui::runtime::focus::Initial::Keep) } else { window };
        let shown = widgets::opening(window, ui, REMOTE_SIZE).show(ui, |ui, _| widgets::inset().fill().show(ui, |ui, _| controllers::body_remote(app, ui)));
        open &= !app.escaped(ui.ctx(), shown.output.response.id);
        if !open {
            app.exec("view.remoteControl", json!({"open":false}));
        }
    }

    if app.session.view.touch_controller {
        let mut open = true;
        // Open across the lower half of the workspace, centred at the playing surface's measured width.
        let window = widgets::tool_window("touch", "Touch controller", &mut open).first_place(middle, Align2::CENTER_TOP);
        let shown = window.show(ui, |ui, _| controllers::body_touch(app, ui));
        open &= !app.escaped(ui.ctx(), shown.output.response.id);
        if !open {
            app.session.view.touch_controller = false;
        }
    }

    if app.session.perform.on {
        let mut open = true;
        let window = widgets::tool_window("perform", "Performance", &mut open).first_place(room.min + PERFORM_AT, Align2::LEFT_TOP);
        let shown = window.show(ui, |ui, _| widgets::fine().show(ui, |ui, _| perform::body(app, ui)));
        open &= !app.escaped(ui.ctx(), shown.output.response.id);
        // Performance mode is the session's: closing its window turns it off, as the menu does.
        if !open {
            app.exec("perform.toggle", json!({"on": false}));
        }
    }
}

/// `color` as the framework's colour values have it.
fn srgba(color: Color32) -> Srgba {
    let [r, g, b, _] = color.to_array();
    Srgba::rgb(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0)
}

/// View ▸ Background: how the desk is painted, and in which of the theme's tones. Each choice is
/// a swatch of a radio group, so the one in use wears the group's selection; a pick runs
/// `view.background`.
fn background(app: &mut LoopcraftApp, ui: &mut Ui) {
    let (style, tone) = engine::backdrop();
    let env = Env::of(ui);
    let colors = env.tokens.color;
    let line = env.tokens.stroke.thin;
    let base = tone_color(&colors, tone);
    let mut picked_style = None;
    let mut picked_tone = None;
    // Production's settings rows: the caption in a column at the start, the choices sharing the
    // rest of the row in equal cells, in a window a dialog's width (production's was a fixed 340).
    let group = FieldGroup::new("Background").labels(LabelScheme::Inspector).sizing(Sizing::RoleWidth(LeastWidth::Dialog));
    let _ = group.show(ui, |ui, _| {
        let _ = Field::new("Style").show(ui, |ui, _| {
            let group = RadioGroup::new("Style", Bind::given(style)).show(ui, |ui, _| {
                let _ = Row::new().show(ui, |ui, _| {
                    for option in Backdrop::ALL {
                        // What the face paints is the style over the tone's colour: the key names both.
                        let key = (option as u64) << 32 | u64::from(u32::from_be_bytes(base.to_array()));
                        let face = FacePaint::new(key, move |cx, rect| paint(&cx.painter, &colors, rect, option, base, SWATCH_CELL, line));
                        let _ = Swatch::new(option.id(), srgba(base))
                            .face(face)
                            .caption(option.id().to_uppercase())
                            .sizing(Sizing::FillWidth)
                            .tooltip("How the desk behind the windows is painted")
                            .automation_key(format!("background.style.{}", option.id()))
                            .member(option)
                            .show(ui);
                    }
                });
            });
            picked_style = group.output.events.committed().copied();
        });
        let _ = Field::new("Tone").show(ui, |ui, _| {
            let group = RadioGroup::new("Tone", Bind::given(tone)).show(ui, |ui, _| {
                let _ = Row::new().show(ui, |ui, _| {
                    for option in Tone::ALL {
                        let id = option.id();
                        let _ = Swatch::new(id, srgba(tone_color(&colors, option)))
                            .sizing(Sizing::FillWidth)
                            .tooltip(format!("The desk's colour: {id}, as the theme has it"))
                            .automation_key(format!("background.tone.{id}"))
                            .member(option)
                            .show(ui);
                    }
                });
            });
            picked_tone = group.output.events.committed().copied();
        });
    });
    if let Some(option) = picked_style.filter(|option| *option != style) {
        app.exec("view.background", json!({"style": option.id()}));
    }
    if let Some(option) = picked_tone.filter(|option| *option != tone) {
        app.exec("view.background", json!({"tone": option.id()}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::Rig;
    use loopcraft_engine::Session;

    #[test]
    fn deep_is_darker_than_well_in_each_desk_theme() {
        use craft::theme::{Appearance, Contrast, Mode, Size, TextSize, relative_luminance};

        for theme in loopcraft_engine::Theme::ALL {
            let (def, dark) = crate::theme::def(theme).unwrap();
            let mode = if dark { Mode::Dark } else { Mode::Light };
            for contrast in [Contrast::Standard, Contrast::High] {
                let appearance = Appearance { mode, contrast, size: Size::Compact, text_size: TextSize::Small, reduced_motion: false };
                let colors = craft::theme::resolve(def, appearance, None).tokens.color;
                let brightness = |tone| relative_luminance(tone_color(&colors, tone).into());
                assert!(brightness(Tone::Deep) < brightness(Tone::Well), "{theme:?} {contrast:?}");
            }
        }
    }

    /// Only looks: the preferences are one per process, and the settings tests change them.
    #[test]
    fn the_windows_show_their_controls_and_grouped_clips_follow_one_another() {
        let mut session = Session::default();
        session.view.browser = false;
        for start in [0, 384, 768] {
            session.execute("playlist.addClip", &json!({"start": start})).unwrap();
        }
        session.execute("playlist.group", &json!({"clips": [0, 2]})).unwrap();
        let mut rig = Rig::with(session, 0.25);
        rig.run("view.background", json!({"open": true}));
        for id in ["background.style.grid", "background.tone.mint", "background.tone.desk"] {
            assert!(rig.has(id), "{id} in {:?}", rig.keys("background."));
        }

        // A click on one clip of a group selects the group.
        rig.run("view.background", json!({"open": false}));
        rig.h.state_mut().session.view.arrange.tool = crate::playlist::Tool::Select;
        rig.frames(2);
        rig.click("playlist.clip.0");
        assert_eq!(rig.app().playlist.selected, [0, 2]);
    }
}
