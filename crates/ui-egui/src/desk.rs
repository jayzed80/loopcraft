//! The desk bar along the top of the window, two rows read left to right. Row one: the project
//! well, the transport, the tempo, the metronome and recording switches, the song position, the
//! output monitor with the engine's load, undo and redo, and the quick actions. Row two: the menus,
//! master volume and pitch, the song position slider, typing keyboard and step edit, snap, the
//! pattern selector, the window buttons and the hint well. With custom chrome the bar is the
//! window's title bar (its empty part moves the window, the captions sit at its end); with the
//! system's chrome it is the shell's fixed options bar.
//!
//! When the window is too narrow, groups leave whole in production's give-way order (the lowest
//! `fit_rank` first): on row one the load graph, the monitor, the actions, the history, the
//! metronome, then the position; on row two the seek slider, the modes, the pitch, then the volume
//! (which takes the pitch with it). At the smallest sizes the window shortcuts can also give way
//! to the menus. The transport, tempo, snap and pattern selector never leave by rank. A group hidden
//! in View ▸ Toolbars is not built at all.
//!
//! Command controls follow the command state and edit through the command path. The bar replays while
//! nothing on it changes. The position, the monitor, the load, the seek slider and the hint run in
//! rooms of their own, so a playing song does not lay out the rest.

use std::num::NonZeroU8;

use craft::audio::ui::load::LoadHistory;
use craft::audio::ui::meter::{LevelMeter, MeterLook, MeterZones};
use craft::audio::ui::response::{PlotAxis, PlotCurve, PlotInk, PlotKind, ResponsePlot};
use craft::behavior::{Axis, DragModifier, DragModifiers, EditEvent, NavShape, Proposal, Roving};
use craft::theme::variant::Tone;
use craft::theme::{Size, Variant};
use craft::timeline::ui::timecode::toolbar_clock;
use craft::timeline::ui::{TransportBar, TransportButton};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::buttons::{Button, ButtonFrame, FILLED, IconButton, SwitchTones};
use craft::ui::contract::{
    Bind, Gap, LeastWidth, LiveRoom, MemoProps, MemoView, Pad, PadEdges, Props as _, Show as _, ShowContainer as _, Sizing, ThemeScope, TooltipSpec, WrapWidth,
};
use craft::ui::controls::disclosure::{DisclosureGlyph, DropdownArrow};
use craft::ui::display::{Divider, Elide, Shade, Text};
use craft::ui::layout::RowUnitCount;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::HAlign;
use craft::ui::runtime::env::{Env, WheelScope, with_env};
use craft::ui::runtime::frame::request_repaint;
use craft::ui::runtime::open::{OpenRequest, request_open};
use craft::ui::shell::TitleBar;
use craft::ui::style::{GlyphRole, SurfaceKind, TrackFill, TypeRole};
use craft::ui::text::{NumberFace, NumberField, StepArrows};
use craft::ui::value_drag::{AngleDial, DialDrag, DialFill, DialSize, Slider, SliderThumb};
use egui::Ui;
use loopcraft_engine::{LINKS, prefs};
use loopcraft_project::{MASTER_PITCH, STEP, TEMPO_RANGE};
use serde_json::{Value, json};

use crate::glyphs::Icon;
use crate::theme::{Part, fine};
use crate::toolbar::{WARN, cents};
use crate::widgets::{built_apart, hash_of, kept, live_pass};
use crate::{LoopcraftApp, gesture, menus, mixer, patterns};

/// Degrees either side of noon, for three quarters of a turn in all.
const DIAL_SWEEP: f64 = 135.0;

/// The project well in the options bar, and in the title bar where it also takes up
/// the empty start inset so Play and the recording keys keep their places.
const PROJECT_WELL: LeastWidth = LeastWidth::Points(305);
const TITLE_PROJECT_WELL: LeastWidth = LeastWidth::Points(315);

/// Keep the selector at its original width so a long pattern name cannot hide the master controls.
const PATTERN_WELL: LeastWidth = LeastWidth::Points(104);

/// Enough for a clock reading, so the ranked groups leave before the hint becomes an ellipsis.
const CLOCK_WELL: LeastWidth = LeastWidth::Points(48);

/// Room for File, Edit, Add and the overflow button in the compact desk.
const MENU_WELL: LeastWidth = LeastWidth::Points(152);
/// Keep the master dials aligned under the project well when all menu titles fit.
const OPEN_MENU_WELL: LeastWidth = LeastWidth::Points(279);
const TITLE_MENU_WELL: LeastWidth = LeastWidth::Points(289);

/// Below this width, the menu well and the permanent controls no longer fit beside the window keys.
const COMPACT_DESK: LeastWidth = LeastWidth::Points(640);

/// Room for the full desk including the monitor, its history, and quick actions. Measure
/// the whole row, so a group cannot shrink when its own neighbours grow.
const FULL_DESK: LeastWidth = LeastWidth::Points(1440);
fn full_desk(ui: &Ui) -> bool {
    ui.max_rect().width() >= FULL_DESK.points(&Env::of(ui).tokens)
}

/// The room of the line after a group of the full desk.
const GROUP_RULE: LeastWidth = LeastWidth::Points(7);

/// The production song position and snap controls in the full desk.
const SEEK_WELL: LeastWidth = LeastWidth::Points(205);
const SNAP_WELL: LeastWidth = LeastWidth::Points(68);

/// The output meter slot in the production desk. Both lanes fill the available width.
const PEAK_WELL: LeastWidth = LeastWidth::Points(77);
const SCOPE_WELL: LeastWidth = LeastWidth::Points(86);
/// The engine's load, its memory and the graph of its last readings.
const LOAD_WELL: LeastWidth = LeastWidth::Points(140);

/// The scale dots round the pitch dial: production's 20 ticks.
const PITCH_DOTS: u8 = 20;
/// The peak lanes' scale in dB: production's meter scale, red above full scale only.
const LANE_RANGE: std::ops::RangeInclusive<f32> = -48.0..=6.0;

/// The desk bar: in the title bar with custom chrome, else in the shell's options bar the hub shows
/// it in (`ui`). Called once per pass by the hub.
pub(crate) fn desk_bar(app: &mut LoopcraftApp, ui: &mut Ui) {
    if app.chrome {
        // The title bar owns the window's drag, its double-click maximise and the captions at its end;
        // its Close is only reported, so the app's exit path asks about unsaved changes.
        // The desk bar supplies its own end insets. Occupied edges keep their caption or traffic light space.
        let bar = TitleBar::new();
        let bar = if ui.available_width() < COMPACT_DESK.points(&Env::of(ui).tokens) { bar } else { bar.edge_pad(Pad::None) };
        let close = bar.show_fitted(ui, |ui, _| rows(app, ui), |_, _| {}).close_requested;
        if close {
            app.invoke("file.exit");
        }
    } else {
        rows(app, ui);
    }
}

