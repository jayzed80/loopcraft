//! The app's glue over the framework's components: the automation ids of menu entries, the colours
//! a channel or a track can be given and the menu that offers them, the installed instruments the
//! Add menus offer, an editor's own snap picker, and the one way a tool window is configured.

use craft::behavior::NavMove;
use craft::color_ui::ui::SwatchPalette;
use craft::theme::{Contrast, Rgba, Srgba};
use craft::ui::choice::GroupStyle;
use craft::ui::contract::overlay::Opener;
use craft::ui::contract::overlay::OverlayFit;
use craft::ui::contract::{
    Access, Bind, Common, Component, Container, ContainerProps, Cx, Entry, Focus as _, Gap, MemoProps, MemoView, Pad, Politeness, Props as _, Role, Show as _,
    ShowContainer as _, Sizing, ThemeScope,
};
use craft::ui::dialog::Dialog;
use craft::ui::display::Divider;
use craft::ui::layout_components::Stack;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::{Select, SelectLook};
use craft::ui::runtime::Shift;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::focus::Initial;
use craft::ui::runtime::focus::KeyUse;
use craft::ui::runtime::pointer::press_state;
use craft::ui::style::{StyleCx, SurfaceKind};
use egui::{Id, Pos2, Rect, Response, Ui};
use loopcraft_engine::views::Snap;
use loopcraft_project::Rgb;
use serde_json::{Value, json};

use crate::LoopcraftApp;

/// One keyboard stop for a read-only, scrollable log. Expose the whole history
/// even when only a few messages fit in its viewport.
#[derive(craft::ui::contract::Component)]
#[component(container, unregistered)]
pub(crate) struct History {
    #[common]
    common: Common,
    #[container]
    props: ContainerProps,
    history: String,
    view: egui::Rect,
    line: f32,
}

impl Component for History {
    const ROLE: Role = Role::Node(egui::accesskit::Role::Log);
    const KEYS: KeyUse = KeyUse::of(Self::INPUT).with_moves();
    type Style = GroupStyle;
    type Output = egui::Response;

    fn style(_: &StyleCx<'_>, _: HistoryStyleKey) -> GroupStyle {
        GroupStyle::default()
    }

    fn sense(&self) -> craft::behavior::Sense {
        craft::behavior::Sense::FOCUS
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        // The enclosing scroll area handles Home, End and page moves. Arrows move by a single row.
        while let Some((key, _)) = cx.intents().take_move_where(|key, _| matches!(key, NavMove::Up | NavMove::Down)) {
            let dy = if key == NavMove::Up { -self.line } else { self.line };
            cx.reveal(self.view.translate(egui::vec2(0.0, dy)));
        }
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.bounds(self.view).live(Politeness::Polite).value(self.history.clone());
    }

    fn finish(self, cx: Cx<'_, Self>) -> egui::Response {
        cx.response.clone()
    }
}

impl Container for History {}

impl History {
    pub(crate) fn new(ui: &Ui, history: String, line: f32) -> Self {
        Self { common: Common::new(), props: ContainerProps::new().sizing(Sizing::FillWidth).body_gap(Gap::Tight), view: ui.clip_rect(), line, history }
    }
}

/// Menus can read changing preset and plug-in lists. Keep them live while
/// allowing a settled panel beside a floating editor to replay. A floating
/// editor has its own keyboard scope, so the broader Keys filter includes it.
pub(crate) fn menu_or_modal_open(ctx: &egui::Context) -> bool {
    use craft::ui::runtime::overlay::{OpenFilter, any_open, open_popups};
    any_open(ctx, OpenFilter::AnyModal) || !open_popups(ctx).is_empty()
}

/// The running pass while a replayed view must run in every pass: an open menu reads lists that change outside the project.
/// A release elsewhere is no reason to run: a view that lays out again in its frame would lose the drop it makes.
pub(crate) fn live_pass(ui: &Ui) -> Option<u64> {
    menu_or_modal_open(ui.ctx()).then(|| ui.ctx().cumulative_pass_nr())
}

/// What a part shown by [`kept`] reads.
#[derive(MemoProps)]
struct Kept<'a, R> {
    shown: u64,
    live_pass: Option<u64>,
    #[memo_props(covered_by = "shown", reason = "the caller hashes what the part shows. Input runs the part before it edits")]
    app: &'a mut LoopcraftApp,
    #[memo_props(covered_by = "shown", reason = "each id has one body")]
    show: fn(&mut LoopcraftApp, &mut Ui) -> R,
}

