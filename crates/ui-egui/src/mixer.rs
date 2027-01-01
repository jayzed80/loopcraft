//! The mixer: a strip per insert (number and name, mute, pan, stereo width, peak readout, fader,
//! meter, and at its foot the send it receives from the selected insert) and the selected insert's
//! effect rack on the right. The master's strip stays put at the left while the others scroll;
//! cables along the foot of the strips show where the selected insert goes.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};

use craft::audio::ui::controls::Fader;
use craft::audio::ui::meter::{ChannelLevel, MeterBridge, MeterLook, MeterZones};
use craft::audio::ui::mixer::{ChannelStrip, NameTurn, RouteKind, StripLayout, StripRoute, StripRow, StripWidth, fader_meter};
use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, DragModifier, DragModifiers, DropOperation, EditEvent, IconId, ItemSource, NavShape, Roving};
use craft::theme::variant::{Emphasis, Tone};
use craft::theme::{Contrast, Mode, Opacity, Rgba, Srgba, Variant, over};
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::{Switch, SwitchLook};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, ColumnSpec, Gap, LeadOnOpen, LeastWidth, LiveRoom, MemoProps, MemoView, Pad, PadEdges, Props as _, ReorderRule, Scroll,
    SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, ToggleColumn, clicked,
};
use craft::ui::display::{Badge, BadgeShape, Divider, Elide, Lamp, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow, RowInk, ToggleCell, ToggleFace, ToggleState};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::drag::{self, DropMark, DropTarget, DropZone};
use craft::ui::runtime::env::{Env, Label, with_env};
use craft::ui::runtime::focus::{self, FocusTarget, focus_in_run};
use craft::ui::runtime::measure;
use craft::ui::style::{DataColor, StyleCx, SurfaceKind, TypeRole};
use craft::ui::text::TextField;
use craft::ui::value_drag::{AngleDial, DialDrag, DialFill, DialSize, SliderCapLook, SliderScale, TrackPress};
use egui::{Pos2, Rect, Response, Ui};
use loopcraft_engine::{MixerLayout, Session, presets, userpresets};
use loopcraft_project::{EffectSlot, MAX_EFFECTS, Project};
use serde_json::{Value, json};

use crate::dialogs::Then;
use crate::dock::{PanelModel, Stamps};
use crate::{DragPayload, FileDialog, LoopcraftApp, PluginTarget, gesture, widgets};

const SLOTS: usize = 10;
/// The fader's floor: below it the readout says "-∞" and the command sets silence.
const FLOOR_DB: f64 = -96.0;
/// The labelled marks of a strip's fader, in dB, production's scale: every 6 dB near unity, then -36.
const MARKS: [f64; 6] = [0.0, -6.0, -12.0, -18.0, -24.0, -36.0];
/// The marks a strip too short for every label keeps first.
const THIN_MARKS: [f64; 3] = [0.0, -12.0, -24.0];
/// The meter's warning zone starts where production's amber started (70% of -48..+6 dB); the bad
/// zone at full scale.
const WARN_DB: f32 = -10.2;
const ENABLED: ColumnKey = ColumnKey::new("enabled");
const NAME: ColumnKey = ColumnKey::new("name");

/// What the mixer keeps from frame to frame; none of it is the project's.
#[derive(Default)]
pub struct State {
    /// The highest level each meter has shown since its readout was last clicked (linear gain).
    held: Vec<f32>,
    /// The session's [`Session::mixer_edits`] the peaks held were taken at.
    edits: u64,
    /// What is typed into the effect list of an empty slot.
    search: String,
    /// A new selection or a resized dock may put the selected strip beyond the scroll view.
    shown: Option<(usize, MixerLayout, f32)>,
    /// Arrow navigation can put the keyboard on a strip without selecting it.
    focused_strip: Option<usize>,
    /// Explicit requests from the control channel take priority over bringing the selection into view.
    reveal: Option<usize>,
    /// Whether the strip row, when it last ran, was still bringing the strip it was asked for into view
    /// (`StripRowOutput::revealing`).
    revealing: bool,
    /// When each insert last changed.
    stamps: Stamps,
}

impl State {
    /// Asks the strip row to bring insert `i` into view when it next runs, as a click by key on one of
    /// its controls needs (`control.rs`).
    pub(crate) fn reveal(&mut self, i: usize) {
        self.reveal = Some(i);
    }

    /// Whether a strip asked for is still on its way into view: the strip row took the ask and has not
    /// run the strip in view yet. An ask the row has not taken (the mixer has not run since) is nothing
    /// to wait for.
    pub(crate) fn revealing(&self) -> bool {
        self.reveal.is_none() && self.revealing
    }

    /// Forgets the peaks held when the mixer tracks may have been renumbered since they were taken,
    /// by whatever path (a menu, an undo, a script, the control channel): they were other tracks'.
    /// Says whether it did.
    pub(crate) fn follow(&mut self, edits: u64) -> bool {
        let renumbered = std::mem::replace(&mut self.edits, edits) != edits;
        if renumbered {
            self.held.clear();
        }
        renumbered
    }

    /// Takes this frame's meter levels into the peaks held.
    pub(crate) fn hold(&mut self, meters: &[[f32; 2]]) {
        self.held.resize(meters.len(), 0.0);
        for (held, [l, r]) in self.held.iter_mut().zip(meters) {
            *held = held.max(*l).max(*r);
        }
    }
}

/// Fader travel ↔ gain: 80% of the travel is unity, the top is about +4 dB.
pub(crate) fn fader_to_gain(pos: f32) -> f32 {
    (pos.clamp(0.0, 1.0) / 0.8).powi(2)
}

pub(crate) fn gain_to_fader(gain: f32) -> f32 {
    (gain.max(0.0).sqrt() * 0.8).clamp(0.0, 1.0)
}

/// The gain under which a reading counts as silence.
const SILENT: f32 = 1e-4;

/// A linear gain in decibels, as the readouts show it.
fn db(gain: f32) -> String {
    if gain < SILENT { "-inf".to_string() } else { format!("{:+.1}", 20.0 * gain.log10()) }
}

/// A pan position (-1 to 1) as a screen reader says it: `30% left`.
pub(crate) fn pan_reading(pan: f32) -> String {
    let percent = (pan * 1000.0).round() / 10.0;
    if percent == 0.0 {
        "Centre".to_string()
    } else if percent < 0.0 {
        format!("{}% left", -percent)
    } else {
        format!("{percent}% right")
    }
}

/// Master fader steps near unity can be smaller than a tenth of a decibel.
pub(crate) fn db_reading(gain: f32) -> String {
    if gain > 0.0 { format!("{:+.2} dB", 20.0 * gain.log10()) } else { "-inf dB".to_string() }
}

pub fn insert_name(session: &Session, i: usize) -> String {
    name_of(&session.project, i)
}

/// The name of insert `i` of `project`: its own, else "Master" or "Insert <i>".
fn name_of(project: &Project, i: usize) -> String {
    match project.mixer.get(i) {
        Some(ins) if !ins.name.is_empty() => ins.name.clone(),
        _ if i == 0 => "Master".into(),
        _ => format!("Insert {i}"),
    }
}

/// What every control of a parameter offers on a right-click: an automation clip of `target`,
/// and a hardware controller for it.
pub(crate) fn target_items(target: Value) -> [(&'static str, &'static str, Value); 2] {
    [
        ("Create automation clip", "automation.add", json!({"target": target, "place": true})),
        ("Link to controller…", "controller.learn", json!({"target": target})),
    ]
}

/// A context-menu body attached to a control's response (the body of its `Menu::context`): the
/// command picked, when one is. Agents click an item as `<key>.menu.<label>`, the label spelled
/// as [`widgets::menu_id`] has it.
pub(crate) fn target_menu(ui: &mut Ui, key: &str, target: Value) -> Option<(&'static str, Value)> {
    menu_items(ui, &format!("{key}.menu"), target_items(target).map(|(label, command, params)| (label, command, params, true)))
}

/// One menu row per item (label, command, parameters, enabled), keyed `<menu>.<label as menu_id>`:
/// the command of the row that ran, if any.
fn menu_items<const N: usize>(ui: &mut Ui, menu: &str, items: [(&'static str, &'static str, Value, bool); N]) -> Option<(&'static str, Value)> {
    let mut picked = None;
    for (label, command, params, enabled) in items {
        if item(ui, menu, &widgets::menu_id(label), label, enabled) {
            picked = Some((command, params));
        }
    }
    picked
}

/// A menu row keyed `<menu>.<id>`: whether it ran this pass.
fn item(ui: &mut Ui, menu: &str, id: &str, label: impl Into<Label>, enabled: bool) -> bool {
    MenuItem::new(label).enabled(enabled).automation_key(format!("{menu}.{id}")).show(ui).ran
}

/// Mixer tracks were renumbered, or one took another's effects: the peaks held were other tracks'.
/// (The open effect editors see to themselves: `plugin::follow_windows`.)
pub(crate) fn renumbered(app: &mut LoopcraftApp) {
    app.mixer.held.clear();
}

/// The kinds on offer for an effect slot, the favourites first.
pub(crate) fn effect_kinds() -> impl Iterator<Item = loopcraft_project::PluginKind> {
    loopcraft_engine::workspace::visible_kinds().into_iter().filter(|kind| !kind.is_generator())
}

/// What a control of the mixer asked for this pass. The strips' and the rack's regions only read
/// the project, so they borrow nothing of the app; what they ask for is applied once the panel
/// has been shown. A region runs again in a layout's measuring run, which takes no input, so an
/// input's request is made once.
enum Act {
    Exec(&'static str, Value),
    /// A click on a peak readout: the peak held starts over.
    ClearHeld(usize),
    /// A double click on a strip's head.
    Rename(usize),
    /// The tracks are about to be renumbered.
    Renumber,
    /// A state file to pick for a command that reads or writes one.
    Pick(FileDialog, &'static str, Value),
    /// A click on a slot with an effect: its editor.
    Open(usize, usize),
    /// The slot menu's "Save preset…".
    SavePreset(Value),
}

/// What the strips read of the app this pass.
struct Desk<'a> {
    model: PanelModel,
    stamps: &'a Stamps,
    project: &'a Project,
    selected: usize,
    together: Vec<usize>,
    /// Read the rack selection only while a strip's menu is open. Open menus bypass strip replay.
    session: &'a Session,
    held: &'a [f32],
    focused_strip: Option<usize>,
    /// The tracks whose meters own a live room.
    live: Vec<bool>,
    layout: MixerLayout,
    acts: &'a RefCell<Vec<Act>>,
}

impl Desk<'_> {
    fn act(&self, act: Act) {
        self.acts.borrow_mut().push(act);
    }

    fn exec(&self, command: &'static str, params: Value) {
        self.act(Act::Exec(command, params));
    }
}

/// The strip width of a mixer layout, for the master or for an insert.
fn strip_width(layout: MixerLayout, master: bool) -> StripWidth {
    match (layout, master) {
        (MixerLayout::Compact, false) => StripWidth::Narrow,
        (MixerLayout::Compact, true) => StripWidth::MasterNarrow,
        (MixerLayout::Wide, false) => StripWidth::Wide,
        (MixerLayout::Wide, true) => StripWidth::MasterWide,
        (MixerLayout::Large, false) => StripWidth::Large,
        (MixerLayout::Large, true) => StripWidth::MasterLarge,
    }
}

/// Leave room for the master, one insert and their dividers before sizing the effects column.
/// Set both widths together so changing the layout cannot leave the bank at its previous width.
fn column_widths(ui: &Ui, layout: MixerLayout) -> (LeastWidth, LeastWidth) {
    let tokens = &Env::of(ui).tokens;
    // A tight gap separates every strip, including the fixed master. Use any fractional
    // strip for the effects rack instead of cutting the last name against the first slot.
    let master = strip_width(layout, true).points(ui);
    let insert = strip_width(layout, false).points(ui);
    let bar = if strip_heights(ui, layout).1.is_some() { StyleCx::of_env(ui.ctx(), &Env::of(ui)).scroll_bar().thickness } else { 0.0 };
    let available = (ui.available_width() - Gap::Item.points(ui)).max(0.0);
    let room = (available - master - bar).max(0.0);
    let pitch = (insert + Gap::Tight.points(ui)).max(1.0);
    // Give the compact and wide banks one control's worth of the side menu.
    // This keeps the last complete insert in sight without trimming its stereo meter.
    let side = LeastWidth::SideMenu.points(tokens);
    let target = if layout == MixerLayout::Large { side } else { side - tokens.size.control.md };
    let count = ((room - target) / pitch).round().max(1.0);
    let rack = (room - count * pitch).max(0.0) as u16;
    let bank = (available - f32::from(rack)).max(0.0) as u16;
    (LeastWidth::Points(bank), LeastWidth::Points(rack))
}

/// Whether the bridge of track `i` owns a live room, which receives the exact stereo reading outside both memoized
/// views. A silent bridge replays with its strip. The room comes with the track's first sound and stays until the song
/// stops and the level has fallen: a strip that takes or leaves one lays the whole mixer out again.
fn live_meter(app: &LoopcraftApp, i: usize) -> bool {
    let sounded = app.transport.playing && app.mixer.held.get(i).is_some_and(|&held| held > METER_FLOOR);
    sounded || app.meters.get(i).into_iter().flatten().any(|&level| level > METER_FLOOR)
}

/// The held peak as its readout shows it, in tenths of a decibel (`None`: silent, as [`db`] has it), and whether it is
/// over full scale: a peak that rises by less changes nothing on the strip.
fn peak_shown(held: f32) -> (Option<i32>, bool) {
    ((held >= SILENT).then(|| (level_db(held) * 10.0).round() as i32), held > 1.0)
}

/// Reuse a settled desk only while its active bridges, peak holds and controls match.
/// A requested reveal has to run until the strip row reaches the target.
pub(super) fn content(app: &LoopcraftApp) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mixer = &app.mixer;
    // A command may move even identical inserts after the audio snapshot. Run the
    // panel and its strips once before a replay could reuse their peak readouts.
    if mixer.edits != app.session.mixer_edits() || mixer.reveal.is_some() || mixer.revealing || mixer.shown.is_none() {
        return None;
    }
    let mut state = DefaultHasher::new();
    (mixer.focused_strip, &mixer.search).hash(&mut state);
    for (i, held) in mixer.held.iter().enumerate() {
        (peak_shown(*held), live_meter(app, i)).hash(&mut state);
    }
    Some(state.finish())
}