/// A readout whose values change while the bar around it stays.
type Readout = (&'static str, fn(&mut LoopcraftApp, &mut Ui));
const POSITION: Readout = ("position", position);
const SCOPE: Readout = ("scope", scope);
const PEAKS: Readout = ("peaks", peaks);
const LOAD: Readout = ("load", load);
const SEEK: Readout = ("seek", |app, ui| seek(app, ui, Stack::new().width(SEEK_WELL), Sizing::FillWidth));
const HINT: Readout = ("hint", hint);

fn readout_room((name, _): Readout) -> LiveRoom {
    LiveRoom::new(("desk.readout", name))
}

/// Leaves the room of `readout` where it stands in the bar.
fn leave_room(app: &mut LoopcraftApp, ui: &mut Ui, readout: Readout) {
    readout_room(readout).reserve(ui, |ui| readout.1(app, ui));
}

/// The bar, laid out again only when something on it changes, then its readouts in the rooms it left them.
fn rows(app: &mut LoopcraftApp, ui: &mut Ui) {
    // The seek slider of a smaller desk stands in the bar, which follows it by the pixel. The margin covers the bar's own insets.
    let seek = (ui.max_rect().width() < FULL_DESK.points(&Env::of(ui).tokens) + 64.0).then(|| {
        let (tick, len) = song_place(app);
        ((tick / len * 512.0) as u32, len as u32)
    });
    let session = &app.session;
    let (project, view) = (&session.project, &session.view);
    let shown = (
        (&session.path, session.dirty, &project.title, app.chrome),
        (seek, session.song_mode, app.transport.playing, app.recording, session.record.remember_start, session.record.precount_bars),
        (project.tempo.to_bits(), session.half_speed, session.half_speed_suspended().is_some()),
        (project.mixer.first().map(|master| master.volume.to_bits()), project.master_pitch.to_bits()),
        (view.snap.label(), session.pattern, project.patterns.get(session.pattern).map(|pattern| &pattern.name)),
        (view.playlist, view.piano_roll, view.channel_rack, view.mixer, view.browser, view.tools.picker.is_some()),
        // The groups hidden in View ▸ Toolbars.
        prefs::revision(),
    );
    let shown = hash_of(shown);
    // Two rows: `NonZeroU8::MIN` is one, and one more makes the second.
    let two = NonZeroU8::MIN.saturating_add(1);
    // Home and End belong to each master dial and the seek slider. A roving group around
    // both rows would move focus to the first or last button instead.
    built_apart(|| Bar::new("Desk", BarKind::Tool).rows(two).pad(Pad::None).tab_stops()).show(ui, |ui, _| {
        kept(app, ui, "desk.upper", shown, upper_row);
        // Count the window keys at their own width before the lower-ranked groups leave.
        // Otherwise the keys keep the narrow space left beside the seek slider after it goes.
        with_env(
            ui,
            |overrides| {
                overrides.values.set(RowUnitCount::Asked);
            },
            |ui| kept(app, ui, "desk.lower", shown, lower_row),
        );
    });
    for readout in [POSITION, SCOPE, PEAKS, LOAD, SEEK, HINT] {
        readout_room(readout).show(ui, |ui| readout.1(app, ui));
    }
}

/// Runs the replayed row `ui` is in for [`SETTLES`] more frames after a pause or a resize. A row centres its groups on
/// the height they took in its last run, so its first layouts are not the one to keep.
fn settle(ui: &Ui) {
    /// Room to spare: the groups settle within two.
    const SETTLES: u64 = 3;
    let (frame, room) = (ui.ctx().cumulative_frame_nr(), ui.max_rect());
    let id = ui.unique_id().with("settle");
    // The frame the runs began in, the last one, and the room they had.
    let kept: Option<(u64, u64, egui::Rect)> = ui.data(|data| data.get_temp(id));
    let since = kept.filter(|(_, last, at)| last + 1 >= frame && *at == room).map_or(frame, |(since, ..)| since);
    ui.data_mut(|data| data.insert_temp(id, (since, frame, room)));
    if frame < since + SETTLES {
        request_repaint(ui.ctx());
    }
}

/// The room over and under a row's groups in a bar as wide as `ui`.
fn line_pad(ui: &Ui) -> Pad {
    // The compact clock fits within the transport keys. Give both lines their outer
    // inset so the first row clears the title edge and the second clears the panels.
    if ui.available_width() < COMPACT_DESK.points(&Env::of(ui).tokens) { Pad::None } else { Pad::Tight }
}

/// The upper row, a step lighter than the lower, with a dark line between them.
fn upper_row(app: &mut LoopcraftApp, ui: &mut Ui) {
    settle(ui);
    let part = Part::UpperRow.scope(ui);
    let upper = || Stack::new().theme(part.clone()).surface(SurfaceKind::Chrome).gap(Gap::None);
    let pad = line_pad(ui);
    let line = || Row::new().fill_width().pad(pad).pad_edges(PadEdges::Block).roving(Roving::new(NavShape::Flat));
    // The surface reaches the ends of the bar; what stands on it keeps off its edges.
    let shown =
        built_apart(|| upper().fill_width().pad(Pad::Chip).pad_edges(PadEdges::Inline)).show(ui, |ui, _| built_apart(line).show(ui, |ui, _| row_one(app, ui)));
    let rule = Divider::horizontal().show(ui);
    // Under the captions, past the ends of the bar's content, the row and its line go on to the window's edges.
    let (row, whole) = (shown.output.rect, ui.ctx().content_rect());
    for past in [whole.with_max_x(row.left()), whole.with_min_x(row.right())] {
        if app.chrome && past.width() > 0.0 {
            on_whole_window(ui, |ui| {
                built_apart(|| upper().sizing(Sizing::Fill)).show_at(ui, egui::Rect::from_x_y_ranges(past.x_range(), row.y_range()), |_, _| {});
                Divider::horizontal().show_at(ui, egui::Rect::from_x_y_ranges(past.x_range(), rule.rect.y_range()));
            });
        }
    }
}

fn lower_row(app: &mut LoopcraftApp, ui: &mut Ui) {
    settle(ui);
    let pad = line_pad(ui);
    let line = || Row::new().fill_width().pad(pad).pad_edges(PadEdges::Block);
    built_apart(|| Stack::new().fill_width().gap(Gap::None).pad(Pad::Chip).pad_edges(PadEdges::Inline))
        .show(ui, |ui, _| built_apart(line).show(ui, |ui, _| row_two(app, ui)));
}

/// Runs `body` with the whole window to paint on, not only the bar's own part of it.
fn on_whole_window<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.set_clip_rect(ui.ctx().content_rect());
        body(ui)
    })
    .inner
}

/// Shows the group `id` (one of `views::TOOLBARS`) as a unit of its row ranked `rank` (`None`:
/// never leaves by rank), unless View ▸ Toolbars hides it.
fn group(ui: &mut Ui, id: &str, rank: Option<u8>, body: impl FnMut(&mut Ui)) {
    if !prefs::toolbar_shown(id) {
        return;
    }
    let mut body = body;
    let row = built_apart(|| match rank {
        Some(rank) => Row::new().fit_rank(rank),
        None => Row::new(),
    });
    // The keys of the full desk are the large ones.
    let row = match id {
        "tempo" | "metronome" | "history" | "actions" | "modes" | "snap" | "windows" if full_desk(ui) => {
            row.theme(ThemeScope::new().density(Size::Comfortable))
        }
        _ => row,
    };
    // Centre every group on its line. Keeping each at its content width preserves the
    // bar’s give-way order.
    let row = row.sizing(Sizing::FillHeight).center_line();
    // Keep arrow navigation within the second row's groups of buttons.
    let row = match id {
        "modes" | "patterns" | "windows" => row.roving(Roving::new(NavShape::Flat)),
        _ => row,
    };
    // Keep the same space between groups when each key has a face of its own.
    let row = match id {
        "monitor" | "patterns" | "volume" | "snap" => row.gap(Gap::Tight),
        "metronome" | "history" | "actions" | "modes" | "windows" => {
            let row = row.pad(Pad::Tight).gap(Gap::Tight);
            if desk_variant(ui) == FILLED { row } else { row.surface(SurfaceKind::Raised) }
        }
        _ => row,
    };
    let ruled = full_desk(ui);
    row.show(ui, |ui, cx| {
        body(ui);
        // The line leaves with its group. It is laid in the group's height and asks for none itself.
        if ruled {
            let slot = built_apart(|| Stack::new().width(GROUP_RULE)).show(ui, |_, _| {}).output.rect;
            Divider::vertical().show_at(ui, egui::Rect::from_x_y_ranges(slot.x_range(), cx.rect.y_range()));
        }
    });
}

/// `params` with the engine's undo merge key, when the edit has one (a one-step `Set` has none).
fn keyed(mut params: Value, key: Option<String>) -> Value {
    if let (Some(key), Some(map)) = (key, params.as_object_mut()) {
        map.insert("drag".into(), Value::String(key));
    }
    params
}