/// Shows the part `id` of a panel, which runs again only when `shown` (all it draws from the app) changes or input reaches
/// it. What it returns is about its layout only: a replay returns it again.
pub(crate) fn kept<R>(
    app: &mut LoopcraftApp,
    ui: &mut Ui,
    id: &'static str,
    shown: impl std::hash::Hash,
    show: fn(&mut LoopcraftApp, &mut Ui) -> R,
) -> Option<R>
where
    R: Clone + PartialEq + Shift + Send + Sync + 'static,
{
    let kept = Kept { shown: hash_of(shown), live_pass: live_pass(ui), app, show };
    // One layout version: the key changes in every pass a menu is open, and a new version would measure the part afresh each time.
    let part = MemoView::new(id, kept, |kept: &mut Kept<'_, R>, ui| (kept.show)(kept.app, ui));
    part.shown_out_of_view().layout_version(0).show(ui)
}

/// What a replayed view shows, as one number to key it by.
pub(crate) fn hash_of(shown: impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut state = DefaultHasher::new();
    shown.hash(&mut state);
    state.finish()
}

/// Whether a right click landed on `anchor` in this pass. Asking where it landed reads the pointer, which would run the
/// memoized view around `anchor` again on every move, so ask only in a pass that brings a release.
pub(crate) fn right_clicked(anchor: &Response) -> bool {
    press_state(&anchor.ctx).release.is_some() && Opener::context_release_at(anchor).is_some()
}

/// Speak tenths of a percent without a trailing zero at whole values.
pub(crate) fn percent(part: f32) -> String {
    format!("{}%", (part * 1000.0).round() / 10.0)
}

/// Separate a form from its wells by fill. Keep the enclosing edge when high contrast is on.
pub(crate) fn form_surface(ui: &Ui) -> SurfaceKind {
    if StyleCx::of_env(ui.ctx(), &Env::of(ui)).contrast() == Contrast::High { SurfaceKind::Sunken } else { SurfaceKind::Canvas }
}

/// The choice face in a form. High contrast also covers the system preference.
pub(crate) fn form_choice(ui: &Ui) -> SelectLook {
    if StyleCx::of_env(ui.ctx(), &Env::of(ui)).contrast() == Contrast::High { SelectLook::Field } else { SelectLook::Filled }
}

/// What `list` gives as the menu keyed `menu` opens, kept until it closes: its rows stay where they are
/// while someone picks one.
pub(crate) fn listed_once(ui: &Ui, menu: &str, list: impl FnOnce() -> Vec<String>) -> Vec<String> {
    let (id, frame) = (Id::unique(("listed once", menu)), ui.ctx().cumulative_frame_nr());
    let kept: Option<(u64, Vec<String>)> = ui.data(|data| data.get_temp(id));
    let names = kept.filter(|(seen, _)| frame.abs_diff(*seen) <= 1).map_or_else(list, |(_, names)| names);
    ui.data_mut(|data| data.insert_temp(id, (frame, names.clone())));
    names
}

/// A menu label as the item part of its automation id: `Rotate left` → `rotateLeft`.
pub fn menu_id(label: &str) -> String {
    let mut id = String::with_capacity(label.len());
    for word in label.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()) {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) if id.is_empty() => id.extend(first.to_lowercase()),
            Some(first) => id.extend(first.to_uppercase()),
            None => {}
        }
        id.extend(chars.flat_map(char::to_lowercase));
    }
    id
}

/// The installed instruments on offer (favourites first, hidden ones left out), under an
/// "Installed" heading, as rows `<menu>.installed.<n>` of the open menu keyed `menu`, `n` the
/// plugin's place in the full list; nothing when there are none. Returns the `plugin` that
/// `plugin.addInstalled` takes for the row run: its format, path and id, which still name it if a
/// scan replaces the list in between.
pub fn installed_instruments(ui: &mut Ui, menu: &str) -> Option<Value> {
    let offered: Vec<_> = loopcraft_engine::hosting::offered().into_iter().filter(|(_, f)| f.instrument).collect();
    if offered.is_empty() {
        return None;
    }
    let _ = Divider::horizontal().show(ui);
    let _ = MenuItem::heading("Installed").show(ui);
    let mut picked = None;
    for (n, f) in offered {
        if MenuItem::new(f.name.clone()).automation_key(format!("{menu}.installed.{n}")).show(ui).ran {
            picked = Some(json!({"format": f.format, "path": f.path, "id": f.id}));
        }
    }
    picked
}

/// Colours offered for a channel or a mixer track: one muted tone around the wheel, so every name
/// stays readable.
pub const SWATCHES: [Rgb; 12] = [
    [178, 84, 88],
    [190, 128, 78],
    [184, 164, 80],
    [130, 162, 84],
    [88, 150, 118],
    [78, 154, 160],
    [84, 132, 178],
    [100, 108, 184],
    [142, 108, 170],
    [176, 98, 150],
    [128, 136, 150],
    [150, 124, 104],
];

/// What a screen reader and a swatch's tooltip call each of the [`SWATCHES`], in their order.
const SWATCH_NAMES: [&str; 12] = ["Red", "Orange", "Ochre", "Olive", "Green", "Teal", "Blue", "Indigo", "Violet", "Plum", "Slate", "Brown"];

