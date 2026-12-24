//! Playlist editing through real keyboard and pointer input.
use super::*;
use egui::{Modifiers, PointerButton, pos2, vec2};
use loopcraft_engine::Session;
use loopcraft_project::Section;
const CLIP_TITLE: f32 = 15.;
#[test]
fn an_effect_dropped_on_a_linked_track_header_joins_its_mixer_track() {
    let dir = crate::rig::sandbox("playlist-head-effect");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("linked.loopproj");
    let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
    // The plugins tab, with the effects in sight.
    rig.h.state_mut().browser.tab = crate::browser::model::Tab::Plugins;
    rig.h.state_mut().browser.closed.extend(["generators", "presets"]);
    rig.run("playlist.track", json!({"track": 0, "insert": 3}));
    rig.run("mixer.select", json!({"insert": 1}));
    let kinds = |rig: &crate::rig::Rig| {
        let project = &rig.app().session.project;
        let effects = project.mixer.iter().map(|m| m.effects.iter().map(|fx| fx.plugin.kind).collect::<Vec<_>>()).collect::<Vec<_>>();
        (project.channels.len(), project.clips.len(), effects)
    };
    let before = kinds(&rig);
    let drop_on = |rig: &mut crate::rig::Rig, to: Value| {
        rig.send("ui.drag", json!({"from": "browser.plugin.reverb", "to": to}));
        assert!(craft::ui::runtime::drag::active::<DragPayload>(&rig.h.ctx).is_none());
    };

    // An unlinked header and the grid leave the project as it was.
    drop_on(&mut rig, json!("playlist.track1.name"));
    let on_grid = pos2(rig.rect("playlist.grid").left() + 40.0, rig.rect("playlist.track0.name").center().y);
    drop_on(&mut rig, json!([on_grid.x, on_grid.y]));
    assert_eq!(kinds(&rig), before);

    // The linked header: one Reverb on insert 3, no channel, no clip, one undo step.
    let steps = rig.app().session.history().0.len();
    drop_on(&mut rig, json!("playlist.track0.name"));
    assert_eq!(rig.app().session.history().0.len(), steps + 1);
    let (channels, clips, effects) = kinds(&rig);
    assert_eq!((channels, clips, effects[3].as_slice()), (before.0, before.1, [loopcraft_project::PluginKind::Reverb].as_slice()));
    assert!(effects.iter().enumerate().all(|(i, fx)| i == 3 || *fx == before.2[i]), "{effects:?}");
    rig.run("edit.undo", json!({}));
    assert_eq!(kinds(&rig), before);
    rig.run("edit.redo", json!({}));
    rig.run("file.save", json!({"path": path}));
    rig.run("edit.undo", json!({}));
    rig.run("file.open", json!({"path": path}));
    assert_eq!(kinds(&rig).2[3], [loopcraft_project::PluginKind::Reverb]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A clip longer than the visible timeline keeps its title arrow clear of the vertical track scrollbar.
#[test]
fn a_long_clips_menu_arrow_stays_clear_of_the_track_scrollbar() {
    let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
    let bar = rig.app().session.project.bar_ticks();
    rig.run("playlist.addClip", json!({"track": 0, "start": 0, "len": 64 * bar}));
    let body = rig.rect("playlist.clip.0");
    let arrow = rig.rect("playlist.clip.0.menu");
    assert!(body.right() < rig.rect("playlist.tracks").right(), "the scrolling tracks keep room for their bar");
    assert!(arrow.right() < body.right() && arrow.expand(0.5).width() >= arrow.height(), "{arrow:?} is cut off at {body:?}");
    let scroll = rig.app().playlist.track_scroll.y;
    rig.click_at(arrow.center(), json!({}));
    assert!(rig.app().playlist.clip_menu.is_some());
    assert_eq!(rig.app().playlist.track_scroll.y, scroll);
}

/// The scroll thumb owns the full drag, even if the pointer strays over long clips.
#[test]
fn dragging_from_the_track_scrollbar_into_the_grid_never_edits_clips() {
    for tool in ["delete", "slice", "mute"] {
        let mut session = Session::default();
        let len = 64 * session.project.bar_ticks();
        for track in 0..session.project.tracks.len() {
            session.execute("playlist.addClip", &json!({"track": track, "start": 0, "len": len})).unwrap();
        }
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        rig.click(&format!("playlist.tool.{tool}"));
        let tracks = rig.rect("playlist.tracks");
        let from = pos2(tracks.right() - 1.0, tracks.top() + tracks.height() * 0.25);
        let to = pos2(rig.rect("playlist.clip.0").center().x, tracks.top() + tracks.height() * 0.75);
        let before = rig.app().session.project.clips.clone();
        let history = rig.app().session.history();
        let scroll = rig.app().playlist.track_scroll.y;
        rig.drag(from, to);
        assert!(rig.app().playlist.track_scroll.y > scroll, "{tool} should leave the thumb free to scroll");
        assert_eq!(rig.app().session.project.clips, before, "the thumb drag leaked into {tool}");
        assert_eq!(rig.app().session.history(), history, "scrolling recorded an edit with {tool}");
    }
}

/// Leave only the first 27 points of a long clip beside the track scrollbar, as in the narrow web layout.
#[test]
fn a_partly_visible_clip_keeps_its_menu_between_the_start_and_the_scrollbar() {
    let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
    let bar = rig.app().session.project.bar_ticks();
    rig.run("playlist.addClip", json!({"track": 0, "start": 0, "len": 64 * bar}));
    let lane = rig.rect("playlist.clip.0");
    let ppt = rig.app().playlist.px_per_tick();
    let start = ((lane.width() - 27.0) / ppt).round() as u32;
    rig.run("playlist.addClip", json!({"track": 1, "start": start, "len": 4 * bar}));
    let body = rig.rect("playlist.clip.1");
    let arrow = rig.rect("playlist.clip.1.menu");
    assert!(body.left() < arrow.left() && arrow.right() < lane.right() && body.contains_rect(arrow), "{body:?} {arrow:?}");
    assert_eq!(arrow.size(), rig.rect("playlist.clip.0.menu").size(), "the target is whole");
    let scroll = rig.app().playlist.track_scroll.y;
    let clips = rig.app().session.project.clips.clone();
    rig.click_at(arrow.center(), json!({}));
    assert_eq!(rig.app().playlist.clip_menu.as_ref().map(|menu| menu.clip), Some(1));
    assert_eq!(rig.app().session.project.clips, clips);
    assert_eq!(rig.app().playlist.track_scroll.y, scroll);
}

#[test]
fn the_clip_menu_selects_stacked_and_overlapping_clips() {
    let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
    for (track, start) in [(0, 0), (0, 0), (1, 0), (1, 192), (2, 0), (2, 384), (1, 576)] {
        rig.run("playlist.addClip", json!({"track": track, "start": start, "len": 384}));
    }
    rig.run("playlist.muteClips", json!({"clips": [0], "muted": true}));
    rig.run("playlist.group", json!({"clips": [0, 1]}));
    assert!(loopcraft_engine::workspace::groups_on());
    // (The last clip only touches the end of the overlap.)
    for (item, selected) in [("selectStacked", [1].as_slice()), ("selectOverlapping", &[1, 3])] {
        rig.click("playlist.clip.4.menu");
        rig.click(&format!("playlist.menu.{item}"));
        assert_eq!(rig.app().playlist.selected, selected, "{item}");
    }
    let lower = rig.app().session.project.clips[0].clone();
    rig.run("options.groups", json!({"on": false}));
    rig.send("ui.move", json!({"id": "playlist.clip.4"}));
    rig.key("Delete");
    rig.run("options.groups", json!({"on": true}));
    let clips = &rig.app().session.project.clips;
    assert_eq!(clips.len(), 5);
    assert_eq!(clips[0], lower);
}

#[test]
fn shift_v_drag_drops_a_copy_with_its_own_pattern() {
    let mut session = Session::default();
    session.view.browser = false;
    for (command, params) in [
        ("channel.step", json!({"channel": 0, "step": 4})),
        ("playlist.addClip", json!({"start": 0, "track": 0})),
        ("playlist.addClip", json!({"start": 384, "track": 1})),
        ("playlist.setClip", json!({"clip": 1, "start": 480, "len": 288, "offset": 96})),
    ] {
        session.execute(command, &params).unwrap();
    }
    let originals = session.project.clips.clone();
    let mut rig = crate::rig::Rig::with(session, 1. / 60.);
    let mut send = |method: &str, params: Value| {
        rig.send(method, params);
        let app = rig.app();
        (
            app.session.project.clips.clone(),
            app.session.project.patterns.len(),
            app.playlist.selected.clone(),
            rig.rect("playlist.clip.0"),
            rig.rect("playlist.clip.1"),
        )
    };
    let (.., top, trimmed) = send("ui.widgets", json!({}));
    let (at, beat) = (trimmed.center(), View::default().px_per_tick() * 96.0);
    // Four beats later (into the next bar), a track further down.
    let to = at + vec2(4.0 * beat, trimmed.center().y - top.center().y);
    let drag = json!({"from": [at.x, at.y], "to": [to.x, to.y], "shift": true});

    // With V held the copy lands with a pattern of its own and the clip's trim: one step.
    send("ui.key", json!({"key": "V", "shift": true, "action": "down"}));
    let (clips, patterns, selected, ..) = send("ui.drag", drag.clone());
    send("ui.key", json!({"key": "V", "shift": true, "action": "up"}));
    let copy = loopcraft_project::Clip { source: ClipSource::Pattern { index: 1 }, start: 864, track: 2, ..originals[1].clone() };
    assert_eq!((&clips[..2], &clips[2], clips.len(), patterns, selected), (&originals[..], &copy, 3, 2, vec![2]));
    let (clips, patterns, ..) = send("engine.execute", json!({"command": "edit.undo"}));
    assert_eq!((clips, patterns), (originals.clone(), 1), "one undo takes the clip and the pattern");

    // A locked track turns the drop away and nothing is left behind.
    send("engine.execute", json!({"command": "playlist.track", "params": {"track": 2, "locked": true}}));
    send("ui.key", json!({"key": "V", "shift": true, "action": "down"}));
    let (clips, patterns, ..) = send("ui.drag", drag.clone());
    send("ui.key", json!({"key": "V", "shift": true, "action": "up"}));
    assert_eq!((&clips, patterns), (&originals, 1));

    // Shift alone still drags a copy that shares the pattern.
    let (clips, patterns, ..) = send("ui.drag", drag);
    assert_eq!((clips.len(), patterns, &clips[2].source), (3, 1, &ClipSource::Pattern { index: 0 }));
    assert_eq!(&clips[..2], &originals[..]);
    assert_eq!((clips[2].start, clips[2].track), (copy.start, originals[1].track));
    assert_eq!(send("engine.execute", json!({"command": "edit.undo"})).0, originals);
}

#[test]
fn shift_q_quantizes_only_selected_group_members() {
    let mut rig = crate::rig::Rig::with(Session::default(), 0.1);
    for (track, start) in [(0, 22), (1, 50)] {
        rig.run("playlist.addClip", json!({"track": track, "start": start}));
    }
    rig.run("playlist.group", json!({"clips": [0, 1]}));
    rig.run("playlist.snap", json!({"snap": "step"}));
    rig.click("playlist.tool.select");
    rig.click("playlist.clip.0");
    let starts = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
    rig.send("ui.key", json!({"key": "Q", "shift": true}));
    assert_eq!(starts(&rig), [24, 48]);
    rig.run("edit.undo", json!({}));
    rig.click("playlist.clip.0");
    rig.send("ui.click", json!({"id": "playlist.clip.1", "shift": true}));
    assert_eq!(rig.app().playlist.selected, [0], "Shift removed only the second group member");
    rig.send("ui.key", json!({"key": "Q", "shift": true}));
    assert_eq!(starts(&rig), [24, 50]);
}

#[test]
fn shift_q_quantizes_from_the_focused_grid_with_the_pointer_elsewhere() {
    use egui::{Key, Modifiers};
    let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
    for (track, start) in [(0, 22), (1, 50), (2, 70)] {
        rig.run("playlist.addClip", json!({"track": track, "start": start}));
    }
    rig.run("playlist.snap", json!({"snap": "step"}));
    rig.send("ui.focus", json!({"id": "playlist.tracks"}));
    rig.frames(3);
    rig.send("ui.move", json!({"x": 1.0, "y": 1.0}));
    assert_eq!(rig.focused().as_deref(), Some("playlist.tracks"));
    let press = |rig: &mut crate::rig::Rig, modifiers, key| {
        rig.h.key_press_modifiers(modifiers, key);
        rig.frames(8);
    };
    // From the first track's start, Shift and the arrows take in the clips at 22 and 50.
    for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowDown] {
        press(&mut rig, Modifiers::SHIFT, key);
    }
    assert!(!rig.rect("playlist.grid").contains(rig.h.ctx.pointer_hover_pos().unwrap()) && rig.app().playlist.selected == [0, 1]);
    press(&mut rig, Modifiers::SHIFT, Key::Q);
    let starts = rig.app().session.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
    assert_eq!(starts, [24, 48, 70], "the unselected clip stays put");
}

#[test]
fn a_cut_before_the_selected_pattern_keeps_delete_on_the_pattern() {
    for (command, params) in [("playlist.sliceClip", json!({"clip": 0, "tick": 192})), ("playlist.insertSilence", json!({"start": 192, "end": 288}))] {
        let mut session = Session::default();
        session.execute("automation.add", &json!({"target": {"type": "tempo"}, "points": [[0, 0.2], [768, 0.8]]})).unwrap();
        session.execute("playlist.addClip", &json!({"automation": 0, "start": 0})).unwrap();
        session.execute("playlist.addClip", &json!({"track": 1, "start": 768})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let app = rig.h.state_mut();
        app.playlist.selected = vec![1];
        app.clip_command(command, params).unwrap();
        assert_eq!(app.playlist.selected, [2]);
        app.exec("playlist.removeClips", json!({"clips": app.playlist.selected})).unwrap();
        assert_eq!(app.session.project.clips.len(), 2);
        assert!(app.session.project.clips.iter().all(|clip| matches!(clip.source, ClipSource::Automation { .. })));
    }
}

#[test]
fn the_time_menu_inserts_time_whole_or_cut() {
    let mut session = Session::default();
    session.view.browser = false;
    // A sustained four-bar clip, a fill from bar 3 on and one bar selected there.
    session.execute("playlist.addClip", &json!({"track": 0, "start": 0, "len": 1536})).unwrap();
    session.execute("playlist.addClip", &json!({"track": 1, "start": 768, "len": 384})).unwrap();
    session.execute("playlist.selectTime", &json!({"start": 768, "end": 1152})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    let (grid, ruler, ppt) = (rig.rect("playlist.grid"), rig.rect("playlist.ruler"), rig.app().playlist.px_per_tick());
    let on_time = pos2(grid.left() + 900.0 * ppt, ruler.center().y);
    let spans = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len)).collect::<Vec<_>>();
    rig.pick(on_time, "playlist.ruler.menu", "insertTime");
    assert_eq!(spans(&rig), [(0, 0, 1536), (1, 1152, 384)], "the fill a bar later, the sustained clip whole");
    rig.run("edit.undo", json!({}));
    rig.pick(on_time, "playlist.ruler.menu", "insertSilence");
    assert_eq!(spans(&rig), [(0, 0, 768), (1, 1152, 384), (0, 1152, 768)], "the sustained clip in two");
    rig.run("edit.undo", json!({}));
    rig.pick(on_time, "playlist.ruler.menu", "addMarkers");
    let marks = rig.app().session.project.markers.iter().map(|m| m.tick).collect::<Vec<_>>();
    assert_eq!(marks, [768, 1152], "a marker at each end of the selection");
}

#[test]
fn ctrl_enter_selects_the_time_of_the_selected_clips_else_the_time_in_sight() {
    let mut session = Session::default();
    session.view.browser = false;
    session.execute("playlist.addClip", &json!({"track": 0, "start": 96, "len": 192})).unwrap();
    session.execute("playlist.addClip", &json!({"track": 2, "start": 240, "len": 96})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    let state = |rig: &crate::rig::Rig| {
        let app = rig.app();
        (app.session.view.arrange.time, app.session.loop_range, app.playlist.selected.clone(), app.playlist.px_per_tick(), app.session.history().0.len())
    };
    rig.h.state_mut().playlist.selected = vec![0, 1];
    rig.send("ui.move", json!({"id": "playlist.grid"}));
    let (.., zoom, undo) = state(&rig);
    rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
    assert_eq!(state(&rig), (Some((96, 336)), None, vec![0, 1], zoom, undo), "the clips' span; the clips, zoom and loop stay");
    rig.run("playlist.loopSelection", json!({}));
    assert_eq!(rig.app().session.loop_range, Some((96, 336)));

    // With no clips selected, the time in sight.
    let (width, undo) = (rig.rect("playlist.grid").width(), state(&rig).4);
    let view = &mut rig.h.state_mut().playlist;
    (view.selected, view.view.start, view.view.points_per_second) = (Vec::new(), grid::tick(384.), f64::from(width / 768.) / grid::tick(1.).seconds());
    rig.send("ui.key", json!({"key": "Enter", "ctrl": true}));
    assert_eq!(state(&rig), (Some((384, 1152)), Some((96, 336)), vec![], width / 768.0, undo), "no undo step");
}

#[test]
fn the_knife_cuts_the_clips_of_every_lane_it_crosses_in_one_undo_step() {
    use crate::rig::Rig;
    use loopcraft_engine::views::Snap;
    let mut session = Session::default();
    (session.view.browser, session.view.snap, session.view.arrange.tool) = (false, Snap::Beat, Tool::Slice);
    for track in 0..4 {
        session.execute("playlist.addClip", &json!({"track": track, "start": 0, "len": 384})).unwrap();
    }
    session.execute("playlist.setClip", &json!({"clip": 1, "offset": 48})).unwrap();
    let mut rig = Rig::with(session, 1.0 / 60.0);
    // The first clip is grouped with the fourth, which the stroke does not cross.
    rig.run("options.groups", json!({"on": true}));
    rig.run("playlist.group", json!({"clips": [0, 3]}));
    let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect::<Vec<_>>();
    let before = clips(&rig);
    // Down through the first three lanes, let go just past the half-bar line: the fourth is left alone.
    let (first, third) = (rig.rect("playlist.clip.0"), rig.rect("playlist.clip.2"));
    let x = first.left() + 200.0 * rig.app().playlist.px_per_tick();
    let (from, to) = (pos2(x, first.center().y), pos2(x, third.center().y));
    let cut = [(0, 0, 192, 0), (1, 0, 192, 48), (2, 0, 192, 0), (3, 0, 384, 0), (0, 192, 192, 192), (1, 192, 192, 240), (2, 192, 192, 192)];
    let undone = |rig: &mut Rig| {
        assert_eq!(clips(rig), cut, "{}", rig.app().status);
        assert_eq!(rig.app().session.history().0.last(), Some(&"Split at playhead"));
        rig.run("edit.undo", json!({}));
        assert_eq!(clips(rig), before, "one undo joins them all again");
    };
    rig.drag(from, to);
    undone(&mut rig);
    // The whole stroke in one frame.
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    let stroke = vec![egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to), button(to, false)];
    rig.h.input_mut().events.extend(stroke);
    rig.frames(1);
    while rig.app().input_waits() {
        rig.frames(1);
    }
    rig.frames(3);
    undone(&mut rig);
    // A stroke that crosses no clip at its line changes nothing.
    let history = rig.app().session.history();
    let empty = x + 600.0 * rig.app().playlist.px_per_tick();
    rig.drag(pos2(empty, from.y), pos2(empty, to.y));
    assert_eq!((clips(&rig), rig.app().session.history()), (before.clone(), history.clone()));
    // Escape calls a stroke off: it shows no more, and letting go of it cuts nothing.
    for event in [egui::Event::PointerMoved(from), button(from, true), egui::Event::PointerMoved(to)] {
        rig.h.input_mut().events.push(event);
        rig.h.step();
    }
    assert_eq!(rig.app().playlist.knife.stroke(), Some((from, to)));
    rig.key("Escape");
    assert_eq!(rig.app().playlist.knife.stroke(), None);
    rig.h.input_mut().events.push(button(to, false));
    rig.frames(3);
    assert_eq!((clips(&rig), rig.app().session.history()), (before, history));
}

#[test]
fn a_trimmed_automation_clip_slips_its_curve_within_the_curve() {
    use crate::rig::Rig;
    let mut session = Session::default();
    session.view.browser = false;
    // A four-beat curve, trimmed to two beats, and placed again later.
    let curve = json!({"target": {"type": "insert-volume", "insert": 1}, "place": true, "points": [[0, 0.0], [384, 1.0]]});
    session.execute("automation.add", &curve).unwrap();
    session.execute("playlist.setClip", &json!({"clip": 0, "len": 192})).unwrap();
    let track = session.project.clips[0].track;
    session.execute("playlist.addClip", &json!({"automation": 0, "track": track, "start": 768, "len": 192})).unwrap();
    let mut rig = Rig::with(session, 0.1);
    let clip = rig.rect("playlist.clip.0");
    let beat = rig.app().playlist.px_per_tick() * 96.0;
    let slip = |rig: &mut Rig, by: f32| {
        let from = clip.center();
        rig.send("ui.drag", json!({"from": [from.x, from.y], "to": [from.x + by, from.y], "ctrl": true, "alt": true}));
        rig.app().session.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect::<Vec<_>>()
    };
    // Left by a beat: the clip stays put and plays beats two and three.
    let clips = slip(&mut rig, -beat);
    assert!((clips[0].0, clips[0].1) == (0, 192) && clips[0].2.abs_diff(96) <= 1 && clips[1] == (768, 192, 0), "{clips:?}");
    // No further than the curve's end, nor before its start.
    assert_eq!(slip(&mut rig, -4.0 * beat)[0], (0, 192, 192));
    assert_eq!(slip(&mut rig, 4.0 * beat), [(0, 192, 0), (768, 192, 0)]);
    // A project file can call an automation clip reversed: it plays, and slides, as any other.
    std::sync::Arc::make_mut(&mut rig.h.state_mut().session.project).clips[0].audio.reversed = true;
    assert!(slip(&mut rig, -beat)[0].2.abs_diff(96) <= 1);
}

#[test]
fn a_reversed_clip_slides_its_sample_the_way_the_pointer_goes() {
    let mut session = Session::default();
    session.view.browser = false;
    // Ten seconds, 2080 ticks at 130 BPM, of which the clip plays the first 768 backwards.
    session.add_sample("take.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.4; 80_000]] });
    let channel = session.execute("channel.add", &json!({"kind": "sampler", "sample": "take.wav"})).unwrap()["channel"].clone();
    session.execute("playlist.addClip", &json!({"audio": channel, "start": 384, "len": 768})).unwrap();
    session.execute("playlist.clipProps", &json!({"clip": 0, "reversed": true})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 0.1);
    let beat = rig.app().playlist.px_per_tick() * 96.0;
    // (Below the handles, which sit in the upper half of the clip.)
    let from = rig.rect("playlist.clip.0").center() + vec2(30.0, 8.0);
    let mut slip = |by: f32| {
        rig.send("ui.drag", json!({"from": [from.x, from.y], "to": [from.x + by, from.y], "ctrl": true, "alt": true}));
        let clip = &rig.app().session.project.clips[0];
        assert_eq!((clip.start, clip.len), (384, 768), "the clip stays put");
        clip.offset
    };
    // Two beats right, what it started with plays two beats later, after more of the sample's end.
    assert!(slip(2.0 * beat).abs_diff(192) <= 1);
    assert!(slip(-beat).abs_diff(96) <= 2);
    assert_eq!(slip(-400.0), 0, "it ends with the sample's start");
    assert_eq!(slip(1000.0), 2080 - 768, "it starts with the sample's end");
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.clips[0].offset, 0, "one undo restores the entire drag");
    rig.run("edit.redo", json!({}));
    assert_eq!(rig.app().session.project.clips[0].offset, 2080 - 768);
}

#[test]
fn step_drawing_crosses_the_grid_lines_either_way() {
    // The playlist's grid, by its signature sections, and the editor's even one cross alike.
    let bars = Project::default().bars();
    let playlist = |at: u32| bars.grid_lines(at, |_: &Section| 96);
    let lines = |from: f32, to: f32| autocurve::crossings((from, 0.0), (to, 1.0), playlist).into_iter().map(|(line, _)| line).collect::<Vec<_>>();
    assert_eq!(lines(10.0, 300.0), [96, 192, 288]);
    assert_eq!(lines(300.0, 10.0), [288, 192, 96]);
    assert_eq!(autocurve::crossings((10.0, 0.0), (300.0, 1.0), autocurve::every(96)), autocurve::crossings((10.0, 0.0), (300.0, 1.0), playlist));
    // The line it starts on is behind it; the one it stops on is crossed. Each at the height
    // of the straight way between.
    assert_eq!(autocurve::crossings((96.0, 0.0), (192.0, 1.0), playlist), [(192, 1.0)]);
    assert_eq!(autocurve::crossings((0.0, 0.0), (200.0, 1.0), playlist), [(96, 0.48), (192, 0.96)]);
    assert!(lines(150.0, 150.0).is_empty());
    // However many lines one move crosses, every one, up to what a curve holds.
    assert_eq!(autocurve::crossings((0.0, 0.0), (2000.0, 1.0), autocurve::every(1)).len(), 2000);
    assert_eq!(autocurve::crossings((0.0, 0.0), (1e6, 1.0), autocurve::every(1)).len(), loopcraft_project::MAX_POINTS);
}

#[test]
fn a_step_stroke_holds_line_by_line_and_keeps_to_the_room_it_has() {
    let all = |_: u32, _: u32| usize::MAX;
    let mut stroke = StepStroke::default();
    assert!(stroke.add(96, 0.25, true, all) && stroke.add(192, 0.5, true, all) && stroke.add(288, 0.75, false, all));
    // The first line has nothing before it to hold.
    assert_eq!(stroke.points(), [[96.0, 0.25], [192.0, 0.25], [192.0, 0.5], [288.0, 0.75]]);
    // A new first line gives the held one that was first a level to hold from; a line written
    // again takes the new level and Shift.
    assert!(stroke.add(0, 0.125, false, all) && stroke.add(288, 0.875, true, all));
    assert_eq!(stroke.points(), [[0.0, 0.125], [96.0, 0.125], [96.0, 0.25], [192.0, 0.25], [192.0, 0.5], [288.0, 0.5], [288.0, 0.875]]);
    assert_eq!(stroke.len, 7);
    // The room asked for is the stretch the stroke would span; a line that does not fit is left out.
    let spans = std::cell::Cell::new((0, 0));
    assert!(!stroke.add(384, 1.0, true, |a, b| {
        spans.set((a, b));
        8
    }));
    assert_eq!((spans.get(), stroke.len, stroke.points().len()), ((0, 384), 7, 7));
    assert!(stroke.add(384, 1.0, false, |_, _| 8));
    assert_eq!(stroke.points().len(), 8);
    // What a curve keeps outside a stretch leaves the rest of what it holds for a stroke there.
    let curve = [0, 100, 150, 200].map(|tick| loopcraft_project::AutoPoint::at(tick, 0.5));
    assert_eq!(autocurve::room(&curve, 150, 50), loopcraft_project::MAX_POINTS - 2);
}

#[test]
fn step_drawing_writes_a_point_on_each_crossed_grid_line() {
    use crate::rig::Rig;
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use loopcraft_engine::views::Snap;
    let dir = crate::rig::sandbox("playlist-step-draw");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("steps.loopproj");
    let mut session = Session::default();
    session.view.browser = false;
    session.view.arrange.snap = Some(Snap::Beat);
    // A flat two-bar curve, and the same curve again later with its first beat trimmed off.
    let curve = json!({"target": {"type": "insert-volume", "insert": 1}, "place": true, "points": [[0, 0.0], [768, 0.0]]});
    session.execute("automation.add", &curve).unwrap();
    let track = session.project.clips[0].track;
    session.execute("playlist.addClip", &json!({"automation": 0, "track": track, "start": 1632, "len": 672})).unwrap();
    session.execute("playlist.setClip", &json!({"clip": 1, "offset": 96})).unwrap();
    let mut rig = Rig::with(session, 0.1);
    let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect::<Vec<_>>();
    let points = |rig: &Rig| rig.app().session.project.automation[0].points.iter().map(|p| (p.tick, p.value)).collect::<Vec<_>>();
    let (placed, flat) = (clips(&rig), points(&rig));
    assert_eq!(placed[1], (1632, 672, 96));
    let toggled = |rig: &Rig| rig.h.get_by_role_and_label(Role::Button, "Step drawing").accesskit_node().toggled();
    assert_eq!(toggled(&rig), Some(Toggled::False));
    rig.click("playlist.stepDraw");
    assert!(rig.app().session.view.arrange.step_draw);
    assert_eq!(toggled(&rig), Some(Toggled::True));
    // From half a beat in, at the foot, up to three and a half beats in, near the top.
    let (clip, beat) = (rig.rect("playlist.clip.1"), rig.app().playlist.px_per_tick() * 96.0);
    let stroke = |rig: &mut Rig, shift: bool| {
        let (from, to) = ((clip.left() + 0.6 * beat, clip.bottom() - 5.0), (clip.left() + 3.6 * beat, clip.top() + CLIP_TITLE + 5.0));
        rig.send("ui.drag", json!({"from": [from.0, from.1], "to": [to.0, to.1], "shift": shift}));
        points(rig)
    };
    // Song beats 1728, 1824 and 1920 are the curve's 192, 288 and 384, rising.
    let drawn = stroke(&mut rig, false);
    assert_eq!(drawn.iter().map(|p| p.0).collect::<Vec<_>>(), [0, 192, 288, 384, 768], "{drawn:?}");
    assert!(0.0 < drawn[1].1 && drawn[1].1 < drawn[2].1 && drawn[2].1 < drawn[3].1, "{drawn:?}");
    assert_eq!(clips(&rig), placed, "the clips stay where they were");
    rig.run("edit.undo", json!({}));
    assert_eq!(points(&rig), flat);
    // The last move arriving with the release, in one frame, still writes the lines it crossed.
    let (from, to) = (pos2(clip.left() + 0.6 * beat, clip.bottom() - 5.0), pos2(clip.left() + 3.6 * beat, clip.top() + CLIP_TITLE + 5.0));
    let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    rig.h.event(egui::Event::PointerMoved(from));
    rig.h.event(button(from, true));
    rig.frames(2);
    // (Straight up: far enough to be a drag, across no beat.)
    rig.h.event(egui::Event::PointerMoved(from - vec2(0.0, 10.0)));
    rig.frames(2);
    assert_eq!(points(&rig), flat, "no beat crossed yet");
    rig.h.event(egui::Event::PointerMoved(to));
    rig.h.event(button(to, false));
    rig.frames(3);
    assert_eq!(points(&rig).iter().map(|p| p.0).collect::<Vec<_>>(), [0, 192, 288, 384, 768]);
    rig.run("edit.undo", json!({}));
    assert_eq!(points(&rig), flat);
    // Shift is read as each line is crossed: pressed after the first, and let go before the
    // last, it holds only the lines crossed while it was down. One undo takes the whole stroke.
    let shift = |rig: &mut Rig, on: bool| rig.h.event(egui::Event::ModifiersChanged(if on { Modifiers::SHIFT } else { Modifiers::NONE }));
    for (first, last) in [(false, true), (true, false)] {
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event(button(from, true));
        rig.frames(2);
        rig.h.event(egui::Event::PointerMoved(from - vec2(0.0, 10.0)));
        rig.frames(2);
        for (beats, on) in [(1.0, first), (2.0, true), (3.0, last)] {
            shift(&mut rig, on);
            rig.h.event(egui::Event::PointerMoved(from + (to - from) * (beats / 3.0)));
            rig.frames(2);
        }
        rig.h.event(button(to, false));
        shift(&mut rig, false);
        rig.frames(3);
        let ticks: Vec<u32> = points(&rig).iter().map(|p| p.0).collect();
        let held = if last { vec![0, 192, 288, 288, 384, 384, 768] } else { vec![0, 192, 288, 288, 384, 768] };
        assert_eq!(ticks, held, "Shift at the first line {first}, at the last {last}");
        rig.run("edit.undo", json!({}));
        assert_eq!(points(&rig), flat);
    }
    // Move the last point left without shortening the placement, then cross
    // three more beats in separate frames. The first resize must not stop the stroke.
    rig.run("automation.point", json!({"automation": 0, "index": 1, "tick": 384, "value": 0.0, "slide": false}));
    let full = rig.rect("playlist.clip.0");
    let start = pos2(full.left() + 4.5 * beat, full.bottom() - 5.0);
    rig.drag(start, start + vec2(3.0 * beat, -10.0));
    assert_eq!(points(&rig).iter().map(|p| p.0).collect::<Vec<_>>(), [0, 384, 480, 576, 672]);
    rig.run("edit.undo", json!({}));
    assert_eq!(clips(&rig), placed);
    rig.run("edit.undo", json!({}));
    assert_eq!(points(&rig), flat);
    // With Shift each level holds until the next point, and jumps there.
    let held = stroke(&mut rig, true);
    assert_eq!(held.iter().map(|p| p.0).collect::<Vec<_>>(), [0, 192, 288, 288, 384, 384, 768], "{held:?}");
    assert!(held[1].1 == held[2].1 && held[3].1 == held[4].1 && held[2].1 < held[3].1 && held[4].1 < held[5].1, "{held:?}");
    let level = |rig: &Rig, tick: f64| rig.app().session.project.automation[0].value_at(tick, 120.0);
    assert_eq!((level(&rig, 240.0), level(&rig, 336.0)), (Some(held[1].1), Some(held[3].1)));
    assert_eq!(clips(&rig), placed);
    rig.run("edit.undo", json!({}));
    assert_eq!(points(&rig), flat);
    rig.run("edit.redo", json!({}));
    assert_eq!(points(&rig), held);
    rig.run("file.save", json!({"path": path}));
    rig.run("edit.undo", json!({}));
    rig.run("file.open", json!({"path": path}));
    assert_eq!(points(&rig), held);
    std::fs::remove_dir_all(dir).unwrap();
}

fn audio_above_pattern() -> crate::rig::Rig {
    let mut session = Session::default();
    session.add_sample("take.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.0; 80_000]] });
    let channel = session.execute("channel.add", &json!({"kind": "sampler", "sample": "take.wav"})).unwrap()["channel"].clone();
    session.execute("playlist.addClip", &json!({"audio": channel, "track": 0, "start": 0, "len": 768})).unwrap();
    session.execute("playlist.addClip", &json!({"track": 1, "start": 0, "len": 768})).unwrap();
    crate::rig::Rig::with(session, 1.0 / 60.0)
}

#[test]
fn delete_and_slice_respect_audio_handles_but_still_edit_the_clip_body() {
    for tool in ["delete", "slice"] {
        let mut rig = audio_above_pattern();
        rig.click(&format!("playlist.tool.{tool}"));
        let gain = rig.rect("playlist.clip.0.gain").center();
        let below = rig.rect("playlist.clip.1").center();
        let before = rig.app().session.project.clips.clone();
        rig.drag(gain, pos2(gain.x, below.y));
        let clips = &rig.app().session.project.clips;
        assert_eq!(clips.len(), before.len(), "{tool} reached a clip during the gain drag");
        assert!(clips[0].audio.gain < before[0].audio.gain);
        assert_eq!(clips[1], before[1]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);

        let fade = rig.rect("playlist.clip.0.fadeIn").center();
        rig.click_at(fade, json!({}));
        assert_eq!(rig.app().session.project.clips, before, "{tool} ran on a handle click");
        rig.drag(fade, fade + vec2(24.0, 0.0));
        assert!(rig.app().session.project.clips[0].audio.fade_in > 0);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);

        // Away from the handles the selected tool still acts on the audio clip.
        let body = rig.rect("playlist.clip.0");
        rig.click_at(pos2(body.left() + body.width() * 0.25, body.center().y), json!({}));
        let clips = &rig.app().session.project.clips;
        if tool == "delete" {
            assert_eq!(clips.as_slice(), &before[1..]);
        } else {
            assert_eq!(clips.len(), 3);
            assert_eq!(clips[1], before[1]);
            assert_eq!(clips[0].len + clips[2].len, before[0].len);
        }
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);

        // Secondary still erases at the handle, whichever primary tool is active.
        rig.click_at(gain, json!({"button":"secondary"}));
        assert_eq!(rig.app().session.project.clips, before[1..]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);
        rig.send("ui.drag", json!({"from":[gain.x, gain.y],"to":[gain.x, below.y],"button":"secondary"}));
        assert!(rig.app().session.project.clips.is_empty());
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);
    }
}

