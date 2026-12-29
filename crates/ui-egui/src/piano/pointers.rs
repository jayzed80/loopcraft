//! Project-specific gestures on the shared roll. Resolve each press against the notes
//! it actually touched. Craft handles the ordinary note edits, keyboard and audition.
use super::*;
use craft::behavior::{CursorIcon, CursorPriority};
use craft::ui::value_drag::Slider;
use loopcraft_engine::pianoroll::stretched;

/// A placement by Draw: one note, or all the notes of the stamp.
pub(super) struct NewNotes {
    pub channel: usize,
    pub pattern: usize,
    pub start: u32,
    pub key: u8,
    pub indexes: Vec<usize>,
}

pub(super) fn carry_draw(app: &mut LoopcraftApp, out: &mut PianoRollOutput, in_key: impl Fn(u8) -> u8) {
    let Some(placed) = app.piano.placed.take() else { return };
    let ctx = out.response.ctx.clone();
    let cancel = app.gesture_escape || app.session.view.piano.tool != Tool::Draw;
    app.piano.placed = placed.follow(&ctx, app.session.revision, cancel, |placed, drag, pos, dx, held| {
        if (placed.channel, placed.pattern) != (app.session.channel, app.session.pattern) {
            return app.session.revision;
        }
        let step = if craft::ui::runtime::pointer::mods(&ctx).alt { 1 } else { snap_step(app, app.session.project.bar_ticks()) };
        let start = grid::snap(placed.start as f32 + dx / app.piano.px_per_tick() + step as f32 / 2., step.max(1));
        let key = (0..=127)
            .filter_map(|k| {
                let row = out.key_row(k)?;
                Some((k, (pos.y - pos.y.clamp(row.min, row.max)).abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(placed.key, |(key, _)| in_key(key));
        let project = &app.session.project;
        let current = project
            .channels
            .get(placed.channel)
            .and_then(|channel| shown(project, placed.pattern, channel.id))
            .and_then(|notes| notes.get(*placed.indexes.first()?));
        if current.is_none_or(|n| (n.start, n.key) == (start, key)) {
            return app.session.revision;
        }
        let params = json!({"channel":placed.channel,"indexes":placed.indexes,"drag":drag,
            "dstart":i64::from(start)-i64::from(placed.start),"dkey":i64::from(key)-i64::from(placed.key)});
        if app.exec("note.edit", params).is_some() {
            app.piano.held.keep(&app.session.project);
            out.audition = Some(held.then_some((key, placed.indexes.first().map(|id| *id as u64))));
        }
        app.session.revision
    });
}

pub(super) enum Drag {
    Resize,
    Select { origin: Pos2 },
}

/// The primary button pressed on a note's right edge: a resize begins from it once the pointer
/// crosses a grid line (or drags), on the notes as they were when it landed.
#[derive(Clone)]
pub(super) struct EdgePress {
    /// Where the press landed, on the screen and in ticks (so a scroll does not move it).
    at: Pos2,
    tick: f32,
    /// The note it landed on, by index.
    index: usize,
    /// Pressed with Ctrl: a drag from it selects, not resizes, but let go where it was pressed it
    /// is still a click on the note, by the modifiers it is let go with. With Shift too, the box
    /// adds to the selection instead of replacing it.
    ctrl: bool,
    /// Only the second press tells of a double click. Its release can arrive a frame later.
    double: bool,
    /// The channel and pattern it landed in.
    within: (usize, usize),
    /// The selection as the press makes it (with the Shift it was made with), and the notes it
    /// resizes: that selection when the note is in it, the note alone otherwise.
    selected: Vec<usize>,
    group: Vec<usize>,
    /// The channel (by id) and all its notes in the pattern as the press found them: the
    /// snapshot of the resize it begins.
    notes: (u32, Vec<Note>),
}

/// How far into a note from its right end a press resizes it rather than moves it, in points.
const EDGE: f32 = 5.;

/// Whether `x` lies on the right edge of the note drawn in `rect`, where a press resizes it.
fn on_edge(rect: Rect, x: f32) -> bool {
    x > rect.right() - EDGE
}

/// A drag of the stretch handle at the end of the selection, as the press found the notes.
pub(super) struct Stretch {
    /// The channel (by id) and pattern, and all the channel's notes there: the indexes
    /// name the same notes only while these are so.
    within: (u32, usize),
    list: Vec<Note>,
    /// The selected notes' indexes.
    indexes: Vec<usize>,
    /// Where the press landed, along the ruler: a release on the grid line it snaps to changes nothing.
    at: f32,
    /// Pending end and snap step, while the pointer is held away from the start.
    pending: Option<(u32, u32)>,
}

impl Stretch {
    /// Present the pending notes to the roll without writing anything to the project.
    pub(super) fn preview(&self, rolled: &mut [PianoNote], notes: &[Note], within: (u32, usize)) {
        let Some((end, step)) = self.pending.filter(|_| self.within == within && self.list == notes) else { return };
        let held: Vec<_> = self.indexes.iter().filter_map(|&i| notes.get(i).cloned()).collect();
        let shown = stretched(&held, end.min(MAX_TICK), step);
        for (&i, note) in self.indexes.iter().zip(shown) {
            if let Some(item) = rolled.get_mut(i) {
                (item.start, item.len) = (at(note.start), at(note.len));
            }
        }
    }
}
/// How much longer a resize makes the notes `held` (by index) when it makes note `index` end at
/// the tick `end`, and the length each gets: they all change by as much as it does, and none is
/// shorter than `shortest` (a grid cell; a note already shorter keeps its length) or longer than
/// [`MAX_TICK`], as `note.edit` has it.
fn resized(held: &[(usize, Note)], index: usize, end: u32, shortest: u32) -> (i64, Vec<(usize, u32)>) {
    let Some((_, grabbed)) = held.iter().find(|(j, _)| *j == index) else { return (0, Vec::new()) };
    let fit = |n: &Note, len: i64| len.clamp(i64::from(shortest.min(n.len).max(1)), i64::from(MAX_TICK)) as u32;
    let delta = i64::from(fit(grabbed, i64::from(end) - i64::from(grabbed.start))) - i64::from(grabbed.len);
    (delta, held.iter().map(|(j, n)| (*j, fit(n, i64::from(n.len) + delta))).collect())
}

/// Commits the resize that makes note `index` of the notes `held` (by index, in `channel`) end
/// at the tick `end`, on a grid `step` ticks wide: one command for them all, `shortest` stopping
/// each note at a grid cell. The length given to it is the one new notes get.
fn commit_resize(app: &mut LoopcraftApp, channel: usize, held: &[(usize, Note)], index: usize, end: u32, step: u32) {
    let (dlen, lengths) = resized(held, index, end, step);
    if let Some((_, len)) = lengths.iter().find(|(j, _)| *j == index) {
        app.piano.note_len = *len;
    }
    if held.iter().zip(&lengths).any(|((_, n), (_, len))| n.len != *len) {
        let indexes: Vec<usize> = held.iter().map(|(j, _)| *j).collect();
        app.exec("note.edit", json!({"channel": channel, "indexes": indexes, "dlen": dlen, "shortest": step}));
    }
}

/// The tick where the phrase the `notes` make ends: the last end among them.
fn phrase_end(notes: &[Note]) -> Option<u32> {
    notes.iter().map(|n| n.start.saturating_add(n.len)).max()
}

/// Stretches the notes `indexes` of `channel` as a phrase to end at the tick `end`, never shorter
/// than `shortest` (a grid cell): one command, one undo step ([`stretched`] says how).
fn commit_stretch(app: &mut LoopcraftApp, channel: usize, indexes: &[usize], end: u32, shortest: u32) {
    app.exec("note.stretch", json!({"channel": channel, "indexes": indexes, "end": end.min(MAX_TICK), "shortest": shortest}));
}

/// Settle grid and lane gestures. Only a plain secondary click released
/// on an empty cell asks for the note tools.
pub(super) fn apply(app: &mut LoopcraftApp, ui: &mut Ui, out: &mut PianoRollOutput, ruler: Rect, area: Rect, axis: &TimeAxis) -> bool {
    let project = app.session.project.clone();
    let (channel, pattern) = (app.session.channel, app.session.pattern);
    let Some(ch) = project.channels.get(channel) else { return false };
    let notes = shown(&project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
    let area = area.intersect(out.response.rect);
    let lane_top = out.lane_corner.as_ref().map_or(area.bottom(), |c| c.response.rect.top());
    let grid = area.with_max_y(lane_top);
    let lane = area.with_min_y(lane_top);
    let mut resp = out.response.clone();
    resp.interact_rect = grid.intersect(ui.clip_rect());
    let x_of = |tick: f32| axis.x_of(grid::tick(tick), grid.left());
    let tick_of = |x: f32| grid::app_tick(axis.tick_at(x, grid.left()));
    let row = app.session.view.piano.key_height;
    let top = app.piano.top_key;
    // Keep the host's edge, box and eraser gestures on the exact rows the roll
    // painted. Never let a selection extending past the keyboard reach a hidden pitch.
    let keyboard = app.session.view.piano.keyboard_range.map(|_| std::array::from_fn::<_, 128, _>(|key| out.key_row(key as u8)));
    let note_rect = |n: &Note| {
        if let Some(rows) = &keyboard {
            let Some(Some(y)) = rows.get(usize::from(n.key)) else { return Rect::NOTHING };
            return Rect::from_min_max(pos2(x_of(n.start as f32), y.min), pos2(x_of(n.start.saturating_add(n.len) as f32), y.max));
        }
        let y = grid.top() + (top - f32::from(n.key)) * row;
        Rect::from_min_max(pos2(x_of(n.start as f32), y), pos2(x_of(n.start.saturating_add(n.len) as f32), y + row))
    };
    let tool = app.session.view.piano.tool;
    let bar = project.bar_ticks();
    let step = snap_step(app, bar);
    let snap_with = |alt: bool| if alt { 1 } else { step };
    let nearest_on = |x: f32, cell: u32| grid::snap(tick_of(x) + cell as f32 / 2., cell.max(1));
    let modifiers = ui.input(|i| i.modifiers);
    let escaped = app.gesture_escape || ui.input(|i| i.key_pressed(Key::Escape) || !i.focused);
    let buttons: &[PointerButton] = if tool == Tool::Delete { &[PointerButton::Secondary, PointerButton::Primary] } else { &[PointerButton::Secondary] };
    for press in widgets::Sweep::presses_on(ui, &resp, buttons).into_iter().filter(|p| !p.modifiers.command) {
        app.piano.stroke = app.piano.stroke.wrapping_add(1);
        app.piano.sweep.press(ui, press, format!("erase:{}", app.piano.stroke));
    }
    let (sweeps, clicked, right) = app.piano.sweep.take(ui, &resp, app.gesture_escape);
    if tool == Tool::Delete || !sweeps.is_empty() || app.piano.sweep.at().is_some() {
        out.erase.clear();
    }
    for swept in sweeps {
        let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
        let rects: Vec<_> = live.iter().map(|n| note_rect(n).intersect(grid)).collect();
        let gone = widgets::swept_over(ui.ctx(), resp.layer_id, &swept.path, &rects);
        if !gone.is_empty() {
            app.piano.selected.clear();
            app.exec("note.removeMany", json!({"channel":channel,"indexes":gone,"drag":swept.key}));
        }
    }
    // A sweep owns the whole gesture, including its release. A plain click
    // deletes only on release, when we know it did not become a sweep.
    let delete = clicked.filter(|_| tool == Tool::Delete && !modifiers.command);
    let mut right_empty = false;
    if let Some(at) = right.or(delete) {
        let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
        if let Some(i) = live.iter().rposition(|n| note_rect(n).contains(at)) {
            // Right-click removes the selection. A Delete-tool click takes
            // only its target, just as a short eraser stroke would.
            let group = if right.is_some() { app.piano.group(i) } else { vec![i] };
            app.piano.selected.clear();
            app.exec("note.removeMany", json!({"channel":channel,"indexes":group}));
        } else {
            right_empty = right.is_some();
        }
    }
    resp.interact_rect = lane.intersect(ui.clip_rect());
    let kind = app.piano.lane;
    let name = kind.names().1;
    // The lane's value at height `y`. Near the centre line, pan and pitch settle on it.
    let frac_at = |y: f32| {
        let frac = ((lane.bottom() - y) / lane.height().max(f32::EPSILON)).clamp(0.0, 1.0);
        if kind.bipolar() && (frac - 0.5).abs() < 0.05 { 0.5 } else { frac }
    };
    // Pressed with Shift, a drag sweeps: every note whose handle its path crosses, up to where it
    // is let go, takes the value where the press landed, all in one undo step.
    for press in widgets::Sweep::presses_on(ui, &resp, &[PointerButton::Primary]) {
        app.piano.lane_shift = press.modifiers.shift;
        if press.modifiers.shift {
            app.piano.stroke = app.piano.stroke.wrapping_add(1);
            app.piano.lane_level = frac_at(press.at.y);
            let key = format!("{name}:{}", app.piano.stroke);
            app.piano.lane_sweep.press(ui, press, key);
        }
    }
    // A sweep's release is no click: only the click `take` tells of edits a single note.
    let (all_swept, click, _) = app.piano.lane_sweep.take(ui, &resp, app.gesture_escape);
    if (app.piano.lane_shift && click.is_none()) || !all_swept.is_empty() {
        out.level = None;
    }
    // The stretch of `a`..`b` the pointer spent in the lane's height, as the span of x it covered there.
    let in_lane = |&(a, b): &(Pos2, Pos2)| {
        let dy = b.y - a.y;
        let (from, to) = if dy == 0.0 {
            if !lane.y_range().contains(a.y) {
                return None;
            }
            (0.0, 1.0)
        } else {
            let (top, bottom) = ((lane.top() - a.y) / dy, (lane.bottom() - a.y) / dy);
            (top.min(bottom).max(0.0), top.max(bottom).min(1.0))
        };
        let x = |t: f32| a.x + (b.x - a.x) * t;
        (from <= to).then(|| x(from).min(x(to))..=x(from).max(x(to)))
    };
    for swept in all_swept {
        // Only stems the lane shows, crossed while the pointer was in it: none scrolled behind the
        // keyboard, none passed over in the grid above.
        let spans: Vec<_> = swept.path.iter().filter_map(in_lane).collect();
        let crossed = |n: &Note| {
            let x = x_of(n.start as f32);
            lane.x_range().contains(x) && spans.iter().any(|span| span.contains(&x))
        };
        let indexes: Vec<usize> = notes.iter().enumerate().filter(|(_, n)| crossed(n)).map(|(i, _)| i).collect();
        if !indexes.is_empty() {
            app.exec("note.props", json!({"channel": channel, "indexes": indexes, name: kind.level(app.piano.lane_level), "drag": swept.key}));
        }
    }

    if !ui.input(|i| i.pointer.primary_down()) {
        app.piano.lane_shift = false;
    }
    // The framework handles ordinary note input. An edge press may cross a grid cell
    // before a drag is recognized, or be released in a frame with a second press.
    let events = ui.input(|i| {
        i.raw
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers } => Some((*pos, *pressed, *modifiers)),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    // Craft can finish a drag on the same pass as the next press. That
    // commit still belongs to the press that preceded the new one.
    let finishing_claim = app.piano.claimed && matches!(out.edit, Some(EditEvent::Commit { .. }));
    let mut edge_used = app.piano.edge_press.is_some() || app.piano.band_base.is_some();
    let mut stretch_used = app.piano.stretching.is_some();
    let mut requested = None;
    let selected: Vec<_> = app.piano.selected.iter().filter_map(|&i| notes.get(i).cloned()).collect();
    let end = phrase_end(&selected);
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let mut shown_end = end;
    if let Some(stretch) = &mut app.piano.stretching {
        let cell = snap_with(modifiers.alt);
        stretch.pending = pointer.map(|p| nearest_on(p.x, cell)).filter(|&tick| tick != nearest_on(stretch.at, cell)).map(|tick| (tick, cell));
        if let Some((to, step)) = stretch.pending {
            shown_end = phrase_end(&stretched(&selected, to.min(MAX_TICK), step));
        }
    }
    let handle = shown_end.map(|end| Rect::from_center_size(pos2(x_of(end as f32), ruler.center().y), vec2(ruler.height(), ruler.height())));
    app.piano.stretch_focus = false;
    if let Some((end, rect)) = end.zip(handle).filter(|(_, rect)| rect.intersects(ruler)) {
        let cell = tool_grid(app, &project);
        let label = readout::beat_place(shown_end.unwrap_or(end), project.beat_ticks(), bar);
        let slider = Slider::new(Bind::given(f64::from(end)), 0.0..=f64::from(MAX_TICK))
            .automation_key("piano.stretch")
            .label("Stretch selection")
            .value_text(label)
            .step(f64::from(cell))
            .tooltip("Stretch selection. Drag or use Left and Right, Ctrl for a bar")
            .show_at(ui, rect);
        app.piano.stretch_focus = craft::ui::runtime::focus::is_focused(ui.ctx(), slider.response.id);
        // Pointer edits follow the time axis, not the width of the thumb. A drag
        // commits only on release. Keys and accessibility actions move one step.
        if !stretch_used && events.is_empty() {
            let value = slider.events.iter().rev().find_map(EditEvent::value);
            // A keyboard nudge is relative to the phrase end, which may not
            // itself fall on a multiple of the slider step. Only the focused
            // slider's actual edits take the key, leaving other bindings alone.
            let (by, whole_bar) = app.piano.stretch_key.take().filter(|_| app.piano.stretch_focus && value.is_some()).unwrap_or_default();
            let step = if whole_bar { bar } else { cell };
            let to = match by {
                1 => Some(end.saturating_add(step)),
                -1 => Some(end.saturating_sub(step)),
                _ => value.map(|v| v.round() as u32),
            };
            if let Some(to) = to.filter(|&to| to != end) {
                let indexes = app.piano.selected.clone();
                commit_stretch(app, channel, &indexes, to, cell);
                let point = phrase_end(&stretched(&selected, to.min(MAX_TICK), cell)).unwrap_or(end) as f32;
                let page = grid.width() / app.piano.px_per_tick();
                let margin = (cell as f32).min(page / 4.);
                app.piano.view.start = grid::tick(app.piano.scroll().min(point - margin).max(point + margin - page).max(0.0));
            }
        }
    }
    let max_click = ui.ctx().options(|o| o.input_options.max_click_dist);
    for (at, pressed, mods) in events {
        if pressed {
            app.piano.claimed = false;
            app.piano.move_anchor = None;
            if ui.ctx().layer_id_at(at) != Some(resp.layer_id) {
                continue;
            }
            if handle.is_some_and(|rect| rect.intersect(ruler).contains(at)) {
                app.piano.stretching =
                    Some(Stretch { within: (ch.id, pattern), list: notes.to_vec(), indexes: app.piano.selected.clone(), at: at.x, pending: None });
                stretch_used = true;
                continue;
            }
            if !grid.contains(at) {
                continue;
            }
            let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
            if mods.command {
                edge_used = true;
                let selection = if mods.shift { app.piano.selected.iter().copied().collect() } else { HashSet::new() };
                let mut held = Held::default();
                held.keep(&app.session.project);
                app.piano.band_base = Some((selection, held));
                app.piano.drag = Some(Drag::Select { origin: at });
            }
            if !matches!(tool, Tool::Draw | Tool::Paint | Tool::Select) {
                continue;
            }
            let Some((index, n)) = live.iter().enumerate().rev().find(|(_, n)| note_rect(n).contains(at)) else { continue };
            if !on_edge(note_rect(n), at.x) {
                app.piano.move_anchor = Some((index as u64, n.key));
                continue;
            }
            let selected = app.piano.pressed(index, mods.shift);
            let group = if selected.contains(&index) { selected.clone() } else { vec![index] };
            app.piano.edge_press = Some(EdgePress {
                at,
                tick: tick_of(at.x),
                index,
                ctrl: mods.command,
                double: out.open == Some(index as u64),
                within: (channel, pattern),
                selected,
                group,
                notes: (ch.id, live.to_vec()),
            });
            edge_used = true;
        } else {
            let cell = snap_with(mods.alt);
            let tick = nearest_on(at.x, cell);
            let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
            if let Some(stretch) =
                app.piano.stretching.take().filter(|s| !escaped && s.within == (ch.id, pattern) && s.list == live && nearest_on(s.at, cell) != tick)
            {
                commit_stretch(app, channel, &stretch.indexes, tick, cell);
            }
            let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
            let boxed = if let Some(Drag::Select { origin }) = app.piano.drag.take()
                && let Some((mut keep, mut held)) = app.piano.band_base.take()
                && origin.distance(at) > ui.ctx().options(|o| o.input_options.max_click_dist)
                && !escaped
            {
                if held.stale(&app.session.project, |a, b| shown(a, pattern, ch.id) == shown(b, pattern, ch.id)) {
                    keep.clear();
                }
                let band = Rect::from_two_pos(origin, at);
                app.piano.selected = live.iter().enumerate().filter(|(i, n)| keep.contains(i) || note_rect(n).intersects(band)).map(|(i, _)| i).collect();
                out.select = None;
                out.place.clear();
                out.edit = None;
                true
            } else {
                false
            };
            if let Some(press) = app
                .piano
                .edge_press
                .take()
                .filter(|press| !escaped && !boxed && press.within == (channel, pattern) && press.notes.0 == ch.id && press.notes.1 == live)
            {
                let crossed = tick != grid::snap(press.tick + cell as f32 / 2., cell);
                if !press.ctrl && crossed {
                    let held = press.group.iter().filter_map(|&i| Some((i, press.notes.1.get(i)?.clone()))).collect::<Vec<_>>();
                    app.piano.selected = press.selected;
                    commit_resize(app, channel, &held, press.index, tick, cell);
                } else if !mods.command {
                    if !mods.shift && (mods.alt || press.double || ui.input(|i| i.pointer.button_double_clicked(PointerButton::Primary))) {
                        app.piano.selected = app.piano.group(press.index);
                        requested = Some(app.piano.selected.clone());
                    } else {
                        app.piano.selected = app.piano.pressed(press.index, mods.shift);
                    }
                }
            }
        }
    }
    if escaped {
        app.piano.edge_press = None;
        app.piano.stretching = None;
        app.piano.drag = None;
        app.piano.band_base = None;
    }
    if let Some(press) = &app.piano.edge_press
        && !press.ctrl
        && ui.input(|i| {
            i.pointer.interact_pos().is_some_and(|pos| press.at.distance(pos) > max_click || nearest_on(press.at.x, step) != nearest_on(pos.x, step))
        })
    {
        app.piano.drag = Some(Drag::Resize);
    }
    // Where a press would resize (a note's right edge, with Draw, Paint or Select and without
    // Ctrl, which selects), the pointer is the left-right arrow, and it stays so while held.
    // The roll's own hover and drag pointers (the hand) give way to it.
    let hovered_edge = || {
        let Some(at) = ui.input(|i| i.pointer.hover_pos().filter(|_| !i.pointer.any_down())) else { return false };
        let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
        matches!(tool, Tool::Draw | Tool::Paint | Tool::Select)
            && !modifiers.command
            && grid.intersect(ui.clip_rect()).contains(at)
            && ui.ctx().layer_id_at(at) == Some(resp.layer_id)
            && live.iter().rev().find(|n| note_rect(n).contains(at)).is_some_and(|n| on_edge(note_rect(n), at.x))
    };
    let priority = if app.piano.edge_press.as_ref().is_some_and(|press| !press.ctrl) {
        Some(CursorPriority::Drag)
    } else {
        hovered_edge().then_some(CursorPriority::Part)
    };
    if let Some(priority) = priority {
        craft::ui::runtime::cursor::request(ui.ctx(), CursorIcon::ResizeHorizontal.into(), priority);
    }
    // Keep the additive box live for shortcuts while held. Discard only its
    // saved indexes if the note list changes underneath the pointer.
    if let Some(Drag::Select { origin }) = app.piano.drag
        && let Some((keep, held)) = &mut app.piano.band_base
        && let Some(to) = pointer.filter(|at| origin.distance(*at) > max_click)
    {
        if held.stale(&app.session.project, |a, b| shown(a, pattern, ch.id) == shown(b, pattern, ch.id)) {
            keep.clear();
        }
        let band = Rect::from_two_pos(origin, to);
        let live = shown(&app.session.project, pattern, ch.id).map_or(&[][..], Vec::as_slice);
        app.piano.selected = live.iter().enumerate().filter(|(i, n)| keep.contains(i) || note_rect(n).intersects(band)).map(|(i, _)| i).collect();
        out.select = None;
        out.edit = None;
        out.place.clear();
    }
    if edge_used {
        app.piano.claimed = true;
        out.edit = None;
        out.select = None;
        out.open = None;
        out.mute = None;
        out.slice = None;
        out.place.clear();
    }
    // A fast drag can be recognized by the roll a pass after the release
    // that settled our box. Leave keyboard edits (Set) independent of it.
    if finishing_claim || (app.piano.claimed && !matches!(out.edit, Some(EditEvent::Set { .. }))) {
        out.edit = None;
    }
    if stretch_used {
        out.ruler = None;
    }
    if let Some(selection) = requested {
        let live = shown(&app.session.project, pattern, ch.id).cloned().unwrap_or_default();
        if selection.iter().all(|&i| live.get(i) == notes.get(i)) {
            app.piano.select(selection, &app.session.project);
            open_props(app, &live);
        }
    }
    right_empty
}