/// How many swatches stand in a row of the colour menu: the twelve make two rows of six.
const SWATCHES_PER_ROW: usize = 6;

/// A colour of the project as the framework's colour.
pub(crate) fn srgba_of(rgb: Rgb) -> Srgba {
    Srgba::from(Rgba::rgb(rgb[0], rgb[1], rgb[2]))
}

/// The "Color…" entry of the right-click menu `menu` (keyed `<menu>.color`): a submenu holding the
/// [`SWATCHES`] in rows of six, the `current` one selected. Returns the one picked, as the
/// `#rrggbb` the commands take; a pick of the colour already set returns it too, as a click on it
/// did, and the command finds nothing to change.
pub fn color_menu(ui: &mut Ui, menu: &str, current: Rgb) -> Option<String> {
    let swatches: Vec<(Label, Srgba)> = SWATCH_NAMES.iter().zip(SWATCHES).map(|(name, rgb)| (Label::from(*name), srgba_of(rgb))).collect();
    // The swatch is chosen by its place, so two swatches of one colour could never both show selected.
    let selected = SWATCHES.iter().position(|rgb| *rgb == current);
    let mut color = srgba_of(current);
    let mut picked = None;
    let key = format!("{menu}.color");
    let _row = Menu::submenu_row_keyed(ui, "Color…", key.clone(), true, None, |ui, _| {
        // Each cell is keyed `<menu>.color<n>`, its place in the palette.
        let palette = SwatchPalette::new("Color", Bind::bound(&mut color), &swatches).per_row(SWATCHES_PER_ROW).selected_swatch(selected);
        let shown = palette.cell_keys(key.as_str()).show(ui);
        if let Some(rgb) = shown.picked_swatch.and_then(|at| SWATCHES.get(at)) {
            picked = Some(srgba_of(*rgb).to_hex());
            Menu::close_after_pick(ui);
        }
    });
    picked
}

/// `build`'s value, built in a frame of its own. Each call of a builder chain returns a new copy of
/// the component, and a container's copy is some 1.6 KB; built in the statement that shows it, every
/// copy stays in the caller's frame until the statement ends, so while the container's body and
/// everything nested in it run. Built here, the caller holds the finished value alone. A container
/// whose body nests further containers is built this way.
#[inline(never)]
pub(crate) fn built_apart<T>(build: impl FnOnce() -> T) -> T {
    build()
}

/// Runs `show` in a frame of its own. A function called from one place only is folded into its
/// caller, so a dispatch (a match over panels, a run of dialogs) would hold the frames of every
/// part at once, for as long as any one of them runs and whatever it nests. Called through here,
/// each part's frame is on the stack only while that part runs.
#[inline(never)]
pub(crate) fn shown_apart(ui: &mut Ui, show: &mut dyn FnMut(&mut Ui)) {
    show(ui)
}

/// The settings after Main. Append new choices to preserve automation IDs.
const SNAPS: [Snap; 13] = [
    Snap::Auto,
    Snap::Step,
    Snap::Beat,
    Snap::Bar,
    Snap::None,
    Snap::HalfBeat,
    Snap::SixthStep,
    Snap::QuarterStep,
    Snap::ThirdStep,
    Snap::HalfStep,
    Snap::SixthBeat,
    Snap::QuarterBeat,
    Snap::ThirdBeat,
];

/// An editor's own snap picker keyed `key`, its entries `<key>.0` (Main, shown as "Main: <main>"
/// while `local` is `None` and the editor follows the toolbar's `main`) to `<key>.13`. Returns the
/// pick (`Some(None)` for Main) for the caller to run as `<key> {snap}`: the picker and its command
/// share an id.
pub(crate) fn snap_picker(ui: &mut Ui, key: &str, main: Snap, local: Option<Snap>) -> Option<Option<Snap>> {
    let entries: Vec<Entry<usize>> = std::iter::once(Entry::new(0, "Main").closed_label(format!("Main: {}", main.label())).key("0"))
        .chain(SNAPS.iter().enumerate().map(|(n, snap)| Entry::new(n + 1, snap.label()).key((n + 1).to_string())))
        .collect();
    let current = local.and_then(|snap| SNAPS.iter().position(|s| *s == snap)).map_or(0, |at| at + 1);
    let picked = fine()
        .show(ui, |ui, _| {
            Select::new("Snap", Bind::given(current), &entries)
                .lists_every_option()
                .automation_key(key.to_owned())
                .tooltip("Snap in this window: a grid of its own, or Main to follow the toolbar's")
                .show(ui)
                .value()
                .copied()
        })
        .inner
        .flatten();
    picked.map(|n| n.checked_sub(1).and_then(|at| SNAPS.get(at)).copied())
}