/// The Mute tool leaves gain and fade presses to the clip's handles, including a drag onto another lane.
#[test]
fn muting_keeps_audio_handles_editable_without_muting_the_clip_below() {
    let mut rig = audio_above_pattern();
    rig.click("playlist.tool.mute");
    let gain = rig.rect("playlist.clip.0.gain").center();
    let below = rig.rect("playlist.clip.1").center();
    rig.drag(gain, pos2(gain.x, below.y));
    let clips = &rig.app().session.project.clips;
    assert!(clips[0].audio.gain < 0.0 && clips.iter().all(|clip| !clip.muted));
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.clips[0].audio.gain, 0.0);

    for (key, dx) in [("playlist.clip.0.fadeIn", 24.0), ("playlist.clip.0.fadeOut", -24.0)] {
        let fade = rig.rect(key).center();
        rig.drag(fade, fade + vec2(dx, 0.0));
    }
    let clips = &rig.app().session.project.clips;
    assert!(clips[0].audio.fade_in > 0 && clips[0].audio.fade_out > 0 && clips.iter().all(|clip| !clip.muted));
    rig.click("playlist.clip.1");
    assert!(rig.app().session.project.clips[1].muted);
}

#[test]
fn a_delete_stroke_waits_for_motion_and_takes_two_clips_in_one_undo() {
    let mut session = Session::default();
    (session.view.browser, session.view.arrange.tool) = (false, Tool::Delete);
    for start in [0, 384] {
        session.execute("playlist.addClip", &json!({"track":0,"start":start,"len":384})).unwrap();
    }
    let mut rig = crate::rig::Rig::with(session, 1. / 60.);
    let before = rig.app().session.project.clips.clone();
    let from = rig.rect("playlist.clip.0").center();
    let to = rig.rect("playlist.clip.1").center();
    let button = |pressed| egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    rig.h.event(egui::Event::PointerMoved(from));
    rig.h.event(button(true));
    rig.frames(2);
    assert_eq!(rig.app().session.project.clips, before);
    rig.key("Escape");
    rig.h.event(button(false));
    rig.frames(3);
    assert_eq!(rig.app().session.project.clips, before);

    rig.drag(from, to);
    assert!(rig.app().session.project.clips.is_empty());
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.clips, before);

    rig.click_at(from, json!({}));
    assert_eq!(rig.app().session.project.clips, before[1..]);
    rig.click("playlist.clip.0.menu");
    assert!(rig.app().playlist.clip_menu.is_some());
    assert_eq!(rig.app().session.project.clips, before[1..]);
}