/// The desk keys sit on individual tiles. High contrast keeps the outlined groups and keys.
fn desk_variant(ui: &Ui) -> Variant {
    if craft::ui::style::StyleCx::of_env(ui.ctx(), &Env::of(ui)).contrast() == craft::theme::Contrast::Standard { FILLED } else { Variant::SECONDARY }
}

/// Toolbar commands use the larger glyph inside the existing control square.
fn command_icon(icon: Icon, id: &'static str) -> IconButton<'static> {
    IconButton::command(icon.id(), id).glyphs(GlyphRole::LargeTool).automation_key(id)
}

/// Craft tracks the six command states. The metronome sound belongs to the renderer:
/// read it only while its menu is shown to avoid taking a lock for the replay key.
#[derive(MemoProps)]
struct RecordingKeys<'a> {
    precount_bars: u32,
    live_pass: Option<u64>,
    #[memo_props(covered_by = "live_pass", reason = "the renderer is read and edits are sent only by the two live context menus")]
    app: &'a mut LoopcraftApp,
}

fn recording_keys(keys: &mut RecordingKeys<'_>, ui: &mut Ui) {
    let variant = desk_variant(ui);
    for (id, icon) in [
        ("options.metronome", Icon::Metronome),
        ("options.startOnInput", Icon::Hourglass),
        ("options.precount", Icon::Stopwatch),
        ("options.blendNotes", Icon::Blend),
        ("options.loopRecord", Icon::Loop),
        ("transport.panic", Icon::Panic),
    ] {
        let out = command_icon(icon, id).variant(variant).show(ui);
        if id == "options.metronome" {
            let mut picked = None;
            Menu::context("Metronome sound", &out.response).show(ui, |ui, _| {
                let current = keys.app.session.with_renderer(|r| r.click_sound);
                for sound in loopcraft_audio::ClickSound::ALL {
                    let label = format!("{sound:?}");
                    if MenuItem::new(label.clone()).radio_mark(sound == current).automation_key(format!("{id}.menu.{label}")).show(ui).ran {
                        picked = Some(sound);
                    }
                }
            });
            if let Some(sound) = picked {
                keys.app.exec(id, json!({"sound": sound}));
            }
        } else if id == "options.precount" {
            let chosen = keys.precount_bars;
            let mut picked = None;
            Menu::context("Recording precount", &out.response).show(ui, |ui, _| {
                for (bars, label) in [(1, "1 bar"), (2, "2 bars"), (3, "3 bars"), (4, "4 bars")] {
                    if MenuItem::new(label)
                        .radio_mark(chosen == bars)
                        .automation_key(format!("options.precount.menu.{}", crate::widgets::menu_id(label)))
                        .show(ui)
                        .ran
                    {
                        picked = Some(bars);
                    }
                }
            });
            if let Some(bars) = picked {
                keys.app.exec("options.precount", json!({"bars":bars}));
            }
        }
    }
}

/// Row one: the project well, then the groups.
fn row_one(app: &mut LoopcraftApp, ui: &mut Ui) {
    project_well(app, ui);
    let tall = full_desk(ui);
    group(ui, "transport", None, |ui| transport(app, ui, tall));
    group(ui, "tempo", None, |ui| tempo(app, ui));
    group(ui, "metronome", Some(4), |ui| {
        let keys = RecordingKeys { precount_bars: app.session.record.precount_bars, live_pass: live_pass(ui), app };
        MemoView::new("desk.recording", keys, recording_keys).shown_out_of_view().show(ui);
    });
    group(ui, "position", Some(5), |ui| leave_room(app, ui, POSITION));
    group(ui, "monitor", Some(2), |ui| {
        for (width, readout) in [(SCOPE_WELL, SCOPE), (PEAK_WELL, PEAKS), (LOAD_WELL, LOAD)] {
            readout_well(app, ui, width, readout);
        }
    });
    group(ui, "history", Some(3), |ui| {
        MemoView::new("desk.history", (), |_, ui| {
            let variant = desk_variant(ui);
            // The focused editor supplies the command state and may have no hint of its own.
            // Keep the toolbar's descriptions independent of which editor owns the selection.
            for (id, icon, hint) in [("edit.undo", Icon::Undo, "Undo"), ("edit.redo", Icon::Redo, "Redo")] {
                command_icon(icon, id).variant(variant).tooltip(hint).show(ui);
            }
        })
        .shown_out_of_view()
        .show(ui);
    });
    group(ui, "actions", Some(1), |ui| {
        // Keep the ranked row in the bar. Craft tracks the command states and delivers
        // clicks on these buttons, including the manual link, only when the view runs.
        MemoView::new("desk.actions", (), |_, ui| {
            let variant = if desk_variant(ui) == FILLED { FILLED } else { Variant::GHOST };
            command_icon(Icon::Cut, "edit.cut").variant(variant).tooltip("Cut the selection").show(ui);
            for (id, icon) in [
                ("options.recordAudio", Icon::Mic),
                ("help.index", Icon::Help),
                ("file.save", Icon::Save),
                ("file.export", Icon::Export),
                ("options.files", Icon::Info),
            ] {
                match LINKS.iter().find(|link| link.0 == id) {
                    // A link opens its page; it is no command of the session.
                    Some((_, label, url)) => {
                        if IconButton::new(icon.id())
                            .variant(variant)
                            .glyphs(GlyphRole::LargeTool)
                            .label(*label)
                            .tooltip("Help: the manual")
                            .automation_key(id)
                            .show(ui)
                            .clicked()
                        {
                            request_open(ui.ctx(), OpenRequest::url(*url, true));
                        }
                    }
                    None => {
                        command_icon(icon, id).variant(variant).show(ui);
                    }
                }
            }
        })
        .shown_out_of_view()
        .show(ui);
    });
}

#[derive(MemoProps)]
struct ProjectWell<'a> {
    file: &'a str,
    dirty: bool,
    title: &'a str,
}

/// The project well: the file (`[name] •` while there are unsaved changes) over the project's
/// title, and the key to the project settings.
fn project_well(app: &mut LoopcraftApp, ui: &mut Ui) {
    let file = app.session.path.as_deref().and_then(|path| std::path::Path::new(path).file_name()).and_then(|f| f.to_str()).unwrap_or("untitled");
    // At compact widths, give the file and title the same space as the pattern name so
    // Play, Stop, Record and tempo fit beside them. Elide long names at either width.
    let width = if ui.available_width() < COMPACT_DESK.points(&Env::of(ui).tokens) {
        PATTERN_WELL
    } else if app.chrome {
        TITLE_PROJECT_WELL
    } else {
        PROJECT_WELL
    };
    built_apart(|| Stack::new().sizing(Sizing::FillHeight).width(width).gap(Gap::None).theme(Part::Shallow.scope(ui)).surface(SurfaceKind::Well)).show(
        ui,
        |ui, _| {
            let inputs = ProjectWell { file, dirty: app.session.dirty, title: &app.session.project.title };
            MemoView::new("desk.project", inputs, project_labels).shown_out_of_view().show(ui);
        },
    );
}

fn project_labels(project: &mut ProjectWell<'_>, ui: &mut Ui) {
    built_apart(|| Row::new().fill().pad(Pad::Chip).pad_edges(PadEdges::Inline).center_line()).show(ui, |ui, _| {
        built_apart(|| Stack::new().fill().gap(Gap::None)).show(ui, |ui, _| {
            let dirty = if project.dirty { " •" } else { "" };
            let title = if project.title.is_empty() { "New project" } else { project.title };
            // Centre the two lines when other controls are taller.
            Stack::new().fill().show(ui, |_, _| {});
            Text::new(format!("[{}]{dirty}", project.file)).shade(Shade::Faint).elide(Elide::End).automation_key("project.file").show(ui);
            Text::new(title.to_owned()).elide(Elide::End).automation_key("project.title").show(ui);
            Stack::new().fill().show(ui, |_, _| {});
        });
        quiet_key(ui, || command_icon(Icon::Settings, "options.project"));
    });
}

