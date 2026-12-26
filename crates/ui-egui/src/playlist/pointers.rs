//! Project gestures spanning more than one clip or row. Use the rows from the stack
//! itself so scrolled and folded tracks cannot receive a stroke meant for a neighbour.
use super::*;
use egui::{Key, PointerButton, pos2};
use loopcraft_project::Clip;

pub(super) enum Drag {
    Step { clip: usize, automation: usize, end: u32, tick: f32, level: f32 },
    Copy { clip: usize, grab: f32, origin: Pos2, unique: bool },
    Slip { clip: usize, offset: u32, grab: f32 },
}

/// The clips held by their body follow the pointer: to the grid line under it, and to the track
/// under it (over a group's header row, or off the tracks, they keep theirs). Escape, or a window
/// that loses the pointer, puts them back. The whole drag is one undo step.
pub(super) fn carry(app: &mut LoopcraftApp, ctx: &egui::Context, rows: &[TimelineRow]) {
    let Some(carried) = app.playlist.carried.take() else { return };
    // A script or an agent can edit the project while the button is down.
    let Some(carried) = carried.renewed(app.session.revision, |held| held.found(&app.session.project)) else { return };
    let Some(lane_left) = rows.first().map(|row| row.lane_left) else { return };
    let place = |app: &mut LoopcraftApp, held: &super::Carried, key: &str, (start, track): (u32, usize)| {
        let Some(now) = app.session.project.clips.get(held.clip).map(|c| (c.start, c.track)) else { return };
        if now == (start, track) || held.asked.replace((start, track)) == (start, track) {
            return;
        }
        let shift = |to: usize| json!({"clips": held.clips, "dstart": i64::from(start) - i64::from(now.0), "dtrack": to as i64 - now.1 as i64, "drag": key, "inSight": true});
        // A track that cannot take them (locked, or for another sound) leaves them moving in time.
        if app.clip_command("playlist.moveClips", shift(track)).is_none() && track != now.1 && start != now.0 {
            app.clip_command("playlist.moveClips", shift(now.1));
        }
    };
    if app.gesture_escape || !ctx.input(|i| i.focused) {
        if let Some((held, key)) = carried.held(app.session.revision) {
            place(app, held, &key, held.from);
        }
        return;
    }
    let (bars, ppt) = (app.session.project.bars(), app.playlist.px_per_tick());
    let snap = if ctx.input(|i| i.modifiers.alt) { Snap::None } else { app.session.view.arrange.snap.unwrap_or(app.session.view.snap) };
    let from = grid::app_tick(app.playlist.view.start);
    app.playlist.carried = carried.follow(ctx, app.session.revision, false, |held, key, pos, _, _| {
        let start = nearest_line(&bars, snap, ppt, (from + (pos.x - lane_left) / ppt - held.grab).max(0.0));
        let here = app.session.project.clips.get(held.clip).map_or(held.from.1, |c| c.track);
        let track = rows.iter().find(|row| row.visible.y_range().contains(pos.y)).map_or(here, |row| row.track.0 as usize);
        place(app, held, key, (start, track));
        held.left.replace(Arc::clone(&app.session.project));
        app.session.revision
    });
}