#[test]
fn a_slice_click_and_a_ctrl_click_each_cut_only_the_clip_under_the_pointer() {
    use loopcraft_engine::views::Snap;
    for (tool, ctrl) in [(Tool::Slice, false), (Tool::Draw, true), (Tool::Delete, true)] {
        let mut session = Session::default();
        (session.view.browser, session.view.snap, session.view.arrange.tool) = (false, Snap::Beat, tool);
        for track in [0, 1] {
            session.execute("playlist.addClip", &json!({"track":track,"start":0,"len":384})).unwrap();
        }
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let before = rig.app().session.project.clips.clone();
        let clip = rig.rect("playlist.clip.0");
        let x = clip.left() + 200.0 * rig.app().playlist.px_per_tick();
        rig.click_at(pos2(x, clip.center().y), json!({"ctrl":ctrl}));
        let clips = &rig.app().session.project.clips;
        assert_eq!(clips.len(), 3, "{tool:?}: {}", rig.app().status);
        assert_eq!((&clips[1], clips[0].len, clips[2].start, clips[2].offset), (&before[1], 192, 192, 192));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);
    }
}

#[test]
fn select_and_ctrl_drag_box_clips_on_multiple_rows_without_placing_or_erasing() {
    for (tool, ctrl) in [(Tool::Select, false), (Tool::Draw, true), (Tool::Delete, true)] {
        let mut session = Session::default();
        (session.view.browser, session.view.arrange.tool) = (false, tool);
        for track in 0..3 {
            session.execute("playlist.addClip", &json!({"track":track,"start":384,"len":384})).unwrap();
        }
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let first = rig.rect("playlist.clip.0");
        let second = rig.rect("playlist.clip.1");
        let before = rig.app().session.project.clips.clone();
        rig.h.state_mut().playlist.selected = vec![2];
        rig.send("ui.drag", json!({"from":[first.left()-20.0,first.center().y],"to":[second.center().x,second.center().y],"ctrl":ctrl}));
        assert_eq!(rig.app().playlist.selected, [0, 1], "{tool:?}");
        assert_eq!(rig.app().session.project.clips, before);
    }
}