/// Shows `key` as a quiet control, its glyph in the ink of a caption, and tells whether it was clicked.
fn quiet_key(ui: &mut Ui, key: impl Fn() -> IconButton<'static>) -> bool {
    built_apart(|| Row::new().sizing(Sizing::FillHeight).theme(Part::Quiet.scope(ui)).center_line())
        .show(ui, |ui, _| key().show(ui).clicked())
        .inner
        .unwrap_or_default()
}

/// The transport capsule: the pattern/song switch, Play, Stop, and Record in its own slot. The
/// look (`TransportLook::Sequencer`) comes from the root env.
fn transport(app: &mut LoopcraftApp, ui: &mut Ui, tall: bool) {
    let buttons = [TransportButton::Mode, TransportButton::PlayStop, TransportButton::Stop, TransportButton::Record];
    // Play keeps production's key; the other buttons are keyed by their own ids.
    let ids = [(TransportButton::PlayStop, "play")];
    let icons = [(TransportButton::PlayStop, Icon::Play.id()), (TransportButton::Stop, Icon::Stop.id()), (TransportButton::Record, Icon::Record.id())];
    let bar = TransportBar::new("Transport", &buttons)
        .icons(&icons)
        .tall_capsule(tall)
        .song(app.session.song_mode)
        .playing(app.transport.playing)
        .recording(app.recording)
        .editable(false)
        .menus(&[TransportButton::Stop])
        .ids(&ids)
        .button_keys("transport");
    let out = with_env(
        ui,
        |overrides| {
            overrides.values.set(SwitchTones::Status);
        },
        |ui| bar.show(ui),
    );
    if let Some((TransportButton::Stop, opener)) = &out.menu {
        let remember = app.session.record.remember_start;
        let mut toggle = false;
        Menu::context("Stop", opener).show(ui, |ui, _| {
            toggle |= MenuItem::new("Remember start position").check(remember).automation_key("transport.stop.menu.rememberStart").show(ui).ran;
        });
        if toggle {
            app.exec("options.rememberStart", json!({}));
        }
    }
    let command = match out.pressed {
        // Any click on the switch toggles the mode.
        Some(TransportButton::Mode) => "transport.mode",
        Some(TransportButton::PlayStop) => "transport.play",
        Some(TransportButton::Stop) => "transport.stop",
        Some(TransportButton::Record) => "transport.record",
        _ => return,
    };
    app.exec(command, json!({}));
}

/// The tempo well: the whole beats large and the thousandths small, step arrows at its end (a beat a
/// minute each), a drag of half a beat a minute per point, and a wheel turn of one beat per line.
fn tempo(app: &mut LoopcraftApp, ui: &mut Ui) {
    let bpm = f64::from(app.session.project.tempo);
    let (low, high) = TEMPO_RANGE;
    let tempo = NumberField::named("Tempo", Bind::<f64>::given(bpm))
        .own_context_menu()
        .range(f64::from(low)..=f64::from(high))
        .step(1.0)
        .step_keeps_decimals()
        .proportional_wheel()
        .shift_fine_arrows(true)
        .desktop_scrub()
        .scrub_step(0.5)
        .scrub_axis(Axis::Y)
        .pointer_modifiers(DragModifiers::new(Some(DragModifier::Shift), None))
        .look(craft::ui::text::FieldLook::Quiet)
        .face(NumberFace::ToolbarSplitFraction)
        .sizing(Sizing::Content)
        .step_arrows(StepArrows::Trailing)
        // Always the thousandths: `126.000`, `60.500`.
        .fixed_decimals(3)
        .commit_decimals(3)
        .tooltip("Tempo. Drag, scroll or press Up or Down to change it. Hold Shift for fine changes. Page Up and Page Down take larger steps. Right-click for presets, half speed, tap tempo or automation.")
        .automation_key("transport.tempo");
    let mut tempo = Some(tempo);
    let show =
        |ui: &mut Ui| built_apart(|| Row::new().theme(Part::Readout.scope(ui))).show(ui, |ui, _| tempo.take().map(|tempo| tempo.show(ui))).inner.flatten();
    let Some(out) = with_env(ui, |env| env.wheel = Some(WheelScope::Free), show) else { return };
    for (to, key) in gesture::steps(&out.edit.events, "tempo") {
        app.exec("transport.tempo", keyed(json!({"bpm": to}), key));
    }
    // The menu's body cannot hold the app: what it picks runs once it has shown.
    let mut tap = false;
    let mut toggle_speed = false;
    let mut new_tempo = None;
    let half_speed = app.session.half_speed;
    let speed_label = if app.session.half_speed_suspended().is_some() { "Half speed (suspended while audio recording is armed)" } else { "Half speed" };
    let picked = Menu::context("Tempo", &out.edit.response)
        .show(ui, |ui, _| {
            tap |= MenuItem::new("Tap tempo").automation_key("transport.tempo.menu.tapTempo").show(ui).ran;
            toggle_speed |= MenuItem::new(speed_label).check(half_speed).automation_key("transport.tempo.menu.halfSpeed").show(ui).ran;
            let picked = mixer::target_menu(ui, "transport.tempo", json!({"type": "tempo"}));
            Divider::horizontal().show(ui);
            Menu::submenu_row_keyed(ui, "Presets", "transport.tempo.menu.sub.presets", true, None, |ui, _| {
                for preset in [70, 80, 90, 100, 110, 120, 128, 130, 140, 150, 160, 170, 174, 180, 190, 200, 210, 220] {
                    if MenuItem::new(format!("{preset} BPM")).automation_key(format!("transport.tempo.menu.preset.{preset}")).show(ui).ran {
                        new_tempo = Some(f64::from(preset));
                    }
                }
            });
            for (key, label, factor) in [("halve", "Halve tempo", 0.5), ("double", "Double tempo", 2.0)] {
                if MenuItem::new(label).automation_key(format!("transport.tempo.menu.{key}")).show(ui).ran {
                    new_tempo = Some((bpm * factor).clamp(f64::from(low), f64::from(high)));
                }
            }
            picked
        })
        .inner
        .flatten();
    if tap {
        // The tap is timed by `invoke`.
        app.invoke("view.tempoTapper");
    }
    if toggle_speed {
        app.exec("transport.halfSpeed", json!({}));
    }
    if let Some((command, params)) = picked {
        app.exec(command, params);
    }
    if let Some(bpm) = new_tempo {
        app.exec("transport.tempo", json!({"bpm": bpm}));
    }
}

#[test]
fn tempo_presets_and_ratio_commands_edit_the_song_without_changing_playback_speed() {
    let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    let id = "transport.tempo";
    let menu = "transport.tempo.menu";
    let speed = rig.app().session.half_speed;
    rig.click_at(rig.rect(id).center(), json!({"button": "secondary"}));
    rig.click("transport.tempo.menu.sub.presets");
    rig.click("transport.tempo.menu.preset.174");
    let preset = rig.app().session.project.tempo;
    assert_eq!(preset, 174.0);
    rig.pick(rig.rect(id).center(), menu, "halve");
    assert_eq!(rig.app().session.project.tempo, preset * 0.5);
    rig.pick(rig.rect(id).center(), menu, "double");
    assert_eq!(rig.app().session.project.tempo, preset);
    for (limit, action) in [(TEMPO_RANGE.0, "halve"), (TEMPO_RANGE.1, "double")] {
        rig.run(id, json!({"bpm": limit}));
        rig.pick(rig.rect(id).center(), menu, action);
        assert_eq!(rig.app().session.project.tempo, limit);
    }
    assert_eq!(rig.app().session.half_speed, speed);
}