pub(super) fn apply(
    app: &mut LoopcraftApp,
    ui: &Ui,
    project: &Project,
    rows: &[TimelineRow],
    out: &CollectionResponse<TrackId, craft::timeline::ui::stack::TrackEvent>,
) -> bool {
    let Some(first) = rows.first() else { return false };
    let mut resp = out.response.clone();
    // Ctrl+Enter selects the page shown by the ruler and reported by playlist.grid.
    // Only the pointer targets stop at the edge of the docked scrollbar.
    let page = resp.rect.with_min_x(first.lane_left);
    let ppt = app.playlist.px_per_tick();
    let start = grid::app_tick(app.playlist.view.start);
    let tick_of = |x: f32| (start + (x - page.left()) / ppt).max(0.);
    let x_of = |tick: u32| page.left() + (tick as f32 - start) * ppt;
    app.playlist.span = (start.round() as u32, tick_of(page.right()).round() as u32);

    let grid = page.intersect(Rect::from_x_y_ranges(first.visible.x_range(), page.y_range())).intersect(ui.clip_rect());
    if !grid.is_positive() {
        return false;
    }
    resp.interact_rect = grid;
    let row_of = |track: usize| rows.iter().find(|r| r.track.0 as usize == track);
    let clip_rect = |clip: &Clip| {
        // (A frozen track's originals are hidden: no pointer finds them.)
        row_of(clip.track)
            .filter(|_| !clip.frozen_original())
            .map_or(Rect::NOTHING, |r| Rect::from_min_max(pos2(x_of(clip.start), r.rect.top()), pos2(x_of(clip.end()), r.rect.bottom())).intersect(r.visible))
    };
    // The curve has its own secondary action on a key or a bend.
    use craft::timeline::ui::ContextTarget;
    let on_curve = out.events.iter().any(
        |event| matches!(event, CollectionEvent::Item(_, row) if matches!(row.context, Some((ContextTarget::Key { .. } | ContextTarget::Bend { .. }, _, _)))),
    );
    let marquee = out.events.iter().find_map(|event| match event {
        CollectionEvent::Item(_, row) => row.marquee.as_ref().map(|band| band.rect()),
        _ => None,
    });
    // The arrow in the clip title opens its menu even with the eraser or knife in hand.
    let menu_hit =
        out.events.iter().any(|event| matches!(event, CollectionEvent::Item(_, row) if matches!(row.context, Some((ContextTarget::Clip(_), _, None)))));
    // A press on an audio handle adjusts only that handle, even when the drag crosses other clips.
    let handle_press = out.events.iter().find_map(|event| match event {
        CollectionEvent::Item(_, row) => row.handle_press,
        _ => None,
    });
    // A marquee belongs to the lane where the press began, but can reach
    // other tracks. Both Select and Ctrl-drag replace the previous selection.
    if let Some(band) = marquee {
        let inside = project.clips.iter().enumerate().filter(|(_, clip)| {
            let visible = clip_rect(clip).intersect(grid);
            visible.is_positive() && visible.intersects(band)
        });
        app.playlist.selected = loopcraft_engine::workspace::grouped(project, inside.map(|(index, _)| index).collect(), true);
        return true;
    }
    let tool = app.session.view.arrange.tool;
    let mode = app.session.view.arrange.snap.unwrap_or(app.session.view.snap);
    let bars = project.bars();
    let mods = ui.input(|i| i.modifiers);
    let snap = if mods.alt { Snap::None } else { mode };
    let nearest = |x: f32| nearest_line(&bars, snap, ppt, tick_of(x));
    if let Some(placed) = app.playlist.placed.take() {
        app.playlist.placed = placed.follow(ui.ctx(), app.session.revision, app.gesture_escape || tool != Tool::Draw, |&(clip, origin), key, pos, dx, _| {
            if let Some(current) = project.clips.get(clip) {
                let start = nearest(x_of(origin) + dx);
                let track = rows.iter().find(|r| r.visible.y_range().contains(pos.y)).map_or(current.track, |r| r.track.0 as usize);
                if (start, track) != (current.start, current.track) {
                    app.clip_command("playlist.setClip", json!({"clip":clip,"track":track,"start":start,"drag":key}));
                }
            }
            app.session.revision
        });
    }
    // The first click can shorten an automation placement out from under
    // the pointer. Only the second click of that gesture may undo the edit.
    if ui.input(|i| i.pointer.button_clicked(PointerButton::Primary))
        && let Some(added) = app.curves.added.take()
        && added.revision == app.session.revision
        && !app.playlist.ctrl_cut
        && !mods.command
        && !mods.shift
        && matches!(tool, Tool::Draw | Tool::Paint)
        && ui.input(|i| i.pointer.button_double_clicked(PointerButton::Primary) || i.pointer.button_triple_clicked(PointerButton::Primary))
        && let Some(at) = ui.input(|i| i.pointer.interact_pos())
        && added.rect.contains(at)
        && grid.contains(at)
        && ui.ctx().layer_id_at(at) == Some(resp.layer_id)
        && let Some(ClipSource::Automation { index }) = project.clips.get(added.clip).map(|clip| &clip.source)
    {
        app.exec("automation.point", json!({"cancel":true,"drag":added.drag}));
        app.exec("automation.edit", json!({"automation":index}));
        return true;
    }
    let buttons: &[PointerButton] = if tool == Tool::Delete { &[PointerButton::Secondary, PointerButton::Primary] } else { &[PointerButton::Secondary] };
    // An audio handle owns a primary drag even with Delete selected. A secondary drag still erases.
    let erases = |p: &widgets::Press| {
        !p.modifiers.command
            && app.playlist.clip_menu.is_none()
            && if p.button == PointerButton::Primary { handle_press != Some(p.at) } else { !p.modifiers.alt }
    };
    for press in widgets::Sweep::presses_on(ui, &resp, buttons).into_iter().filter(erases) {
        app.playlist.gesture = app.playlist.gesture.wrapping_add(1);
        let key = format!("erase:{}", app.playlist.gesture);
        app.playlist.sweep.press(ui, press, key);
    }
    let (sweeps, clicked, right) = app.playlist.sweep.take(ui, &resp, app.gesture_escape);
    let mut handled = !sweeps.is_empty();
    for sweep in sweeps {
        let rects = app.session.project.clips.iter().map(|c| clip_rect(c).intersect(grid)).collect::<Vec<_>>();
        let gone = widgets::swept_over(ui.ctx(), resp.layer_id, &sweep.path, &rects);
        if !gone.is_empty() {
            app.playlist.selected.clear();
            if app.exec("playlist.removeClips", json!({"clips":gone,"drag":sweep.key,"inSight":true,"alone":sweep.button==PointerButton::Secondary})).is_some()
            {
                app.refresh_clip_hits = true;
            }
        }
    }
    // A secondary click deletes the uppermost clip or its selection. A sweep
    // earlier in this frame can have changed every clip index. Alt opens the menu.
    if let Some(at) = right
        && !mods.alt
        && !mods.command
        && !on_curve
        && let Some(clip) = app.session.project.clips.iter().rposition(|clip| clip_rect(clip).contains(at))
    {
        let selected = std::mem::take(&mut app.playlist.selected);
        let clips = if selected.contains(&clip) { selected } else { vec![clip] };
        app.exec("playlist.removeClips", json!({"clips": clips, "inSight": true}));
        handled = true;
    }
    // Match the lane's painted range even on a partially scrolled row.
    let curve_band = |clip: &Clip| {
        let env = Env::of(ui);
        let look = craft::timeline::ui::ClipLook::of(&StyleCx::of_env(ui.ctx(), &env));
        row_of(clip.track).map(|row| look.inset_clip_band(row.rect))
    };
    let level_at = |band: Rect, y: f32| ((band.bottom() - y) / band.height().max(1.)).clamp(0., 1.);
    for press in widgets::Sweep::presses_on(ui, &resp, &[PointerButton::Primary]) {
        if handle_press == Some(press.at) {
            continue;
        }
        app.playlist.ctrl_cut = press.modifiers.command && !press.modifiers.alt && project.clips.iter().any(|c| clip_rect(c).contains(press.at));
        if (tool == Tool::Slice && !press.modifiers.command) || app.playlist.ctrl_cut {
            app.playlist.knife.press(ui, press, String::new());
            continue;
        }
        if tool == Tool::Mute && !press.modifiers.command && app.playlist.clip_menu.is_none() && !widgets::menu_or_modal_open(ui.ctx()) {
            app.playlist.gesture = app.playlist.gesture.wrapping_add(1);
            let key = format!("mute:{}", app.playlist.gesture);
            app.playlist.muting.press(ui, press, key);
        }
        if !matches!(tool, Tool::Draw | Tool::Select) {
            continue;
        }
        let Some((clip, c)) = project.clips.iter().enumerate().rev().find(|(_, c)| clip_rect(c).contains(press.at)) else {
            continue;
        };

        let grab = tick_of(press.at.x);
        // Keep the edge targets for trimming and stretching. A Shift click that never
        // crosses the drag threshold still toggles a single clip in the lane.
        let edge = ui.ctx().options(|o| o.input_options.max_click_dist);
        let body = press.at.x > x_of(c.start) + edge && press.at.x < x_of(c.end()) - edge;
        // Shift on a step-drawing curve writes held levels. Otherwise a
        // body drag copies any source. Only patterns have a unique variant.
        let step_band = (tool == Tool::Draw && app.session.view.arrange.step_draw && matches!(c.source, ClipSource::Automation { .. }))
            .then(|| curve_band(c))
            .flatten()
            .filter(|band| press.at.y >= band.top());
        if press.modifiers.shift && body && step_band.is_none() && !press.modifiers.command {
            let unique = matches!(c.source, ClipSource::Pattern { .. }) && ui.input(|i| i.key_down(Key::V));
            app.playlist.held_drag = Some(Drag::Copy { clip, grab: grab - c.start as f32, origin: press.at, unique });
        } else if tool == Tool::Draw
            && let ClipSource::Automation { index } = c.source
        {
            if press.modifiers.command && press.modifiers.alt {
                app.playlist.held_drag = Some(Drag::Slip { clip, grab, offset: c.offset });
            } else if let Some(rect) = step_band
                && !press.modifiers.command
            {
                app.playlist.stroke = StepStroke::default();
                app.playlist.held_drag = Some(Drag::Step { clip, automation: index, end: c.end(), tick: grab, level: level_at(rect, press.at.y) });
            }
        }
        app.playlist.gesture = app.playlist.gesture.wrapping_add(1);
    }
    // The sweep owns the primary press across rows. Only a release without a drag toggles
    // a clip. The menu arrow, Ctrl-cut and Shift selection still own their clicks.
    let (muting, mute_click, _) = app.playlist.muting.take(ui, &resp, app.gesture_escape);
    let visible = |c: &Clip| clip_rect(c).intersect(grid);
    for sweep in muting {
        handled = true;
        let now = &app.session.project;
        let rects: Vec<_> = now.clips.iter().map(visible).collect();
        let crossed = widgets::swept_over(ui.ctx(), resp.layer_id, &sweep.path, &rects);
        let Some(first) = crossed.first().and_then(|&i| now.clips.get(i)) else { continue };
        // Use the first clip touched, even when the press was in a gap or the pointer
        // doubles back later. A group expands only after that choice.
        let muted = app.playlist.mute_to.as_ref().filter(|(key, _)| *key == sweep.key).map_or(!first.muted, |(_, to)| *to);
        app.playlist.mute_to = Some((sweep.key.clone(), muted));
        if loopcraft_engine::workspace::grouped(now, crossed.clone(), true).iter().any(|&i| now.clips.get(i).is_some_and(|c| c.muted != muted)) {
            app.clip_command("playlist.muteClips", json!({"clips": crossed, "muted": muted, "drag": sweep.key, "inSight": true}));
        }
    }
    if tool == Tool::Mute
        && !menu_hit
        && !app.playlist.ctrl_cut
        && !mods.command
        && app.playlist.clip_menu.is_none()
        && handle_press.is_none()
        && let Some(at) = mute_click
        && let Some(clip) = app.session.project.clips.iter().rposition(|c| visible(c).contains(at))
    {
        if mods.shift {
            let selected = &mut app.playlist.selected;
            if let Some(index) = selected.iter().position(|&i| i == clip) {
                selected.remove(index);
            } else {
                selected.push(clip);
            }
        } else {
            app.clip_command("playlist.muteClips", json!({"clips": [clip], "inSight": true}));
        }
        handled = true;
    }
    // The lane reports Cut on press, before a click can be distinguished
    // from a multi-track stroke. Use the release for both, so Escape cancels
    // cleanly and a drag never cuts the first clip twice.
    let (strokes, click, _) = app.playlist.knife.take(ui, &resp, app.gesture_escape);
    if let Some(at) = click.filter(|_| !menu_hit && handle_press.is_none() && (tool == Tool::Slice || app.playlist.ctrl_cut))
        && let Some(clip) = app.session.project.clips.iter().rposition(|clip| clip_rect(clip).contains(at))
    {
        app.clip_command("playlist.sliceClip", json!({"clip":clip,"tick":nearest(at.x)}));
        handled = true;
    }
    // Ctrl alone cuts only on click. A drag from the clip is neither a
    // move nor a cut. Ctrl+Alt belongs to Slip from the start of its press.
    if app.playlist.ctrl_cut {
        app.playlist.ctrl_cut = ui.input(|i| i.focused && i.pointer.primary_down());
        return !menu_hit;
    }
    // Delete and the secondary button share the sweep above. Wait for a
    // click's release so Escape can cancel it and a stroke has just one undo.
    if let Some(at) = clicked.filter(|_| tool == Tool::Delete && !mods.command && !menu_hit && handle_press.is_none() && app.playlist.clip_menu.is_none())
        && let Some(clip) = app.session.project.clips.iter().rposition(|clip| clip_rect(clip).contains(at))
    {
        app.playlist.selected.clear();
        if app.exec("playlist.removeClips", json!({"clips":[clip],"inSight":true})).is_some() {
            app.refresh_clip_hits = true;
        }
        handled = true;
    }
    for stroke in strokes {
        handled = true;
        if !stroke.finished() {
            continue;
        }
        let (from, to) = (stroke.origin, stroke.at);
        let (tick, top, bottom) = (nearest(to.x), from.y.min(to.y).max(grid.top()), from.y.max(to.y).min(grid.bottom()));
        let clips = app
            .session
            .project
            .clips
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                let cr = clip_rect(c);
                cr.top() < bottom && cr.bottom() > top && c.start < tick && tick < c.end()
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if !clips.is_empty() {
            app.clip_command("playlist.split", json!({"clips":clips,"tick":tick,"inSight":true,"alone":true}));
        }
    }
    if let Some((from, to)) = app.playlist.knife.stroke() {
        let x = x_of(nearest(to.x));
        let env = Env::of(ui);
        ui.painter().with_clip_rect(grid).line_segment(
            [pos2(x, from.y), pos2(x, to.y)],
            egui::Stroke::new(env.tokens.stroke.medium, egui::Color32::from(craft::theme::Srgba::from(env.tokens.color.accent.indicator))),
        );
    }
    let Some(drag) = app.playlist.held_drag.take() else {
        return handled;
    };
    let Some(pos) = ui.input(|i| i.pointer.interact_pos().filter(|_| i.focused && !i.key_pressed(Key::Escape))) else { return true };
    let held = ui.input(|i| i.pointer.primary_down());
    let key = format!("playlist:{}", app.playlist.gesture);
    match drag {
        Drag::Copy { clip, grab, origin, unique } => {
            if pos.distance(origin) <= ui.ctx().options(|o| o.input_options.max_click_dist) {
                if held {
                    app.playlist.held_drag = Some(drag);
                }
                return handled;
            }
            let Some(c) = project.clips.get(clip) else {
                return true;
            };
            let track = rows.iter().find(|row| row.visible.contains(pos)).map_or(c.track, |row| row.track.0 as usize);
            // A normal copy can stay on its own track when a locked destination
            // refuses the move. A unique drop onto that track must fail atomically.
            let track = if !unique
                && project.tracks.get(track).is_some_and(|row| row.locked)
                && !project.clips.iter().any(|other| other.track == track && other.source == c.source)
            {
                c.track
            } else {
                track
            };
            let start = nearest(pos.x - grab * ppt);
            let command = if unique { "playlist.duplicateUnique" } else { "playlist.duplicateClip" };
            if held {
                app.playlist.held_drag = Some(drag);
                let preview = clip_rect(&Clip { start, track, ..c.clone() });
                if preview.is_positive() {
                    let env = Env::of(ui);
                    ui.painter().with_clip_rect(grid).rect_stroke(
                        preview,
                        env.tokens.shape.radius.sm,
                        egui::Stroke::new(env.tokens.stroke.thin, egui::Color32::from(craft::theme::Srgba::from(env.tokens.color.accent.indicator))),
                        egui::StrokeKind::Inside,
                    );
                }
            } else if (start, track) != (c.start, c.track)
                && let Some(copy) = app.clip_command(command, json!({"clip":clip,"start":start,"track":track})).and_then(|v| v["clip"].as_u64())
            {
                app.playlist.selected = vec![copy as usize];
            }
        }
        Drag::Slip { clip, offset, grab } => {
            if let Some(c) = project.clips.get(clip)
                && let ClipSource::Automation { index } = c.source
                && let Some(curve) = project.automation.get(index)
            {
                let room = curve.end().saturating_sub(c.len);
                let to = (offset as f32 - (tick_of(pos.x) - grab)).clamp(0., room as f32).round() as u32;
                if to != c.offset {
                    app.clip_command("playlist.setClip", json!({"clip":clip,"offset":to,"drag":key}));
                }
            }
            if held {
                app.playlist.held_drag = Some(drag);
            }
        }
        Drag::Step { clip, automation, end, tick, level } => {
            let Some(c) = project.clips.get(clip) else {
                return true;
            };
            let Some(band) = curve_band(c) else { return true };
            let (to, now) = (tick_of(pos.x), level_at(band, pos.y));
            // Drawing may resize the placement. Keep the bounds from the press for the whole stroke.
            let over = |x: f32| {
                let x = x.clamp((c.start as f32 - 0.5).max(0.), end as f32 + 0.5);
                (x, if to == tick { now } else { level + (now - level) * (x - tick) / (to - tick) })
            };
            let lines = |at| bars.grid_lines(at, |section| playlist_cell(snap, ppt, section));
            let crossed = autocurve::crossings(over(tick), over(to), lines);
            let curve = app.session.project.automation.get(automation).map_or(&[][..], |auto| &auto.points);
            let (mut wrote, mut short) = (false, false);
            for (line, at) in crossed.into_iter().filter(|(line, _)| (c.start..=end).contains(line)) {
                let fits = app.playlist.stroke.add(line.saturating_sub(c.start).saturating_add(c.offset), at, mods.shift, |a, b| autocurve::room(curve, a, b));
                (wrote, short) = (wrote || fits, short || !fits);
            }
            if wrote {
                app.exec("automation.draw", json!({"automation":automation,"points":app.playlist.stroke.points(),"drag":key}));
            }
            if short {
                autocurve::full(app);
            }
            if held {
                app.playlist.held_drag = Some(Drag::Step { clip, automation, end, tick: to, level: now });
            }
        }
    }
    true
}