#[test]
fn a_held_clip_follows_each_track_before_release_and_undo_restores_it() {
    for tool in [Tool::Draw, Tool::Select] {
        let mut session = Session::default();
        session.view.browser = false;
        session.view.arrange.tool = tool;
        session.execute("playlist.addClip", &json!({"track":0,"start":384,"len":384})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let before = rig.app().session.project.clips.clone();
        let from = rig.rect("playlist.clip.0").center();
        rig.send("ui.pointer_down", json!({"x":from.x,"y":from.y}));
        // With no horizontal movement these all share the same snapped time.
        for track in [1, 3, 2] {
            let y = rig.rect(&format!("playlist.track{track}.name")).center().y;
            rig.send("ui.move", json!({"x":from.x,"y":y}));
            let clip = &rig.app().session.project.clips[0];
            assert_eq!((clip.track, clip.start), (track, before[0].start), "{tool:?} held");
            assert!(rig.rect("playlist.clip.0").y_range().contains(y));
        }
        let end = rig.rect("playlist.clip.0").center();
        rig.send("ui.pointer_up", json!({"x":end.x,"y":end.y}));
        assert_eq!(rig.app().session.project.clips[0].track, 2);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);
    }
}

#[test]
fn a_group_drag_respects_the_first_track_on_reversal_and_the_last_row_on_release() {
    let mut session = Session::default();
    session.view.browser = false;
    session.view.arrange.tool = Tool::Select;
    for track in [1, 3] {
        session.execute("playlist.addClip", &json!({"track":track,"start":384,"len":384})).unwrap();
    }
    session.execute("playlist.group", &json!({"clips":[0,1]})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    let before = rig.app().session.project.clips.clone();
    let from = rig.rect("playlist.clip.1").center();
    rig.send("ui.pointer_down", json!({"x":from.x,"y":from.y}));
    // The upper clip stops the lower one at track 2. It stays there until
    // the pointer catches up, even when the final motion arrives with button-up.
    for (event, track, expected) in [("ui.move", 0, (0, 2)), ("ui.move", 2, (0, 2)), ("ui.move", 4, (2, 4)), ("ui.pointer_up", 5, (3, 5))] {
        let y = rig.rect(&format!("playlist.track{track}.name")).center().y;
        rig.send(event, json!({"x":from.x,"y":y}));
        let clips = &rig.app().session.project.clips;
        assert_eq!((clips[0].track, clips[1].track), expected, "{event} on track {track}");
    }
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.clips, before);
}