/// Keep the digits in one place as the playhead moves or the user switches units.
fn position(app: &mut LoopcraftApp, ui: &mut Ui) {
    let in_time = prefs::position_in_time();
    let time = if in_time {
        crate::clock_time(app.session.secs_at(app.transport.tick.max(0.0)))
    } else {
        let tick = app.transport.tick.max(0.0) as u32;
        let bars = app.session.project.bars();
        let metre = if app.session.song_mode { *bars.at(tick) } else { bars.base };
        format!("{}:{:02}:{:02}", metre.bar_of(tick).saturating_add(1), metre.offset(tick) / STEP + 1, metre.offset(tick) % STEP)
    };
    let keys = PositionKeys { in_time, time, live_pass: live_pass(ui), app };
    MemoView::new("desk.position", keys, position_clock).shown_out_of_view().show(ui);
}

#[derive(MemoProps)]
struct PositionKeys<'a> {
    in_time: bool,
    time: String,
    live_pass: Option<u64>,
    #[memo_props(covered_by = "time", reason = "it is only sent the choice made in the clock's menu")]
    app: &'a mut LoopcraftApp,
}

fn position_clock(keys: &mut PositionKeys<'_>, ui: &mut Ui) {
    let PositionKeys { in_time, time, app, .. } = keys;
    let in_time = *in_time;
    let (caption, mode, hint) = if in_time {
        ("M:S:CS", "time", "Position: the playhead in minutes, seconds and centiseconds; click for bars, right-click to choose")
    } else {
        ("B:S:T", "bars", "Position: the playhead as bar, step and tick; click for real time, right-click to choose")
    };
    let clock = toolbar_clock(time, caption, "8888:88:88", LeastWidth::Points(128)).show(ui);
    let out = Button::new("Position")
        .variant(Variant::GHOST)
        .painted("")
        .value(format!("Position in {mode}: {time}"))
        .tooltip(hint)
        .automation_key("transport.position")
        .show_at(ui, clock.rect);
    let mut picked = out.clicked().then_some(!in_time);
    Menu::context("Position", &out.response).show(ui, |ui, _| {
        for (on, label) in [(false, "Bars:Steps:Ticks"), (true, "Minutes:Seconds:Centiseconds")] {
            let key = format!("transport.position.menu.{}", crate::widgets::menu_id(label));
            if MenuItem::new(label).radio_mark(on == in_time).automation_key(key).show(ui).ran {
                picked = Some(on);
            }
        }
    });
    if let Some(on) = picked.filter(|&on| on != in_time) {
        app.exec("options.set", json!({"position_in_time":on}));
    }
}

/// The hint of the engine's load well: its read-out, bar and graph.
const MONITOR_HINT: &str = "Engine load: the share of its time the audio thread takes and its last 15 seconds, the memory the app holds, the dropouts heard. Click for the voices and the frame rate";

/// The output monitor’s scope trace.
fn scope(app: &mut LoopcraftApp, ui: &mut Ui) {
    let samples = scope_samples(app);
    kept(app, ui, "desk.scope", samples, scope_trace);
}

/// The trace's samples as one number: the curve changes with them only, so an idle monitor settles.
fn scope_samples(app: &LoopcraftApp) -> u64 {
    hash_of(app.heard.scope.iter().map(|sample| sample.to_bits()).collect::<Vec<_>>())
}

fn scope_trace(app: &mut LoopcraftApp, ui: &mut Ui) {
    let (scope, revision) = (&app.heard.scope, scope_samples(app));
    let curve = PlotCurve::new(
        |x: f64| {
            // Draw the idle baseline until two samples can form a trace.
            if scope.len() < 2 {
                return Some(0.0);
            }
            let at = x.round();
            (at >= 0.0).then(|| scope.get(at as usize).map(|s| f64::from(s.clamp(-1.0, 1.0)))).flatten()
        },
        revision,
    );
    let room = whole_room(ui);
    ResponsePlot::new("Scope", PlotAxis::Linear(0.0..=scope.len().saturating_sub(1).max(1) as f64), -1.0..=1.0)
        .kind(PlotKind::Trace)
        .ink(PlotInk::Accent)
        .curve(curve)
        .automation_key("monitor.scope")
        .show_at(ui, room);
}

/// The master's peak lanes, left over right, each as long as its peak reads on the lanes' scale.
fn peaks(app: &mut LoopcraftApp, ui: &mut Ui) {
    let levels = app.meters.first().copied().unwrap_or_default();
    kept(app, ui, "desk.peaks", levels.map(f32::to_bits), |app, ui| {
        let [left, right] = app.meters.first().copied().unwrap_or_default();
        // The lanes stand inside the filled room: beside it, an overloaded one would add a gap and move the bar.
        built_apart(|| Stack::new().fill()).show(ui, |ui, cx| {
            // Two lanes as thick as the gap between them, in the middle of the well.
            let (room, thick) = (cx.rect, cx.rect.height() / 8.0);
            for (row, (name, key, level)) in [("Left", "monitor.peak.left", left), ("Right", "monitor.peak.right", right)].into_iter().enumerate() {
                let top = room.center().y + thick * (2.0 * row as f32 - 1.5);
                peak_lane(ui, egui::Rect::from_x_y_ranges(room.x_range(), top..=top + thick), name, key, level);
            }
        });
    });
}

/// Takes all the room of a readout's well, for parts placed in it by their rects.
fn whole_room(ui: &mut Ui) -> egui::Rect {
    built_apart(|| Stack::new().fill()).show(ui, |_, _| {}).output.rect
}

/// The well of `readout`, as wide as `width` and as high as the bar's line, so a reading that changes
/// moves nothing beside it.
fn readout_well(app: &mut LoopcraftApp, ui: &mut Ui, width: LeastWidth, readout: Readout) {
    let well = built_apart(|| Stack::new().sizing(Sizing::FillHeight).width(width).surface(SurfaceKind::Well).gap(Gap::None)).show(ui, |_, _| {});
    let room = well.output.rect.shrink(Env::of(ui).tokens.space.pad.chip);
    built_apart(|| Stack::new().fill().theme(Part::Flush.scope(ui))).show_at(ui, room, |ui, _| leave_room(app, ui, readout));
}

fn peak_lane(ui: &mut Ui, lane: egui::Rect, name: &'static str, key: &str, level: f32) {
    let db = 20.0 * level.max(1e-6).log10();
    // The desk signals an overload across the whole lane. The first fraction above
    // the transition (89% of the scale) is too short to show as a separate zone.
    let hot = db > egui::lerp(LANE_RANGE, 0.89);
    let meter = LevelMeter::new(name, db).axis(Axis::X).range(LANE_RANGE).automation_key(key);
    if hot {
        let floor = *LANE_RANGE.start();
        with_env(
            ui,
            |env| {
                env.values.set(MeterLook::Standard);
            },
            |ui| meter.zones(MeterZones::new(floor, floor)).tooltip("Master output peak in dB (above full scale)").show_at(ui, lane),
        );
    } else {
        meter.zones(MeterZones::new(0.0, 0.0)).tooltip("Master output peak in dB").show_at(ui, lane);
    }
}

/// Shows `text` against the end of `line`.
fn show_at_end(ui: &mut Ui, mut text: Text, line: egui::Rect) {
    let width = text.measure_in(ui, Proposal::Ideal).x;
    text.show_at(ui, line.with_min_x(line.right() - width));
}

/// The load well, one button: the current load as a bar, its share over the memory and the graph of
/// the last readings (or, once clicked, the voices and the rates), and the dropouts.
fn load(app: &mut LoopcraftApp, ui: &mut Ui) {
    let (heard, meter) = (&app.heard, &app.load_meter);
    // The frame rate moves in every frame: it counts where it shows, and the description takes it with each reading.
    let fps = meter.details.then(|| frame_rate(ui) as u32);
    let shown = (
        percent_used(app) as u32,
        heard.voices,
        heard.sample_rate as u32,
        heard.load.dropouts(),
        meter.memory().map(f64::to_bits),
        meter.taken().to_bits(),
        fps,
    );
    kept(app, ui, "desk.load", hash_of(shown), load_readings);
}