/// The mixer panel's body, as the dock shows it.
pub(super) fn show(app: &mut LoopcraftApp, ui: &mut Ui, model: PanelModel) {
    app.follow_mixer();
    let project = app.session.project.clone();
    // Another track's solo can silence this one, and the selected one can feed it: its strip shows both.
    let selected = app.session.insert;
    app.mixer.stamps.follow(
        &project,
        project.mixer.len(),
        |p| p.mixer.iter().skip(1).any(|insert| insert.solo),
        |a, b, i| a.mixer.get(i) == b.mixer.get(i) && fed(a, selected, i) == fed(b, selected, i),
    );
    let layout = app.session.view.mixer_layout;
    // The ask stays through a sizing run, which registers no reveal: the real run asks the strip row.
    let sizing = ui.is_sizing_pass();
    let reveal = if sizing { app.mixer.reveal } else { app.mixer.reveal.take() };
    // The master is fixed. When a project opens on it, reveal the first scrolling insert
    // instead of leaving the row at the previous project's selection.
    let target = if selected == 0 && project.mixer.len() > 1 { 1 } else { selected };
    let shown = (selected, layout, ui.available_width());
    let reveal = reveal.or_else(|| match app.mixer.shown {
        Some(previous) if previous == shown => None,
        // Only the width changed. Keep the keyboard in sight even when the effects belong to another strip.
        Some((i, kind, _)) if (i, kind) == (selected, layout) => app.mixer.focused_strip.filter(|&i| i < project.mixer.len()).or(Some(target)),
        _ => Some(target),
    });
    let (bank, rack) = column_widths(ui, layout);
    let mut search = std::mem::take(&mut app.mixer.search);
    let acts = RefCell::new(Vec::new());
    let desk = Desk {
        model,
        stamps: &app.mixer.stamps,
        project: &project,
        selected,
        together: app.session.inserts(),
        session: &app.session,
        held: &app.mixer.held,
        focused_strip: app.mixer.focused_strip,
        live: (0..project.mixer.len()).map(|i| live_meter(app, i)).collect(),
        layout,
        acts: &acts,
    };
    let mut revealing = None;
    widgets::built_apart(|| Row::new().sizing(Sizing::Fill).gap(Gap::Item)).show(ui, |ui, _| {
        revealing = Some(strips(ui, &desk, reveal, bank));
        let inputs = EffectsInputs { model, stamp: desk.stamps.of(selected), desk: &desk, width: rack, search: &mut search };
        MemoView::new("mixer.effects.rack", inputs, |inputs, ui| effects(ui, inputs.desk, inputs.width, inputs.search))
            .shown_out_of_view()
            .layout_version(model.layout)
            .show(ui);
    });
    if !sizing && let Some((revealing, focused_strip)) = revealing {
        app.mixer.shown = Some(shown);
        app.mixer.focused_strip = focused_strip;
        app.mixer.revealing = revealing;
    }
    app.mixer.search = search;
    apply(app, acts.into_inner());
}

/// Runs what the mixer's controls asked for.
fn apply(app: &mut LoopcraftApp, acts: Vec<Act>) {
    for act in acts {
        match act {
            Act::Exec(command, params) => {
                app.exec(command, params);
            }
            Act::ClearHeld(i) => {
                if let Some(held) = app.mixer.held.get_mut(i) {
                    *held = 0.0;
                }
            }
            Act::Rename(i) => {
                let name = insert_name(&app.session, i);
                app.ask("Rename mixer track", &name, "mixer.set", json!({"insert": i}));
            }
            Act::Renumber => renumbered(app),
            Act::Pick(dialog, command, params) => app.pick(dialog, Then::Run(command, params, None)),
            Act::Open(insert, slot) => app.open_plugin(PluginTarget::Effect(insert, slot)),
            Act::SavePreset(here) => app.ask("Save preset", "", "preset.save", here),
        }
    }
}

/// The strip id of insert `i`: stable within a session, and never 0.
fn strip_id(i: usize) -> u64 {
    i as u64 + 1
}

/// What insert `from` sends insert `to`, by its name.
fn fed(project: &Project, from: usize, to: usize) -> Option<(&str, bool, Option<&loopcraft_project::Send>)> {
    project.mixer.get(from).map(|src| (src.name.as_str(), src.to_master, src.sends.iter().find(|send| send.to == to)))
}

/// The cables of the selected insert: a send or sidechain to every track it feeds (a send at
/// level 0 is none), and the master when it goes there.
fn routes_of(project: &Project, from: usize) -> Vec<StripRoute> {
    let Some(src) = project.mixer.get(from).filter(|_| from != 0) else { return Vec::new() };
    let sends = src.sends.iter().filter(|send| send.level > 0.0).map(|send| StripRoute {
        from: strip_id(from),
        to: strip_id(send.to),
        kind: if send.sidechain { RouteKind::Sidechain } else { RouteKind::Send },
        level: send.level,
    });
    let master = src.to_master.then(|| StripRoute { from: strip_id(from), to: strip_id(0), kind: RouteKind::Send, level: 1.0 });
    sends.chain(master).collect()
}

/// Whether the second dial must be omitted, and the fixed bank height when even the shorter layout needs
/// its own vertical scrollbar. The effects column must leave room for that bar as well.
fn strip_heights(ui: &Ui, layout: MixerLayout) -> (bool, Option<f32>) {
    let tokens = &Env::of(ui).tokens;
    let row = tokens.size.control.md;
    // Six control lines cover the level head, mute, pan, peak, routing and their gaps.
    // Keep some travel beyond the cap itself, even if the user drags the splitter up close.
    let least = 6.0 * row + tokens.size.fader.least + tokens.space.gap.item;
    // The compact and wide layouts keep their turned names even in a short bank. A horizontal
    // name would truncate ordinary instrument names to only a few letters in the compact layout.
    let turned = (tokens.size.length.strip_name - tokens.size.control.sm).max(0.0);
    let least = if layout == MixerLayout::Large { least } else { least + turned + tokens.space.gap.item };
    let short = ui.available_height() < least + row + tokens.space.gap.item;
    (short, (ui.available_height() < least).then_some(least))
}

/// Whether the strip row is still revealing an insert and which scrolling strip has keyboard focus.
fn strips(ui: &mut Ui, desk: &Desk<'_>, reveal: Option<usize>, width: LeastWidth) -> (bool, Option<usize>) {
    let (short, fixed) = strip_heights(ui, desk.layout);
    // Scroll the master and inserts together only if the short layout itself won't fit.
    // Keep the same parent across resizes so the separate sideways scroll keeps its position.
    let view = widgets::built_apart(|| Stack::new().sizing(Sizing::RoleWidth(width)));
    let view = if fixed.is_some() { view.scroll(Scroll::vertical()) } else { view };
    let mut shown = (false, None);
    view.show(ui, |ui, _| {
        shown = strip_bank(ui, desk, reveal, short, fixed);
    });
    shown
}

fn dark_bank(env: &Env) -> bool {
    env.view().mode() == Mode::Dark && env.view().contrast() == Contrast::Standard
}

fn strip_bank(ui: &mut Ui, desk: &Desk<'_>, reveal: Option<usize>, short: bool, fixed: Option<f32>) -> (bool, Option<usize>) {
    let ids: Vec<u64> = (0..desk.project.mixer.len()).map(strip_id).collect();
    let mut revealing = false;
    let mut focused = None;
    let mut edge = None;
    let mut clipped = None;
    let ctx = ui.ctx().clone();
    // The strips are one spatial group (L-234): Left and Right go to the same control of the strip beside, while a
    // fader keeps Up and Down. Leave Home and End to the controls and the scroll owner.
    // The roving group only knows the strips that have run, and includes the fixed master.
    let dark = dark_bank(&Env::of(ui));
    let bank = widgets::built_apart(|| {
        // Inside the vertical scroller the master would otherwise take an unbounded height
        // while the sideways viewport gives the inserts a finite one. Align their footers.
        let row = Row::new().gap(Gap::None).roving(Roving::new(NavShape::Spatial).home_end(false));
        // Keep the narrow gaps between strips recessed instead of showing the lighter panel through them.
        let row = if dark { row.surface(SurfaceKind::Sunken) } else { row };
        match fixed {
            Some(height) => row.fill_width().room_height(height),
            None => row.fill(),
        }
    });
    bank.show(ui, |ui, _| {
        let mut row =
            StripRow::new("Mixer").automation_key("mixer").fixed(1).strip_width(strip_width(desk.layout, false)).routes(routes_of(desk.project, desk.selected));
        if let Some(selected) = reveal {
            row = row.reveal(strip_id(selected));
        }
        revealing = row
            .show(ui, &ids, |ui, i| {
                let (stops, ring) = focus_in_run(&ctx, || {
                    // Each lazy insert owns its child UI. Constrain it to this run of
                    // the horizontal viewport, even if a hidden strip remembers a taller
                    // desk. A vertically scrolling desk needs the full strip height.
                    if i != 0 && !ui.is_sizing_pass() {
                        let height = fixed.map_or_else(|| ui.clip_rect().height(), |h| ui.available_height().min(h));
                        ui.set_max_height(height);
                    }
                    // StripRow already decides which strips are in sight. Keep its focus
                    // tracking around both real and replayed controls.
                    let live = desk.live.get(i).is_some_and(|live| *live);
                    let peak = peak_shown(desk.held.get(i).copied().unwrap_or_default());
                    let inputs = StripInputs { desk, model: desk.model, stamp: desk.stamps.of(i), i, short, live, peak };
                    MemoView::new(("mixer.strip", i), inputs, draw_strip).shown_out_of_view().layout_version(desk.model.layout).show(ui)
                });
                if i == 0 || ui.is_sizing_pass() {
                    return;
                }
                let Some(stops) = stops else { return };
                let visible = ui.clip_rect().x_range().contains(ui.min_rect().center().x);
                // An arrow can focus the adjacent lazy strip before it scrolls into view.
                // Only a button previously in view can be left behind by Home or End.
                if visible && ring.is_some() {
                    focused = Some(i);
                }
                if visible && (i == 1 || i + 1 == ids.len()) {
                    edge = Some((i, stops));
                } else if !visible && ring.is_some() && desk.focused_strip == Some(i) {
                    clipped = stops.iter().position(|stop| stop.is_some_and(|id| focus::is_focused(&ctx, id)));
                }
            })
            .revealing;
    });
    // Home and End scroll the bank without selecting a strip. A lazy strip can still run
    // off screen to keep focus. Move the same button to the edge that came into view
    // before Space or Enter can operate a hidden track. Never preempt a pending reveal.
    if !ui.is_sizing_pass()
        && !revealing
        && reveal.is_none()
        && let (Some((index, stops)), Some(part)) = (edge, clipped)
        && let Some(&Some(id)) = stops.get(part)
        && focus::request(&ctx, FocusTarget::Id(id))
    {
        focused = Some(index);
    }
    (revealing, focused)
}

/// A drop of the browser's payload on a strip: an effect joins the track's chain. The target
/// covers the whole strip, so a drop on its fader lands as one on its head.
struct StripDrop {
    insert: usize,
    rect: Rect,
}

impl DropTarget<DragPayload> for StripDrop {
    type Drop = (&'static str, Value);

    fn accept(&self, payload: &DragPayload, _at: Pos2, _op: DropOperation) -> Option<Self::Drop> {
        payload.on_mixer(self.insert)
    }

    fn mark(&self, _drop: &Self::Drop) -> DropMark {
        DropMark::Into(self.rect)
    }
}

/// A click on strip `i`'s name plate: Ctrl+click (with Shift or without) adds it to the tracks
/// selected together or takes it out, Shift+click selects the run from the selected insert to
/// it, a plain click it alone.
fn pick(desk: &Desk<'_>, i: usize, (ctrl, shift): (bool, bool)) {
    let (now, was) = (desk.selected, desk.together.iter().copied());
    let picked: Vec<usize> = if ctrl && desk.together.contains(&i) {
        was.filter(|t| *t != i).collect()
    } else if ctrl {
        was.chain([i]).collect()
    } else if shift {
        (now.min(i)..=now.max(i)).collect()
    } else {
        vec![i]
    };
    // The track clicked is selected, unless the click took it out of the selection.
    let Some(&focus) = picked.contains(&i).then_some(&i).or(picked.last()) else { return };
    desk.exec("mixer.select", json!({"insert": focus, "inserts": picked}));
}

/// A new peak redraws its strip, including the clickable peak readout. The stereo
/// bars can keep falling while all of the strip's controls replay.
#[derive(MemoProps)]
struct StripInputs<'a> {
    model: PanelModel,
    /// Its insert's own.
    stamp: u64,
    i: usize,
    short: bool,
    live: bool,
    peak: (Option<i32>, bool),
    #[memo_props(
        covered_by = "model",
        reason = "stamp tracks edits, model selections and layout. The strip keys its held peak and whether it leaves a meter room"
    )]
    desk: &'a Desk<'a>,
}

fn meter_room(i: usize) -> LiveRoom {
    LiveRoom::new(("mixer.stereo", i))
}

/// Fill only the rooms the visible strips left in this pass. Off-screen strips
/// and their clips are managed by Craft, including when the bank scrolls.
pub(super) fn show_live_meters(app: &LoopcraftApp, ui: &mut Ui) {
    for (i, pair) in app.meters.iter().enumerate() {
        if live_meter(app, i) {
            let held = app.mixer.held.get(i).copied().unwrap_or_default();
            let _ = meter_room(i).show(ui, |ui| meter_bridge(ui, i, *pair, held));
        }
    }
}

fn meter_bridge(ui: &mut Ui, i: usize, [left, right]: [f32; 2], held: f32) {
    let peak = (held >= SILENT).then(|| level_db(held));
    let levels = [ChannelLevel { level: level_db(left), peak }, ChannelLevel { level: level_db(right), peak }];
    with_env(
        ui,
        |overrides| {
            overrides.values.set(MeterLook::Desk);
        },
        |ui| {
            MeterBridge::new("Level", &levels)
                .automation_key(format!("mixer.{i}.meter"))
                .tooltip("Left and right channel levels in dB")
                .range(-48.0..=6.0)
                .zones(MeterZones::new(WARN_DB, 0.0))
                .show(ui);
        },
    );
}