/// `window` opening `controls` controls wide and high, and resizable from there: what it lists comes and goes
/// without moving its edges.
pub(crate) fn opening<'a>(window: Dialog<'a>, ui: &Ui, controls: egui::Vec2) -> Dialog<'a> {
    let size = controls * Env::of(ui).tokens.size.control.md;
    window.overlay(|layer| layer.fit(OverlayFit::Resizable).size(size))
}

/// What a tool window holds, lettered a step smaller than the desk.
pub(crate) fn fine() -> Stack<'static> {
    built_apart(|| Stack::new().theme(crate::theme::fine(ThemeScope::new())))
}

/// The inset a tool window's lists and controls stand in.
pub(crate) fn inset() -> Stack<'static> {
    fine().surface(SurfaceKind::Canvas).pad(Pad::Control)
}

/// The inset a picker's lists stand in, the chosen row in the accent.
pub(crate) fn picker_inset(ui: &Ui) -> Stack<'static> {
    picker_stack(crate::theme::Part::Picker.scope(ui))
}

/// The inset of the plugin picker: its tiles letter a plugin's name as a title, which the roomier density has at the
/// size of a control's text.
pub(crate) fn plugin_inset(ui: &Ui) -> Stack<'static> {
    picker_stack(crate::theme::Part::Picker.scope(ui).density(craft::theme::Size::Comfortable))
}

fn picker_stack(scope: ThemeScope) -> Stack<'static> {
    built_apart(|| Stack::new().theme(crate::theme::fine(scope)).surface(SurfaceKind::Canvas).pad(Pad::Control))
}

/// A tool window as all of them are: modeless (the workspace behind it stays live), titled `title`,
/// keyed `key` for agents, open while `open` is, with a close action in its title row, and not
/// resizable. Its body scrolls when it is taller than the room the window has, so on a large
/// interface scale or a small app window every control stays in reach. It sets no first place, so
/// it opens in the middle of the window; a caller whose window opens elsewhere passes
/// `Dialog::first_place`. The caller adds a footer or buttons and shows it.
pub fn tool_window<'a>(key: &str, title: &str, open: &'a mut bool) -> Dialog<'a> {
    // Modeless: no field takes the focus as the window opens (Escape would only leave it); the window's first
    // control does, so Escape closes the window. A window that opens to be typed in asks for its field.
    Dialog::new(title.to_owned()).modeless().resizable(false).opened(Bind::bound(open)).automation_key(key.to_owned()).initial_focus(Initial::Control)
}

/// A sweeping drag (the delete tool's, a right-button drag), held by the editor it was pressed in
/// from the press until its button is let go, whatever control has the press meanwhile (one the
/// sweep deletes, say). Every pointer sample is kept from the press on; once the pointer has gone
/// further than a click may (or been held longer), the press is a drag and the path counts, from
/// the press. Escape calls it off: it sweeps no more, but holds the press until it is let go. One
/// sweep at a time: a press while one is held waits for it to be let go in the same frame, or is
/// let be. A frame its editor is not shown in, or the window losing focus, lets it go. (A frame
/// carries no more than one release: `LoopcraftApp::pace_input`.)
#[derive(Clone, Default)]
pub struct Sweep {
    held: Option<Held>,
    /// Pressed this frame after `held`, in order.
    next: Vec<Held>,
    /// The buttons whose press the window losing focus cut off, until they are let go or pressed
    /// again: their release is no click. With the frame's event to look from.
    cut: Vec<(egui::PointerButton, usize)>,
    /// The frame it was last pressed or taken in.
    seen: u64,
}

/// A press that may start a sweep: [`Sweep::presses_on`].
#[derive(Clone, Copy)]
pub struct Press {
    pub button: egui::PointerButton,
    pub at: Pos2,
    /// The modifier keys held as it went down (the frame's may have changed after it).
    pub modifiers: egui::Modifiers,
    /// How many presses of the button came before it in the frame.
    nth: usize,
}

#[derive(Clone)]
struct Held {
    button: egui::PointerButton,
    /// The undo key of the whole gesture.
    key: String,
    origin: Pos2,
    since: f64,
    /// Where the pointer has got to, and the path to it not yet handed out.
    at: Pos2,
    path: Vec<(Pos2, Pos2)>,
    /// It is a drag, not a click.
    drag: bool,
    /// This frame's events up to the press came before it.
    before_press: bool,
    /// Presses of the button in the frame before its own.
    before: usize,
    /// Escape called it off.
    off: bool,
    /// The pointer left the window since `at`: the path goes on from where it comes back.
    lost: bool,
}

/// What a sweep crossed in a frame: [`Sweep::take`].
pub struct Swept {
    /// The button held for it.
    pub button: egui::PointerButton,
    /// The stretches of the pointer's path, in order.
    pub path: Vec<(Pos2, Pos2)>,
    /// The undo key of the whole gesture.
    pub key: String,
    /// Where it was pressed, and where the pointer has got to (where it was let go, once done).
    pub origin: Pos2,
    pub at: Pos2,
    /// For a finished sweep, which event let it go: that release is no click.
    release: Option<usize>,
    /// Escape called it off.
    off: bool,
}