/// The engine's load in whole percent.
fn percent_used(app: &LoopcraftApp) -> f32 {
    (app.heard.load.average.clamp(0.0, 1.0) * 100.0).round()
}

fn frame_rate(ui: &Ui) -> f32 {
    (1.0 / ui.input(|i| i.stable_dt).max(1e-3)).round()
}

fn load_readings(app: &mut LoopcraftApp, ui: &mut Ui) {
    let (voices, rate, dropouts) = (app.heard.voices, app.heard.sample_rate as u32, app.heard.load.dropouts());
    let (percent, fps) = (percent_used(app), frame_rate(ui));
    let memory = app.load_meter.memory().map_or_else(|| "\u{2014} MB".to_string(), |mb| format!("{mb:.0} MB"));
    let details = app.load_meter.details;
    let summary = format!("Load {percent}%, memory {memory}, dropouts {dropouts}, voices {voices}, {rate} Hz, {fps} fps");

    let readings = app.load_meter.readings();
    let room = whole_room(ui);
    let button = Button::new("Engine load").variant(Variant::GHOST).painted("").description(summary).tooltip(MONITOR_HINT);
    let toggled = button.automation_key("monitor.load").show_at(ui, room).clicked();
    let tokens = Env::of(ui).tokens.clone();
    let (bar, rest) = room.split_left_right_at_x(room.left() + tokens.space.gap.tight);
    LevelMeter::new("Load", percent / 100.0)
        .range(0.0..=1.0)
        .zones(MeterZones::new(WARN, 1.0))
        .axis(Axis::Y)
        .tooltip(MONITOR_HINT)
        .automation_key("monitor.load.bar")
        .show_at(ui, bar);
    let (top, bottom) = rest.with_min_x(rest.left() + tokens.space.pad.control).split_top_bottom_at_fraction(0.55);
    let small = |text: String| Text::new(text).role(TypeRole::Caption);
    if details {
        small(format!("{voices} voices")).show_at(ui, top);
        show_at_end(ui, small(format!("{fps} fps")), top);
        small(format!("{rate} Hz")).shade(Shade::Faint).show_at(ui, bottom);
    } else {
        Text::new(format!("{percent}%")).role(TypeRole::Title).show_at(ui, top);
        small(memory.clone()).shade(Shade::Faint).automation_key("monitor.memory").show_at(ui, bottom);
        let graph = top.with_min_x(egui::lerp(rest.x_range(), 0.4));
        LoadHistory::new("Load", readings).warn_above(WARN).tooltip(MONITOR_HINT).automation_key("monitor.graph").show_at(ui, graph);
    }
    if dropouts > 0 {
        let count = format!("{dropouts} dropout{}", if dropouts == 1 { "" } else { "s" });
        show_at_end(ui, small(count).tone(Tone::Bad).automation_key("monitor.dropouts"), bottom);
    }
    if toggled {
        app.load_meter.details = !details;
    }
}

/// The window keys draw their own open states independently of the commands.
#[derive(MemoProps)]
struct WindowKeys {
    playlist: bool,
    piano_roll: bool,
    channel_rack: bool,
    mixer: bool,
    browser: bool,
    picker: bool,
}

/// Row two: the menus, the groups, and the hint well in the room that is left.
fn row_two(app: &mut LoopcraftApp, ui: &mut Ui) {
    // A menu bar can shrink to its overflow button alone. Keep Add directly reachable even
    // when the window keys have to give way. Their commands remain available through View.
    let compact = ui.available_width() < COMPACT_DESK.points(&Env::of(ui).tokens);
    let full = full_desk(ui);
    let dense = !compact && (app.chrome || full);
    built_apart(|| {
        let well = Stack::new().surface(SurfaceKind::Raised);
        if compact {
            well.width(MENU_WELL)
        } else {
            // Match the project label inset in the dense menu without shrinking the hit targets.
            let well = well.theme(Part::Tile.scope(ui)).pad(if dense { Pad::Chip } else { Pad::Tight }).sizing(Sizing::FillHeight);
            if app.chrome {
                well.least_width(TITLE_MENU_WELL)
            } else if full {
                well.least_width(OPEN_MENU_WELL)
            } else {
                well
            }
        }
    })
    .show(ui, |ui, _| menus::menu_bar(app, ui, dense));
    group(ui, "volume", Some(3), |ui| {
        // The dials are knobs of the bar's row, not the standard dial a panel stands alone.
        with_env(
            ui,
            |overrides| {
                overrides.values.set(DialSize::Small);
            },
            |ui| {
                master_volume(app, ui);
                // The pitch ranks below its group, so it leaves before the volume does.
                built_apart(|| Row::new().fit_rank(2)).show(ui, |ui, _| master_pitch(app, ui));
            },
        );
    });
    group(ui, "seek", Some(0), |ui| {
        // The slider narrows with the row on a smaller desk, which a room of its own cannot do.
        if full { leave_room(app, ui, SEEK) } else { seek(app, ui, Stack::new(), Sizing::Content) }
    });
    group(ui, "modes", Some(1), |ui| {
        MemoView::new("desk.modes", (), |_, ui| {
            let variant = desk_variant(ui);
            for (id, icon) in [("options.typingKeyboard", Icon::Keyboard), ("options.stepEdit", Icon::StepEdit)] {
                command_icon(icon, id).variant(variant).show(ui);
            }
        })
        .shown_out_of_view()
        .show(ui);
    });
    group(ui, "snap", None, |ui| {
        let snap = app.session.view.snap;
        built_apart(|| Row::new().theme(Part::Quiet.scope(ui)).center_line())
            .show(ui, |ui, _| craft::ui::display::Icon::new(Icon::Magnet.id().into()).show(ui));
        let clicked = built_apart(|| Row::new().theme(Part::Shallow.scope(ui))).show(ui, |ui, _| {
            let button = Button::new(snap.label())
                .frame(ButtonFrame::Dropdown)
                .align(HAlign::Start)
                .trailing_icon(DisclosureGlyph::dropdown_of(DropdownArrow::Triangle));
            let button = if full { button.least_width(SNAP_WELL) } else { button };
            button.tooltip("Snap: what edits align to. Click for the next setting").automation_key("snap").show(ui).clicked()
        });
        if clicked.inner.unwrap_or_default() {
            app.session.view.snap = snap.next();
        }
    });
    group(ui, "patterns", None, |ui| pattern_selector(app, ui));
    group(ui, "windows", compact.then_some(4), |ui| {
        let v = &app.session.view;
        let keys = WindowKeys {
            playlist: v.playlist,
            piano_roll: v.piano_roll,
            channel_rack: v.channel_rack,
            mixer: v.mixer,
            browser: v.browser,
            picker: v.tools.picker.is_some(),
        };
        MemoView::new("desk.windows", keys, |v, ui| {
            let windows = [
                ("view.playlist", Icon::Playlist, v.playlist),
                ("view.pianoRoll", Icon::PianoRoll, v.piano_roll),
                ("view.channelRack", Icon::Rack, v.channel_rack),
                ("view.mixer", Icon::Mixer, v.mixer),
                ("view.browser", Icon::Browser, v.browser),
                ("view.pluginPicker", Icon::Plug, v.picker),
            ];
            // Several panels can be open together. Light their icons,
            // keeping the stronger selection fill for high contrast.
            let variant = desk_variant(ui);
            with_env(
                ui,
                |overrides| {
                    if variant == FILLED {
                        overrides.values.set(craft::ui::buttons::ActiveLook::Indicator);
                    }
                },
                |ui| {
                    for (id, icon, open) in windows {
                        command_icon(icon, id).variant(variant).selected(open).show(ui);
                    }
                },
            );
        })
        .shown_out_of_view()
        .show(ui);
    });
    // A very narrow fill slot can keep its elided width after the bar drops a group.
    // Use the clock's own width there. Wider desks can show the rest of the hint too.
    let narrow = ui.available_width() < PATTERN_WELL.points(&Env::of(ui).tokens);
    // The room of the well in the row. In the title bar it goes on under the captions to the window's edge.
    let room = built_apart(|| {
        let room = Stack::new().least_width(CLOCK_WELL);
        if narrow { room.sizing(Sizing::FillHeight) } else { room.fill() }
    });
    let mut rect = room.show(ui, |_, _| {}).output.rect;
    if app.chrome && !compact {
        rect.max.x = rect.max.x.max(ui.ctx().content_rect().right() - Env::of(ui).tokens.space.pad.chip);
    }
    let well = built_apart(|| {
        Row::new().fill().theme(fine(Part::Shallow.scope(ui))).surface(SurfaceKind::Well).pad(Pad::Control).pad_edges(PadEdges::Inline).center_line()
    });
    on_whole_window(ui, |ui| {
        well.show_at(ui, rect, |ui, _| leave_room(app, ui, HINT));
    });
}