/// Return the buttons whose Home and End reach the bank, even on a memoized replay.
/// The dials and fader keep those keys for their ranges.
fn draw_strip(inputs: &mut StripInputs<'_>, ui: &mut Ui) -> [Option<egui::Id>; 3] {
    let StripInputs { desk, i, short, live, .. } = *inputs;
    let Some(ins) = desk.project.mixer.get(i) else { return [None; 3] };
    let mute = Cell::new(None);
    let peak = Cell::new(None);
    let id = |what: &str| format!("mixer.{i}.{what}");
    let name = name_of(desk.project, i);
    let number = if i == 0 { "M".to_string() } else { i.to_string() };
    let width = strip_width(desk.layout, i == 0);
    let turn = if desk.layout == MixerLayout::Large { NameTurn::Level } else { NameTurn::Upward };
    let audible = desk.project.insert_audible(i);
    let held = desk.held.get(i).copied().unwrap_or(0.0);
    let (muted, pan, stereo, volume) = (ins.muted, ins.pan, ins.width, ins.volume);

    let head_number = number.clone();
    let track_color = widgets::srgba_of(ins.color);
    let selected = desk.together.contains(&i);
    let switches = |ui: &mut Ui, _: &mut craft::ui::contract::BodyCx<'_>| {
        let out = Switch::new(Bind::given(audible))
            .look(SwitchLook::Lamp)
            .label("Audible")
            .tooltip(if i == 0 {
                "Mute: click to mute the master"
            } else {
                "Mute: click to mute, right-click to solo, Ctrl+click to solo this track alone, Alt+click to solo it with its routing"
            })
            .automation_key(id("mute"))
            .show(ui);
        mute.set(Some(out.response.id));
        if out.events.landed().is_some() {
            if out.activation_mods.cmd || out.activation_mods.alt {
                if i > 0 {
                    desk.exec(if out.activation_mods.cmd { "mixer.soloOnly" } else { "mixer.soloRouted" }, json!({"insert": i}));
                }
            } else {
                desk.exec("mixer.set", json!({"insert": i, "muted": !muted}));
            }
        }
        if widgets::right_clicked(&out.response) {
            if i > 0 {
                desk.exec("mixer.set", json!({"insert": i, "solo": !ins.solo}));
            }
        } else {
            // Keyboard and assistive context requests still open the track's menu.
            strip_menu(ui, desk, i, &out.response, &id("mute.menu"));
        }
    };
    let pan_region = |ui: &mut Ui, _: &mut craft::ui::contract::BodyCx<'_>| {
        let out = with_env(
            ui,
            |overrides| {
                overrides.values.set(DialSize::Control);
            },
            |ui| {
                let reading = pan_reading(pan);
                AngleDial::new(Bind::given(f64::from(pan)).reset(0.0))
                    .range(-1.0..=1.0)
                    .step(0.001)
                    .key_step(0.02)
                    .drag(DialDrag::Relative)
                    .sweep(135.0)
                    .fill(DialFill::FromCentre)
                    .label("Panning")
                    .tooltip(format!("Mixer track panning: {reading}"))
                    .value_text(reading)
                    .automation_key(id("pan"))
                    .show(ui)
            },
        );
        for (value, drag) in gesture::steps(&out.events, &id("pan")) {
            desk.exec("mixer.set", with_drag(json!({"insert": i, "pan": value as f32}), drag));
        }
        let target = json!({"type": "insert-pan", "insert": i});
        let menu = Menu::context("Panning", &out.response).automation_key(format!("{}.menu", id("pan")));
        if let Some((command, params)) = menu.show(ui, |ui, _| target_menu(ui, &id("pan"), target.clone())).inner.flatten() {
            desk.exec(command, params);
        }
    };
    let width_region = |ui: &mut Ui, _: &mut craft::ui::contract::BodyCx<'_>| {
        let out = with_env(
            ui,
            |overrides| {
                overrides.values.set(DialSize::Control);
            },
            |ui| {
                // A double click goes back to the width as it comes, as an undo step of its own.
                // The engine stores f32. Restore the displayed tenths of a percent before converting
                // to the dial so an accessible 2% step reads back as one whole step.
                let tenths = (f64::from(stereo) * 1000.0).round();
                let reading = format!("{:.1}%", tenths / 10.0);
                // On the accessible 0..100 slider one step is 2% width. Only the physical sweep runs backwards.
                AngleDial::new(Bind::given(tenths / 20.0).reset(50.0))
                    .range(0.0..=100.0)
                    .step(0.05)
                    .key_step(1.0)
                    .reverse_sweep(true)
                    .drag(DialDrag::Relative)
                    .sweep(135.0)
                    .fill(DialFill::FromCentre)
                    .label("Stereo width")
                    .tooltip(format!("Stereo width: {reading}. Clockwise narrows to mono, counterclockwise widens to 200%. Double-click for 100%"))
                    .value_text(reading)
                    .automation_key(id("width"))
                    .show(ui)
            },
        );
        for (value, drag) in gesture::steps(&out.events, &id("width")) {
            desk.exec("mixer.set", with_drag(json!({"insert": i, "width": (value / 50.0) as f32}), drag));
        }
    };
    let value = |ui: &mut Ui, _: &mut craft::ui::contract::BodyCx<'_>| {
        let clipped = held > 1.0;
        let hint = if clipped { "Peak: this track went over 0 dB and clips; click to reset" } else { "Peak level since the last reset, in dB: click to reset" };
        // Keep the whole readout clickable even when its text shrinks to the silence symbol.
        // Use a quiet tile at rest and reserve the warning colour for a clipped peak.
        let look = if clipped { Variant::look(Emphasis::Solid, Tone::Bad) } else { Variant::look(Emphasis::Filled, Tone::Neutral) };
        let button = Button::new(db(held))
            // One width for every reading: a readout that took another would measure the whole mixer again as it plays.
            .room_for("+88.8")
            .frame(craft::ui::buttons::ButtonFrame::Dropdown)
            .tight()
            .text_role(TypeRole::Mono)
            .sizing(Sizing::FillWidth)
            .variant(look)
            .automation_key(id("peak"))
            .tooltip(hint)
            .description(format!("Peak {}", db(held)))
            .value(db(held));
        let out = button.show(ui);
        peak.set(Some(out.response.id));
        if out.clicked() {
            desk.act(Act::ClearHeld(i));
        }
    };
    let fader = |ui: &mut Ui| {
        let fader = Fader::new("Volume", Bind::given(gain_db(volume)), FLOOR_DB..=top_db())
            .automation_key(id("volume"))
            // Clicking the rail to focus a strip must never jump its level.
            .track_press(TrackPress::DesktopDragOnly)
            // Shift extends a strip selection. Holding it must not accelerate a level change.
            .pointer_modifiers(DragModifiers::new(Some(DragModifier::Alt), None))
            // The printed dB scale is a guide. Snapping would swallow fine movements near unity.
            .snap_to_marks(false)
            .tooltip("Drag to set volume, Alt for fine changes. Double-click to reset.")
            .scale(SliderScale::custom(db_position, db_at))
            .floor_text(Label::from("-∞"))
            .reset(0.0);
        // In compact inserts the numbered scale would displace the right meter channel. The
        // fixed master keeps the scale in view even when the inserts scroll.
        let fader = if width == StripWidth::Narrow { fader } else { fader.marks(MARKS.to_vec()).thin_marks(THIN_MARKS.to_vec()) };
        // Keep the master recognisable while the inserts scroll or another strip is selected.
        let out = with_env(
            ui,
            |overrides| {
                overrides.values.set(if i == 0 { SliderCapLook::AccentShortRidged } else { SliderCapLook::ShortRidged });
            },
            |ui| fader.show(ui),
        );
        for (value, drag) in gesture::steps(&out.events, &id("volume")) {
            let mut params = json!({"insert": i, "volume": db_gain(value)});
            if selected && desk.together.len() > 1 {
                params["inserts"] = json!(desk.together);
            }
            desk.exec("mixer.set", with_drag(params, drag));
        }
        let [automate, link] = target_items(json!({"type": "insert-volume", "insert": i}));
        let items =
            [(automate.0, automate.1, automate.2, true), (link.0, link.1, link.2, true), ("Reset this track", "mixer.reset", json!({"insert": i}), true)];
        let menu = Menu::context("Volume", &out.response).automation_key(format!("{}.menu", id("volume")));
        if let Some((command, params)) = menu.show(ui, |ui, _| menu_items(ui, &format!("{}.menu", id("volume")), items.clone())).inner.flatten() {
            desk.exec(command, params);
        }
    };
    let bridge = |ui: &mut Ui| {
        if live {
            // Across a horizontal row a live room holds its previous height. In a
            // vertical stack it receives the fader's available height on every resize.
            widgets::built_apart(|| Stack::new().sizing(Sizing::FillHeight).gap(Gap::None)).show(ui, |ui, _| {
                meter_room(i).reserve(ui, |ui| meter_bridge(ui, i, [0.0; 2], held));
            });
        } else {
            meter_bridge(ui, i, [0.0; 2], held);
        }
    };
    let routing = |ui: &mut Ui, _: &mut craft::ui::contract::BodyCx<'_>| send(ui, desk, i);

    // To a screen reader a strip is a group named by its track, and its controls are named by what they are within
    // it: `Volume` in `Insert 3`. `ChannelStrip` publishes that group, named by its `name`.
    let channel_strip = widgets::built_apart(|| {
        let strip = ChannelStrip::new(name.clone(), name.clone())
            .automation_key(format!("mixer.{i}"))
            .layout(StripLayout::Desk)
            .width(width)
            .name_turn(turn)
            .selected(selected)
            .head_hint(format!("{name}\nClick to select, Ctrl+click to toggle one track, Shift+click for a range. Selected faders move together. Double-click to rename, right-click to render or manage the track."))
            .audible(audible)
            // The track's number on a cap, lit in the accent on the selected track.
            .head(move |ui, _| {
                let cap = Badge::new(head_number.clone()).shape(BadgeShape::Tag).sizing(Sizing::FillWidth);
                // The original caps let the strip show through. Composite first so the number's ink
                // contrasts with the visible colour, even on tracks painted by the user.
                let env = Env::of(ui);
                let cap = if dark_bank(&env) {
                    let colors = &env.tokens.color;
                    let (ink, base) = if selected {
                        (colors.accent.indicator, colors.surface.chrome)
                    } else {
                        (Rgba::from(track_color), colors.surface.background)
                    };
                    let face = over(ink.faded(Opacity::SECONDARY), base);
                    cap.tint(DataColor::new(Srgba::from(face).into()))
                } else if selected {
                    cap.variant(Variant::look(Emphasis::Solid, Tone::Accent))
                } else {
                    cap.tint(DataColor::new(track_color.into()))
                };
                cap.show(ui);
            })
            .switches(switches)
            .pan(pan_region)
            .pair_pan_dials(desk.layout != MixerLayout::Compact)
            .value(value)
            .fader_meter(fader_meter(fader, bridge))
            .routing(routing);
        // A short strip gives the fader the room the second dial would take.
        // The strip menu's Stereo width submenu still carries its presets.
        if short { strip } else { strip.under_pan(width_region) }
    });
    let out = channel_strip.show(ui);
    match out.head_clicks {
        1 => pick(desk, i, (out.head_mods.cmd, out.head_mods.shift)),
        2 => desk.act(Act::Rename(i)),
        _ => {}
    }
    if let Some(head) = &out.head {
        strip_menu(ui, desk, i, head, &id("menu"));
    }
    // Only the run that lays the strip out for real is a drop target. A sizing run measures it at
    // no size, and the target it registered would take the owner's ordinal, so the real run's
    // target would change ordinal from pass to pass and never be handed the drop it won.
    if ui.is_sizing_pass() {
        return [None; 3];
    }
    // Autoscrolling can take the strip's head under the panel title. Only the visible part
    // of the strip may accept a drop or draw the outline.
    let rect = out.response.rect.intersect(ui.clip_rect());
    let zone = DropZone::new(ui.layer_id(), rect);
    if let Some((command, params)) = drag::zone_target(ui, out.response.id.with("drop"), zone, &StripDrop { insert: i, rect }) {
        desk.exec(command, params);
    }
    [out.head.as_ref().map(|head| head.id), mute.get(), peak.get()]
}

/// `params` with the gesture's merge key, when the step has one.
fn with_drag(mut params: Value, drag: Option<String>) -> Value {
    if let Some(key) = drag {
        params["drag"] = json!(key);
    }
    params
}

/// The fader's top, in dB: the gain at the end of its travel.
fn top_db() -> f64 {
    20.0 * f64::from(fader_to_gain(1.0)).log10()
}

/// A gain in dB for the fader, at its floor for silence.
fn gain_db(gain: f32) -> f64 {
    if gain <= 0.0 { FLOOR_DB } else { (20.0 * f64::from(gain).log10()).max(FLOOR_DB) }
}

/// The gain of a fader value in dB: silence at the floor.
fn db_gain(value: f64) -> f32 {
    if value <= FLOOR_DB { 0.0 } else { 10f64.powf(value / 20.0) as f32 }
}

/// Where a dB value stands along the fader: the travel of [`gain_to_fader`], 0 at the floor.
fn db_position(value: f64, min: f64, max: f64) -> f64 {
    if value <= min { 0.0 } else { f64::from(gain_to_fader(db_gain(value.min(max)))) }
}

/// The dB value at a place along the fader, the inverse of [`db_position`].
fn db_at(position: f64, min: f64, max: f64) -> f64 {
    let gain = fader_to_gain(position as f32);
    if gain <= 0.0 { min } else { (20.0 * f64::from(gain).log10()).clamp(min, max) }
}

const METER_FLOOR: f32 = 1e-6;

/// A meter level (linear gain) in dBFS, with silence far below the meter's range.
fn level_db(gain: f32) -> f32 {
    20.0 * gain.max(METER_FLOOR).log10()
}

/// The right-click menu of strip `i`, hung from `opener` (its head, where a double click renames
/// too, and its mute light, whose right-click is this menu's Solo) and keyed `menu`: what is done to
/// a mixer track as a whole.
fn strip_menu(ui: &mut Ui, desk: &Desk<'_>, i: usize, opener: &Response, menu: &str) {
    let Some(ins) = desk.project.mixer.get(i) else { return };
    let last = desk.project.mixer.len().saturating_sub(1);
    let shown = Menu::context("Mixer track", opener).automation_key(menu.to_string()).show(ui, |ui, _| {
        let mut picked = None;
        if item(ui, menu, "rename", "Rename…", true) {
            desk.act(Act::Rename(i));
        }
        if let Some(color) = widgets::color_menu(ui, menu, ins.color) {
            picked = Some(("mixer.set", json!({"insert": i, "color": color})));
        }
        if item(ui, menu, "solo", if ins.solo { "Unsolo" } else { "Solo" }, i > 0) {
            picked = Some(("mixer.set", json!({"insert": i, "solo": !ins.solo})));
        }
        Divider::horizontal().show(ui);
        let channels = loopcraft_engine::steps::selection(desk.session);
        let can_route = channels.iter().any(|&c| desk.project.channels.get(c).is_some_and(|ch| ch.insert != i));
        if item(ui, menu, "routeChannel", "Route selected channels here", can_route) {
            picked = Some(("channel.set", json!({"channels": channels, "insert": i})));
        }
        let fits = i > 0
            && !channels.is_empty()
            && channels.len() <= desk.project.mixer.len().saturating_sub(i)
            && channels.iter().all(|&c| c < desk.project.channels.len());
        if item(ui, menu, "routeChannelsFrom", "Route selected channels starting here", fits) {
            picked = Some(("channel.routeFrom", json!({"channels": channels, "insert": i})));
        }
        Menu::submenu_row_keyed(ui, "Copy state to", format!("{menu}.copyTo"), last > 0, None, |ui, _| {
            for to in (0..=last).filter(|to| *to != i) {
                if item(ui, menu, &format!("copyTo{to}"), name_of(desk.project, to), true) {
                    picked = Some(("mixer.duplicate", json!({"insert": i, "to": to})));
                }
            }
        });
        for (id, label, key, on) in [("polarity", "Reverse polarity", "invert", ins.invert), ("swap", "Swap left and right", "swap", ins.swap)] {
            if MenuItem::new(label).check(on).automation_key(format!("{menu}.{id}")).show(ui).ran {
                picked = Some(("mixer.set", json!({"insert": i, key: !on})));
            }
        }
        // The presets of the width dial, which a strip too short for it leaves to this menu.
        Menu::submenu_row_keyed(ui, "Stereo width", format!("{menu}.width"), true, None, |ui, _| {
            for (label, width) in [("Mono", 0.0), ("50%", 0.5), ("100%", 1.0), ("150%", 1.5), ("200%", 2.0)] {
                let row = MenuItem::new(label).radio_mark((ins.width - width).abs() < 1e-3);
                if row.automation_key(format!("{menu}.width{}", (width * 100.0) as u32)).show(ui).ran {
                    picked = Some(("mixer.set", json!({"insert": i, "width": width})));
                }
            }
        });
        Divider::horizontal().show(ui);
        // A menu outside the selection renders just its track, keeping the selection intact.
        let selected = desk.session.inserts();
        let render = if selected.contains(&i) { selected } else { vec![i] };
        let items = [
            ("Render to audio file", "mixer.renderTracks", json!({"inserts": render, "background": true}), true),
            ("Solo with its routing", "mixer.soloRouted", json!({"insert": i}), i > 0),
            ("Move left", "mixer.moveInsert", json!({"insert": i, "to": i.saturating_sub(1)}), i > 1),
            ("Move right", "mixer.moveInsert", json!({"insert": i, "to": i + 1}), i > 0 && i < last),
            ("Add track after", "mixer.addInsert", json!({"after": i}), true),
            ("Save state…", "mixer.saveState", json!({"insert": i}), true),
            ("Load state…", "mixer.loadState", json!({"insert": i}), true),
            ("Reset", "mixer.reset", json!({"insert": i}), true),
            ("Delete track", "mixer.removeInsert", json!({"insert": i}), i > 0),
        ];
        picked = menu_items(ui, menu, items).or(picked);
        Menu::submenu_row_keyed(ui, "Trim unused tracks", format!("{menu}.trim"), true, None, |ui, _| {
            for (id, label, with_effects) in [("unlinked", "Remove empty unused tracks", false), ("nonEmpty", "Remove all unused tracks", true)] {
                if item(ui, menu, id, label, true) {
                    picked = Some(("mixer.trimUnused", json!({"with_effects": with_effects})));
                }
            }
        });
        picked
    });
    let Some((command, params)) = shown.inner.flatten() else { return };
    // The state files are picked in the host's dialog; a programmatic call names its path. Loading a
    // state into one insert renumbers nothing, so the held peaks stay.
    if let Some(dialog) = FileDialog::of_state(command) {
        desk.act(Act::Pick(dialog, command, params));
        return;
    }
    // A trim may leave every track in place. Let follow_mixer forget peaks only when the track count changes.
    if !matches!(command, "channel.set" | "channel.routeFrom" | "mixer.set" | "mixer.soloRouted" | "mixer.renderTracks" | "mixer.trimUnused") {
        desk.act(Act::Renumber);
    }
    desk.exec(command, params);
}