impl Swept {
    /// Its button was let go this frame after a drag Escape did not call off (not cut off by the
    /// window losing focus).
    pub fn finished(&self) -> bool {
        self.release.is_some() && !self.off
    }
}

impl Sweep {
    /// Where `buttons` went down this frame on the control of `resp`, in order: inside it, with
    /// nothing of another layer over it, where each press itself was (wherever the pointer went
    /// after it).
    pub fn presses_on(ui: &Ui, resp: &Response, buttons: &[egui::PointerButton]) -> Vec<Press> {
        let mut seen = Vec::new();
        let presses: Vec<Press> = ui.input(|i| {
            i.raw
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PointerButton { pos, button, pressed: true, modifiers } if buttons.contains(button) => {
                        let nth = seen.iter().filter(|seen| *seen == button).count();
                        seen.push(*button);
                        Some(Press { button: *button, at: *pos, modifiers: *modifiers, nth })
                    }
                    _ => None,
                })
                .collect()
        });
        presses.into_iter().filter(|p| resp.interact_rect.contains(p.at) && ui.ctx().layer_id_at(p.at) == Some(resp.layer_id)).collect()
    }

    /// Takes hold of this frame's `press`; everything it sweeps is undone as one under `key`.
    pub fn press(&mut self, ui: &Ui, press: Press, key: String) {
        self.shown(ui);
        let since = ui.input(|i| i.pointer.press_start_time().unwrap_or(i.time));
        let Press { button, at: origin, nth, .. } = press;
        let held = Held { button, key, origin, since, at: origin, path: Vec::new(), drag: false, before_press: true, before: nth, off: false, lost: false };
        if self.held.is_some() || !self.next.is_empty() {
            self.next.push(held);
        } else {
            self.held = Some(held);
        }
    }

    /// Whether the editor's view is to hold still this frame (its playhead turning no page): while
    /// a press is held, and in a frame that presses or lets go a button. The pointer's events went
    /// by the view on screen, and are hit-tested against it.
    pub fn pins_view(&self, ui: &Ui) -> bool {
        self.held.is_some() || ui.input(|i| i.raw.events.iter().any(|e| matches!(e, egui::Event::PointerButton { .. })))
    }

    /// Where the pointer is, while the press held is a drag Escape has not called off and the
    /// pointer is in the window.
    pub fn at(&self) -> Option<Pos2> {
        self.stroke().map(|(_, at)| at)
    }

    /// Where the press held was made and where the pointer is, on the same terms as [`Sweep::at`].
    pub fn stroke(&self) -> Option<(Pos2, Pos2)> {
        self.held.as_ref().filter(|held| held.drag && !held.off && !held.lost).map(|held| (held.origin, held.at))
    }

    /// For each sweep this frame (the one held from before through its release, then each pressed
    /// after it in turn), the stretches of the pointer's path not yet handed out, in order through
    /// every sample up to where the button was let go, once the press is a drag (from the press
    /// on) and until Escape; and where the frame's click of each button on `resp` was let go, if
    /// it is one (a sweep's release is none, nor that of a press focus loss cut off): `(swept,
    /// primary, secondary)`. Call once a frame, before the clicks of the controls the sweeps began
    /// on are acted on.
    pub fn take(&mut self, ui: &Ui, resp: &Response, cancel: bool) -> (Vec<Swept>, Option<Pos2>, Option<Pos2>) {
        self.shown(ui);
        let mut swept = Vec::new();
        // A composite editor reports the press on its note or clip. Its parent
        // response need not report a click even when this sweep saw both ends.
        let mut clicks = Vec::new();
        if let Some(mut held) = self.held.take() {
            // Keep a cancelled press through its release so it cannot become a
            // click or open a menu, even if the key already went to a control.
            if cancel {
                held.off = true;
                held.path.clear();
            }
            swept.extend(follow(ui, held, &mut self.held, &mut self.cut, &mut clicks));
        }
        // A press while a sweep is held starts one only once that one is let go.
        for next in std::mem::take(&mut self.next) {
            if self.held.is_none() {
                swept.extend(follow(ui, next, &mut self.held, &mut self.cut, &mut clicks));
            }
        }
        let mut releases: Vec<usize> = swept.iter().filter_map(|s| s.release).collect();
        // The next of a cut-off button's events: its release is the cut-off press's, a press a
        // fresh one.
        ui.input(|i| {
            self.cut.retain(|&(button, from)| {
                let next = i.raw.events.iter().enumerate().skip(from).find(|(_, e)| matches!(e, egui::Event::PointerButton { button: b, .. } if *b == button));
                if let Some((k, egui::Event::PointerButton { pressed: false, .. })) = next {
                    releases.push(k);
                }
                next.is_none()
            });
        });
        self.cut.iter_mut().for_each(|(_, from)| *from = 0);
        let click = |button, clicked: bool| {
            clicks
                .iter()
                .rev()
                .find_map(|&(b, at)| (b == button && resp.interact_rect.contains(at) && ui.ctx().layer_id_at(at) == Some(resp.layer_id)).then_some(at))
                .or_else(|| released_at(ui, resp, button, &releases).filter(|_| clicked))
        };
        (swept, click(egui::PointerButton::Primary, resp.clicked()), click(egui::PointerButton::Secondary, resp.secondary_clicked()))
    }

    /// Lets go of what it holds when the frame before this one did not show its editor (a release
    /// then was never seen).
    fn shown(&mut self, ui: &Ui) {
        let frame = ui.ctx().cumulative_frame_nr();
        if self.seen + 1 < frame {
            self.held = None;
            self.next.clear();
        }
        self.seen = frame;
    }
}