/// The hint well's line.
fn hint(app: &mut LoopcraftApp, ui: &mut Ui) {
    let (hint, ink) = hint_line(app);
    let shown = (hint, format!("{ink:?}"), app.status.is_empty() && app.notice.is_empty());
    kept(app, ui, "desk.hint", shown, |app, ui| {
        let (hint, ink) = hint_line(app);
        // Measure the clock consistently. Hints can fill the remaining space without
        // forcing another toolbar layout as the pointer leaves a dock divider.
        let text = Text::new(hint.clone()).sample("0:00:00").sizing(Sizing::FillWidth).elide(Elide::End).automation_key("hint");
        let text = match ink {
            HintInk::Tone(tone) => text.tone(tone),
            HintInk::Shade(shade) => text.shade(shade),
        };
        if app.status.is_empty() && app.notice.is_empty() {
            text.show(ui);
        } else {
            // Plain tips feed this well instead of opening popups. The well itself needs a
            // separate place to read the full warning when the desk cuts its line short.
            text.tooltip(TooltipSpec::new(hint.clone()).independent_rich_content()).show_with_tip(ui, |ui| {
                Stack::new().surface(SurfaceKind::Raised).pad(Pad::Control).wrap_width(WrapWidth::Dialog).show(ui, |ui, _| {
                    Text::new(hint.clone()).show(ui);
                });
            });
        }
    });
}

/// How the hint well letters its line.
#[derive(Clone, Copy, Debug, PartialEq)]
enum HintInk {
    /// An error in the bad tone, the lead-in in the accent.
    Tone(Tone),
    /// A notice or a hint in the normal shade, the song time at rest in the faint one.
    Shade(Shade),
}

/// The hint well's line and its ink: the last error, a notice, the lead-in, what the hovered
/// control does (its tooltip or command hint, whether or not tooltips show); at rest, how far into
/// the song the playhead is. In that priority.
fn hint_line(app: &LoopcraftApp) -> (String, HintInk) {
    let lead = match app.lead {
        crate::LeadIn::None => "",
        crate::LeadIn::Count => "Counting in before recording",
        crate::LeadIn::Input if app.recording => "Waiting for input: the first note or sound starts recording",
        crate::LeadIn::Input => "Waiting for input: the first note starts playback",
    };
    if !app.status.is_empty() {
        (app.status.clone(), HintInk::Tone(Tone::Bad))
    } else if !app.notice.is_empty() {
        (app.notice.clone(), HintInk::Shade(Shade::Normal))
    } else if !lead.is_empty() {
        (lead.to_string(), HintInk::Tone(Tone::Accent))
    } else if let Some(hovered) = &app.hovered_hint {
        // The toolbar has one line. Keep the details after a tooltip heading visible here too.
        (hovered.lines().collect::<Vec<_>>().join(" "), HintInk::Shade(Shade::Normal))
    } else {
        let time = crate::clock_time(app.session.secs_at(app.transport.tick));
        (time, HintInk::Shade(Shade::Faint))
    }
}

/// The master volume dial, on the mixer's fader scale; a drag is one undo step.
fn master_volume(app: &mut LoopcraftApp, ui: &mut Ui) {
    let gain = app.session.project.mixer.first().map_or(1.0, |insert| insert.volume);
    let level = f64::from(mixer::gain_to_fader(gain));
    // Reset to unity gain on the fader's own scale.
    let reading = mixer::db_reading(gain);
    let out = AngleDial::new(Bind::given(level).reset(f64::from(mixer::gain_to_fader(1.0))))
        .label("Master volume")
        .range(0.0..=1.0)
        .step(0.001)
        .key_step(0.01)
        .shift_fine_arrows(true)
        .sweep(DIAL_SWEEP)
        .drag(DialDrag::Relative)
        .fill(DialFill::FromStart)
        .scale(0)
        .tooltip(format!("Master volume {reading}. Shift-drag, Shift+Arrow or Alt+Arrow for fine changes. Page Up and Page Down take large steps. Double-click to reset to unity gain."))
        .value_text(reading)
        .automation_key("master.volume")
        .show(ui);
    for (to, key) in gesture::steps(&out.events, "master.volume") {
        let volume = mixer::fader_to_gain(to as f32);
        app.exec("mixer.set", keyed(json!({"insert": 0, "volume": volume}), key));
    }
}

/// The master pitch dial: an octave either way from the middle, in whole cents, ticked along its
/// travel. The dial runs over 0..1 with no pitch at its middle, which a double click restores.
fn master_pitch(app: &mut LoopcraftApp, ui: &mut Ui) {
    const ID: &str = "transport.masterPitch";
    let pitch = app.session.project.master_pitch;
    let reading = cents(pitch);
    let at = f64::from((pitch / MASTER_PITCH + 1.0) / 2.0);
    let out = AngleDial::new(Bind::given(at).reset(0.5))
        .label("Master pitch")
        .range(0.0..=1.0)
        .step(1.0 / f64::from(2.0 * MASTER_PITCH))
        .key_step(0.01)
        .shift_fine_arrows(true)
        .sweep(DIAL_SWEEP)
        .drag(DialDrag::Relative)
        .fill(DialFill::FromCentre)
        .scale(PITCH_DOTS)
        .value_text(reading.clone())
        .tooltip(format!("Master pitch {reading}. Tunes instruments only. Shift-drag, Shift+Arrow or Alt+Arrow for fine changes. Page Up and Page Down take large steps. Double-click to reset."))
        .automation_key(ID)
        .show(ui);
    for (to, key) in gesture::steps(&out.events, ID) {
        let cents = ((to as f32 * 2.0 - 1.0) * MASTER_PITCH).round();
        app.exec(ID, keyed(json!({"cents": cents}), key));
    }
}

/// The playhead's tick, and the length of the song or the pattern it runs over.
fn song_place(app: &LoopcraftApp) -> (f64, f64) {
    let project = &app.session.project;
    let len = if app.session.song_mode { project.song_len() } else { project.pattern_len(app.session.pattern) }.max(1) as f64;
    (app.transport.tick.clamp(0.0, len), len)
}

/// The song position slider over the song (song mode) or the pattern: a click or a drag moves the
/// playhead.
fn seek(app: &mut LoopcraftApp, ui: &mut Ui, track: Stack<'_>, sizing: Sizing) {
    let (tick, len) = song_place(app);
    let slider = || {
        Slider::new(Bind::given(tick), 0.0..=len)
            .sizing(sizing)
            .label("Song position")
            .thumb(SliderThumb::Tab)
            .tooltip("Song position: drag or click to move the playhead")
            .automation_key("transport.seek")
    };
    let mut track = Some(track.theme(Part::Rail.scope(ui)));
    let out = with_env(
        ui,
        |env| {
            env.values.set(TrackFill::Accent);
        },
        |ui| track.take().and_then(|track| track.show(ui, |ui, _| slider().show(ui)).inner),
    );
    let Some(out) = out else { return };
    // One seek a pass, to where the pass's last proposal or commit left the thumb.
    if let Some(to) = out.events.iter().rev().find_map(EditEvent::value) {
        app.exec("transport.seek", json!({"tick": to.clamp(0.0, len) as u32}));
    }
}