/// The routing control at the foot of strip `i`: how much of the selected insert it receives (its
/// light in the accent tone when that feeds the sidechain bus), or on the master whether the
/// selected insert feeds it. Right-click for the routing menu. The selected strip and the master's
/// own selection show none.
fn send(ui: &mut Ui, desk: &Desk<'_>, i: usize) {
    let from = desk.selected;
    let Some(src) = desk.project.mixer.get(from).filter(|_| from != 0 && from != i) else { return };
    let id = format!("mixer.{i}.send");
    let menu = format!("{id}.menu");
    let name = name_of(desk.project, from);
    let only = ("Route to this track only", "mixer.routeTo", json!({"insert": from, "to": i}), true);
    if i == 0 {
        let out = Switch::new(Bind::given(src.to_master))
            .look(SwitchLook::Lamp)
            // In the master's group: where it goes is the group, what comes is the name.
            .label(format!("Route from {name}"))
            .tooltip(format!("{name} to master: click to switch the route on or off, right-click for routing"))
            .automation_key(id.clone())
            .show(ui);
        if let Some(on) = out.events.landed() {
            desk.exec("mixer.route", json!({"insert": from, "to_master": *on}));
        }
        let shown = Menu::context("Routing", &out.response).automation_key(menu.clone()).show(ui, |ui, _| menu_items(ui, &menu, [only.clone()]));
        if let Some((command, params)) = shown.inner.flatten() {
            desk.exec(command, params);
        }
        return;
    }
    let (level, keyed) = src.sends.iter().find(|s| s.to == i).map_or((0.0, false), |s| (s.level, s.sidechain));
    let kind = if keyed { "Sidechain" } else { "Send" };
    widgets::built_apart(|| Row::new().gap(Gap::Tight)).show(ui, |ui, _| {
        let out = with_env(
            ui,
            |overrides| {
                overrides.values.set(DialSize::Icon);
            },
            |ui| {
                let reading = widgets::percent(level);
                AngleDial::new(Bind::given(f64::from(level)).reset(1.0))
                    .range(0.0..=1.0)
                    .step(0.001)
                    .key_step(0.01)
                    .drag(DialDrag::Relative)
                    .sweep(135.0)
                    .fill(DialFill::FromStart)
                    .label(format!("{kind} from {name}"))
                    .tooltip(format!(
                        "{kind} from {name}: {reading}. Click to connect, drag to set the level, drag to zero to disconnect, right-click for routing"
                    ))
                    .value_text(reading)
                    .automation_key(id.clone())
                    .show(ui)
            },
        );
        Lamp::new(format!("{kind} from {name} on"), if level > 0.0 { 1.0 } else { 0.0 }).tone(if keyed { Tone::Accent } else { Tone::Good }).show(ui);
        // A plain send is the sidechain switched off: either way the send is made when it is missing.
        let sidechain = |on: bool| json!({"insert": from, "to": i, "on": on});
        let items = [
            only.clone(),
            ("Sidechain to this track", "mixer.sidechain", sidechain(true), true),
            ("Send to this track", "mixer.sidechain", sidechain(false), true),
        ];
        let shown = Menu::context("Routing", &out.response).automation_key(menu.clone()).show(ui, |ui, _| menu_items(ui, &menu, items.clone()));
        if let Some((command, params)) = shown.inner.flatten() {
            desk.exec(command, params);
        } else if level == 0.0 && out.events.is_empty() && clicked(&out.response) {
            desk.exec("mixer.send", json!({"insert": from, "to": i, "level": 1.0}));
        } else {
            for (value, drag) in gesture::steps(&out.events, &id) {
                desk.exec("mixer.send", with_drag(json!({"insert": from, "to": i, "level": value as f32}), drag));
            }
        }
    });
}

/// At least ten rows and a free row after the last effect until the rack is full.
struct Slots<'a>(&'a [EffectSlot]);

impl DisplayOrder<usize> for Slots<'_> {
    fn len(&self) -> usize {
        self.0.len().saturating_add(1).clamp(SLOTS, MAX_EFFECTS)
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        Some(self.0.get(at).map_or_else(|| Cow::Owned(format!("Slot {}", at + 1)), |fx| Cow::Borrowed(fx.plugin.kind.label())))
    }
}

impl ItemSource<usize> for Slots<'_> {
    fn toggled(&self, at: usize, _column: &ColumnKey) -> bool {
        self.0.get(at).is_some_and(|fx| fx.enabled)
    }

    fn toggle_enabled(&self, at: usize, _column: &ColumnKey) -> bool {
        at < self.0.len()
    }

    /// A click on an empty slot lists the effects; one on an effect opens its editor.
    fn menu_on_click(&self, at: usize) -> bool {
        at >= self.0.len()
    }
}

/// The meters can move on every frame. Only the strips read them. Replay the selected
/// insert's effects separately, keeping the rows live for menu input and slot edits.
#[derive(MemoProps)]
struct EffectsInputs<'a> {
    model: PanelModel,
    /// The selected insert's own.
    stamp: u64,
    #[memo_props(
        covered_by = "model",
        reason = "stamp tracks the selected insert's edits, the model the selection, layout and open menus. The desk receives actions"
    )]
    desk: &'a Desk<'a>,
    #[memo_props(hash = "the width role and its points determine the room for the effect names")]
    width: LeastWidth,
    #[memo_props(hash = "the search string contains the entire filter shown in an empty slot's menu")]
    search: &'a mut String,
}

/// The effect rack of the selected insert: a header (its name, a new track, the strip width) over
/// the slots. A click on an effect opens it, a drag moves it up or down the rack, the lamp
/// switches it on or off and the knob is its mix; the menu of an empty slot lists the effects.
fn effects(ui: &mut Ui, desk: &Desk<'_>, width: LeastWidth, search: &mut String) {
    let insert = desk.selected;
    let Some(ins) = desk.project.mixer.get(insert) else { return };
    let count = ins.effects.len();
    // The effect names sit between a switch and a mix dial. Reserve a side list beside the scrolling strips,
    // letting the track name yield to the header controls when the dock narrows.
    // When the floating desk extends below the workspace, scroll the list within the visible height.
    let room = ui.available_rect_before_wrap();
    let height = (ui.clip_rect().bottom().min(room.bottom()) - room.top()).max(0.0);
    widgets::built_apart(|| {
        let column = Stack::new().sizing(Sizing::RoleWidth(width)).gap(Gap::Tight);
        if height < room.height() && height > 0.0 { column.room_height(height) } else { column }
    })
    .show(ui, |ui, _| {
        // Keep the layout key inside the header menu's edge without shortening the fader rails.
        widgets::built_apart(|| Row::new().fill_width().gap(Gap::Tight).pad(Pad::Control).pad_edges(PadEdges::Inline)).show(ui, |ui, _| {
            let chain = Switch::new(Bind::given(!ins.bypass))
                .look(SwitchLook::Lamp)
                .label("Track effects")
                .tooltip("Switch this track's whole effect chain on or off")
                .automation_key("mixer.chain")
                .show(ui);
            if let Some(on) = chain.events.landed() {
                desk.exec("mixer.set", json!({"insert": insert, "bypass": !on}));
            }
            Text::new(format!("Mixer – {}", name_of(desk.project, insert))).role(TypeRole::Label).elide(Elide::End).show(ui);
            let add = IconButton::new(IconSpec::svg(IconId::new("plus")))
                .variant(Variant::look(Emphasis::Outline, Tone::Neutral))
                .label("Add a mixer track after this one")
                .tooltip("Add a mixer track after this one")
                .automation_key("mixer.addInsert")
                .show(ui);
            if add.clicked() {
                desk.act(Act::Renumber);
                desk.exec("mixer.addInsert", json!({"after": insert}));
            }
            // The caption names the width the strips have; a click goes to the next.
            let caption = match desk.layout {
                MixerLayout::Compact => "Compact",
                MixerLayout::Wide => "Wide",
                MixerLayout::Large => "Large",
            };
            let width = Button::new(caption).tooltip("Strip width: compact, wide, or large with taller meters").automation_key("mixer.layout").show(ui);
            if width.clicked() {
                desk.exec("mixer.layout", json!({}));
            }
        });
        let mixes = RefCell::new(Vec::new());
        let ctx = ui.ctx().clone();
        let columns = vec![ColumnSpec::toggle(ENABLED, Label::Empty, ToggleColumn::default()), ColumnSpec::new(NAME, Label::Empty, ColumnWidth::fill(1.0))];
        let source = Slots(&ins.effects);
        let shown = with_env(
            ui,
            |overrides| {
                overrides.values.set(DialSize::Icon);
            },
            |ui| {
                let list = widgets::built_apart(|| {
                    List::<usize>::new("Effects")
                        .select(SelectMode::None)
                        // A rack selects nothing, so the keyboard arrives on its first slot.
                        .lead_on_open(LeadOnOpen::First)
                        .header(false)
                        // Own the scroll in a short dock and stop on a whole slot. The strips scroll separately.
                        .sizing(Sizing::FillWidth)
                        .columns(columns.clone())
                        .activate(ActivateOn::Click)
                        .menu_on_click(true)
                        .reorder(ReorderRule::new().onto_row())
                        .tooltip("Effect: click to open, drag to reorder, right-click for presets and more")
                        .automation_key("mixer.effects")
                });
                list.show_items(ui, &source, &mut |&s, icx| {
                    let key = format!("mixer.slot{s}");
                    let Some(fx) = ins.effects.get(s) else {
                        return ListRow::new(format!("Slot {}", s + 1))
                            .row_surface(SurfaceKind::Sunken)
                            .role(TypeRole::Label)
                            .layer(true)
                            .ink(RowInk::Muted)
                            .automation_key(key)
                            .tooltip("Empty slot: click to add an effect, or to paste the one copied")
                            .cells(icx.cells())
                            .state(icx.row.clone());
                    };
                    let mix = format!("{key}.mix");
                    let reading = widgets::percent(fx.mix);
                    let dial = AngleDial::new(Bind::given(f64::from(fx.mix)).reset(1.0))
                        .range(0.0..=1.0)
                        .step(0.001)
                        .key_step(0.01)
                        .drag(DialDrag::Relative)
                        .sweep(135.0)
                        .fill(DialFill::FromStart)
                        .label("Effect mix")
                        .tooltip(format!("Effect mix: {reading} of the signal goes through the effect"))
                        .value_text(reading)
                        .automation_key(mix.clone());
                    let (mixes, ctx) = (&mixes, &ctx);
                    // A bypassed effect's name is dimmed.
                    ListRow::new(fx.plugin.kind.label())
                        .role(TypeRole::Label)
                        .layer(true)
                        .ink(if fx.enabled { RowInk::Normal } else { RowInk::Muted })
                        .automation_key(key.clone())
                        .tooltip("Effect: click to open, drag to reorder, right-click for presets and more")
                        .cells(icx.cells())
                        .state(icx.row.clone())
                        // Lift occupied slots, including bypassed ones, above the empty rows.
                        .row_surface(SurfaceKind::Raised)
                        .striped(true)
                        .toggle(ToggleCell::new(ENABLED, ToggleFace::Lamp, ToggleState::of(fx.enabled), "Switch {row} on or off").key(format!("{key}.enabled")))
                        .trailing_field(dial, move |out| {
                            // The list's measuring run shows the row too; the dial it shows there is not the one on screen.
                            if measure::effect(ctx, "mixer::mix") {
                                mixes.borrow_mut().push((s, mix, out));
                            }
                        })
                })
            },
        );
        for event in &shown.events {
            match event {
                CollectionEvent::Activate(s) if *s < count => desk.act(Act::Open(insert, *s)),
                // The effect list of an empty slot starts with nothing typed.
                CollectionEvent::ContextMenu(request) if request.key >= count => search.clear(),
                CollectionEvent::Toggle(edit) => {
                    if let Some(cell) = edit.landed().filter(|cell| cell.key < count) {
                        desk.exec("mixer.effect", json!({"insert": insert, "slot": cell.key, "enabled": cell.on}));
                    }
                }
                // `to` is the moved slot's place once it is taken out, which is the slot it ends in:
                // what `mixer.moveEffect` takes. A drop where the drag began moves nothing.
                CollectionEvent::Reorder(edit @ (EditEvent::Commit { .. } | EditEvent::Set { .. })) => {
                    if let Some(moved) = edit.landed().filter(|moved| moved.key < count) {
                        let to = moved.to.min(count.saturating_sub(1));
                        if to != moved.key {
                            desk.exec("mixer.moveEffect", json!({"insert": insert, "slot": moved.key, "to": to}));
                        }
                    }
                }
                _ => {}
            }
        }
        for (s, mix, out) in mixes.into_inner() {
            for (value, drag) in gesture::steps(&out.events, &mix) {
                desk.exec("mixer.effect", with_drag(json!({"insert": insert, "slot": s, "mix": value as f32}), drag));
            }
            let target = json!({"type": "effect-mix", "insert": insert, "slot": s});
            let menu = Menu::context("Effect mix", &out.response).automation_key(format!("{mix}.menu"));
            if let Some((command, params)) = menu.show(ui, |ui, _| target_menu(ui, &mix, target.clone())).inner.flatten() {
                desk.exec(command, params);
            }
        }
        if let Some(s) = shown.menu.as_ref().map(|request| request.key) {
            slot_menu(ui, desk, &shown.response, s, &ins.effects, &mut *search);
        }
    });
}