/// Where the click of `button` on `resp` this frame was let go, even when the pointer moved on, or
/// pressed and dragged elsewhere, after it in the same frame: the last release of `button` that
/// ends a press on `resp` the pointer did not move further than a click may from (as egui tells a
/// click from a drag); the first release, of a press in an earlier frame, when no later one is.
/// The events at `swept` (where sweeps were let go) are no clicks: None when one of them
/// is and no click is. Else where the pointer is on `resp`.
fn released_at(ui: &Ui, resp: &Response, button: egui::PointerButton, swept: &[usize]) -> Option<Pos2> {
    let (events, reach) = (ui.input(|i| i.raw.events.clone()), ui.ctx().options(|o| o.input_options.max_click_dist));
    let on = |at: Pos2| resp.interact_rect.contains(at) && ui.ctx().layer_id_at(at) == Some(resp.layer_id);
    // A press of `button` on `resp` that is still a click, where it was (not known for one held
    // from an earlier frame, which egui has judged by then).
    let (mut press, mut clicked, mut sweep) = (Some(None::<Pos2>), None, false);
    for (k, event) in events.iter().enumerate() {
        match event {
            egui::Event::PointerButton { pos, button: which, pressed: true, .. } if *which == button => press = on(*pos).then_some(Some(*pos)),
            egui::Event::PointerMoved(to) if press.flatten().is_some_and(|from| from.distance(*to) > reach) => press = None,
            egui::Event::PointerButton { button: which, pressed: false, .. } if *which == button && swept.contains(&k) => {
                press = None;
                sweep = true;
            }
            egui::Event::PointerButton { pos, button: which, pressed: false, .. } if *which == button && press.take().is_some() => clicked = Some(*pos),
            _ => {}
        }
    }
    clicked.or_else(|| resp.interact_pointer_pos().filter(|_| !sweep))
}

/// Follows `held` through this frame's events, as they came whatever the frame's controls
/// consumed: back into `keep` while its button is down, and what it swept. Into `cut` when the
/// window losing focus cut it off.
fn follow(
    ui: &Ui,
    mut held: Held,
    keep: &mut Option<Held>,
    cut: &mut Vec<(egui::PointerButton, usize)>,
    clicks: &mut Vec<(egui::PointerButton, Pos2)>,
) -> Option<Swept> {
    let (reach, wait) = ui.ctx().options(|o| (o.input_options.max_click_dist, o.input_options.max_click_duration));
    let step = |held: &mut Held, to: Pos2| {
        // Not across where the pointer was out of sight, nor once called off.
        if !std::mem::take(&mut held.lost) && !held.off {
            held.path.push((held.at, to));
        }
        held.at = to;
        held.drag |= to.distance(held.origin) > reach;
    };
    let ours = held.button;
    let released = |event: &egui::Event| matches!(event, egui::Event::PointerButton { button, pressed: false, .. } if *button == ours);
    // Let go, and by which of the frame's events.
    let (let_go, release) = ui.input(|i| {
        for (k, event) in i.raw.events.iter().enumerate() {
            match event {
                egui::Event::PointerButton { button, pressed: true, .. } if held.before_press && *button == held.button => {
                    // Its own press, past those of the sweeps before it in the frame.
                    match held.before.checked_sub(1) {
                        Some(left) => held.before = left,
                        None => held.before_press = false,
                    }
                }
                _ if held.before_press => {}
                egui::Event::PointerMoved(to) => step(&mut held, *to),
                egui::Event::PointerGone => held.lost = true,
                egui::Event::PointerButton { pos, pressed: false, .. } if released(event) => {
                    step(&mut held, *pos);
                    return (true, Some(k));
                }
                // The release goes to another window with the focus: over, and it is no click.
                egui::Event::WindowFocused(false) => {
                    cut.push((held.button, k + 1));
                    return (true, None);
                }
                egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } => {
                    // What it had not yet swept, before it was a drag, it never will.
                    if !held.drag {
                        held.path.clear();
                    }
                    held.off = true;
                }
                _ => {}
            }
        }
        held.drag |= i.time - held.since > wait;
        // Let go where no event said so (the pointer left the window, say).
        (!i.pointer.button_down(held.button), None)
    });
    let done = let_go && (held.drag || held.off);
    if release.is_some() && !done {
        clicks.push((held.button, held.at));
    }
    let release = release.filter(|_| done);
    let path = if held.drag { std::mem::take(&mut held.path) } else { Vec::new() };
    let swept = (done || !path.is_empty()).then(|| Swept {
        button: held.button,
        path,
        key: held.key.clone(),
        origin: held.origin,
        at: held.at,
        release,
        off: held.off,
    });
    if !let_go {
        *keep = Some(held);
    }
    swept
}

