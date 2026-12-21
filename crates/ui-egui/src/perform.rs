//! The performance window (Tools ▸ Performance mode, `perform.toggle`): the playlist as pads to
//! launch, open while performance mode is on (closing it leaves performance mode). A row per
//! playlist track that holds clips, a column per place the clips start; each pad is a clip in its
//! pattern's or channel's colour, with a ring that goes round as it plays and an outline that
//! blinks while it waits for its line. Above the columns are the scenes, left of the rows each
//! track's stop key, and on top Stop all, the launch quantisation, Record (the performance written
//! into the playlist) and the MIDI channel whose notes launch the pads.
//!
//! A pad launches while it is pressed and is let go as it is released (which stops a gate clip);
//! a right-click picks its launch mode. To the keyboard the pads are one Tab stop: the arrows go
//! from pad to pad and Enter or Space launch. Ids: `perform.<track>.slot<n>` (a pad, by playlist
//! track and column), `perform.<track>.stop`, `perform.scene<n>`, `perform.stopAll`,
//! `perform.quantize`, `perform.record`, `perform.midi`.

use std::sync::Arc;

use egui::{Align2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use loopcraft_engine::perform::{Grid, LaunchMode, Quantize};
use loopcraft_project::Project;
use serde_json::{Value, json};

use crate::theme::{self as t, font};
use crate::widgets::{self, Icon};
use crate::{LoopcraftApp, focus, midi, pickers, playlist};

const PAD: egui::Vec2 = vec2(96.0, 44.0);
const GAP: f32 = 4.0;
/// The track names left of the pads, the bar of controls on top, the scene keys under it.
const HEAD: f32 = 136.0;
const BAR: f32 = 26.0;
const SCENE: f32 = 24.0;
/// What a well puts around what it holds ([`pickers::well`]).
const WELL: f32 = 40.0;

pub(crate) fn show(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    if !app.session.perform.on {
        return;
    }
    let project = app.session.project.clone();
    let grid = widgets::cached(ctx, "perform.grid", app.session.revision, || Arc::new(Grid::of(&project)));
    let size = vec2(HEAD + grid.columns.len().max(4) as f32 * (PAD.x + GAP), BAR + SCENE + 2.0 * GAP + grid.tracks.len().max(1) as f32 * (PAD.y + GAP));
    let mut asked = Vec::new();
    let open = widgets::window(app, ctx, egui::Id::unique("perform"), "Performance", workspace.min + vec2(90.0, 70.0), workspace, frame, |app, ui| {
        let area = pickers::well(ui, size + egui::Vec2::splat(WELL));
        asked = body(app, ui, area, &project, &grid);
    });
    if !open {
        asked.push(("perform.toggle", json!({"on": false})));
    }
    for (command, params) in asked {
        app.exec(command, params);
    }
}

/// A note from a MIDI input on the pads' channel launches the pad it lands on ([`Grid::pad`]) and
/// lets go of it. Whether the note was the pads': a keyboard plays the others.
pub(crate) fn midi(app: &mut LoopcraftApp, note: midi::MidiNote) -> bool {
    let perform = &app.session.perform;
    if !perform.on || perform.midi != Some(note.channel) {
        return false;
    }
    if let Some((track, slot)) = Grid::of(&app.session.project).pad(note.key) {
        app.exec("perform.launch", json!({"track": track, "slot": slot, "release": note.vel == 0}));
    }
    true
}

/// A key with a glyph and a caption beside it. Whether it was clicked.
fn key(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, glyph: Icon, caption: &str, hint: &str) -> bool {
    let resp = widgets::hit(app, ui, id, rect, Sense::click(), hint);
    let p = ui.painter();
    widgets::button_face(p, rect, &resp, t::BUTTON(), false);
    let mark = Rect::from_center_size(pos2(rect.left() + rect.height() / 2.0, rect.center().y), egui::Vec2::splat(10.0));
    widgets::icon(p, glyph, mark, t::TEXT());
    widgets::label(p, Rect::from_min_max(pos2(mark.right() + 5.0, rect.top()), rect.max), caption, 11.5, t::TEXT());
    resp.clicked()
}

/// A ring round `center` filled `along` of the way, clockwise from the top.
fn ring(p: &egui::Painter, center: egui::Pos2, radius: f32, along: f32, color: egui::Color32) {
    p.circle_stroke(center, radius, Stroke::new(2.0, color.gamma_multiply(0.25)));
    let turn = |i: usize| -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * along.clamp(0.0, 1.0) * i as f32 / 24.0;
    p.add(Shape::line((0..=24).map(|i| center + vec2(turn(i).cos(), turn(i).sin()) * radius).collect(), Stroke::new(2.5, color)));
}

fn body(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect, project: &Project, grid: &Grid) -> Vec<(&'static str, Value)> {
    let (p, perform, mut asked) = (ui.painter().clone(), app.session.perform.clone(), Vec::new());
    let (lanes, tick, now) = (app.heard.lanes.clone(), app.heard.tick, app.now);

    // The bar on top.
    let mut x = area.left();
    let mut next = |width: f32| {
        x += width + 8.0;
        Rect::from_min_size(pos2(x - width - 8.0, area.top()), vec2(width, BAR))
    };
    if widgets::text_button(app, ui, "perform.stopAll", next(84.0), "Stop all", false, "Stop all: every track stops at the next line of the quantisation") {
        asked.push(("perform.stop", json!({})));
    }
    let names: Vec<&str> = Quantize::ALL.iter().map(|q| q.label()).collect();
    let current = Quantize::ALL.iter().position(|q| *q == perform.quantize);
    let shown = format!("Launch: {}", perform.quantize.label());
    let hint = "Launch quantisation: the line a launch, a stop or a scene waits for";
    if let Some(value) = widgets::dropdown(app, ui, "perform.quantize", next(118.0), &shown, &names, current, hint).and_then(|n| Quantize::ALL.get(n)) {
        asked.push(("perform.quantize", json!({"value": value})));
    }
    let recording = perform.take.is_some();
    let hint = "Record the performance: what is launched is written into the playlist where it plays, one undo step when recording stops";
    if widgets::text_button(app, ui, "perform.record", next(96.0), if recording { "Recording" } else { "Record" }, recording, hint) {
        asked.push(("perform.record", json!({"on": !recording})));
    }
    let channels: Vec<String> = std::iter::once("MIDI pads: off".to_string()).chain((1..=16).map(|c| format!("MIDI pads: ch {c}"))).collect();
    let names: Vec<&str> = channels.iter().map(String::as_str).collect();
    let at = perform.midi.map_or(0, |c| usize::from(c) + 1);
    let hint = "The MIDI channel whose notes launch the pads: from C3 (note 36) on, eight to a track";
    if let Some(channel) = widgets::dropdown(app, ui, "perform.midi", next(126.0), names.get(at).copied().unwrap_or_default(), &names, Some(at), hint) {
        asked.push(("perform.midi", json!({"channel": channel})));
    }

    let top = area.top() + BAR + GAP;
    let column_x = |column: usize| area.left() + HEAD + column as f32 * (PAD.x + GAP);
    let row_y = |row: usize| top + SCENE + GAP + row as f32 * (PAD.y + GAP);
    if grid.tracks.is_empty() {
        let room = Rect::from_min_max(pos2(area.left(), top), area.max);
        p.text(room.center(), Align2::CENTER_CENTER, "The playlist has no clips to launch yet", font(12.0), t::TEXT_DIM());
        return asked;
    }
    // The scenes: a column launches together.
    let bars = project.bars();
    for (column, &start) in grid.columns.iter().enumerate() {
        let rect = Rect::from_min_size(pos2(column_x(column), top), vec2(PAD.x, SCENE));
        let bar = bars.locate(start).0 + 1;
        let hint = format!("Scene {}: launch the clips that start at bar {bar}, on every track, together", column + 1);
        if key(app, ui, &format!("perform.scene{column}"), rect, Icon::Play, &format!("Bar {bar}"), &hint) {
            asked.push(("perform.scene", json!({"slot": column})));
        }
    }

    let pads = egui::Id::unique("perform.pads");
    let keyed = ui.input(|i| i.key_down(egui::Key::Enter) || i.key_down(egui::Key::Space));
    let blink = (now * 3.0).fract() < 0.5;
    // The pad held down this frame, by the pointer or the keyboard.
    let mut struck = None;
    for (row, &track) in grid.tracks.iter().enumerate() {
        let lane = lanes.get(track).copied().unwrap_or_default();
        let named = project.tracks.get(track).map(|t| t.name.clone()).filter(|name| !name.is_empty());
        let name = named.unwrap_or_else(|| format!("Track {}", track + 1));
        let head = Rect::from_min_size(pos2(area.left(), row_y(row)), vec2(HEAD - 2.0 * GAP, PAD.y));
        let stop = Rect::from_min_size(head.min + vec2(0.0, (PAD.y - 24.0) / 2.0), vec2(24.0, 24.0));
        let resp = widgets::hit(app, ui, &format!("perform.{track}.stop"), stop, Sense::click(), &format!("Stop {name} at the next line"));
        widgets::button_face(&p, stop, &resp, t::BUTTON(), false);
        widgets::icon(&p, Icon::Stop, stop.shrink(5.0), t::TEXT());
        if resp.clicked() {
            asked.push(("perform.stop", json!({"track": track})));
        }
        let lit = Rect::from_center_size(pos2(stop.right() + 12.0, head.center().y), egui::Vec2::splat(10.0));
        widgets::light(&p, lit.center(), 4.0, t::LED(), lane.playing.is_some());
        widgets::label(&p, Rect::from_min_max(pos2(lit.right() + 6.0, head.top()), head.max), &name, 12.0, t::TEXT());

        for column in 0..grid.columns.len() {
            let face = Rect::from_min_size(pos2(column_x(column), row_y(row)), PAD);
            let Some((clip, c)) = grid.cell(row, column).and_then(|clip| Some((clip, project.clips.get(clip)?))) else {
                widgets::sunken(&p, face, 3.0, t::INSET_DARK());
                continue;
            };
            let (clip_name, rgb) = playlist::clip_name(project, &c.source);
            let mode = perform.mode(clip);
            let id = format!("perform.{track}.slot{column}");
            let hint = format!("{clip_name}: press to launch it at the next line, let go to stop it if it is a gate clip; right-click for its launch mode");
            let resp = widgets::hit(app, ui, &id, face, Sense::click(), &hint);
            app.focus.cell(ui, resp.id, focus::Cell::at(pads, column, row).stop(pads));
            let pointed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
            // From the keyboard (or assistive technology) it is held as long as the key is.
            let pressed = !pointed && (resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary) || resp.has_focus() && keyed);
            if pointed || pressed {
                struck = Some(clip);
            }
            if pressed {
                ui.ctx().request_repaint();
            }
            let playing = lane.playing.filter(|play| play.clip == clip);
            let waiting = lane.queued.filter(|queued| queued.clip == Some(clip) || queued.clip.is_none() && playing.is_some());
            let muted = !project.track_audible(track);
            let fill = if muted { widgets::mix(t::rgb_of(rgb), t::INSET(), 0.6) } else { t::rgb_of(rgb) };
            widgets::button_face(&p, face, &resp, fill, false);
            let ink = widgets::ink(fill);
            let words = p.with_clip_rect(face.shrink(3.0).with_max_x(face.right() - 30.0));
            words.text(face.left_top() + vec2(7.0, 6.0), Align2::LEFT_TOP, &clip_name, t::font(12.0), ink);
            words.text(face.left_bottom() + vec2(7.0, -6.0), Align2::LEFT_BOTTOM, mode.label(), font(10.0), ink.gamma_multiply(0.75));
            let center = pos2(face.right() - 17.0, face.center().y);
            if let Some(play) = playing {
                let len = f64::from(c.len.max(1));
                let along = (tick - play.origin) / len;
                ring(&p, center, 9.0, if mode.loops() { along.rem_euclid(1.0) } else { along } as f32, t::LED());
                p.rect_stroke(face.expand(1.5), 4.0, Stroke::new(2.0, t::LED()), StrokeKind::Outside);
            } else {
                p.circle_stroke(center, 9.0, Stroke::new(1.5, ink.gamma_multiply(0.3)));
            }
            if waiting.is_some() {
                ui.ctx().request_repaint();
                if blink {
                    p.rect_stroke(face.expand(1.5), 4.0, Stroke::new(2.0, t::ACCENT()), StrokeKind::Outside);
                }
            }
            let state = match (playing.is_some(), waiting.is_some()) {
                (true, true) => "playing, stopping at the next line",
                (true, false) => "playing",
                (false, true) => "queued",
                (false, false) => "stopped",
            };
            widgets::access(app, ui, resp.id, |node| {
                node.set_label(format!("{name}, {clip_name} clip {}, {state}", column + 1));
                node.set_value(state);
            });
            resp.context_menu(|ui| {
                let menu = format!("{id}.menu");
                for choice in LaunchMode::ALL {
                    let button = widgets::MenuRow::new(choice.label()).mark(widgets::Mark::Radio(choice == mode));
                    if widgets::menu_entry(app, ui, &menu, &widgets::menu_id(choice.label()), choice.label(), button, true) {
                        asked.push(("perform.mode", json!({"clip": clip, "mode": choice})));
                    }
                }
            });
        }
    }
    // The pad held down is a held key: launched once as it goes down, let go as it comes up.
    let held = egui::Id::unique("perform.held");
    let was = ui.data(|d| d.get_temp::<usize>(held));
    if was != struck {
        if let Some(clip) = was {
            asked.push(("perform.launch", json!({"clip": clip, "release": true})));
        }
        if let Some(clip) = struck {
            asked.push(("perform.launch", json!({"clip": clip})));
        }
        ui.data_mut(|d| {
            d.remove::<usize>(held);
            if let Some(clip) = struck {
                d.insert_temp(held, clip);
            }
        });
    }
    asked
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;
    use loopcraft_project::PPQ;

    use super::*;
    use crate::rig::Rig;

    const BAR: u32 = 4 * PPQ;

    /// The app performing a song of two patterns: A and B on track 0, A on track 2.
    fn rig() -> Rig {
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.execute("pattern.add", &json!({})).unwrap();
        for pattern in 0..2 {
            session.execute("channel.step", &json!({"channel": 0, "pattern": pattern, "step": 0, "on": true})).unwrap();
        }
        for (track, start, pattern) in [(0, 0, 0), (0, BAR, 1), (2, 0, 0)] {
            session.execute("playlist.addClip", &json!({"track": track, "start": start, "len": BAR, "pattern": pattern})).unwrap();
        }
        session.execute("tools.performanceMode", &json!({})).unwrap();
        Rig::with(session, 1.0 / 60.0)
    }

    /// The clip each lane waits for and plays.
    fn lane(rig: &Rig, track: usize) -> (Option<usize>, Option<usize>) {
        rig.app().session.with_renderer(|r| r.lanes().get(track).map_or((None, None), |l| (l.queued.and_then(|q| q.clip), l.playing.map(|p| p.clip))))
    }

    /// What the pad `id` tells assistive technology of its state.
    fn told(rig: &mut Rig, id: &str) -> String {
        let widgets = rig.send("ui.widgets", json!({"prefix": id}));
        widgets.as_array().unwrap().iter().find(|w| w["id"] == id).unwrap()["value"].as_str().unwrap_or_default().to_string()
    }

    #[test]
    fn pads_scenes_and_stops_launch_from_the_window() {
        let mut rig = rig();
        // The pads by track and column, the scenes, a stop key per track.
        for id in
            ["perform.0.slot0", "perform.0.slot1", "perform.2.slot0", "perform.scene0", "perform.scene1", "perform.0.stop", "perform.2.stop", "perform.stopAll"]
        {
            assert!(rig.has(id), "{id}");
        }
        assert!(!rig.has("perform.2.slot1") && !rig.has("perform.1.slot0"), "an empty place is no pad, a track without clips no row");
        assert_eq!(told(&mut rig, "perform.0.slot1"), "stopped");
        // A pad pressed launches its clip and starts the transport.
        rig.click("perform.0.slot1");
        assert!(rig.app().session.with_renderer(|r| r.playing));
        assert!(matches!(lane(&rig, 0), (Some(1), _) | (_, Some(1))));
        assert!(["queued", "playing"].contains(&told(&mut rig, "perform.0.slot1").as_str()));
        // A scene launches column 0 on both tracks together.
        rig.click("perform.scene0");
        assert_eq!((lane(&rig, 0).0, lane(&rig, 2).0), (Some(0), Some(2)));
        // The quantisation, a launch mode, stop all and recording, from the window.
        rig.click("perform.quantize");
        rig.click("perform.quantize.4");
        assert_eq!(rig.app().session.perform.quantize, Quantize::Bars4);
        let pad = rig.rect("perform.2.slot0").center();
        rig.pick(pad, "perform.2.slot0.menu", "gate");
        assert_eq!(rig.app().session.perform.mode(2), LaunchMode::Gate);
        rig.click("perform.2.stop");
        assert_eq!(lane(&rig, 2), (None, None), "a stop calls off the launch the track waited for");
        rig.click("perform.record");
        assert!(rig.app().session.perform.take.is_some());
        rig.click("perform.record");
        assert!(rig.app().session.perform.take.is_none());
        rig.click("perform.stopAll");
        // Closing the window (Escape, while it is in front) leaves performance mode.
        rig.key("Escape");
        assert!(!rig.app().session.perform.on && !rig.has("perform.0.slot0"));
    }

    #[test]
    fn the_pads_are_one_tab_stop_walked_by_the_arrows_and_launched_by_enter() {
        let mut rig = rig();
        let ids = ["perform.0.slot0", "perform.0.slot1", "perform.2.slot0"];
        let on = |rig: &Rig| ids.into_iter().find(|id| rig.h.ctx.memory(|m| m.focused()) == Some(egui::Id::unique(*id)));
        rig.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("perform.0.slot0")));
        rig.frames(3);
        for (key, pad) in [("ArrowRight", "perform.0.slot1"), ("ArrowDown", "perform.2.slot0"), ("ArrowUp", "perform.0.slot0")] {
            rig.key(key);
            assert_eq!(on(&rig), Some(pad), "{key}");
        }
        rig.key("Enter");
        assert!(matches!(lane(&rig, 0), (Some(0), _) | (_, Some(0))), "Enter launched the pad");
        rig.key("Tab");
        assert_eq!(on(&rig), None, "Tab leaves the pads in one press");
    }

    #[test]
    fn a_midi_note_on_the_pads_channel_launches_a_pad() {
        let mut rig = rig();
        rig.run("perform.midi", json!({"channel": 10}));
        let app = rig.h.state_mut();
        let note = |channel, key, vel| midi::MidiNote { channel, key, vel };
        assert!(midi(app, note(9, 44, 100)), "the second row of eight is the second track that has clips");
        assert!(app.session.with_renderer(|r| r.lanes()[2].queued.is_some_and(|q| q.clip == Some(2))));
        assert!(!midi(app, note(0, 44, 100)), "another channel plays as a keyboard does");
        assert!(midi(app, note(9, 100, 100)), "a note of the pads' channel that lands on no pad is still theirs");
    }
}