/// A chevron beside the pattern's name, `delta` patterns away.
fn pattern_step(app: &mut LoopcraftApp, ui: &mut Ui, icon: Icon, name: &'static str, key: &str, delta: i32) {
    if quiet_key(ui, || IconButton::new(icon.id()).label(name).tooltip(name).automation_key(key)) {
        app.exec("pattern.select", json!({"delta": delta}));
    }
}

/// The pattern selector: previous, the current pattern's name opening the picker, next, and add.
fn pattern_selector(app: &mut LoopcraftApp, ui: &mut Ui) {
    pattern_step(app, ui, Icon::Left, "Previous pattern", "pattern.prev", -1);
    let name = app.session.project.patterns.get(app.session.pattern).map_or_else(String::new, |pattern| pattern.name.clone());
    let opener = built_apart(|| Stack::new().width(PATTERN_WELL).theme(ThemeScope::new().density(Size::Comfortable))).show(ui, |ui, _| {
        Button::new(name.clone())
            .sizing(Sizing::FillWidth)
            .frame(ButtonFrame::Dropdown)
            .align(HAlign::End)
            .text_role(TypeRole::Heading)
            .tooltip("Pattern selector: click to pick. In the list, drag a pattern to another place, right-click it for more")
            .automation_key("pattern.picker")
            .show(ui)
    });
    if let Some(opener) = opener.inner {
        patterns::picker(app, ui, &opener.response);
    }
    pattern_step(app, ui, Icon::Right, "Next pattern", "pattern.next", 1);
    command_icon(Icon::Plus, "pattern.add").show(ui);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn desk_readouts_have_distinct_wells_around_their_own_controls() {
    fn surrounds(shape: &egui::Shape, content: &[egui::Pos2], beside: egui::Pos2) -> bool {
        match shape {
            egui::Shape::Vec(parts) => parts.iter().any(|part| surrounds(part, content, beside)),
            egui::Shape::Rect(frame) => {
                frame.stroke.width > 0.0 && frame.corner_radius.nw > 0 && !frame.rect.contains(beside) && content.iter().all(|at| frame.rect.contains(*at))
            }
            _ => false,
        }
    }

    let rig = crate::rig::Rig::sized(loopcraft_engine::Session::default(), 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, |app| app);
    for (members, beside) in
        [(["project.file", "project.title", "options.project"], "menu.file"), (["monitor.load.bar", "monitor.load", "monitor.memory"], "monitor.peak.left")]
    {
        let content = members.map(|key| rig.rect(key).center());
        let outside = rig.rect(beside).center();
        assert!(rig.painted().iter().any(|paint| surrounds(&paint.shape, &content, outside)), "well missing around {members:?}");
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn replayed_desk_buttons_follow_playback_edits_and_keyboard_focus() {
    use crate::rig::Rig;
    use craft::ui::testing::last_pass_memo_runs;

    let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.set_size(egui::vec2(1600.0, 900.0));
    rig.run("transport.play", json!({}));
    rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 2048]));
    rig.frames(1);
    assert!(rig.app().transport.playing);
    let runs = last_pass_memo_runs(&rig.h.ctx);
    // A row of the bar that replays decides none of its own views; one that runs does, whether they replay or not.
    for view in [std::any::type_name::<ProjectWell<'_>>(), std::any::type_name::<WindowKeys>(), std::any::type_name::<RecordingKeys<'_>>()] {
        assert!(runs.iter().all(|(name, ..)| *name != view), "the row of {view} should replay during playback");
    }
    let line = rig.rect("snap").center().y;
    for key in ["view.playlist", "view.mixer", "view.pluginPicker"] {
        let button = rig.rect(key);
        assert!((button.center().y - line).abs() < 1.0, "{key} at {button:?} must line up with Snap at {line}");
    }
    let file = rig.value("project.file");
    rig.run("options.project", json!({"title": "Live set"}));
    assert_eq!(rig.value("project.title").as_deref(), Some("Live set"));
    assert_ne!(rig.value("project.file"), file, "the unsaved marker follows the edit");

    let mixer = |rig: &Rig| {
        let tree = rig.tree();
        let state = tree.find_key("view.mixer").into_iter().find_map(|node| tree.toggled_of(node));
        assert_eq!(state, Some(craft::behavior::Mixed::Same(rig.app().session.view.mixer)));
    };
    rig.run("view.mixer", json!({"open": false}));
    mixer(&rig);
    rig.send("ui.focus", json!({"id": "view.channelRack"}));
    rig.key("ArrowRight");
    assert_eq!(rig.focused().as_deref(), Some("view.mixer"));
    rig.click("view.mixer");
    assert!(rig.app().session.view.mixer);
    mixer(&rig);
    rig.click("file.export");
    assert!(rig.app().session.view.export.is_some());
}

#[test]
fn replayed_desk_commands_follow_external_edits_and_fire_once() {
    use crate::rig::Rig;
    use craft::behavior::Mixed;

    let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.set_size(egui::vec2(1600.0, 900.0));
    let checked = |rig: &Rig, id: &str| {
        let tree = rig.tree();
        tree.find_key(id).into_iter().find_map(|node| tree.toggled_of(node))
    };
    for id in ["options.stepEdit", "options.precount"] {
        rig.run(id, json!({"on": true}));
        assert_eq!(checked(&rig, id), Some(Mixed::Same(true)), "{id}");
        rig.click(id);
        assert_eq!(checked(&rig, id), Some(Mixed::Same(false)), "{id}");
    }
    rig.send("ui.focus", json!({"id": "options.typingKeyboard"}));
    rig.key("ArrowRight");
    assert_eq!(rig.focused().as_deref(), Some("options.stepEdit"));
    rig.key("Enter");
    assert!(rig.app().session.record.step_edit);

    let title = rig.app().session.project.title.clone();
    rig.run("options.project", json!({"title": "History test"}));
    rig.click("edit.undo");
    assert_eq!(rig.app().session.project.title, title);
    rig.click("edit.redo");
    assert_eq!(rig.app().session.project.title, "History test");
}

#[test]
fn desk_menus_start_under_the_project_and_keep_their_targets_after_resize() {
    let mut rig = crate::rig::Rig::sized(loopcraft_engine::Session::default(), 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
    let first = rig.rect("menu.file");
    let volume = rig.rect("master.volume");
    assert!((first.left() - rig.rect("project.file").left()).abs() < 1.0);
    assert!(first.center().y < volume.center().y, "menu titles start above the taller dial's centre");
    let mut right = first.left();
    for (_, key) in menus::MENUS {
        let title = rig.rect(key);
        assert!(title.width() >= title.height() && title.left() >= right && title.right() <= volume.left(), "{key}: {title:?}");
        right = title.right();
    }
    rig.set_size(egui::vec2(480.0, 320.0));
    rig.frames(4);
    let add = rig.rect("menu.add");
    rig.click_at(add.center(), json!({}));
    rig.frames(2);
    assert!(rig.has("menu.add.pluck"));
}

#[test]
fn a_long_pattern_name_keeps_the_master_dials_in_the_narrow_desk() {
    let mut rig = crate::rig::Rig::sized(loopcraft_engine::Session::default(), 1.0 / 60.0, egui::vec2(1024.0, 600.0), 1.0, |app| app);
    let before = rig.rect("pattern.picker");
    let name = "Extended percussion variation with a very long ending";
    rig.run("pattern.set", json!({"pattern":0, "name":name}));
    assert_eq!(rig.rect("pattern.picker").width(), before.width());
    assert!(rig.has("master.volume") && rig.has("transport.masterPitch"));
    rig.click("pattern.picker");
    assert!(rig.has("pattern.picker.0"));
}