/// Which of `rects` (in the order they are drawn, a later one over an earlier) the pointer's
/// `path` passes over where they show: the topmost one at a point of the path, with no other
/// layer over `layer` there. Looked at a point apart at most, and at each one's edges. Returned
/// in the order the path first crosses them.
/// A stretch the pointer did not move along (the release where it last was) crosses nothing.
pub fn swept_over(ctx: &egui::Context, layer: egui::LayerId, path: &[(Pos2, Pos2)], rects: &[Rect]) -> Vec<usize> {
    let mut hit = vec![false; rects.len()];
    let mut crossed = Vec::new();
    for &(a, b) in path.iter().filter(|(a, b)| a != b) {
        let spans: Vec<(f32, f32)> = rects.iter().filter_map(|r| span((a, b), *r)).collect();
        let Some((enter, leave)) = spans.iter().copied().reduce(|(e, l), (e2, l2)| (e.min(e2), l.max(l2))) else { continue };
        let steps = ((b - a).length() * (leave - enter)).ceil().clamp(1.0, 4096.0) as usize;
        let along = (0..=steps).map(|k| egui::lerp(enter..=leave, k as f32 / steps as f32));
        let mut samples: Vec<_> = along.chain(spans.iter().flat_map(|&(e, l)| [e, (e + l) / 2.0, l])).collect();
        samples.sort_unstable_by(f32::total_cmp);
        for t in samples {
            let at = a + (b - a) * t;
            if ctx.layer_id_at(at) == Some(layer)
                && let Some(i) = rects.iter().rposition(|r| r.contains(at))
                && !hit[i]
            {
                hit[i] = true;
                crossed.push(i);
            }
        }
    }
    crossed
}

/// The stretch of the straight path from `a` to `b` (0 at `a`, 1 at `b`) inside `rect`, its edges
/// included.
fn span((a, b): (Pos2, Pos2), rect: Rect) -> Option<(f32, f32)> {
    let d = b - a;
    let (mut enter, mut leave) = (0.0_f32, 1.0_f32);
    // Each side cuts the path's parameter range down to where it is on the inner side.
    for (towards, room) in [(-d.x, a.x - rect.min.x), (d.x, rect.max.x - a.x), (-d.y, a.y - rect.min.y), (d.y, rect.max.y - a.y)] {
        if towards == 0.0 {
            if room < 0.0 {
                return None;
            }
        } else if towards < 0.0 {
            enter = enter.max(room / towards);
        } else {
            leave = leave.min(room / towards);
        }
    }
    (enter <= leave).then_some((enter, leave))
}

/// One movement of a middle-button drag, by the modifier held as the pointer made it.
#[derive(Clone, Copy)]
pub(crate) enum MiddleMove {
    /// Movement with neither Ctrl nor Alt held: it pans.
    Pan(egui::Vec2),
    /// Vertical movement with Ctrl (on macOS, Control or Command) held: it zooms vertically.
    Height(f32),
    /// Vertical movement with Alt (and not Ctrl) held: it zooms time.
    Time(f32),
}

/// One frame of a middle-button drag that began over an area.
pub(crate) struct MiddleDrag {
    /// The frame's movements in input order: a pan before a zoom is measured at the old zoom.
    pub moves: Vec<MiddleMove>,
    /// Where the button went down.
    pub origin: Pos2,
    /// True in the frame the button went down.
    pub started: bool,
    /// Names this drag among the others, for an undo step of its own.
    pub key: u64,
}

/// What a drag keeps between frames.
#[derive(Clone, Copy, Default)]
struct MiddleHeld {
    last: Pos2,
    origin: Pos2,
    begun: f64,
    modifiers: egui::Modifiers,
}