/// The menu of slot `s`, hung from the effect list `list` while the list reports the slot's
/// request: for an effect, what is done to it; for an empty slot, the copied effect to paste and
/// the effects to add, narrowed by what is typed (Enter takes the first).
fn slot_menu(ui: &mut Ui, desk: &Desk<'_>, list: &Response, s: usize, effects: &[EffectSlot], search: &mut String) {
    let insert = desk.selected;
    let menu = format!("mixer.slot{s}.menu");
    let here = json!({"insert": insert, "slot": s});
    let with = |key: &str, value: Value| {
        let mut params = here.clone();
        params[key] = value;
        params
    };
    let shown = Menu::context("Effect slot", list).automation_key(menu.clone()).show(ui, |ui, _| {
        let mut picked = None;
        let Some(fx) = effects.get(s) else {
            if item(ui, &menu, "paste", "Paste", true) {
                picked = Some(Act::Exec("mixer.pasteEffect", json!({"insert": insert})));
            }
            Divider::horizontal().show(ui);
            let field = TextField::search("Search effects", Bind::bound(&mut *search))
                .placeholder("Search effects…")
                .submits()
                .automation_key(format!("{menu}.search"))
                // The list opens ready to type into.
                .default_stop()
                .show(ui);
            let query = search.trim().to_lowercase();
            let found: Vec<_> = effect_kinds().filter(|kind| kind.label().to_lowercase().contains(&query)).collect();
            if let Some(first) = found.first().filter(|_| field.submitted) {
                picked = Some(Act::Exec("mixer.addEffect", json!({"insert": insert, "kind": first.id()})));
                // The field is no menu row: its pick closes the list as a row's would, or the slot it filled would
                // show its own menu in its place.
                Menu::close_after_pick(ui);
            }
            for kind in &found {
                if item(ui, &menu, kind.id(), crate::workspace::kind_label(*kind).into_owned(), true) {
                    picked = Some(Act::Exec("mixer.addEffect", json!({"insert": insert, "kind": kind.id()})));
                }
            }
            if found.is_empty() {
                Text::new("No effect has that in its name.").show(ui);
            }
            return picked;
        };
        Menu::submenu_row_keyed(ui, "Replace with", format!("{menu}.replace"), true, None, |ui, _| {
            for kind in effect_kinds() {
                if item(ui, &menu, &format!("replace.{}", kind.id()), crate::workspace::kind_label(kind).into_owned(), kind != fx.plugin.kind) {
                    picked = Some(Act::Exec("mixer.replaceEffect", with("kind", json!(kind.id()))));
                }
            }
        });
        Menu::submenu_row_keyed(ui, "Presets", format!("{menu}.presets"), true, None, |ui, _| {
            for preset in presets::of(fx.plugin.kind) {
                if item(ui, &menu, &format!("preset.{}", widgets::menu_id(preset.name)), preset.name, true) {
                    picked = Some(Act::Exec("preset.apply", with("name", json!(preset.name))));
                }
            }
            // The user's own, under the factory ones (renamed and deleted in the effect's window).
            let own = widgets::listed_once(ui, &format!("{menu}.{}", fx.plugin.kind.id()), || userpresets::of(fx.plugin.kind, desk.session.viewer()));
            if !own.is_empty() {
                Divider::horizontal().show(ui);
            }
            for (n, name) in own.iter().enumerate() {
                if item(ui, &menu, &format!("preset.own{n}"), name.clone(), true) {
                    picked = Some(Act::Exec("preset.apply", with("name", json!(name))));
                }
            }
            Divider::horizontal().show(ui);
            if item(ui, &menu, "preset.save", "Save preset…", true) {
                picked = Some(Act::SavePreset(here.clone()));
            }
        });
        Divider::horizontal().show(ui);
        let count = effects.len();
        for (id, label, command, params, enabled) in [
            ("moveUp", "Move up", "mixer.moveEffect", with("to", json!(s.saturating_sub(1))), s > 0),
            ("moveDown", "Move down", "mixer.moveEffect", with("to", json!(s + 1)), s + 1 < count),
            ("bypass", if fx.enabled { "Bypass" } else { "Switch on" }, "mixer.effect", with("enabled", json!(!fx.enabled)), true),
            (
                "smartDisable",
                if fx.smart_disable { "Smart disable: on" } else { "Smart disable: off" },
                "mixer.effect",
                with("smart_disable", json!(!fx.smart_disable)),
                true,
            ),
            ("copy", "Copy", "mixer.copyEffect", here.clone(), true),
            ("paste", "Paste over", "mixer.pasteEffect", here.clone(), true),
            ("delete", "Delete", "mixer.removeEffect", here.clone(), true),
        ] {
            if item(ui, &menu, id, label, enabled) {
                picked = Some(Act::Exec(command, params));
            }
        }
        picked
    });
    if let Some(act) = shown.inner.flatten() {
        desk.act(act);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::Rig;

    fn rig() -> Rig {
        // Without the browser: what a command asks of it waits process-wide for the first browser
        // to draw, and the browser's own test must be the one to take it.
        let mut session = Session::default();
        session.view.browser = false;
        Rig::with(session, 1.0 / 60.0)
    }

    /// A strip replays while this stays the same, so it tells apart all its peak readout does.
    #[test]
    fn a_peak_that_reads_differently_is_shown_differently() {
        for (one, other) in [(0.00005, 0.0001002), (0.5, 0.51), (1.0, 1.0001)] {
            assert_ne!(peak_shown(one), peak_shown(other), "{} and {}", db(one), db(other));
        }
        assert_eq!(peak_shown(0.5), peak_shown(0.5001));
    }

    #[test]
    fn an_effect_mix_stays_live_for_the_keyboard_and_automation_while_the_meters_move() {
        let mut rig = rig();
        rig.run("mixer.select", json!({"insert": 1}));
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        rig.run("channel.step", json!({"channel": 0, "step": 0, "on": true}));
        rig.run("transport.play", json!({}));
        let key = "mixer.slot0.mix";
        let mix = |rig: &Rig| rig.app().session.project.mixer[1].effects[0].mix;
        rig.send("ui.focus", json!({"id": key}));
        let initial = mix(&rig);
        let reading = rig.value(key).unwrap();
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 2048]));
        rig.frames(5);
        assert_eq!(rig.focused().as_deref(), Some(key));
        assert_eq!(rig.value(key).unwrap(), reading);
        rig.key("Minus");
        assert!(mix(&rig) < initial);
        rig.run("edit.undo", json!({}));
        assert_eq!(mix(&rig), initial);
        rig.run("mixer.effect", json!({"insert": 1, "slot": 0, "mix": 0.3}));
        assert_ne!(rig.value(key).unwrap(), reading);
        rig.run("mixer.select", json!({"insert": 2}));
        assert!(!rig.has(key));
        rig.run("mixer.select", json!({"insert": 1}));
        assert_eq!(rig.value(key).unwrap(), widgets::percent(mix(&rig)));
    }

    /// The knob at a strip's foot is the selected insert's send, which an edit of that insert moves.
    #[test]
    fn a_strip_shows_what_the_selected_insert_sends_it() {
        let mut rig = rig();
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.run("mixer.select", json!({"insert": 1}));
        for (level, shown) in [(1.0, "100%"), (0.4, "40%")] {
            rig.run("mixer.send", json!({"insert": 1, "to": 2, "level": level}));
            rig.frames(2);
            assert_eq!(rig.value("mixer.2.send").as_deref(), Some(shown));
        }
    }

    #[test]
    fn double_click_restores_send_and_effect_mix_independently() {
        let mut rig = rig();
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.run("mixer.select", json!({"insert": 1}));
        rig.run("mixer.send", json!({"insert": 1, "to": 2, "level": 1.0}));
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        let send = |rig: &Rig| rig.app().session.project.mixer[1].sends.iter().find(|s| s.to == 2).unwrap().level;
        let mix = |rig: &Rig| rig.app().session.project.mixer[1].effects[0].mix;
        let initial = (send(&rig), mix(&rig));
        rig.run("mixer.send", json!({"insert": 1, "to": 2, "level": 0.4}));
        rig.run("mixer.effect", json!({"insert": 1, "slot": 0, "mix": 0.3}));
        let changed = (send(&rig), mix(&rig));
        assert!(changed.0 < initial.0 && changed.1 < initial.1);
        rig.double_click("mixer.2.send");
        assert_eq!((send(&rig), mix(&rig)), (initial.0, changed.1));
        rig.double_click("mixer.slot0.mix");
        assert_eq!((send(&rig), mix(&rig)), initial);
        rig.run("edit.undo", json!({}));
        assert_eq!((send(&rig), mix(&rig)), (initial.0, changed.1));
    }

    #[test]
    fn home_and_end_scroll_the_whole_mixer_without_selecting_an_insert() {
        let mut rig = rig();
        rig.run("mixer.select", json!({"insert": 1}));
        let last = rig.app().session.project.mixer.len() - 1;
        let visible = |rig: &Rig, index: usize| {
            let key = format!("mixer.{index}.select");
            rig.has(&key) && rig.rect("mixer.scroll").x_range().contains(rig.rect(&key).center().x)
        };
        let master = rig.rect("mixer.0.select");
        assert!(visible(&rig, 1) && !visible(&rig, last));
        rig.send("ui.focus", json!({"id": "mixer.1.peak"}));
        rig.key("End");
        assert!(visible(&rig, last) && !visible(&rig, 1), "End must reach the last scrolling strip");
        assert_eq!(rig.rect("mixer.0.select"), master);
        assert_eq!(rig.app().session.insert, 1);
        rig.key("Home");
        assert!(visible(&rig, 1) && !visible(&rig, last), "Home must return to the first scrolling strip");
        assert_eq!(rig.app().session.insert, 1);
    }

    #[test]
    fn home_and_end_keep_the_mixer_button_visible_and_activate_only_the_visible_track() {
        let mut rig = rig();
        rig.run("mixer.select", json!({"insert": 1}));
        let last = rig.app().session.project.mixer.len() - 1;
        for part in ["peak", "select", "mute"] {
            let first = format!("mixer.1.{part}");
            let end = format!("mixer.{last}.{part}");
            rig.send("ui.focus", json!({"id": first}));
            for (key, target) in [("End", &end), ("Home", &first)] {
                rig.key(key);
                assert_eq!(rig.focused().as_deref(), Some(target.as_str()), "{part} after {key}");
                assert!(rig.rect("mixer.scroll").x_range().contains(rig.rect(target).center().x));
                assert_eq!(rig.app().session.insert, 1);
            }
        }
        let muted = |rig: &Rig, i: usize| rig.app().session.project.mixer[i].muted;
        let (first, end) = (muted(&rig, 1), muted(&rig, last));
        rig.key("End");
        rig.key("Space");
        assert_eq!(muted(&rig, 1), first);
        assert_ne!(muted(&rig, last), end);
        rig.run("edit.undo", json!({}));
        assert_eq!(muted(&rig, last), end);
    }

    #[test]
    fn mixer_arrows_cross_the_visible_bank_one_strip_at_a_time_after_home_and_end() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        rig.frames(4);
        let last = rig.app().session.project.mixer.len() - 1;
        let selected = rig.app().session.insert;
        rig.send("ui.focus", json!({"id": "mixer.1.peak"}));
        for (edge, arrow) in [("End", "ArrowLeft"), ("Home", "ArrowRight")] {
            rig.key(edge);
            for n in 1..=last / 2 {
                rig.key(arrow);
                let i = if edge == "End" { last - n } else { n + 1 };
                let key = format!("mixer.{i}.peak");
                assert_eq!(rig.focused().as_deref(), Some(key.as_str()), "{n} {arrow} presses after {edge}");
                assert!(rig.rect("mixer.scroll").x_range().contains(rig.rect(&key).center().x));
                assert_eq!(rig.app().session.insert, selected);
            }
        }
    }

    #[test]
    fn the_demo_opens_with_the_first_and_selected_insert_fully_visible() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        rig.frames(4);
        let bank = rig.rect("mixer.scroll");
        for i in [1, rig.app().session.insert] {
            let head = rig.rect(&format!("mixer.{i}.select"));
            assert!(bank.contains_rect(head), "the demo should show insert {i} at {head:?} inside {bank:?}");
        }
        // Moving one strip past the right edge keeps the previous selection beside the new one.
        let last = (1..rig.app().session.project.mixer.len())
            .take_while(|i| {
                let key = format!("mixer.{i}.select");
                rig.has(&key) && bank.contains_rect(rig.rect(&key))
            })
            .last()
            .unwrap();
        rig.run("mixer.select", json!({"insert":last + 1}));
        rig.frames(4);
        for i in [last, last + 1] {
            let head = rig.rect(&format!("mixer.{i}.select"));
            assert!(bank.contains_rect(head), "moving to the next insert should keep its neighbour visible: {head:?} in {bank:?}");
        }
    }

    #[test]
    fn the_desktop_mixer_keeps_the_demo_bank_in_reach_beside_its_effects() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        for (layout, last) in [("compact", 7), ("wide", 5)] {
            rig.run("mixer.select", json!({"insert": 1}));
            rig.run("mixer.layout", json!({"layout": layout}));
            rig.frames(4);
            let bank = rig.rect("mixer.scroll");
            for i in [1, last] {
                assert!(bank.contains_rect(rig.rect(&format!("mixer.{i}.select"))), "{layout} insert {i} outside {bank:?}");
            }
            let effects = rig.rect("mixer.effects");
            for id in ["mixer.addInsert", "mixer.layout"] {
                let button = rig.rect(id);
                assert!(effects.left() <= button.left() && button.right() <= effects.right(), "{layout} {id} at {button:?} outside {effects:?}");
            }
        }
    }

    #[test]
    fn selecting_a_visible_insert_keeps_the_strips_beside_it_in_view() {
        let mut rig = rig();
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.run("mixer.layout", json!({"layout": "compact"}));
        rig.run("mixer.select", json!({"insert": 1}));
        rig.frames(4);
        let before = rig.rect("mixer.1.select");
        let third = rig.rect("mixer.3.select");
        assert!(rig.rect("mixer.scroll").x_range().contains(third.right()));
        rig.run("mixer.select", json!({"insert": 3}));
        rig.frames(4);
        assert_eq!(rig.rect("mixer.1.select"), before, "selecting a visible strip must not move its neighbours");
    }

    #[test]
    fn selecting_an_insert_by_command_reveals_its_strip_beside_the_master() {
        let mut rig = rig();
        rig.run("mixer.layout", json!({"layout":"large"}));
        // Read both strips after the same number of layout frames.
        rig.frames(4);
        let last = rig.app().session.project.mixer.len() - 1;
        let head = format!("mixer.{last}.select");
        let master = rig.rect("mixer.0.select");
        assert!(!rig.has(&head));
        let meter = format!("mixer.{last}.meter");
        assert!(!rig.has(&meter));
        rig.run("mixer.select", json!({"insert":last}));
        rig.frames(4);
        assert_eq!(rig.rect("mixer.0.select"), master, "the fixed master moved when the selection scrolled into view");
        assert!(rig.rect("mixer.scroll").x_range().contains(rig.rect(&head).center().x));
        assert!(rig.rect("mixer.scroll").x_range().contains(rig.rect(&meter).center().x));
    }

    #[test]
    fn a_new_template_shows_the_first_insert_after_scrolling_to_the_last() {
        let mut rig = rig();
        rig.run("mixer.layout", json!({"layout":"large"}));
        let last = rig.app().session.project.mixer.len() - 1;
        rig.run("mixer.select", json!({"insert": last}));
        rig.frames(4);
        assert!(!rig.has("mixer.1.select"));
        rig.run("file.newFromTemplate", json!({"template": "basic"}));
        rig.frames(4);
        assert!(rig.rect("mixer.scroll").x_range().contains(rig.rect("mixer.1.select").center().x));
    }

    #[test]
    fn a_live_meter_falls_independently_of_its_peak_and_the_focused_strip() {
        let mut rig = rig();
        rig.run("mixer.layout", json!({"layout": "compact"}));
        rig.run("channel.step", json!({"channel": 0, "step": 0, "on": true}));
        let focus = "mixer.2.volume";
        rig.send("ui.focus", json!({"id": focus}));
        rig.run("transport.play", json!({}));
        let level = |rig: &Rig| {
            let tree = rig.tree();
            tree.find_key("mixer.1.meter.channel.0")
                .into_iter()
                .find_map(|node| tree.numeric_of(node)?.value)
                .expect("the first channel of the stereo meter reports its level")
        };
        let silent = level(&rig);
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 2048]));
        rig.frames(1);
        let hit = level(&rig);
        assert!(hit > silent);
        let held = rig.value("mixer.1.peak").unwrap();
        rig.frames(8);
        assert!(level(&rig) < hit, "the meter must fall while the peak stays put");
        assert_eq!(rig.value("mixer.1.peak"), Some(held));
        assert_eq!(rig.focused().as_deref(), Some(focus));

        let audible = |rig: &Rig| {
            let tree = rig.tree();
            tree.find_key("mixer.1.mute").into_iter().find_map(|node| tree.toggled_of(node)).unwrap()
        };
        let on = audible(&rig);
        rig.run("mixer.set", json!({"insert": 2, "solo": true}));
        assert_ne!(audible(&rig), on, "soloing another strip changes this lamp");
        rig.run("mixer.set", json!({"insert": 2, "solo": false}));
        assert_eq!(audible(&rig), on);
        rig.run("mixer.set", json!({"insert": 1, "muted": true}));
        assert_ne!(audible(&rig), on);
    }

    #[test]
    fn peaks_held_go_when_the_tracks_are_renumbered_by_any_path() {
        let mut rig = rig();
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        rig.frames(1);
        // Track 2 went over full scale: its readout stays red until it is clicked.
        let clip = |rig: &mut Rig| {
            let mut levels = vec![[0.0, 0.0]; rig.app().session.project.mixer.len()];
            levels[2] = [1.5, 1.5];
            rig.h.state_mut().mixer.hold(&levels);
            rig.frames(3);
            assert_eq!(rig.app().mixer.held[2], 1.5);
        };
        let cleared = |rig: &Rig| rig.app().mixer.held.iter().all(|peak| *peak == 0.0);
        clip(&mut rig);
        // An edit that leaves every track in its place keeps it.
        rig.run("mixer.set", json!({"insert": 1, "volume": 0.5}));
        assert_eq!(rig.app().mixer.held[2], 1.5);
        // Whatever renumbers the tracks takes it, or it would show on a track that never went over:
        // a command from outside the mixer (the control channel, a script), an undo, a redo.
        rig.run("mixer.removeInsert", json!({"insert": 1}));
        assert!(cleared(&rig), "a track deleted");
        clip(&mut rig);
        rig.h.key_press_modifiers(egui::Modifiers::CTRL | egui::Modifiers::COMMAND, egui::Key::Z);
        rig.frames(3);
        assert_eq!(rig.app().session.project.mixer.len(), 21, "the delete is undone");
        assert!(cleared(&rig), "the delete undone");
        clip(&mut rig);
        rig.run("mixer.moveInsert", json!({"insert": 3, "to": 1}));
        assert!(cleared(&rig), "a track moved");
    }

    #[test]
    fn a_track_moved_from_the_control_channel_shows_no_old_peak_on_the_first_frame_drawn() {
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1400.0, 860.0), 1.0, |app| app);
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        rig.frames(1);
        let silent = rig.value("mixer.2.peak").unwrap();
        let mut levels = vec![[0.0, 0.0]; rig.app().session.project.mixer.len()];
        levels[2] = [1.5, 1.5];
        rig.h.state_mut().meters = levels.clone();
        rig.h.state_mut().mixer.hold(&levels);
        rig.frames(1);
        assert_eq!(rig.app().mixer.held[2], 1.5);
        assert_ne!(rig.value("mixer.2.peak").unwrap(), silent);
        // The request is carried out after the frame took its meter levels, before the strips are drawn.
        let replies = rig.post("engine.execute", json!({"command": "mixer.moveInsert", "params": {"insert": 2, "to": 4}}));
        rig.frames(1);
        assert_eq!(replies.try_recv().unwrap()["ok"], true);
        assert!(rig.app().mixer.held.iter().all(|peak| *peak == 0.0), "{:?}", rig.app().mixer.held);
        assert_eq!(rig.value("mixer.2.peak").unwrap(), silent, "the first frame must not replay the old readout");
        rig.frames(1);
        assert!(rig.app().mixer.held.iter().all(|peak| *peak == 0.0), "falling meters must not restore the old peaks");
    }

    #[test]
    fn strip_menu_routes_the_rack_selection_together_or_in_rack_order() {
        let mut rig = rig();
        let routes = |rig: &Rig| rig.app().session.project.channels.iter().take(3).map(|ch| ch.insert).collect::<Vec<_>>();
        let before = routes(&rig);
        rig.run("channel.selectMany", json!({"channels": [2, 0], "channel": 0}));
        // The focused channel already goes to insert 1. The other selected channel still needs routing.
        rig.pick(rig.rect("mixer.1.select").center(), "mixer.1.menu", "routeChannel");
        assert_eq!(routes(&rig), [1, before[1], 1]);
        rig.pick(rig.rect("mixer.2.select").center(), "mixer.2.menu", "routeChannelsFrom");
        assert_eq!(routes(&rig), [2, before[1], 3]);
        rig.run("edit.undo", json!({}));
        assert_eq!(routes(&rig), [1, before[1], 1]);
        rig.run("edit.undo", json!({}));
        assert_eq!(routes(&rig), before);

        rig.click_at(rig.rect("mixer.0.select").center(), json!({"button": "secondary"}));
        let tree = rig.tree();
        let rows = tree.find_key("mixer.0.menu.routeChannelsFrom");
        assert!(rows.into_iter().any(|node| tree.is_disabled_key(node)), "a consecutive run cannot start at the master");
    }

    #[test]
    fn strips_hold_peaks_solo_alone_scroll_beside_the_master_and_change_width() {
        let mut rig = rig();
        // A peak is held until its readout is clicked, however the meter falls. (There is a meter
        // for every track once the first block has been rendered.)
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        rig.frames(1);
        rig.h.state_mut().mixer.hold(&[[0.0, 0.0], [0.2, 1.5], [0.5, 0.1]]);
        rig.h.state_mut().mixer.hold(&[[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]]);
        rig.frames(3);
        assert_eq!(rig.app().mixer.held[..3], [0.0, 1.5, 0.5]);
        let reset = rig.rect("mixer.1.peak");
        let clipped = rig.value("mixer.1.peak").unwrap();
        rig.click("mixer.1.peak");
        assert_ne!(rig.value("mixer.1.peak").unwrap(), clipped);
        let silent = rig.rect("mixer.1.peak");
        assert!(silent.contains_rect(reset), "resetting a peak must not shrink its target");
        assert!(rig.rect("mixer.0.peak").width() > rig.rect("mixer.0.pan").width(), "the reset spans the wider master strip");
        assert_eq!(rig.app().mixer.held[..3], [0.0, 0.0, 0.5]);

        // A click on a strip's head selects the track.
        rig.click("mixer.2.select");
        assert_eq!(rig.app().session.insert, 2);

        // Ctrl+click solos a track alone, and again lets everything play; a plain click mutes.
        rig.run("mixer.set", json!({"insert": 3, "solo": true}));
        let solos = |rig: &Rig| rig.app().session.project.mixer.iter().enumerate().filter(|(_, ins)| ins.solo).map(|(i, _)| i).collect::<Vec<_>>();
        rig.send("ui.click", json!({"id": "mixer.2.mute", "ctrl": true}));
        assert_eq!(solos(&rig), [2]);
        rig.send("ui.click", json!({"id": "mixer.2.mute", "ctrl": true}));
        assert!(solos(&rig).is_empty() && !rig.app().session.project.mixer[2].muted);
        rig.click("mixer.2.mute");
        assert!(rig.app().session.project.mixer[2].muted);
        // A right-click solos without opening a menu, whether keyed or pressed by position.
        rig.send("ui.click", json!({"id": "mixer.2.mute", "button": "secondary"}));
        assert_eq!(solos(&rig), [2]);
        assert!(!rig.has("mixer.2.mute.menu.solo"));
        rig.click_at(rig.rect("mixer.2.mute").center(), json!({"button": "secondary"}));
        assert!(solos(&rig).is_empty());
        rig.send("ui.click", json!({"id": "mixer.0.mute", "button": "secondary"}));
        assert!(solos(&rig).is_empty() && !rig.app().session.project.mixer[0].muted);
        // The mute lamp's keyboard menu still offers the same Solo action.
        rig.send("ui.focus", json!({"id": "mixer.2.mute"}));
        crate::tests_journeys::chord(&mut rig, "shift", "F10");
        rig.click("mixer.2.mute.menu.solo");
        assert_eq!(solos(&rig), [2]);

        // Alt+click, Alt+S and the track menu solo the track with its sources and destinations.
        rig.run("mixer.set", json!({"insert": 2,"solo": false, "muted": false}));
        rig.run("mixer.routeTo", json!({"insert": 1, "to": 2}));
        rig.send("ui.click", json!({"id": "mixer.2.mute", "alt": true}));
        assert_eq!(solos(&rig), [1, 2]);
        for held in ["alt", "ctrl"] {
            rig.send("ui.click", json!({"id":"mixer.0.mute", (held):true}));
        }
        assert!(!rig.app().session.project.mixer[0].muted && solos(&rig) == [1, 2]);
        rig.run("mixer.select", json!({"insert":1}));
        rig.send("ui.key", json!({"key":"S", "alt":true}));
        assert!(solos(&rig).is_empty());
        rig.pick(rig.rect("mixer.2.select").center(), "mixer.2.menu", "soloWithItsRouting");
        assert_eq!(solos(&rig), [1, 2]);
        rig.run("mixer.routeTo", json!({"insert":1, "to":0}));
        rig.run("mixer.select", json!({"insert":2}));

        // With more tracks than fit, a track the mixer selects (here each one its button adds after
        // the selected one) scrolls into view; the master stays put.
        let master = rig.rect("mixer.0.select");
        for _ in 0..40 {
            rig.click("mixer.addInsert");
        }
        let selected = rig.app().session.insert;
        assert_eq!(selected, 2 + 40, "each added track is selected");
        assert!(rig.has(&format!("mixer.{selected}.volume")) && !rig.has("mixer.1.select"));
        assert_eq!(rig.rect("mixer.0.select"), master);
        assert!(rig.rect(&format!("mixer.{selected}.select")).left() > master.right());
    }

    #[test]
    fn stereo_width_knob_adjusts_between_presets_resets_and_reads_the_saved_value() {
        let dir = crate::rig::sandbox("mixer-width");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("width.loopproj");
        let mut rig = rig();
        let id = "mixer.1.width";
        let knob = rig.rect(id).center();
        rig.drag(knob, knob - egui::vec2(0.0, 20.0));
        let width = rig.app().session.project.mixer[1].width;
        assert!(width > 0.5 && width < 1.0, "{width}");
        // The reset is an undo step of its own, apart from the drag's.
        rig.double_click(id);
        assert_eq!(rig.app().session.project.mixer[1].width, 1.0);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[1].width, width);
        rig.run("file.save", json!({"path": path}));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[1].width, 1.0);
        rig.run("file.open", json!({"path": path}));
        assert_eq!(rig.value(id), Some(format!("{:.1}%", width * 100.0)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn accessible_width_starts_at_mono_and_increases() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = rig();
        let slider = |rig: &crate::rig::Rig| {
            let group = rig.h.get_by_role_and_label(Role::Group, "Insert 1");
            let node = group.get_by_role_and_label(Role::Slider, "Stereo width");
            (node.accesskit_node().locate(), node.accesskit_node().numeric_value(), node.value())
        };
        let ((target_node, target_tree), _, _) = slider(&rig);
        for (action, data, numeric, reading) in [(Action::SetValue, Some(ActionData::NumericValue(0.0)), 0.0, "0.0%"), (Action::Increment, None, 1.0, "2.0%")] {
            rig.h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, data, target_node, target_tree }));
            rig.frames(3);
            let (_, position, text) = slider(&rig);
            assert_eq!(position, Some(numeric));
            assert_eq!(text.as_deref(), Some(reading));
        }
    }

    #[test]
    fn mixer_track_clicks_preserve_gain_and_track_drags_still_edit_it() {
        let mut rig = rig();
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.run("mixer.layout", json!({"layout": "wide"}));
        let gain = |rig: &Rig| rig.app().session.project.mixer[1].volume;
        let unity = gain(&rig);
        let history = rig.app().session.history();
        let track = rig.rect("mixer.1.volume.track");
        let cap = rig.rect("mixer.1.volume.thumb");
        let middle = track.center();
        let above = Pos2::new(middle.x, (track.top() + cap.top()) / 2.0);
        for point in [middle, above] {
            assert!(!cap.contains(point));
            rig.click_at(point, json!({}));
            assert_eq!(gain(&rig), unity);
            assert_eq!(rig.app().session.history(), history);
        }
        rig.drag(middle, middle + egui::vec2(0.0, 20.0));
        let lowered = gain(&rig);
        assert!(lowered < unity);
        rig.click_at(above, json!({"double": true}));
        assert_eq!(gain(&rig), unity);
        rig.run("edit.undo", json!({}));
        assert_eq!(gain(&rig), lowered, "the reset must undo directly to the dragged level");
        rig.run("edit.undo", json!({}));
        assert_eq!(gain(&rig), unity);
    }

    #[test]
    fn a_click_by_fader_key_reaches_the_cap_beside_the_numbered_scale() {
        let mut rig = rig();
        rig.set_size(egui::vec2(1600.0, 900.0));
        rig.run("mixer.layout", json!({"layout": "wide"}));
        let volume = |rig: &Rig| rig.app().session.project.mixer[1].volume;
        let unity = volume(&rig);
        rig.run("mixer.set", json!({"insert": 1, "volume": 0.3}));
        assert!(volume(&rig) < unity);
        rig.double_click("mixer.1.volume");
        assert_eq!(volume(&rig), unity);
    }

    #[test]
    fn a_compact_insert_keeps_the_stereo_meter_inside_its_strip_beside_the_fader() {
        let mut rig = rig();
        rig.run("mixer.layout", json!({"layout": "compact"}));
        rig.run("mixer.select", json!({"insert": 1}));
        rig.frames(4);
        let strip = rig.rect("mixer.1.select");
        let fader = rig.rect("mixer.1.volume");
        let meter = rig.rect("mixer.1.meter");
        assert!(fader.right() <= meter.left() && meter.right() <= strip.right(), "{fader:?} and {meter:?} under {strip:?}");
    }

    #[test]
    fn the_track_menu_trims_unused_tracks_with_or_without_effects() {
        use egui_kittest::kittest::Queryable;

        let mut rig = rig();
        let last = rig.app().session.project.mixer.len() - 1;
        rig.run("mixer.addEffect", json!({"insert": last, "kind": "eq"}));
        let trim = |rig: &mut Rig, label: &str| {
            rig.click_at(rig.rect("mixer.1.select").center(), json!({"button": "secondary"}));
            rig.click("mixer.1.menu.trim");
            assert!(rig.has("mixer.1.menu.unlinked") && rig.has("mixer.1.menu.nonEmpty"));
            rig.h.get_by_role_and_label(egui::accesskit::Role::MenuItem, label).click_accesskit();
            rig.frames(4);
            rig.app().session.project.mixer.clone()
        };
        let kept = trim(&mut rig, "Remove empty unused tracks");
        assert!(kept.len() < last + 1 && kept.last().is_some_and(|ins| !ins.effects.is_empty()), "the track with the EQ stays");
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
        rig.frames(1);
        let levels = vec![[1.5, 1.5]; kept.len()];
        rig.h.state_mut().mixer.hold(&levels);
        trim(&mut rig, "Remove empty unused tracks");
        assert_eq!(rig.app().mixer.held[1], 1.5, "a no-op trim preserves the clipping indicator");
        let kept = trim(&mut rig, "Remove all unused tracks");
        assert!(kept.iter().all(|ins| ins.effects.is_empty()), "now it goes too");
        assert!(rig.app().mixer.held.iter().all(|peak| *peak <= 1.0), "a track removed clears the old peaks");
    }

    #[test]
    fn short_docked_strips_keep_the_fader_and_send_usable() {
        let mut rig = rig();
        rig.run("view.channelRack", json!({"open": false}));
        rig.run("mixer.select", json!({"insert": 1}));
        // The docked mixer gets shorter until its strips leave the width dial out: that goes first.
        while rig.has("mixer.2.width") && rig.size().y > 240.0 {
            let size = rig.size() - egui::vec2(0.0, 20.0);
            rig.set_size(size);
            rig.frames(3);
        }
        assert!(!rig.has("mixer.2.width"), "a short strip leaves the width dial out");
        let apart = |a: Rect, b: Rect| {
            let shared = a.intersect(b);
            shared.width() <= 0.0 || shared.height() <= 0.0
        };
        for (layout, target) in [("compact", 2), ("wide", 3)] {
            rig.run("mixer.layout", json!({"layout": layout}));
            let [fader, peak, send] = ["volume", "peak", "send"].map(|part| rig.rect(&format!("mixer.{target}.{part}")));
            assert!(apart(fader, peak) && apart(fader, send) && apart(peak, send), "{layout}: {fader:?} {peak:?} {send:?}");
            let before = rig.app().session.project.mixer[target].volume;
            // The cap, as a hand grabs it (the fader's rect holds its labelled scale beside the track too).
            let thumb = rig.rect(&format!("mixer.{target}.volume.thumb")).center();
            rig.drag(thumb, thumb + egui::vec2(0.0, 10.0));
            assert!(rig.app().session.project.mixer[target].volume < before, "{layout}: the fader still moves");
            let key = format!("mixer.{target}.send");
            assert_eq!(rig.value(&key).as_deref(), Some("0%"));
            rig.click(&key);
            assert_eq!(rig.value(&key).as_deref(), Some("100%"));
            assert!(rig.app().session.project.mixer[1].sends.iter().any(|s| s.to == target && s.level > 0.0), "{layout}: the send still connects");
        }
    }

    fn short_demo(size: egui::Vec2) -> Rig {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, size, 1.0, LoopcraftApp::with_custom_chrome);
        rig.run("mixer.select", json!({"insert": 1}));
        rig
    }

    #[test]
    fn right_from_the_last_visible_mixer_fader_reveals_the_next_insert() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, LoopcraftApp::with_custom_chrome);
        rig.run("view.mixer", json!({"open": true}));
        rig.run("mixer.select", json!({"insert": 1}));
        let end = rig.app().session.project.mixer.len() - 1;
        assert!(!rig.has(&format!("mixer.{end}.volume")), "the last insert starts off screen");
        rig.send("ui.focus", json!({"id": "mixer.1.volume"}));
        rig.key("ArrowLeft");
        assert_eq!(rig.focused().as_deref(), Some("mixer.0.volume"));
        for i in 1..=end {
            rig.key("ArrowRight");
            let fader = format!("mixer.{i}.volume");
            assert_eq!(rig.focused().as_deref(), Some(fader.as_str()), "Right reaches the next fader");
            assert!(rig.rect("mixer.scroll").x_range().contains(rig.rect(&fader).center().x));
        }
        assert_eq!(rig.app().session.insert, 1, "navigating the mixer leaves the selected insert alone");
    }

    #[test]
    fn the_rack_switch_follows_the_selected_track() {
        let mut rig = rig();
        rig.click("mixer.2.select");
        rig.click("mixer.chain");
        assert!(rig.app().session.project.mixer[2].bypass);
        rig.click("mixer.1.select");
        assert!(!rig.app().session.project.mixer[1].bypass);
        rig.click("mixer.2.select");
        rig.click("mixer.chain");
        assert!(!rig.app().session.project.mixer[2].bypass);
    }

    #[test]
    fn the_strip_menu_swaps_only_the_chosen_tracks_sides() {
        let mut rig = rig();
        for on in [true, false] {
            rig.pick(rig.rect("mixer.2.select").center(), "mixer.2.menu", "swap");
            assert_eq!(rig.app().session.project.mixer[2].swap, on);
            assert!(!rig.app().session.project.mixer[1].swap);
        }
    }

    #[test]
    fn changing_to_large_strips_does_not_cut_the_second_insert_against_the_rack() {
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1024.0, 600.0), 1.0, LoopcraftApp::with_custom_chrome);
        rig.run("mixer.select", json!({"insert": 1}));
        rig.run("mixer.layout", json!({"layout": "large"}));
        rig.frames(4);
        let bank = rig.rect("mixer.scroll");
        let second = rig.rect("mixer.2.select");
        assert!(bank.contains_rect(second) && bank.right() < rig.rect("mixer.effects").left(), "second insert {second:?}, bank {bank:?}");
    }

    #[test]
    fn down_reveals_the_next_control_below_a_short_mixer() {
        let mut rig = short_demo(egui::vec2(800.0, 400.0));
        let visible = |rig: &Rig, key: &str| {
            let tree = rig.tree();
            tree.find_key(key).into_iter().any(|node| !tree.clipped(node))
        };
        rig.send("ui.focus", json!({"id": "mixer.0.select"}));
        assert!(!visible(&rig, "mixer.0.volume"), "the master fader starts below the viewport");
        for key in ["mixer.0.mute", "mixer.0.pan", "mixer.0.peak", "mixer.0.volume"] {
            rig.key("ArrowDown");
            rig.frames(4);
            assert_eq!(rig.focused().as_deref(), Some(key));
            assert!(visible(&rig, key), "the focused control {key} should scroll into view");
        }
    }

    #[test]
    fn a_short_desk_scrolls_the_master_and_inserts_down_to_their_sends() {
        let mut rig = short_demo(egui::vec2(960.0, 540.0));
        let visible = |rig: &Rig, key: &str| {
            let tree = rig.tree();
            tree.find_key(key).into_iter().any(|node| !tree.clipped(node))
        };
        let sends = ["mixer.0.send", "mixer.2.send"];
        let before = sends.map(|key| rig.rect(key));
        assert!(!visible(&rig, sends[0]), "the short view must need a scroll");
        rig.send("ui.scroll", json!({"id": "mixer.0.select", "dy": -400.0}));
        for (key, start) in sends.into_iter().zip(before) {
            let end = rig.rect(key);
            assert!(end.top() < start.top() && visible(&rig, key), "{key} should come into view: {start:?} to {end:?}");
        }
        for i in [0, 2] {
            let volume = rig.rect(&format!("mixer.{i}.volume"));
            let send = rig.rect(&format!("mixer.{i}.send"));
            assert!(volume.bottom() <= send.top(), "fader and send after scrolling: {volume:?} {send:?}");
        }
        let routed = rig.app().session.project.mixer[1].to_master;
        rig.click("mixer.0.send");
        assert_ne!(rig.app().session.project.mixer[1].to_master, routed, "the revealed switch works");
    }

    #[test]
    fn a_wheel_over_the_short_mixer_still_scrolls_when_the_pointer_leaves_in_the_same_frame() {
        let mut rig = short_demo(egui::vec2(960.0, 540.0));
        let visible = |rig: &Rig| {
            let tree = rig.tree();
            tree.find_key("mixer.0.send").into_iter().any(|node| !tree.clipped(node))
        };
        assert!(!visible(&rig), "the master route starts below the short desk");
        let master = rig.rect("mixer.0.select").center();
        // X11 can deliver a whole wheel turn and the cursor leaving the window before the next redraw.
        rig.h.input_mut().events.extend([
            egui::Event::PointerMoved(master),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -8.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
                source: egui::MouseWheelSource::Unknown,
            },
            egui::Event::PointerGone,
        ]);
        rig.frames(4);
        assert!(visible(&rig), "the wheel should expose the route before the pointer leaves");
        assert!(rig.h.ctx.input(|input| input.pointer.latest_pos().is_none()), "the pointer must still leave");
    }

    #[test]
    fn a_short_desk_scrolls_the_effect_rack_independently_to_the_last_slot() {
        let mut rig = short_demo(egui::vec2(1024.0, 600.0));
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        let fixed = |rig: &Rig| ["mixer.layout", "mixer.addInsert", "mixer.effects", "mixer.scroll", "mixer.0.volume", "mixer.2.send"].map(|key| rig.rect(key));
        let before = fixed(&rig);
        let list = rig.rect("mixer.effects");
        assert!(rig.rect("panel.mixer").contains_rect(list));
        assert!(rig.rect("mixer.scroll").right() <= list.left() && rig.rect("mixer.layout").bottom() <= list.top());
        let lamp = rig.rect("mixer.slot0.enabled");
        let mix = rig.rect("mixer.slot0.mix");
        assert!(
            list.contains_rect(lamp) && list.contains_rect(mix) && lamp.right() < list.center().x && list.center().x < mix.left() && mix.right() < list.right(),
            "keep room for the effect name"
        );

        let last = format!("mixer.slot{}", SLOTS - 1);
        let visible = |rig: &Rig| rig.has(&last) && list.contains_rect(rig.rect(&last));
        assert!(!visible(&rig), "the rack has more rows than fit");
        rig.send("ui.scroll", json!({"id": "mixer.slot1", "dy": -400.0}));
        assert!(visible(&rig), "the wheel must reveal the whole last slot");
        assert_eq!(fixed(&rig), before, "the header and strips must stay put");
        rig.click(&last);
        assert!(rig.has(&format!("{last}.menu.search")), "the last slot opens its effect picker");
    }

    #[test]
    fn shrinking_the_desk_keeps_visible_inserts_on_the_same_scale() {
        let mut session = Session::default();
        session.execute("file.newFromTemplate", &json!({"template":"drum-machine-bass"})).unwrap();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(1920.0, 1080.0), 1.0, LoopcraftApp::with_custom_chrome);
        for size in [egui::vec2(1920.0, 1080.0), egui::vec2(1024.0, 600.0), egui::vec2(1280.0, 800.0), egui::vec2(1024.0, 600.0), egui::vec2(1920.0, 1080.0)] {
            rig.set_size(size);
            rig.frames(4);
            let bank = rig.rect("mixer.scroll");
            let first = rig.rect("mixer.1.volume");
            let master = rig.rect("mixer.0.volume");
            // The scroll rail takes some room, but the inserts should grow with the master.
            assert!((master.height() - first.height()).abs() < first.width(), "master {master:?}, first insert {first:?}, bank {bank:?}");
            for i in 2..=4 {
                let fader = rig.rect(&format!("mixer.{i}.volume"));
                assert!(bank.contains_rect(fader), "strip {i} after resize to {size:?}: {fader:?} exceeds {bank:?}");
                assert_eq!(first.y_range(), fader.y_range(), "strips 1 and {i} at {size:?}");
                let meter = rig.rect(&format!("mixer.{i}.meter"));
                assert!(bank.contains_rect(meter) && fader.right() <= meter.left(), "strip {i} meter {meter:?} after resize to {size:?}");
                assert_eq!(meter.y_range(), fader.y_range(), "the meter follows its fader through each resize");
            }
        }
    }

    #[test]
    fn a_short_desk_with_the_rack_keeps_sends_below_live_faders() {
        let mut rig = short_demo(egui::vec2(1024.0, 600.0));
        rig.run("mixer.layout", json!({"layout": "compact"}));
        let name = rig.rect("mixer.2.name");
        assert!(name.height() > name.width(), "a compact strip keeps its name vertical on a short desk: {name:?}");
        assert!(rig.rect("mixer.scroll").right() < rig.rect("mixer.effects").left(), "keep a gutter beside the scrolling strips");
        for i in [0, 2] {
            let [pan, peak, fader, send, cap] = ["pan", "peak", "volume", "send", "volume.thumb"].map(|part| rig.rect(&format!("mixer.{i}.{part}")));
            assert!(
                pan.bottom() <= peak.top() && peak.bottom() <= fader.top() && fader.bottom() <= send.top(),
                "strip {i}: {pan:?} {peak:?} {fader:?} {send:?}"
            );
            assert!(send.bottom() <= rig.rect("mixer.scroll").bottom(), "strip {i} send in view");
            assert!(fader.height() > cap.height(), "strip {i} needs travel beyond its cap");
        }
        let before = rig.app().session.project.mixer[2].volume;
        let cap = rig.rect("mixer.2.volume.thumb").center();
        rig.drag(cap, cap + egui::vec2(0.0, 10.0));
        assert!(rig.app().session.project.mixer[2].volume < before);
        rig.set_size(egui::vec2(1024.0, 900.0));
        rig.frames(4);
        assert!(rig.has("mixer.2.width"), "the second dial comes back with room");
    }

    #[test]
    fn a_narrow_mixer_keeps_the_selected_strip_and_its_effects_in_reach() {
        let mut rig = rig();
        rig.run("mixer.layout", json!({"layout": "compact"}));
        rig.run("mixer.select", json!({"insert": 3}));
        rig.run("mixer.addEffect", json!({"insert": 3, "kind": "delay"}));
        let original = rig.rect("panel.mixer");
        // Leave the playlist and mixer just enough room for their dock minima.
        rig.set_size(egui::vec2(584.0, 900.0));
        rig.frames(4);
        let panel = rig.rect("panel.mixer");
        assert!(panel.width() < original.width());
        let scroll = rig.rect("mixer.scroll");
        let effects = rig.rect("mixer.effects");
        let selected = rig.rect("mixer.3.select");
        assert!(rig.rect("mixer.0.select").right() <= scroll.left() && scroll.right() <= effects.left());
        assert!(scroll.width() >= selected.width() && scroll.x_range().contains(selected.center().x), "{selected:?} outside {scroll:?}");
        assert!(panel.contains_rect(effects) && effects.contains_rect(rig.rect("mixer.slot0.mix")));
    }

    #[test]
    fn narrowing_the_mixer_keeps_the_keyboard_on_a_different_strip_from_the_selection() {
        let mut rig = rig();
        rig.run("mixer.layout", json!({"layout": "compact"}));
        rig.run("mixer.select", json!({"insert": 1}));
        rig.send("ui.focus", json!({"id": "mixer.2.volume"}));
        rig.key("ArrowRight");
        rig.frames(4);
        let fader = "mixer.3.volume";
        assert_eq!(rig.focused().as_deref(), Some(fader));
        assert_eq!(rig.app().session.insert, 1);
        rig.set_size(egui::vec2(584.0, 900.0));
        rig.frames(4);
        let view = rig.rect("mixer.scroll");
        assert_eq!(rig.focused().as_deref(), Some(fader));
        assert!(view.x_range().contains(rig.rect(fader).center().x), "keyboard focus scrolled out of {view:?}");
        assert_eq!(rig.app().session.insert, 1, "resizing must not select the focused strip");
    }

    #[test]
    fn long_track_names_leave_the_effect_rack_controls_inside_the_mixer() {
        let mut rig = rig();
        rig.run("mixer.select", json!({"insert": 1}));
        rig.run("mixer.set", json!({"insert": 1, "name": "Backing vocals and harmonies through the long hall"}));
        rig.run("mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        let panel = rig.rect("panel.mixer");
        let effects = rig.rect("mixer.effects");
        for key in ["mixer.addInsert", "mixer.layout", "mixer.slot0.enabled", "mixer.slot0.mix"] {
            let control = rig.rect(key);
            assert!(panel.contains_rect(control), "{key} at {control:?} outside {panel:?}");
            assert!(control.left() >= effects.left() && control.right() <= effects.right(), "{key} at {control:?} outside the column {effects:?}");
        }
        assert!(rig.rect("mixer.1.select").right() <= effects.left(), "the first insert fits beside the effects");
    }

    #[test]
    fn a_quick_fader_click_can_drift_without_changing_gain_or_history() {
        for layout in ["compact", "wide", "large"] {
            let mut h = rig();
            h.set_size(egui::vec2(1600.0, 900.0));
            h.run("mixer.layout", json!({"layout": layout}));
            let gain = |h: &Rig| h.app().session.project.mixer[1].volume;
            let before = gain(&h);
            let history = h.app().session.history();
            let cap = h.rect("mixer.1.volume.thumb").center();
            h.send("ui.drag", json!({"from": [cap.x, cap.y], "to": [cap.x, cap.y + 6.0], "steps": 1}));
            assert_eq!(gain(&h), before, "{layout}: click drift");
            assert_eq!(h.app().session.history(), history, "{layout}: no phantom edit");
            h.frames(30);
            h.send("ui.drag", json!({"from": [cap.x, cap.y], "to": [cap.x, cap.y + 8.0], "steps": 1}));
            assert!(gain(&h) < before, "{layout}: a deliberate pull lowers the gain");
            h.run("edit.undo", json!({}));
            assert_eq!(gain(&h), before);
        }
    }

    #[test]
    fn shift_keeps_mixer_fader_travel_and_alt_fine_tunes_it() {
        let lower = |shift: bool, alt: bool| {
            let mut h = rig();
            let cap = h.rect("mixer.1.volume.thumb").center();
            let before = h.app().session.project.mixer[1].volume;
            h.send("ui.drag", json!({"from": [cap.x, cap.y], "to": [cap.x, cap.y + 10.0], "steps": 8, "shift": shift, "alt": alt}));
            before - h.app().session.project.mixer[1].volume
        };
        let ordinary = lower(false, false);
        let shifted = lower(true, false);
        let fine = lower(false, true);
        assert!(ordinary > 0.0 && shifted == ordinary, "Shift keeps the same travel: {ordinary} vs {shifted}");
        assert!(fine > 0.0 && fine < ordinary, "Alt gives a smaller adjustment: {fine} vs {ordinary}");
    }

    #[test]
    fn a_marked_fader_allows_fine_adjustments_away_from_unity() {
        for layout in ["wide", "large"] {
            let mut h = rig();
            h.set_size(egui::vec2(1600.0, 900.0));
            h.run("mixer.layout", json!({"layout": layout}));
            let lower = |h: &mut Rig, alt: bool| {
                let cap = h.rect("mixer.1.volume.thumb").center();
                h.send("ui.drag", json!({"from": [cap.x, cap.y], "to": [cap.x, cap.y + 28.0], "steps": 8, "alt": alt}));
                h.app().session.project.mixer[1].volume
            };
            let unity = h.app().session.project.mixer[1].volume;
            let fine = lower(&mut h, true);
            assert!(fine < unity, "{layout}: the unity mark caught the fine drag");
            h.run("edit.undo", json!({}));
            assert_eq!(h.app().session.project.mixer[1].volume, unity);
            assert!(lower(&mut h, false) < fine, "{layout}: ordinary travel lowers the gain further");
        }
    }

    #[test]
    fn faders_of_tracks_selected_together_move_as_one() {
        let mut h = rig();
        for insert in 1..=3 {
            h.run("mixer.set", json!({"insert": insert, "volume": 0.5}));
        }
        let levels = |h: &Rig| h.app().session.project.mixer[1..=3].iter().map(|ins| ins.volume).collect::<Vec<_>>();
        let lower = |h: &mut Rig, insert: usize| {
            let at = h.rect(&format!("mixer.{insert}.volume.thumb")).center();
            h.drag(at, at + egui::vec2(0.0, 25.0));
        };

        let selected = |h: &Rig| (h.app().session.insert, h.app().session.inserts());

        // The first and third tracks selected, a drag on either fader takes both to one new level.
        h.send("ui.click", json!({"id":"mixer.1.select", "ctrl":false, "shift":false}));
        h.send("ui.click", json!({"id":"mixer.3.select", "ctrl":true, "shift":false}));
        assert_eq!(selected(&h), (3, vec![1, 3]));
        lower(&mut h, 1);
        let [first, middle, third] = levels(&h)[..] else { panic!() };
        assert!(first < 0.5 && first == third && middle == 0.5, "{first} {middle} {third}");
        // One undo puts both back, and ends the group (an undo may renumber the tracks).
        h.run("edit.undo", json!({}));
        assert_eq!((levels(&h), selected(&h)), (vec![0.5, 0.5, 0.5], (3, vec![3])));

        // Ctrl+click takes a track out again; Shift+click selects the run up to the one clicked,
        // and Ctrl+Shift+click one track more, as Ctrl+click does.
        h.send("ui.click", json!({"id":"mixer.1.select", "ctrl":true, "shift":false}));
        assert_eq!(selected(&h), (1, vec![1, 3]));
        h.send("ui.click", json!({"id":"mixer.3.select", "ctrl":true, "shift":false}));
        assert_eq!(selected(&h), (1, vec![1]));
        h.send("ui.click", json!({"id":"mixer.3.select", "ctrl":false, "shift":true}));
        assert_eq!(selected(&h), (3, vec![1, 2, 3]));
        h.send("ui.click", json!({"id":"mixer.1.select", "ctrl":false, "shift":false}));
        h.send("ui.click", json!({"id":"mixer.3.select", "ctrl":true, "shift":true}));
        assert_eq!(selected(&h), (3, vec![1, 3]));

        // Selecting one track elsewhere (the pickers send this) ends it, though it was one of them.
        h.run("mixer.select", json!({"insert": 1}));

        assert_eq!(selected(&h), (1, vec![1]));
        // So does a plain click: the fader moves its own track alone.
        h.send("ui.click", json!({"id":"mixer.3.select", "ctrl":true, "shift":false}));
        h.send("ui.click", json!({"id":"mixer.3.select", "ctrl":false, "shift":false}));
        assert_eq!(selected(&h), (3, vec![3]));
        lower(&mut h, 3);
        let [first, middle, third] = levels(&h)[..] else { panic!() };
        assert!(first == 0.5 && middle == 0.5 && third < 0.5, "{first} {middle} {third}");
    }

    #[test]
    fn slots_take_effects_from_the_list_reorder_by_a_drag_and_carry_a_mix_knob() {
        let mut rig = rig();
        let kinds = |rig: &Rig| rig.app().session.project.mixer[2].effects.iter().map(|fx| fx.plugin.kind.id()).collect::<Vec<_>>();
        rig.run("mixer.select", json!({"insert": 2}));
        // A click on an empty slot lists the effects; typing narrows the list and Enter takes the first.
        rig.click("mixer.slot0");
        assert!(rig.has("mixer.slot0.menu.search") && rig.has("mixer.slot0.menu.reverb"));
        rig.text("chor");
        assert!(rig.has("mixer.slot0.menu.chorus") && !rig.has("mixer.slot0.menu.reverb"));
        rig.key("Enter");
        assert_eq!(kinds(&rig), ["chorus"]);
        assert!(rig.keys("mixer.slot0.menu").is_empty(), "the list closes on a pick: {:?}", rig.keys("mixer.slot0.menu"));
        // The next empty slot's list starts over, and a click takes from it.
        rig.click("mixer.slot1");
        assert_eq!(rig.app().mixer.search, "");
        rig.click("mixer.slot1.menu.delay");
        rig.run("mixer.addEffect", json!({"insert": 2, "kind": "filter"}));
        assert_eq!(kinds(&rig), ["chorus", "delay", "filter"]);
        // An effect added by hand opens its editor; one added by a command does not.
        assert_eq!(rig.app().plugin_windows, [PluginTarget::Effect(2, 0), PluginTarget::Effect(2, 1)]);
        rig.h.state_mut().plugin_windows.clear();
        rig.frames(3);

        // Dragging the first slot onto the third puts it there, as one undo step.
        let (from, to) = (rig.rect("mixer.slot0").center(), rig.rect("mixer.slot2").center());
        rig.drag(from, to);
        assert_eq!(kinds(&rig), ["delay", "filter", "chorus"]);
        rig.run("edit.undo", json!({}));
        assert_eq!(kinds(&rig), ["chorus", "delay", "filter"]);
        // A drag that ends where it began moves nothing, and opens nothing.
        rig.drag(from, from + egui::vec2(30.0, 3.0));
        assert_eq!(kinds(&rig), ["chorus", "delay", "filter"]);

        // The knob on a slot is its mix: a drag down turns it down, and one undo restores it.
        let before = rig.app().session.project.mixer[2].effects[1].mix;
        let knob = rig.rect("mixer.slot1.mix").center();
        rig.drag(knob, knob + egui::vec2(0.0, 70.0));
        let mix = rig.app().session.project.mixer[2].effects[1].mix;
        assert!(mix < before, "{before} → {mix}");
        assert_eq!(rig.value("mixer.slot1.mix"), Some(format!("{:.0}%", mix * 100.0)));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[2].effects[1].mix, before);
        // A click on its name opens the editor, and not the slot's menu.
        rig.h.state_mut().plugin_windows.clear();
        rig.click("mixer.slot1");
        assert_eq!(rig.app().plugin_windows, [PluginTarget::Effect(2, 1)]);
        assert!(!rig.has("mixer.slot1.menu.replace"), "a click on an effect opens no menu");

        // The editor's presets are a menu like the others: every entry goes by its id.
        rig.click("plugin.Effect(2, 1).presets");
        rig.click("plugin.Effect(2, 1).presets.menu.pingPong");
        let delay = &rig.app().session.project.mixer[2].effects[1].plugin;
        assert_eq!(delay.kind.param_index("ping_pong").map(|bounce| delay.get(bounce)), Some(1.0));
        // The editor stays on its effect as the rack changes under it, by whatever path (here as
        // the control channel runs a command), and closes with it.
        rig.run("mixer.moveEffect", json!({"insert": 2, "slot": 1, "to": 0}));
        assert_eq!(rig.app().plugin_windows, [PluginTarget::Effect(2, 0)]);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().plugin_windows, [PluginTarget::Effect(2, 1)]);
        rig.run("mixer.removeEffect", json!({"insert": 2, "slot": 1}));
        assert!(rig.app().plugin_windows.is_empty());
    }

    /// The rack can retain a clipped row in its access tree. Check the on-screen part.
    fn visible_slot(rig: &Rig, key: &str) -> Option<Rect> {
        let tree = rig.tree();
        let rack = rig.rect("mixer.effects").intersect(Rect::from_min_size(Pos2::ZERO, rig.size()));
        tree.find_key(key).into_iter().filter_map(|node| tree.bounds_of(node)).map(|r| r.intersect(rack)).find(|r| r.is_positive())
    }

    fn wheel(rig: &mut Rig, dy: f32) {
        let rack = rig.rect("mixer.effects");
        let at = rack.intersect(Rect::from_min_size(Pos2::ZERO, rig.size())).center();
        rig.send("ui.scroll", json!({"x":at.x,"y":at.y,"dy":dy}));
    }

    #[test]
    fn clipped_floating_rack_scrolls_to_the_last_mix_knob() {
        let mut session = Session::default();
        let view = &mut session.view;
        view.layout = loopcraft_engine::views::Layout::Windows;
        view.browser = false;
        view.channel_rack = false;
        view.playlist = false;
        view.floating.mixer = true;
        view.frames.mixer.rect = Some([40.0, 80.0, 960.0, 480.0]);
        for _ in 0..MAX_EFFECTS {
            session.execute("mixer.addEffect", &json!({"insert": 2, "kind": "delay"})).unwrap();
        }
        let mut rig = Rig::windows(session, 1.0 / 60.0, |app| app);
        rig.run("mixer.select", json!({"insert": 2}));
        let title = rig.rect("panel.mixer.titlebar").center();
        let before = rig.rect("mixer.effects");
        let row = rig.rect("mixer.slot0").height();
        let down = rig.size().y - before.bottom() + row * 5.0;
        rig.drag(title, title + egui::vec2(0.0, down));
        // The dock keeps the floating frame inside the workspace when the title is dragged.
        // Pull its top resize grip down five slots to give the rack the same clipped viewport.
        let moved = rig.rect("mixer.effects");
        assert!(moved.top() > before.top() && moved.bottom() <= rig.size().y, "{before:?} -> {moved:?}");
        let top = rig.rect("panel.mixer.titlebar").center_top() + egui::vec2(0.0, 2.0);
        rig.drag(top, top + egui::vec2(0.0, row * 5.0));
        let clipped = rig.rect("mixer.effects").intersect(Rect::from_min_size(Pos2::ZERO, rig.size()));
        assert!(
            clipped.top() > before.top() && clipped.height() < before.height() - row * 3.0 && clipped.bottom() <= rig.size().y,
            "{before:?} -> {clipped:?}"
        );
        wheel(&mut rig, -10_000.0);
        let knob = rig.rect("mixer.slot24.mix").center();
        assert!(clipped.contains(knob), "{knob:?} outside {clipped:?}");
        rig.drag(knob, knob + egui::vec2(0.0, 25.0));
        assert!(rig.app().session.project.mixer[2].effects[24].mix < 1.0);
    }

    #[test]
    fn the_rack_grows_a_slot_at_a_time_to_25_and_scrolls_to_the_last() {
        let mut rig = rig();
        rig.run("mixer.select", json!({"insert":2}));
        let kinds = |rig: &Rig| rig.app().session.project.mixer[2].effects.iter().map(|fx| fx.plugin.kind.id()).collect::<Vec<_>>();
        assert!(visible_slot(&rig, "mixer.slot9").is_some() && !rig.has("mixer.slot10"));
        let first = rig.rect("mixer.slot0");
        wheel(&mut rig, -1000.0);
        assert_eq!(rig.rect("mixer.slot0"), first, "ten slots fit without scrolling");
        for _ in 0..10 {
            rig.run("mixer.addEffect", json!({"insert":2,"kind":"delay"}));
        }
        wheel(&mut rig, -1000.0);
        rig.click("mixer.slot10");
        rig.click("mixer.slot10.menu.chorus");
        assert_eq!((kinds(&rig).len(), kinds(&rig)[10]), (11, "chorus"));
        rig.h.state_mut().plugin_windows.clear();
        rig.run("mixer.copyEffect", json!({"insert":2,"slot":10}));
        for _ in 11..MAX_EFFECTS {
            rig.run("mixer.pasteEffect", json!({"insert":2}));
        }
        assert!(rig.h.state_mut().session.execute("mixer.pasteEffect", &json!({"insert":2})).is_err());
        assert_eq!(kinds(&rig).len(), MAX_EFFECTS);

        wheel(&mut rig, 10_000.0);
        assert!(visible_slot(&rig, "mixer.slot0").is_some() && visible_slot(&rig, "mixer.slot24").is_none());
        wheel(&mut rig, -10_000.0);
        let last = rig.rect("mixer.slot24");
        assert!(visible_slot(&rig, "mixer.slot0").is_none() && last.bottom() <= rig.rect("mixer.effects").bottom() && !rig.has("mixer.slot25"));

        let knob = rig.rect("mixer.slot24.mix").center();
        rig.drag(knob, knob + egui::vec2(0.0, 70.0));
        let mix = rig.app().session.project.mixer[2].effects[24].mix;
        assert!((mix - 0.5).abs() < 0.05, "{mix}");
        rig.run("mixer.replaceEffect", json!({"insert":2,"slot":24,"kind":"reverb"}));
        rig.drag(rig.rect("mixer.slot24").center(), rig.rect("mixer.slot23").center());
        assert_eq!((kinds(&rig)[23], kinds(&rig)[24], rig.app().session.project.mixer[2].effects[23].mix), ("reverb", "chorus", mix));
        rig.run("edit.undo", json!({}));
        assert_eq!((kinds(&rig)[23], kinds(&rig)[24]), ("chorus", "reverb"));

        // A held slot remains the drag's source when the wheel takes it out of sight.
        let before = rig.app().session.project.mixer[2].effects.clone();
        let from = rig.rect("mixer.slot24").center();
        rig.click_at(from, json!({"hold":true}));
        rig.send("ui.move", json!({"x":from.x,"y":from.y-12.0}));
        wheel(&mut rig, 10_000.0);
        assert!(visible_slot(&rig, "mixer.slot24").is_none());
        let to = rig.rect("mixer.slot0").center_top() + egui::vec2(0.0, 2.0);
        rig.send("ui.move", json!({"x":to.x,"y":to.y}));
        rig.send("ui.release", json!({"button":"primary"}));
        let moved = &rig.app().session.project.mixer[2].effects;
        assert_eq!((&moved[0], &moved[1..], moved.len()), (&before[24], &before[..24], MAX_EFFECTS));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.mixer[2].effects, before);

        // Only the visible part of a slot can answer a press. Cut the last row just above its mix knob.
        rig.h.state_mut().plugin_windows.clear();
        rig.frames(3);
        wheel(&mut rig, -10_000.0);
        let rack = rig.rect("mixer.effects");
        let step = rack.bottom() - rig.rect("mixer.slot24").top() - 4.0;
        wheel(&mut rig, step);
        let cut = visible_slot(&rig, "mixer.slot24").unwrap();
        assert!(cut.height() < 5.0 && rack.contains(cut.center()) && visible_slot(&rig, "mixer.slot24.mix").is_none(), "{cut:?}");
        rig.click_at(cut.center(), json!({}));
        assert_eq!(rig.app().plugin_windows, [PluginTarget::Effect(2, 24)]);
    }
}