#[test]
fn escape_cancels_a_live_track_move_without_an_undo_step() {
    let mut session = Session::default();
    session.view.browser = false;
    session.execute("playlist.addClip", &json!({"track":0,"start":384,"len":384})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    let before = rig.app().session.project.clips.clone();
    let history = rig.app().session.history();
    let from = rig.rect("playlist.clip.0").center();
    let y = rig.rect("playlist.track2.name").center().y;
    let x = from.x + rig.app().playlist.px_per_tick() * 96.0;
    rig.send("ui.pointer_down", json!({"x":from.x,"y":from.y}));
    rig.send("ui.move", json!({"x":x,"y":y}));
    assert_eq!(rig.app().session.project.clips[0].track, 2);
    rig.key("Escape");
    assert_eq!(rig.app().session.project.clips, before);
    rig.send("ui.pointer_up", json!({"x":x,"y":y}));
    assert_eq!(rig.app().session.project.clips, before);
    assert_eq!(rig.app().session.history(), history);
}

#[test]
fn a_clip_drag_can_change_tracks_and_time_in_one_step() {
    let mut session = Session::default();
    session.view.browser = false;
    session.execute("playlist.addClip", &json!({"track":0,"start":384,"len":384})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    let before = rig.app().session.project.clips.clone();
    let from = rig.rect("playlist.clip.0").center();
    let beat = rig.app().playlist.px_per_tick() * 96.0;
    let y = rig.rect("playlist.track2.name").center().y;
    rig.drag(from, pos2(from.x + beat, y));
    let moved = &rig.app().session.project.clips[0];
    assert_eq!((moved.track, moved.start), (2, before[0].start + 96));
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.clips, before);
}

#[test]
fn shift_drag_copies_audio_and_automation_without_moving_the_original() {
    for audio in [true, false] {
        let mut session = Session::default();
        session.view.browser = false;
        session.view.arrange.tool = Tool::Select;
        if audio {
            let channel = session.execute("channel.add", &json!({"kind":"sampler"})).unwrap()["channel"].clone();
            session.execute("playlist.addClip", &json!({"audio":channel,"start":0,"len":384})).unwrap();
        } else {
            session.execute("automation.add", &json!({"target":{"type":"insert-volume","insert":1},"place":true,"points":[[0,0.0],[384,1.0]]})).unwrap();
        }
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let before = rig.app().session.project.clips.clone();
        let clip = rig.rect("playlist.clip.0");
        let from = clip.center() + vec2(clip.width() * 0.2, 0.0);
        let x = from.x + 384.0 * rig.app().playlist.px_per_tick();
        rig.send("ui.drag", json!({"from":[from.x,from.y],"to":[x,from.y],"shift":true}));
        let clips = &rig.app().session.project.clips;
        assert_eq!(clips.len(), 2, "{}", rig.app().status);
        assert_eq!(clips[0], before[0]);
        assert_eq!(clips[1], loopcraft_project::Clip { start: before[0].start + 384, ..before[0].clone() });
        assert_eq!(rig.app().playlist.selected, [1]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips, before);
    }
}

#[test]
fn clicking_a_pattern_takes_it_for_the_next_placement() {
    for tool in [Tool::Draw, Tool::Paint] {
        let mut session = Session::default();
        (session.view.browser, session.view.arrange.tool) = (false, tool);
        session.execute("playlist.addClip", &json!({"pattern":0,"start":0,"len":384})).unwrap();
        session.execute("pattern.add", &json!({})).unwrap();
        session.execute("pattern.select", &json!({"pattern":1})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let from = rig.rect("playlist.clip.0").center();
        let beat = rig.app().playlist.px_per_tick() * 96.0;
        rig.click_at(from, json!({}));
        assert_eq!(rig.app().session.pattern, 0, "{tool:?}");
        rig.click_at(from + vec2(beat * 5.0, 0.0), json!({}));
        let clips = &rig.app().session.project.clips;
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[1].source, clips[0].source);
    }
}

#[test]
fn a_ctrl_press_reserves_its_click_but_never_moves_a_clip_on_drag() {
    let ctrl = Modifiers { command: true, ctrl: true, ..Modifiers::NONE };
    for (down, up, drag, cuts) in [(ctrl, Modifiers::NONE, false, true), (Modifiers::NONE, ctrl, false, false), (ctrl, Modifiers::NONE, true, false)] {
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("playlist.addClip", &json!({"track":0,"start":384,"len":384})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        let before = rig.app().session.project.clips.clone();
        let from = rig.rect("playlist.clip.0").center();
        let button = |pos, pressed, modifiers| egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        rig.h.event(egui::Event::PointerMoved(from));
        rig.h.event(egui::Event::ModifiersChanged(down));
        rig.h.event(button(from, true, down));
        rig.frames(2);
        rig.h.event(egui::Event::ModifiersChanged(up));
        let mut to = from;
        if drag {
            for _ in 0..3 {
                to += vec2(96.0 * rig.app().playlist.px_per_tick(), 0.0);
                rig.h.event(egui::Event::PointerMoved(to));
                rig.frames(2);
                assert_eq!(rig.app().session.project.clips, before);
            }
        }
        rig.h.event(button(to, false, up));
        rig.frames(3);
        if cuts {
            assert_eq!(rig.app().session.project.clips.len(), 2);
            rig.run("edit.undo", json!({}));
        }
        assert_eq!(rig.app().session.project.clips, before);
    }
}

#[test]
fn a_draw_drag_carries_a_new_clip_until_release() {
    let mut session = Session::default();
    session.view.browser = false;
    session.view.arrange.snap = Some(loopcraft_engine::views::Snap::Beat);
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.);
    let x = rig.rect("playlist.grid").left();
    let ppt = rig.app().playlist.px_per_tick();
    let from = pos2(x + 100. * ppt, rig.rect("playlist.track0.name").center().y);
    let to = pos2(x + 292. * ppt, rig.rect("playlist.track2.name").center().y);
    rig.drag(from, to);
    let positions = |rig: &crate::rig::Rig| rig.app().session.project.clips.iter().map(|clip| (clip.start, clip.track)).collect::<Vec<_>>();
    assert_eq!(positions(&rig), [(288, 2)]);
    rig.run("edit.undo", json!({}));
    assert_eq!(positions(&rig), [(96, 0)]);
    rig.run("edit.undo", json!({}));
    assert!(positions(&rig).is_empty());
}