/// The middle-button drag that began over `area` (named `id`, on `layer`), until the button is let
/// go, wherever the pointer goes meanwhile. A press elsewhere, or under another window, starts
/// nothing. Only movement between the press and the release counts, even when they arrive in the
/// same frame, and each movement goes with the modifiers held at that moment.
pub(crate) fn middle_drag(ui: &Ui, id: &str, area: Rect, layer: egui::LayerId) -> Option<MiddleDrag> {
    use egui::{Event, PointerButton};
    let slot = egui::Id::unique(("middle_drag", id));
    let (events, now, time, down) = ui.input(|i| (i.events.clone(), i.modifiers, i.time, i.pointer.middle_down()));
    let mut held = ui.ctx().data(|d| d.get_temp::<MiddleHeld>(slot));
    // The frame's modifiers are the ones it ends with: when they changed during it, start from the
    // ones the last frame ended with.
    let changed = events.iter().any(|event| matches!(event, Event::ModifiersChanged(_)));
    let mut modifiers = held.filter(|_| changed).map_or(now, |held| held.modifiers);
    let mut moves = Vec::new();
    let (mut started, mut ended) = (false, false);
    let mut travel = |by: egui::Vec2, modifiers: egui::Modifiers| {
        // `command` is the Command key on macOS, so the Control key is asked for by itself.
        if modifiers.ctrl || modifiers.command {
            if by.y != 0.0 {
                moves.push(MiddleMove::Height(by.y));
            }
        } else if modifiers.alt {
            if by.y != 0.0 {
                moves.push(MiddleMove::Time(by.y));
            }
        } else if by != egui::Vec2::ZERO {
            moves.push(MiddleMove::Pan(by));
        }
    };
    for event in events {
        match event {
            Event::ModifiersChanged(to) => modifiers = to,
            Event::PointerMoved(to) => {
                if let Some(held) = held.as_mut() {
                    travel(to - held.last, modifiers);
                    held.last = to;
                }
            }
            Event::PointerButton { pos, button: PointerButton::Middle, pressed: true, modifiers: at, .. } => {
                modifiers = at;
                started = area.contains(pos) && ui.ctx().layer_id_at(pos) == Some(layer);
                held = started.then_some(MiddleHeld { last: pos, origin: pos, begun: time, modifiers });
            }
            Event::PointerButton { pos, button: PointerButton::Middle, pressed: false, modifiers: at, .. } => {
                modifiers = at;
                if let Some(held) = held.as_mut() {
                    travel(pos - held.last, modifiers);
                    ended = true;
                    break;
                }
            }
            _ => {}
        }
    }
    // A release this area missed (it was not shown then) ended the drag before this frame.
    if !down && !ended {
        held = None;
    }
    let Some(mut held) = held else {
        ui.ctx().data_mut(|d| d.remove_temp::<MiddleHeld>(slot));
        return None;
    };
    held.modifiers = modifiers;
    ui.ctx().data_mut(|d| {
        if ended {
            d.remove_temp::<MiddleHeld>(slot);
        } else {
            d.insert_temp(slot, held);
        }
    });
    Some(MiddleDrag { moves, origin: held.origin, started, key: held.begun.to_bits() })
}

/// The factor a middle-button drag of `dy` points zooms by: up (negative) zooms in, down out.
pub(crate) fn drag_zoom(dy: f32) -> f32 {
    (-dy * 0.01).exp()
}

#[cfg(test)]
mod tests {
    use egui::pos2;
    #[test]
    fn a_path_crosses_a_rect_it_passes_through_even_with_both_ends_outside() {
        let crosses = |path, rect| span(path, rect).is_some();
        let rect = Rect::from_min_max(pos2(10.0, 10.0), pos2(12.0, 20.0));
        let path = |a: (f32, f32), b: (f32, f32)| (pos2(a.0, a.1), pos2(b.0, b.1));
        assert!(crosses(path((0.0, 15.0), (30.0, 15.0)), rect), "straight through");
        assert!(crosses(path((30.0, 15.0), (0.0, 15.0)), rect), "backwards");
        assert!(crosses(path((0.0, 0.0), (22.0, 30.0)), rect), "slantwise");
        assert!(crosses(path((11.0, 15.0), (11.0, 15.0)), rect), "standing still inside");
        assert!(!crosses(path((0.0, 0.0), (30.0, 5.0)), rect), "above it");
        assert!(!crosses(path((0.0, 15.0), (9.0, 15.0)), rect), "stopping short");
        assert!(!crosses(path((0.0, 12.0), (16.0, 28.0)), rect), "past its corner");
        assert!(!crosses(path((5.0, 15.0), (5.0, 15.0)), rect), "standing still outside");
        assert!(!crosses(path((0.0, 15.0), (30.0, 15.0)), Rect::NOTHING), "nothing shown");
        assert!(!crosses(path((0.0, 15.0), (30.0, 15.0)), rect.intersect(Rect::from_min_max(pos2(20.0, 0.0), pos2(40.0, 40.0)))), "hidden");
    }

    use super::*;

    #[test]
    fn hints_name_the_bound_shortcut_and_menu_labels_become_ids() {
        for (label, id) in [("Rename…", "rename"), ("Fill each 2 steps", "fillEach2Steps"), ("Route to this track only", "routeToThisTrackOnly"), ("", "")] {
            assert_eq!(menu_id(label), id);
        }
    }
}
