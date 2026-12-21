//! The keyboard on the painted controls, and what assistive technology is told about them.
//!
//! Every control registered through [`crate::widgets::hit`] can take egui's keyboard focus, and
//! egui does the walking: Tab and Shift+Tab go through the controls in the order they are
//! registered (which is panel by panel, in reading order), the arrow keys go to the nearest
//! control in their direction (along a row of steps, down a list, across the pads), Space and
//! Enter press the focused control, Escape lets go of it (and, when the control is in a tool
//! window, closes that window; in a docked panel it does nothing else). This module adds what egui
//! has no word for:
//!
//! - **the ring** around the focused control, in the theme's `FOCUS` colour;
//! - **panels**: Ctrl+F6 and Ctrl+Shift+F6 (F6 and Shift+F6 too, for a user who has taken F6 off
//!   the channel rack) put the focus on the first control of the next or previous panel (of a
//!   panel of tabs, the tab that is shown);
//! - **a key spent**: the Enter or Space that presses a control is used up by it, so the list or
//!   the window the press opens (laid out later in the same frame) takes the keyboard without
//!   taking that key as well;
//! - **sliders**: on a focused knob or fader the arrows turn it instead ([`Nudge`]): a step a
//!   press, a tenth of one with Shift, ten with Ctrl; Home and End go to the ends, Delete to the
//!   default;
//! - **menus**: Shift+F10 opens the focused control's right-click menu, and a menu or a tool
//!   window opened from the keyboard takes the focus, which goes back to what opened it when it
//!   closes; Tab with nothing focused goes back to the control the keyboard was last on;
//! - **the menu bar**: F10 puts the keyboard on it and Alt with a menu's first letter opens that
//!   menu (unless a command is bound to the combination: Alt+T adds a marker until it is
//!   rebound). In an open menu Up and Down walk the entries, Home and End go to its ends, a
//!   letter goes to the next entry that begins with it, Right opens a submenu (or the next menu
//!   of the bar), Left closes one (or opens the menu before), Escape closes one level;
//! - **grids** ([`Cell`]): the steps of a rack row, a row's own controls, the drum pads, the
//!   playlist's pattern list and its track headers (all of them together, with the header rows of
//!   the track groups: Up and Down from row to row, Left and Right along one) are each one Tab stop that remembers where the
//!   keyboard was in it. The arrows walk the cells (Ctrl+Left and Ctrl+Right a beat of steps, Home
//!   and End to the ends of the row); the mixer's strips are walked the same way, each control
//!   staying a Tab stop (a strip as one stop would trap the keyboard on its fader, which Up and
//!   Down turn). A knob or a fader in a grid is turned by Up and Down only: Left and Right go on to
//!   the cell beside it, Tab and Shift+Tab step off it;
//! - **canvases** ([`Focus::canvas`]): the grids of the piano roll and the playlist have a cursor
//!   of their own, moved and used by the keys listed there, and by the shortcuts of the commands
//!   whose shortcuts work there only ([`bindings`]).
//!
//! **The rule for keys.** A control that has the focus keeps only the bare keys it answers to
//! itself: Space and Enter press it, Tab and the arrows move from it or adjust it, Home, End and
//! Delete set it, Escape lets it go. Every other shortcut runs as always and the typing keyboard
//! plays on, since a letter is never a control's: one stray Tab must not silence the transport.
//! A text field that is typed in keeps everything but the shortcuts with Ctrl. Escape (or a click
//! anywhere else) lets go of the focus and gives Space and the rest back. Two things with the
//! keyboard take more, and say so: an open menu takes the bare letters (they jump to its
//! entries), and a canvas takes its cursor arrows and editing shortcuts. Space plays the transport.
//!
//! What a screen reader hears is written into egui's AccessKit tree by `hit` ([`describe`]) and
//! refined by the helpers and call sites that know more ([`crate::widgets::access`]). All of it
//! runs only while assistive technology is listening: egui builds no tree otherwise.

use egui::accesskit::{self, Action, ActionData, Role};
use egui::containers::menu::SubMenu;
use egui::{Event, FocusDirection, Id, Key, LayerId, Modifiers, Popup, Rect, Response, Ui};

use crate::LoopcraftApp;
use crate::theme as t;

/// What one press of an arrow key is worth on a focused slider, as the pixels of a drag.
const STEP: f32 = 2.0;
/// The drag that takes a slider from one end to the other: an arrow press is a hundredth of it.
const TRAVEL: f32 = 200.0;

/// What the keyboard, or assistive technology, asks of a slider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Nudge {
    /// Moved as by a drag of so many pixels, up being positive.
    By(f32),
    Min,
    Max,
    Default,
    /// Set to this much of its travel, 0 to 1.
    To(f32),
}

impl Nudge {
    /// Where it puts a slider that stands at `at` of its travel (0 to 1) and rests at `default`.
    pub fn of(self, at: f32, default: f32) -> f32 {
        let to = match self {
            Nudge::By(pixels) => at + pixels / TRAVEL,
            Nudge::Min => 0.0,
            Nudge::Max => 1.0,
            Nudge::Default => default,
            Nudge::To(to) => to,
        };
        if to.is_finite() { to.clamp(0.0, 1.0) } else { at }
    }

    /// For a value that is dragged by the pixel (a tempo): the pixels asked for, if it is a step.
    pub fn pixels(self) -> Option<f32> {
        if let Nudge::By(pixels) = self { Some(pixels) } else { None }
    }
}

/// A tool window or an open menu, and the control that had the keyboard when it opened.
struct Scope {
    id: Id,
    opener: Option<Id>,
    seen: bool,
}

/// A cell of a grid of controls: where it is, so that the arrows find its neighbours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    grid: Id,
    /// The cells that are one Tab stop between them; none for a cell that is a Tab stop itself.
    stop: Option<Id>,
    col: i32,
    row: i32,
    /// The columns Ctrl+Left and Ctrl+Right go.
    stride: i32,
    /// A knob or a fader: Up and Down turn it and stay on it.
    slider: bool,
}

impl Cell {
    pub fn at(grid: Id, col: usize, row: usize) -> Self {
        Cell { grid, stop: None, col: col as i32, row: row as i32, stride: 1, slider: false }
    }

    /// One Tab stop with the other cells of `stop`.
    pub fn stop(self, stop: Id) -> Self {
        Cell { stop: Some(stop), ..self }
    }

    pub fn stride(self, columns: u32) -> Self {
        Cell { stride: columns.max(1) as i32, ..self }
    }

    pub fn slider(self) -> Self {
        Cell { slider: true, ..self }
    }
}

/// Where an arrow sends the keyboard in a grid: from one cell towards another, and the nearest
/// cell to that laid out so far.
struct Go {
    grid: Id,
    from: (i32, i32),
    to: (i32, i32),
    best: Option<(i64, Id)>,
}

/// What an entry of a menu is to the keyboard.
#[derive(Clone, Copy, PartialEq)]
pub enum Menu {
    Item,
    /// A row of a list in a menu that makes only the rows in sight ([`crate::widgets::list_item`]):
    /// the list moves the keyboard along itself with Up, Down, Home and End, to rows not laid out.
    Row,
    /// It opens a submenu.
    Sub,
    /// A title of the menu bar.
    Bar,
}

#[derive(Clone, Copy)]
struct Entry {
    id: Id,
    layer: LayerId,
    /// Its top left corner: the entries of a menu are walked as they are read, not as they were
    /// registered. One in a scroll area stands at the area's corner instead, so that scrolling
    /// does not move it among the others; the stable sort keeps those in the order they were laid out.
    at: egui::Pos2,
    kind: Menu,
    letter: Option<char>,
    enabled: bool,
    /// Whether the submenu it opens is open ([`Focus::opens`]).
    open: bool,
}

/// The keys that move a cursor: a canvas with commands of its own takes them, whatever is held, as well.
const ARROWS: [Key; 4] = [Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown];

/// Whether a key pressed with `held` is the combination `pattern` holds: Ctrl, Shift and Alt
/// each as the combination has them (Ctrl is Cmd on macOS).
pub fn same_held(pattern: Modifiers, held: Modifiers) -> bool {
    (pattern.command, pattern.shift, pattern.alt) == (held.command, held.shift, held.alt)
}

/// The shortcuts of the commands whose shortcuts work only in `scope`
/// ([`loopcraft_engine::Command::scope`]), as the user has bound them; none for no scope.
pub fn bindings(scope: &str) -> Vec<(egui::KeyboardShortcut, &'static str)> {
    let own = loopcraft_engine::COMMANDS.iter().filter(|c| !scope.is_empty() && c.scope == scope);
    own.filter_map(|c| {
        let keys = loopcraft_engine::prefs::shortcut_of(c.id);
        let shortcut = crate::control::parse_shortcut(&keys).filter(|_| loopcraft_engine::gridkeys::reserved(&keys).is_none())?;
        Some((shortcut, c.id))
    })
    .collect()
}

/// Whether the key `key`, pressed with `modifiers`, is the combination `shortcut`. Ctrl and Alt are
/// as it says. So is Shift, but for + and −, which take Shift to type on some keyboards: there it
/// does not count; and the key that has + on it (=) is +. (The same keys clash when a shortcut is
/// bound: `prefs::scoped_keys`.)
pub fn matches(shortcut: &egui::KeyboardShortcut, modifiers: Modifiers, key: Key) -> bool {
    let plain = |key: Key| if key == Key::Equals { Key::Plus } else { key };
    let (want, key) = (plain(shortcut.logical_key), plain(key));
    let shift = shortcut.modifiers.shift == modifiers.shift || matches!(key, Key::Plus | Key::Minus);
    want == key && shortcut.modifiers.command == modifiers.command && shortcut.modifiers.alt == modifiers.alt && shift
}

/// The command of `bound` ([`bindings`]) that the key `key`, pressed with `modifiers`, runs, and
/// whether it runs it by a bar. Ctrl adds a bar to horizontal moves and trims.
/// The canvas takes the keys this finds, and the canvas runs what this finds, so the two agree.
pub fn resolve(bound: &[(egui::KeyboardShortcut, &'static str)], modifiers: Modifiers, key: Key) -> Option<(&'static str, bool)> {
    let find = |modifiers: Modifiers| bound.iter().find(|(shortcut, _)| matches(shortcut, modifiers, key)).map(|(_, id)| *id);
    let by_bar = || {
        find(Modifiers { command: false, ctrl: false, mac_cmd: false, ..modifiers }).filter(|id| {
            modifiers.command
                && matches!(
                    *id,
                    "playlist.cursorEarlier"
                        | "playlist.cursorLater"
                        | "playlist.cursorStartEarlier"
                        | "playlist.cursorStartLater"
                        | "playlist.cursorEndEarlier"
                        | "playlist.cursorEndLater"
                )
        })
    };
    find(modifiers).map(|id| (id, false)).or_else(|| by_bar().map(|id| (id, true)))
}

/// The Tab stops whose last cell is remembered.
const KEPT: usize = 64;
/// More columns than a grid has: Home and End go that far, and land on the row's ends.
const FAR: i32 = 1 << 20;

#[derive(Default)]
pub struct Focus {
    /// Assistive technology is listening this frame: egui builds its tree, and the controls
    /// describe themselves ([`crate::widgets::access`]). Nothing of that runs otherwise.
    pub heard: bool,
    /// `ui.widgets` asked this frame: the values the controls tell assistive technology are noted
    /// as they are laid out ([`crate::widgets::access`]), screen reader or not, and kept for the
    /// answer in the next frame (`values`, the last value noted for a control being its own).
    pub(crate) reading: bool,
    noted: std::cell::Cell<Vec<(Id, String)>>,
    pub(crate) values: Vec<(Id, String)>,
    /// The control that had the keyboard when the frame began, and whether it has only just got it.
    at: Option<Id>,
    arrived: bool,
    /// The control it was last on: Tab with nothing focused goes back there.
    last: Option<Id>,
    /// What this frame's keys (or assistive technology) ask of which slider.
    nudge: Option<(accesskit::NodeId, Nudge)>,
    /// Panels begun so far this frame, how many the last frame had, and the one the focus is in.
    panels: usize,
    panels_last: usize,
    panel_at: Option<usize>,
    /// The panel whose first control is to take the focus, and whether that panel is being laid out.
    enter: Option<usize>,
    entering: bool,
    /// The tool window being laid out, and the one the focused control was in last frame (`None`
    /// inside: a docked panel); unset while the keyboard is on no painted control.
    window: Option<Id>,
    home: Option<Option<Id>>,
    scopes: Vec<Scope>,
    /// The opener of a window or menu that has just closed, and the frames it is still kept for:
    /// what had the keyboard in there (a menu's entry that was chosen) is gone a frame or two later.
    restore: Option<(Id, u8)>,
    /// The control the keyboard is to go back to: that opener, or where it last was. Asked of
    /// egui as assistive technology asks ([`Focus::wanted`]).
    want: Option<Id>,
    /// Where the ring goes: the focused control's layer, clip and rect.
    ring: Option<(egui::LayerId, Rect, Rect)>,
    /// The control the ring was last drawn around.
    pub(crate) ringed: Option<Id>,
    /// The cell the keyboard was on when the frame began, the one it is found on as the frame is
    /// laid out, and the Tab stop it was in the frame before.
    on: Option<(Id, Cell)>,
    here: Option<(Id, Cell)>,
    stop_was: Option<Id>,
    /// Where this frame's arrow sends it.
    go: Option<Go>,
    /// Tab was pressed this frame, and the frame before.
    tab: bool,
    tabbed: bool,
    /// The Tab stop this frame's Tab leaves (backwards, if so), whether the focused cell has been
    /// laid out yet, and the last control before it that is no part of the stop.
    leave: Option<(Id, bool)>,
    passed: bool,
    before: Option<Id>,
    /// The first and the last control laid out that are no part of that stop.
    round: Option<(Id, Id)>,
    /// The focusable control laid out last, until it is known whether it is a cell.
    pending: Option<Id>,
    /// The Tab stop the keyboard has come into by Tab and the cell of it that takes it (the first,
    /// when there is none): noted in one frame, acted on in the next.
    enter_next: Option<(Id, Option<Id>)>,
    enter_stop: Option<(Id, Option<Id>)>,
    /// The cell each Tab stop was last left on.
    kept: Vec<(Id, Id)>,
    /// The entries of the menu bar and of the open menus, this frame and last.
    entries: Vec<Entry>,
    entries_last: Vec<Entry>,
    /// Frames a menu that opens is still waited for: its first entry takes the focus.
    enter_menu: u8,
    /// The canvas that has the keyboard, the one that says it has while the frame is laid out
    /// (with the scope of its commands), and the keys taken for it.
    canvas: Option<Id>,
    canvas_next: Option<(Id, &'static str)>,
    keys: Vec<(Modifiers, Key)>,
    /// The combinations of the commands of the canvas that has the keyboard ([`Focus::canvas_with`]);
    /// `None` for one that takes [`ARROWS`] whatever is held with them.
    canvas_takes: Option<Vec<egui::KeyboardShortcut>>,
    canvas_takes_next: Option<Vec<egui::KeyboardShortcut>>,
}

fn popup() -> Id {
    Id::unique("focus.popup")
}

/// What the events of a frame ask of a slider: the keys of the one that has the keyboard, or a
/// request from assistive technology, which names its own.
fn asked(input: &egui::InputState, at: Option<Id>, sideways: bool) -> Option<(accesskit::NodeId, Nudge)> {
    let (mut by, mut set) = (0.0, None);
    for event in &input.events {
        match event {
            Event::Key { key, pressed: true, modifiers, .. } if at.is_some() && !modifiers.alt => {
                let step = STEP
                    * if modifiers.shift {
                        0.1
                    } else if modifiers.command {
                        10.0
                    } else {
                        1.0
                    };
                match key {
                    // (In a grid Left and Right go to the cell beside the slider.)
                    Key::ArrowLeft | Key::ArrowRight if !sideways => {}
                    Key::ArrowUp | Key::ArrowRight => by += step,
                    Key::ArrowDown | Key::ArrowLeft => by -= step,
                    Key::Home => set = Some(Nudge::Min),
                    Key::End => set = Some(Nudge::Max),
                    Key::Delete => set = Some(Nudge::Default),
                    _ => {}
                }
            }
            Event::AccessKitActionRequest(request) => {
                let nudge = match (&request.action, &request.data) {
                    (Action::Increment, _) => Nudge::By(STEP),
                    (Action::Decrement, _) => Nudge::By(-STEP),
                    // Sliders tell their place in hundredths ([`slider`]).
                    (Action::SetValue, Some(ActionData::NumericValue(value))) => Nudge::To(*value as f32 / 100.0),
                    _ => continue,
                };
                return Some((request.target_node, nudge));
            }
            _ => {}
        }
    }
    Some((at?.accesskit_id(), set.or((by != 0.0).then_some(Nudge::By(by)))?))
}

impl Focus {
    /// Start of a frame: where the keyboard is, and what its keys ask.
    pub fn begin(&mut self, ctx: &egui::Context) {
        self.heard = ctx.accesskit_node_builder(egui::accesskit_root_id(), |_| ()).is_some();
        self.values = self.noted.take();
        self.reading = false;
        let at = ctx.memory(|m| m.focused());
        // What a closed window or menu left the keyboard on went with it: back to what opened it.
        // (When the keyboard is somewhere that is still there, it stays.)
        self.want = None;
        if let Some((opener, frames)) = self.restore.take() {
            if at.is_none() {
                self.want = Some(opener);
            } else if frames > 0 {
                self.restore = Some((opener, frames - 1));
                ctx.request_repaint();
            }
        }
        // Tab with nothing focused: back to where the keyboard last was, if that is still there.
        let tab = at.is_none() && ctx.input(|i| i.key_pressed(Key::Tab) && !i.modifiers.command && !i.modifiers.alt);
        if let Some(last) = self.last.filter(|last| tab && ctx.read_response(*last).is_some()) {
            // The Tab that asked is answered: it does not also go to the first control there is.
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            self.want = Some(last);
        }
        // Escape lets go of a control in a docked panel, and that is all it does: it is not also
        // the Escape that closes the tool window in front. (In such a window it closes it.)
        if self.home.take() == Some(None) && self.at.is_some() && at.is_none() {
            ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        }
        // (Escape has taken the keyboard off the entry of a menu it was on before anyone could ask: it is still that entry's key.)
        let in_menu = at.or(self.at.filter(|_| ctx.input(|i| i.key_pressed(Key::Escape))));
        self.arrived = at != self.at;
        self.at = at;
        self.last = at.or(self.last);
        let was = self.here.take();
        self.stop_was = was.and_then(|(_, cell)| cell.stop);
        self.on = was.filter(|(id, _)| Some(*id) == at);
        self.enter_stop = self.enter_next.take();
        (self.go, self.leave, self.passed, self.before, self.pending, self.round) = (None, None, false, None, None, None);
        let tab = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                Event::Key { key: Key::Tab, pressed: true, modifiers, .. } if !modifiers.command && !modifiers.alt => Some(modifiers.shift),
                _ => None,
            })
        });
        self.tabbed = std::mem::replace(&mut self.tab, tab.is_some());
        std::mem::swap(&mut self.entries, &mut self.entries_last);
        self.entries.clear();
        // Assistive technology opens a submenu by expanding its entry; egui opens it on a click, so
        // that is what such a request becomes. Collapsing closes it in `widgets::sub_menu`: a click
        // on a focused entry would enter the submenu rather than close it.
        let subs = &self.entries_last;
        ctx.input_mut(|i| {
            for event in &mut i.events {
                let Event::AccessKitActionRequest(request) = event else { continue };
                if request.action == Action::Expand
                    && subs.iter().any(|entry| entry.kind == Menu::Sub && entry.enabled && !entry.open && entry.id.accesskit_id() == request.target_node)
                {
                    request.action = Action::Click;
                }
            }
        });
        let canvas = self.canvas_next.take().filter(|(id, _)| Some(*id) == at);
        self.canvas = canvas.map(|(id, _)| id);
        self.canvas_takes = self.canvas_takes_next.take();
        self.keys.clear();
        if let Some(entry) = self.entries_last.iter().copied().find(|entry| Some(entry.id) == in_menu) {
            self.menu_keys(ctx, entry);
        } else if let Some((_, scope)) = canvas {
            let own = if scope == loopcraft_engine::PLAYLIST_GRID { crate::playlist::bindings() } else { Vec::new() };
            let (keys, takes) = (&mut self.keys, &self.canvas_takes);
            let taken = |key: &Key, modifiers: &Modifiers| {
                ARROWS.contains(key)
                    || match takes {
                        Some(takes) => takes.iter().any(|s| s.logical_key == *key && same_held(s.modifiers, *modifiers)),
                        None => resolve(&own, *modifiers, *key).is_some(),
                    }
            };
            ctx.input_mut(|i| {
                i.events.retain(|event| match event {
                    Event::Key { key, pressed: true, modifiers, .. } if taken(key, modifiers) => {
                        keys.push((*modifiers, *key));
                        false
                    }
                    _ => true,
                });
            });
        } else if let Some((_, cell)) = self.on {
            self.grid_keys(ctx, cell, tab);
        }
        self.nudge = ctx.input(|i| asked(i, at, !self.on.is_some_and(|(_, cell)| cell.slider)));
        self.panels_last = std::mem::take(&mut self.panels);
        self.entering = false;
        for scope in &mut self.scopes {
            scope.seen = false;
        }
    }

    /// A panel begins: the toolbar, the browser, a docked or floating editor. The controls
    /// registered until the next one are its controls, in reading order.
    pub fn panel(&mut self) {
        self.panels += 1;
        self.window = None;
        // A panel with nothing to focus hands the request on to the next.
        self.entering |= self.enter.take_if(|panel| *panel == self.panels).is_some();
    }

    /// Whether the panel just begun is to take the focus: then it is the caller's to give, to the
    /// control it chooses (the tab shown, of a panel of tabs), and not the first one's.
    pub fn take_entry(&mut self) -> bool {
        std::mem::take(&mut self.entering)
    }

    /// Notes what the control `id` tells assistive technology as its value, while `ui.widgets` reads them.
    pub(crate) fn note(&self, id: Id, value: String) {
        let mut noted = self.noted.take();
        noted.push((id, value));
        self.noted.set(noted);
    }

    /// A tool window is shown (call before its controls): a panel that, opened while a control had
    /// the keyboard, takes the focus, and gives it back to that control when it closes.
    pub fn window(&mut self, id: Id) {
        self.panel();
        self.window = Some(id);
        self.entering |= self.scope(id, self.at) && self.at.is_some();
    }

    /// Notes that the window or menu `id` is open; one that has just opened (then the answer is
    /// yes) was opened from the control `from`, if the keyboard was on one.
    fn scope(&mut self, id: Id, from: Option<Id>) -> bool {
        if let Some(scope) = self.scopes.iter_mut().find(|scope| scope.id == id) {
            scope.seen = true;
            return false;
        }
        // What a menu entry opens was opened by what opened the menu: the entry itself is gone.
        let opener = self.scopes.iter().find(|scope| scope.id == popup()).map_or(from, |menu| menu.opener);
        self.scopes.push(Scope { id, opener, seen: true });
        true
    }

    /// A question or a prompt is shown: when it is answered the keyboard goes back to where it was.
    pub fn dialog(&mut self, id: Id) {
        self.scope(id, self.at);
    }

    /// Called by [`crate::widgets::hit`] for every painted control.
    pub fn control(&mut self, ui: &Ui, resp: &Response) {
        if let Some(before) = self.pending.take() {
            self.stop_seen(ui.ctx(), before, None);
        }
        self.pending = (self.leave.is_some() && resp.sense.is_focusable()).then_some(resp.id);
        // The key that pressed a control is spent on it: what the press opens (a list, a window)
        // is laid out later in the same frame and must not take that key as its own as well.
        if resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary) {
            ui.ctx().input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Enter);
                i.consume_key(Modifiers::NONE, Key::Space);
            });
        }
        if self.entering && resp.sense.is_focusable() {
            self.entering = false;
            resp.request_focus();
        }
        if self.at == Some(resp.id) {
            self.panel_at = Some(self.panels);
            self.home = Some(self.window);
            self.ring = Some((resp.layer_id, ui.clip_rect(), resp.rect));
            if self.arrived {
                ui.scroll_to_rect(resp.rect, None);
            }
        }
    }

    /// The request that puts the keyboard where [`Focus::begin`] or [`Focus::end`] want it, for the
    /// next frame's input. It is the request assistive technology makes, which egui grants only to
    /// a control that is there: asking for one that has gone is nothing, where focusing it by hand
    /// would name a missing node to the screen reader.
    pub fn wanted(&mut self) -> Option<Event> {
        let target_node = self.want.take()?.accesskit_id();
        Some(Event::AccessKitActionRequest(accesskit::ActionRequest { action: Action::Focus, target_node, target_tree: accesskit::TreeId::ROOT, data: None }))
    }

    /// A focusable control that is laid out while a Tab stop is being left: one of the stop's
    /// own cells is passed over, and the first that is not takes the keyboard (going back, the
    /// last one before the stop). With none there, the keyboard goes round at the frame's end.
    fn stop_seen(&mut self, ctx: &egui::Context, id: Id, stop: Option<Id>) {
        let Some((leaving, back)) = self.leave else { return };
        let to = if stop == Some(leaving) {
            self.passed |= self.at == Some(id);
            self.before.filter(|_| back && self.passed)
        } else {
            self.round = Some((self.round.map_or(id, |(first, _)| first), id));
            if back && !self.passed {
                self.before = Some(id);
            }
            (!back && self.passed).then_some(id)
        };
        if let Some(to) = to {
            self.leave = None;
            ctx.memory_mut(|m| m.request_focus(to));
        }
    }

    /// The control `id`, just registered through [`crate::widgets::hit`], is a cell of a grid.
    pub fn cell(&mut self, ui: &Ui, id: Id, cell: Cell) {
        let ctx = ui.ctx();
        if self.pending.take_if(|pending| *pending == id).is_some() {
            self.stop_seen(ctx, id, cell.stop);
        }
        if self.at == Some(id) {
            self.here = Some((id, cell));
            if let Some(stop) = cell.stop {
                let kept = self.kept.iter().find(|(of, _)| *of == stop).map(|(_, cell)| *cell);
                // Come into the stop by Tab: on to the cell it was last left on, or its first.
                if self.arrived && self.tabbed && self.stop_was != Some(stop) && kept != Some(id) {
                    self.enter_next = Some((stop, kept));
                    ctx.request_repaint();
                } else if kept != Some(id) {
                    self.kept.retain(|(of, _)| *of != stop);
                    self.kept.push((stop, id));
                    if self.kept.len() > KEPT {
                        self.kept.remove(0);
                    }
                }
            }
        }
        if self.enter_stop.is_some_and(|(stop, kept)| cell.stop == Some(stop) && kept.is_none_or(|kept| kept == id)) {
            self.enter_stop = None;
            ctx.memory_mut(|m| m.request_focus(id));
        }
        if let Some(go) = self.go.as_mut().filter(|go| go.grid == cell.grid) {
            let (across, down) = (i64::from(cell.col) - i64::from(go.to.0), i64::from(cell.row) - i64::from(go.to.1));
            // Along a row the cell nearest to where the arrow points, which at the row's end is the
            // one it is on; up or down the nearest row that way, and in it the nearest column.
            let that_way = if go.to.1 == go.from.1 { down == 0 } else { (cell.row - go.from.1).signum() == (go.to.1 - go.from.1).signum() };
            let apart = down.abs() * 4096 + across.abs();
            if that_way && go.best.is_none_or(|(best, _)| apart < best) {
                go.best = Some((apart, id));
            }
        }
    }

    /// Whether the cell at `row` (and `col`, if one is meant) of `grid` has the keyboard or is
    /// where an arrow sends it: such a one is laid out even when it is scrolled out of sight.
    pub fn keeps(&self, grid: Id, col: Option<usize>, row: usize) -> bool {
        let is = |at: (i32, i32)| at.1 == row as i32 && col.is_none_or(|col| col as i32 == at.0);
        self.on.is_some_and(|(_, cell)| cell.grid == grid && is((cell.col, cell.row))) || self.go.as_ref().is_some_and(|go| go.grid == grid && is(go.to))
    }

    /// The column and row of `grid` an arrow sends the keyboard to this frame, and which way it
    /// goes down the rows (−1, 0 or 1): a grid that scrolls itself brings that cell into sight
    /// before laying it out.
    pub fn heading(&self, grid: Id) -> Option<(usize, usize, i32)> {
        let go = self.go.as_ref().filter(|go| go.grid == grid)?;
        Some((usize::try_from(go.to.0).ok()?, usize::try_from(go.to.1).ok()?, (go.to.1 - go.from.1).signum()))
    }

    /// What the keys ask of a grid with the keyboard on `cell`: Tab leaves its Tab stop as one, an
    /// arrow goes to a neighbour (unless the cell is a slider that the arrow turns).
    fn grid_keys(&mut self, ctx: &egui::Context, cell: Cell, tab: Option<bool>) {
        if let (Some(back), Some(stop)) = (tab, cell.stop) {
            // egui's own Tab would go to the next cell of the stop.
            ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
            self.leave = Some((stop, back));
            return;
        }
        let arrow = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                Event::Key { key, pressed: true, modifiers, .. } if !modifiers.alt && !modifiers.shift => {
                    let by = if modifiers.command { cell.stride } else { 1 };
                    match key {
                        Key::ArrowLeft => Some((-by, 0)),
                        Key::ArrowRight => Some((by, 0)),
                        Key::ArrowUp if !cell.slider => Some((0, -1)),
                        Key::ArrowDown if !cell.slider => Some((0, 1)),
                        // (The ends of the row: the nearest cell to far away.)
                        Key::Home if !cell.slider => Some((-FAR, 0)),
                        Key::End if !cell.slider => Some((FAR, 0)),
                        _ => None,
                    }
                }
                _ => None,
            })
        });
        if let Some((across, down)) = arrow {
            // egui's own arrows go to whatever is nearest on screen.
            ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
            self.go =
                Some(Go { grid: cell.grid, from: (cell.col, cell.row), to: (cell.col.saturating_add(across), cell.row.saturating_add(down)), best: None });
        }
    }

    /// An entry of the menu bar or of an open menu was laid out as `resp`, lettered `label`.
    pub fn entry(&mut self, resp: &Response, label: &str, kind: Menu) {
        self.entry_at(resp, label, kind, resp.rect.min);
    }

    /// [`Self::entry`] for an entry read at `at` rather than where it is drawn (see [`Entry::at`]).
    pub fn entry_at(&mut self, resp: &Response, label: &str, kind: Menu, at: egui::Pos2) {
        let letter = label.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_ascii_uppercase());
        self.entries.push(Entry { id: resp.id, layer: resp.layer_id, at, kind, letter, enabled: resp.enabled(), open: false });
    }

    /// The submenu the entry `id` opens is `open`: assistive technology that expands the entry
    /// next frame opens it.
    pub fn opens(&mut self, id: Id, open: bool) {
        if let Some(entry) = self.entries.iter_mut().rev().find(|entry| entry.id == id) {
            entry.open = open;
        }
    }

    /// Opens the menu of the bar's title `title` with the keyboard on its first entry, closing
    /// whichever menu is open.
    fn open_bar(&mut self, ctx: &egui::Context, title: Entry) {
        if let Some(resp) = ctx.read_response(title.id) {
            Popup::open_id(ctx, Popup::default_response_id(&resp));
        }
        ctx.memory_mut(|m| m.request_focus(title.id));
        self.enter_menu = 3;
        ctx.request_repaint();
    }

    /// What the keys ask of the menus with the keyboard on the entry `on` (see the module's list).
    fn menu_keys(&mut self, ctx: &egui::Context, on: Entry) {
        let key = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                Event::Key { key, pressed: true, modifiers, .. } if !modifiers.any() => Some(*key),
                _ => None,
            })
        });
        let Some(key) = key else { return };
        let all = self.entries_last.clone();
        let bars: Vec<Entry> = all.iter().copied().filter(|entry| entry.kind == Menu::Bar).collect();
        // The entries of the menu the keyboard is in, the entry that opened it if it is a submenu,
        // and the menu of the bar that is open.
        let mut level: Vec<Entry> = if on.kind == Menu::Bar {
            bars.clone()
        } else {
            all.iter().copied().filter(|entry| entry.layer == on.layer && entry.kind != Menu::Bar && entry.enabled).collect()
        };
        level.sort_by(|a, b| (a.at.y, a.at.x).partial_cmp(&(b.at.y, b.at.x)).unwrap_or(std::cmp::Ordering::Equal));
        let parent = all.iter().copied().find(|entry| entry.kind == Menu::Sub && SubMenu::id_from_widget_id(entry.id) == on.layer.id);
        let open = bars.iter().position(|bar| ctx.read_response(bar.id).is_some_and(|resp| Popup::is_id_open(ctx, Popup::default_response_id(&resp))));
        let step = |of: &[Entry], from: Option<usize>, by: isize| {
            let count = of.len() as isize;
            from.filter(|_| count > 0).and_then(|from| of.get((from as isize + by).rem_euclid(count) as usize)).copied()
        };
        let at = level.iter().position(|entry| entry.id == on.id);
        let focus = |entry: Option<Entry>| {
            if let Some(entry) = entry {
                ctx.memory_mut(|m| m.request_focus(entry.id));
            }
        };
        // Pressed as assistive technology presses: a submenu's own entry opens and closes it.
        let press = |entry: Entry| {
            let request =
                accesskit::ActionRequest { action: Action::Click, target_node: entry.id.accesskit_id(), target_tree: accesskit::TreeId::ROOT, data: None };
            ctx.input_mut(|i| i.events.push(Event::AccessKitActionRequest(request)));
        };
        let mut used = true;
        match (on.kind, key) {
            (Menu::Bar, Key::ArrowLeft | Key::ArrowRight) => {
                let to = step(&bars, at, if key == Key::ArrowLeft { -1 } else { 1 });
                match (open, to) {
                    (Some(_), Some(to)) => self.open_bar(ctx, to),
                    _ => focus(to),
                }
            }
            (Menu::Bar, Key::ArrowDown | Key::ArrowUp) => self.open_bar(ctx, on),
            (Menu::Bar, _) => used = false,
            (Menu::Row, Key::ArrowDown | Key::ArrowUp | Key::Home | Key::End) => used = false,
            (_, Key::ArrowDown) => focus(step(&level, at, 1)),
            (_, Key::ArrowUp) => focus(step(&level, at, -1)),
            (_, Key::Home) => focus(level.first().copied()),
            (_, Key::End) => focus(level.last().copied()),
            (Menu::Sub, Key::ArrowRight | Key::Enter | Key::Space) => {
                let inside = SubMenu::id_from_widget_id(on.id);
                match all.iter().copied().filter(|entry| entry.layer.id == inside && entry.enabled).min_by(|a, b| a.at.y.total_cmp(&b.at.y)) {
                    // Open already (the pointer is on it): the keyboard goes in.
                    Some(first) if key == Key::ArrowRight => focus(Some(first)),
                    _ => {
                        // (Enter and Space press it themselves.)
                        if key == Key::ArrowRight {
                            press(on);
                        }
                        self.enter_menu = 3;
                        used = key == Key::ArrowRight;
                    }
                }
            }
            // (An arrow with nowhere to go stays in the menu: it is not egui's to go wandering with.)
            (_, Key::ArrowRight) => step(&bars, open, 1).into_iter().for_each(|next| self.open_bar(ctx, next)),
            // The submenu closes, and the keyboard is back on its entry. (Not by pressing the entry:
            // egui takes a press of the entry the keyboard is on for going into the submenu.)
            (_, Key::ArrowLeft | Key::Escape) if parent.is_some() => {
                focus(parent);
                if let Some(parent) = parent {
                    egui::containers::menu::MenuState::from_id(ctx, parent.layer.id, |state| state.open_item = None);
                }
            }
            (_, Key::ArrowLeft) => step(&bars, open, -1).into_iter().for_each(|before| self.open_bar(ctx, before)),
            // A letter goes to the next entry that begins with it, and is no shortcut and no note
            // while the keyboard is in a menu.
            (_, key) => match key.name().chars().next().filter(|_| key.name().len() == 1) {
                Some(letter) => focus((1..=level.len() as isize).filter_map(|by| step(&level, at, by)).find(|entry| entry.letter == Some(letter))),
                None => used = false,
            },
        }
        if used {
            ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
            ctx.request_repaint();
        }
    }

    /// F10, and Alt with a letter. With no letter: puts the keyboard on the first title of the
    /// menu bar, or takes it off the menus when it is on them. With one: opens the menu whose title
    /// begins with it. Whether there was something to do.
    fn menu_bar(&mut self, ctx: &egui::Context, letter: Option<char>) -> bool {
        let bar =
            |wanted: Option<char>| self.entries_last.iter().copied().find(|entry| entry.kind == Menu::Bar && wanted.is_none_or(|_| entry.letter == wanted));
        let on = self.at.filter(|at| self.entries_last.iter().any(|entry| entry.id == *at));
        match (letter, on) {
            (Some(_), _) => match bar(letter) {
                Some(bar) => self.open_bar(ctx, bar),
                None => return false,
            },
            (None, Some(on)) => {
                Popup::close_all(ctx);
                ctx.memory_mut(|m| m.surrender_focus(on));
            }
            (None, None) => match bar(None) {
                Some(first) => ctx.memory_mut(|m| m.request_focus(first.id)),
                None => return false,
            },
        }
        true
    }

    /// The grid of an editor is laid out as `resp`: while it has the keyboard, the keys of its
    /// cursor ([`ARROWS`]) are its own, held modifiers and all, and so are the shortcuts of
    /// the commands of `scope` ([`bindings`]; none for ""). They are handed over here.
    pub fn canvas(&mut self, ui: &Ui, resp: &Response, scope: &'static str) -> Vec<(Modifiers, Key)> {
        if self.at != Some(resp.id) {
            return Vec::new();
        }
        self.canvas_next = Some((resp.id, scope));
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
        std::mem::take(&mut self.keys)
    }

    /// [`Self::canvas`] for a grid whose keys are commands that can be rebound: it takes the
    /// arrows (whatever is held with them) and the combinations in `takes` exactly, and leaves
    /// every other key to the shortcuts.
    pub fn canvas_with(&mut self, ui: &Ui, resp: &Response, takes: Vec<egui::KeyboardShortcut>) -> Vec<(Modifiers, Key)> {
        if self.at == Some(resp.id) {
            self.canvas_takes_next = Some(takes);
        }
        self.canvas(ui, resp, "")
    }

    /// Whether a canvas has the keyboard: Space is not its own, and plays.
    pub fn on_canvas(&self) -> bool {
        self.canvas.is_some()
    }

    /// What is asked of the slider behind `resp` this frame. While it has the keyboard the arrows
    /// are its own: they do not move the focus.
    pub fn nudge(&self, ui: &Ui, resp: &Response) -> Option<Nudge> {
        if self.at == Some(resp.id) {
            let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
        }
        self.nudge.filter(|(node, _)| *node == resp.id.accesskit_id()).map(|(_, nudge)| nudge)
    }

    /// Puts the focus on the first control of the next panel (the previous one, going `back`).
    fn cycle(&mut self, ctx: &egui::Context, back: bool) {
        let count = self.panels_last.max(1);
        // Panels count from one. From nowhere, the first press lands on the first (or the last).
        let from = self.panel_at.unwrap_or(if back { 1 } else { count });
        self.enter = Some(if back { (from + count - 2) % count + 1 } else { from % count + 1 });
        ctx.request_repaint();
    }

    /// End of a frame: the ring, and the windows and menus that opened or closed in it.
    pub fn end(&mut self, ctx: &egui::Context) {
        let now = ctx.memory(|m| m.focused());
        if egui::Popup::is_any_open(ctx) {
            // A click with the mouse took the keyboard off whatever had it: a menu that opens
            // with the keyboard still on a control was opened from there, by a key.
            if self.scope(popup(), now) && now.is_some() {
                self.enter_menu = 3;
                ctx.request_repaint();
            }
        }
        // A menu that has just opened from the keyboard: the keyboard goes to its first entry.
        if self.enter_menu > 0 {
            self.enter_menu -= 1;
            // (The frame a menu opens in only measures it: its entries cannot be pressed until the next.)
            let new =
                |entry: &&Entry| entry.kind != Menu::Bar && entry.enabled && !self.entries_last.iter().any(|last| last.layer == entry.layer && last.enabled);
            if let Some(first) = self.entries.iter().filter(new).min_by(|a, b| a.at.y.total_cmp(&b.at.y)) {
                ctx.memory_mut(|m| m.request_focus(first.id));
                self.enter_menu = 0;
            }
            ctx.request_repaint();
        }
        if let Some(last) = self.pending.take() {
            self.stop_seen(ctx, last, None);
        }
        // A stop that was the last thing (or, going back, the first) is left for the other end.
        if let (Some((_, back)), Some((first, last))) = (self.leave.take(), self.round.take()) {
            ctx.memory_mut(|m| m.request_focus(if back { last } else { first }));
        }
        if let Some((_, to)) = self.go.take().and_then(|go| go.best) {
            ctx.memory_mut(|m| m.request_focus(to));
            ctx.request_repaint();
        }
        self.enter_stop = None;
        // Of the ones that closed, the outermost opened first.
        let mut closed = None;
        self.scopes.retain(|scope| {
            if !scope.seen {
                closed = closed.or(Some(scope.opener));
            }
            scope.seen
        });
        if let Some(opener) = closed.flatten() {
            self.restore = Some((opener, 3));
            ctx.request_repaint();
        }
        // The ring is drawn, and a slider takes the arrows, from the frame after the focus came.
        if now != self.at {
            ctx.request_repaint();
        }
        // A request for a panel that was not there is not kept for one that opens later.
        self.enter = None;
        // egui's own widgets (the entries of a menu) are ringed as the painted controls are, and
        // only while the keyboard is on them: a press of the mouse draws none.
        let own = || now.filter(|_| !ctx.text_edit_focused()).and_then(|id| ctx.read_response(id)).map(|resp| (resp.layer_id, Rect::EVERYTHING, resp.rect));
        let ring = self.ring.take().or_else(own);
        self.ringed = now.filter(|_| ring.is_some());
        if let Some((layer, clip, rect)) = ring {
            let p = ctx.layer_painter(layer).with_clip_rect(clip.expand(4.0));
            let ring = rect.expand(2.0);
            // A dark seam under the ring keeps it in sight on a control of its own colour.
            p.rect_stroke(ring, 4.0, egui::Stroke::new(4.0, egui::Color32::from_black_alpha(150)), egui::StrokeKind::Middle);
            p.rect_stroke(ring, 4.0, egui::Stroke::new(2.0, t::FOCUS()), egui::StrokeKind::Middle);
        }
    }
}

/// The keys of the focus that are no control's own. Runs after the shortcuts, so F6 alone is the
/// focus's only when no command has it.
pub fn keys(app: &mut LoopcraftApp, ctx: &egui::Context) {
    let pressed = |modifiers: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(modifiers, key));
    // Alt with the first letter of a menu's title opens it.
    let lettered = ctx.input(|i| {
        i.events.iter().find_map(|event| match event {
            Event::Key { key, pressed: true, modifiers, .. } if modifiers.alt && !modifiers.command && !modifiers.shift => Some(*key),
            _ => None,
        })
    });
    if let Some(key) = lettered.filter(|key| key.name().len() == 1)
        && app.focus.menu_bar(ctx, key.name().chars().next())
    {
        pressed(Modifiers::ALT, key);
    }
    if !ctx.input(|i| i.key_pressed(Key::F6) || i.key_pressed(Key::F10)) {
        return;
    }
    // Shift first: a pattern without it matches a press with it.
    if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::F6) || pressed(Modifiers::SHIFT, Key::F6) {
        app.focus.cycle(ctx, true);
    } else if pressed(Modifiers::COMMAND, Key::F6) || pressed(Modifiers::NONE, Key::F6) {
        app.focus.cycle(ctx, false);
    }
    // The menu a right click would open, on the focused control.
    if let Some(at) = app.focus.at.and_then(|at| ctx.read_response(at)).filter(|_| pressed(Modifiers::SHIFT, Key::F10)) {
        let pos = at.rect.center();
        let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
        app.synthetic.extend([Event::PointerMoved(pos), button(true), button(false)]);
        ctx.request_repaint();
    } else if !ctx.input(|i| i.modifiers.any()) && pressed(Modifiers::NONE, Key::F10) && app.focus.menu_bar(ctx, None) {
        ctx.request_repaint();
    }
}

/// Whether a shortcut runs while a control has the keyboard (see the module's rule): any but the
/// bare keys a focused control answers to itself, which press it, move from it and adjust it.
/// Letters are never among those, so the typing keyboard plays on.
pub fn passes(shortcut: &egui::KeyboardShortcut) -> bool {
    use egui::Key as K;
    let own = matches!(
        shortcut.logical_key,
        K::Space | K::Enter | K::Tab | K::Escape | K::ArrowUp | K::ArrowDown | K::ArrowLeft | K::ArrowRight | K::Home | K::End | K::Delete
    );
    shortcut.modifiers.command || shortcut.modifiers.alt || !own
}

/// The name a hint leads with, and the shortcut it ends on: `Play (Space)` is Play and Space,
/// `Tempo: drag up or down` is Tempo.
fn name_of(hint: &str) -> (&str, Option<&str>) {
    let end = hint.find([':', '.', ',', ';', '(']).unwrap_or(hint.len());
    let (name, rest) = hint.split_at(end);
    (name.trim(), rest.strip_prefix('(').and_then(|keys| keys.strip_suffix(')')).filter(|keys| !keys.contains(' ')))
}

/// What assistive technology is told of a painted control from what `hit` is given: a button (a
/// handle, when it can only be dragged) named by its hint, or by its automation id when it has none.
pub fn describe(node: &mut accesskit::Node, id: &str, hint: &str, sense: egui::Sense) {
    let (name, keys) = name_of(hint);
    node.set_role(match (sense.senses_click(), sense.senses_drag()) {
        (true, _) => Role::Button,
        (false, true) => Role::Splitter,
        (false, false) => Role::Label,
    });
    if name.is_empty() {
        node.set_label(id.replace('.', " "));
    } else {
        node.set_label(name);
    }
    if hint.len() > name.len() {
        node.set_description(hint);
    }
    if let Some(keys) = keys {
        node.set_keyboard_shortcut(keys);
    }
}

/// A slider that stands at `at` of its travel (0 to 1), told in hundredths; `reading` is its value
/// in its own units (`-6.0 dB`), when the caller has it.
pub fn slider(node: &mut accesskit::Node, at: f32, reading: Option<String>) {
    node.set_role(Role::Slider);
    node.set_min_numeric_value(0.0);
    node.set_max_numeric_value(100.0);
    node.set_numeric_value_step(f64::from(100.0 * STEP / TRAVEL));
    node.set_numeric_value(f64::from(100.0 * at.clamp(0.0, 1.0)));
    for action in [Action::Increment, Action::Decrement, Action::SetValue] {
        node.add_action(action);
    }
    if let Some(reading) = reading {
        node.set_value(reading);
    }
}

/// Something drawn on a canvas that is no control of its own (a note, a clip), told as an item of
/// a list under `id`: assistive technology can read what and where it is, not press it. `told`
/// gives its name and whether it is selected, and runs only while a screen reader is listening.
pub fn item(app: &LoopcraftApp, ui: &Ui, id: Id, rect: Rect, told: impl FnOnce() -> (String, bool)) {
    crate::widgets::access(app, ui, id, |node| {
        let (name, selected) = told();
        node.set_role(Role::ListItem);
        node.set_bounds(bounds(rect));
        node.set_label(name);
        node.set_selected(selected);
    });
}

/// A rect as assistive technology is told of one.
pub fn bounds(rect: Rect) -> accesskit::Rect {
    accesskit::Rect { x0: rect.min.x.into(), y0: rect.min.y.into(), x1: rect.max.x.into(), y1: rect.max.y.into() }
}

/// Where `tick` is in the words a musician counts in: `bar 2 beat 3`, and `bar 2 beat 3 step 2`
/// off the beat. `beat` and `bar` are their lengths in ticks.
pub fn beat_place(tick: u32, beat: u32, bar: u32) -> String {
    let (bar, beat) = (bar.max(1), beat.max(1));
    let (within, step) = (tick % bar, loopcraft_project::STEP);
    let said = format!("bar {} beat {}", tick / bar + 1, within / beat + 1);
    match within % beat {
        0 => said,
        rest if rest % step == 0 => format!("{said} step {}", rest / step + 1),
        rest => format!("{said} and {rest} ticks"),
    }
}

/// Where `tick` is and how long `len` ticks are, in the words of the grid: `bar 2 step 5, 2 steps`.
pub fn place(tick: u32, len: u32, bar: u32) -> String {
    let (bar, step) = (bar.max(1), loopcraft_project::STEP);
    format!("bar {} step {}, {}", tick / bar + 1, tick % bar / step + 1, length(len, bar))
}

/// How long `len` ticks are, in the words of the grid: `2 bars`, `3 steps`, `5 ticks`.
pub fn length(len: u32, bar: u32) -> String {
    let (bar, step) = (bar.max(1), loopcraft_project::STEP);
    let (count, unit) = match len {
        len if len % bar == 0 => (len / bar, "bar"),
        len if len % step == 0 => (len / step, "step"),
        len => (len, "tick"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use egui::accesskit::{ActionRequest, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use loopcraft_engine::{Session, prefs};
    use loopcraft_project::STEP as TICKS;
    use serde_json::json;

    use super::*;
    use crate::rig::Rig;

    fn rig() -> Rig {
        Rig::with(Session::default(), 1.0 / 60.0)
    }

    /// Presses and lets go of a key, and runs the frames what it starts takes.
    fn press(rig: &mut Rig, modifiers: Modifiers, key: Key) {
        rig.h.key_press_modifiers(modifiers, key);
        rig.frames(8);
    }

    /// The control a screen reader finds by its role and name; `Kick, channel 1 › Step 5` is the
    /// control named `Step 5` in the group named `Kick, channel 1`.
    fn find<'a>(rig: &'a Rig, role: Role, label: &'a str) -> egui_kittest::Node<'a> {
        match label.split_once(" › ") {
            Some((group, label)) => rig.h.get_by_role_and_label(Role::Group, group).get_by_role_and_label(role, label),
            None => rig.h.get_by_role_and_label(role, label),
        }
    }

    /// Puts the keyboard on a control the way a screen reader does.
    fn focus(rig: &mut Rig, role: Role, label: &str) {
        find(rig, role, label).focus();
        rig.frames(3);
    }

    /// The name of the control that has the keyboard, as a screen reader says it: after the name
    /// of the group it is in, if it is in one (`Kick, channel 1 › Step 5`).
    fn focused(rig: &Rig) -> String {
        let Some(node) = rig.h.query_by(|node| node.is_focused() && node.role() != Role::Window) else { return String::new() };
        let node = node.accesskit_node();
        let label = node.label().unwrap_or_default();
        let mut up = node.parent();
        while let Some(parent) = up {
            if parent.role() == Role::Group {
                return format!("{} › {label}", parent.label().unwrap_or_default());
            }
            up = parent.parent();
        }
        label
    }

    fn toggled(rig: &Rig, role: Role, label: &str) -> Option<Toggled> {
        find(rig, role, label).accesskit_node().toggled()
    }

    fn click(rig: &mut Rig, role: Role, label: &str) {
        find(rig, role, label).click_accesskit();
        rig.frames(4);
    }

    #[test]
    fn a_screen_reader_finds_the_controls_by_role_and_name_and_presses_them() {
        let mut rig = rig();
        // The transport: buttons named by their hints, a shortcut told as one; pressing Play by the default action plays.
        for name in ["Stop", "Record", "Pattern / song mode"] {
            rig.h.get_by_role_and_label(Role::Button, name);
        }
        assert_eq!(rig.h.get_by_role_and_label(Role::Button, "Stop sound").accesskit_node().data().keyboard_shortcut(), Some("Ctrl+H"));
        assert_eq!(toggled(&rig, Role::Button, "Play"), None);
        click(&mut rig, Role::Button, "Play");
        assert!(rig.app().transport.playing && toggled(&rig, Role::Button, "Play") == Some(Toggled::True));
        click(&mut rig, Role::Button, "Stop");
        assert!(!rig.app().transport.playing);

        // A step of the rack is in its row's group, and says whether it is on.
        let step = "Kick, channel 1 › Step 5";
        assert_eq!(toggled(&rig, Role::Button, step), Some(Toggled::False));
        click(&mut rig, Role::Button, step);
        assert_eq!(toggled(&rig, Role::Button, step), Some(Toggled::True));
        let project = rig.app().session.project.clone();
        assert_eq!(project.patterns[0].notes[&project.channels[0].id][0].start, 4 * TICKS);
        // A light is a switch; its hit area is no smaller than the least there is room for.
        assert_eq!(toggled(&rig, Role::Switch, "Kick, channel 1 › Audible"), Some(Toggled::True));
        assert!(rig.rect("rack.0.mute").size().min_elem() >= crate::widgets::MIN_HIT);

        // A mixer fader is a slider that reads in decibels, and takes a step when asked to.
        let fader = find(&rig, Role::Slider, "Insert 1 › Volume");
        assert_eq!(
            (fader.value().as_deref(), fader.accesskit_node().numeric_value(), fader.accesskit_node().max_numeric_value()),
            (Some("+0.0 dB"), Some(80.0), Some(100.0))
        );
        let (target_node, target_tree) = fader.accesskit_node().locate();
        rig.h.event(Event::AccessKitActionRequest(ActionRequest { action: Action::Increment, target_node, target_tree, data: None }));
        rig.frames(3);
        assert_eq!(find(&rig, Role::Slider, "Insert 1 › Volume").value().as_deref(), Some("+0.2 dB"));

        // The channel's button opens its instrument, whose knobs are sliders named by their parameter, with its value.
        click(&mut rig, Role::Button, "Kick, channel 1 › Open instrument");
        let knob = loopcraft_project::PluginKind::DrumSynth.params().iter().find(|param| param.choices.is_empty()).unwrap();
        let knobs: Vec<_> = rig.h.query_all_by_role_and_label(Role::Slider, knob.name).collect();
        let told = knobs.first().unwrap_or_else(|| panic!("no slider called {}", knob.name));
        assert!(told.value().is_some_and(|value| value.parse::<f32>().is_ok()) && (0.0..=100.0).contains(&told.accesskit_node().numeric_value().unwrap()));

        // A menu entry is a menu item, and choosing it runs its command.
        rig.h.get_by_role_and_label(Role::Button, "Options").click_accesskit();
        rig.frames(4);
        rig.h.get_by(|node| node.role() == Role::MenuItem && node.label().is_some_and(|label| label.starts_with("General settings"))).click_accesskit();
        rig.frames(4);
        assert_eq!(rig.app().session.view.settings, Some(prefs::Tab::General));

        // The settings: a tab that says it is the one shown, switches that say how they stand, a button to close.
        assert!(rig.h.get_by_role_and_label(Role::Button, "General").accesskit_node().toggled() == Some(Toggled::True));
        // A drop-down is told by its name, with the choice it shows as its value.
        assert_eq!(rig.h.get_by_role_and_label(Role::ComboBox, "Interface scale").value().as_deref(), Some("Follow system (100%)"));
        assert_eq!(toggled(&rig, Role::Switch, "High contrast"), Some(Toggled::False));
        click(&mut rig, Role::Switch, "High contrast");
        assert!(toggled(&rig, Role::Switch, "High contrast") == Some(Toggled::True) && t::high_contrast() && t::TEXT() == egui::Color32::WHITE);
        click(&mut rig, Role::Switch, "Reduce motion");
        assert!(!t::eases() && rig.h.ctx.global_style().animation_time == 0.0);
        rig.run("options.set", json!({"high_contrast": false, "reduce_motion": false}));
        assert!(!t::high_contrast() && t::eases());
        // Set, it no longer follows the system; told so, it does again.
        assert_eq!(toggled(&rig, Role::Switch, "Follow system for high contrast"), Some(Toggled::False));
        click(&mut rig, Role::Switch, "Follow system for high contrast");
        assert!(toggled(&rig, Role::Switch, "Follow system for high contrast") == Some(Toggled::True) && prefs::stored().high_contrast.is_none());
        click(&mut rig, Role::Switch, "Follow system for high contrast");
        assert_eq!(prefs::stored().high_contrast, Some(false), "taken over as it stood");
        click(&mut rig, Role::Button, "Close");
        assert_eq!(rig.app().session.view.settings, None);

        // A question's buttons are named by their words alone, and answer when pressed.
        rig.h.state_mut().invoke("file.new");
        rig.frames(3);
        for answer in ["Save", "Don't save"] {
            rig.h.get_by_role_and_label(Role::Button, answer);
        }
        click(&mut rig, Role::Button, "Cancel");
        assert!(rig.app().confirm.is_none() && rig.app().session.dirty);

        // The editors are drawings: each says what is on it, and tells of what is in sight as items of a list.
        rig.run("view.pianoRoll", json!({"open": true}));
        rig.h.get_by_label("Piano roll, 1 notes of Kick in Pattern 1, 0 selected");
        rig.h.get_by_role_and_label(Role::ListItem, "C5, bar 1 step 5, 1 step");
        // The kinds of note drawn are keys that say whether they are on; a portamento note says it is one.
        assert_eq!(toggled(&rig, Role::Button, "Portamento"), Some(Toggled::False));
        click(&mut rig, Role::Button, "Portamento");
        assert!(rig.app().session.view.piano.porta && toggled(&rig, Role::Button, "Portamento") == Some(Toggled::True));
        rig.run("note.porta", json!({"indexes": [0]}));
        rig.h.get_by_role_and_label(Role::ListItem, "C5, bar 1 step 5, 1 step, portamento");
        // The keys that open a menu are no switches.
        for menu in ["View", "Note tools"] {
            let told: Vec<_> = rig.h.query_all_by_role_and_label(Role::Button, menu).map(|node| node.accesskit_node().toggled()).collect();
            assert!(!told.is_empty() && told.iter().all(Option::is_none), "{menu}: {told:?}");
        }
        rig.run("playlist.addClip", json!({"track": 1, "start": 0}));
        rig.h.state_mut().dock.top_tab = crate::Panel::Playlist;
        rig.frames(3);
        rig.h.get_by_label_contains("Playlist, 1 clips on");
        rig.h.get_by_role_and_label(Role::ListItem, "Pattern 1, track 2, bar 1 step 1, 1 bar");
    }

    #[test]
    fn the_keyboard_walks_the_controls_turns_sliders_and_opens_menus_and_is_never_trapped() {
        let mut rig = rig();
        let none = Modifiers::NONE;
        // Tab from nowhere lands on the first thing read: the key of the project panel that opens the toolbar.
        press(&mut rig, none, Key::Tab);
        assert_eq!(focused(&rig), "Project settings");

        // Space presses the focused control once: the shortcut that is a bare Space does not run as well.
        focus(&mut rig, Role::Button, "Play");
        press(&mut rig, none, Key::Space);
        assert!(rig.app().transport.playing);
        press(&mut rig, none, Key::Tab);
        assert_eq!(focused(&rig), "Stop");
        press(&mut rig, none, Key::Enter);
        assert!(!rig.app().transport.playing);
        // The typing keyboard plays on while a control has the keys (a letter is never a control's).
        rig.h.key_down(Key::Z);
        rig.frames(3);
        assert!(!rig.app().held.is_empty());
        rig.h.key_up(Key::Z);
        press(&mut rig, none, Key::Escape);
        assert_eq!(focused(&rig), "");
        rig.h.key_down(Key::Z);
        rig.frames(3);
        assert_eq!(rig.app().held.len(), 1);
        rig.h.key_up(Key::Z);
        rig.frames(3);
        // Tab goes back to where the keyboard was; a function key is a shortcut all along.
        press(&mut rig, none, Key::Tab);
        assert_eq!(focused(&rig), "Stop");
        press(&mut rig, none, Key::F6);
        assert!(!rig.app().session.view.channel_rack);
        press(&mut rig, none, Key::F6);
        assert!(rig.app().session.view.channel_rack && focused(&rig) == "Stop");

        // On a slider the arrows turn it and stay on it: a hundredth of the travel, a tenth of that with Shift.
        let fader = |rig: &Rig| crate::mixer::gain_to_fader(rig.app().session.project.mixer[0].volume);
        focus(&mut rig, Role::Slider, "Master volume");
        press(&mut rig, none, Key::ArrowUp);
        assert!((fader(&rig) - 0.81).abs() < 1e-4 && focused(&rig) == "Master volume", "{}", fader(&rig));
        press(&mut rig, Modifiers::SHIFT, Key::ArrowDown);
        assert!((fader(&rig) - 0.809).abs() < 1e-4, "{}", fader(&rig));
        press(&mut rig, none, Key::Home);
        assert_eq!(fader(&rig), 0.0);
        press(&mut rig, none, Key::Delete);
        assert!((fader(&rig) - 0.8).abs() < 1e-4);
        let volume = |rig: &Rig| rig.app().session.project.channels[0].volume;
        focus(&mut rig, Role::Slider, "Kick, channel 1 › Volume");
        press(&mut rig, none, Key::End);
        assert_eq!(volume(&rig), 1.0);
        press(&mut rig, Modifiers::COMMAND, Key::ArrowDown);
        assert!((volume(&rig) - 0.9).abs() < 1e-4 && focused(&rig) == "Kick, channel 1 › Volume");

        // Elsewhere the arrows go to the neighbour: along a row of steps, and down to the next row.
        focus(&mut rig, Role::Button, "Kick, channel 1 › Step 1");
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(focused(&rig), "Kick, channel 1 › Step 2");
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(focused(&rig), "Clap, channel 2 › Step 2");
        press(&mut rig, none, Key::Enter);
        let project = rig.app().session.project.clone();
        assert_eq!(project.patterns[0].notes[&project.channels[1].id][0].start, TICKS);

        // Ctrl+F6 goes round the panels and comes back: toolbar, browser, rack, mixer, playlist.
        let panels = rig.app().focus.panels_last;
        let from = rig.app().focus.panel_at.unwrap();
        let round: Vec<usize> = (0..panels)
            .map(|_| {
                press(&mut rig, Modifiers::COMMAND, Key::F6);
                rig.app().focus.panel_at.unwrap()
            })
            .collect();
        assert!(panels >= 4 && round == (0..panels).map(|n| (from + n) % panels + 1).collect::<Vec<_>>(), "{round:?} of {panels} from {from}");
        press(&mut rig, Modifiers::COMMAND | Modifiers::SHIFT, Key::F6);
        assert_eq!(rig.app().focus.panel_at, Some((from + panels - 2) % panels + 1));

        // Shift+F10 opens the focused control's menu with the keyboard on its first entry; Escape closes it and goes back.
        focus(&mut rig, Role::Button, "Kick, channel 1 › Open instrument");
        press(&mut rig, Modifiers::SHIFT, Key::F10);
        assert!(
            rig.has("rack.0.menu.rename")
                && rig.h.get_by(|node| node.is_focused() && node.role() == Role::MenuItem).accesskit_node().label().as_deref() == Some("Rename…")
        );
        press(&mut rig, none, Key::Escape);
        assert!(!rig.has("rack.0.menu.rename") && focused(&rig) == "Kick, channel 1 › Open instrument");

        // Enter opens the instrument and the keyboard goes into its window; Escape closes it and goes back.
        press(&mut rig, none, Key::Enter);
        assert!(rig.app().plugin_windows.len() == 1 && !focused(&rig).is_empty() && focused(&rig) != "Kick, channel 1 › Open instrument", "{}", focused(&rig));
        press(&mut rig, none, Key::Escape);
        assert!(rig.app().plugin_windows.is_empty() && focused(&rig) == "Kick, channel 1 › Open instrument", "{}", focused(&rig));
        // On a control of a docked panel Escape only lets go: the window in front closes at the next.
        press(&mut rig, none, Key::Enter);
        focus(&mut rig, Role::Button, "Stop");
        press(&mut rig, none, Key::Escape);
        assert!(rig.app().plugin_windows.len() == 1 && focused(&rig).is_empty());
        press(&mut rig, none, Key::Escape);
        assert!(rig.app().plugin_windows.is_empty());
    }

    /// Where the keyboard is, as the automation id of the control it is on.
    fn at(rig: &Rig) -> String {
        let Some(rect) = rig.h.ctx.memory(|m| m.focused()).and_then(|id| rig.h.ctx.read_response(id)).map(|resp| resp.rect) else { return String::new() };
        rig.app().last_widgets.iter().rev().find(|(_, of)| *of == rect).map(|(id, _)| id.clone()).unwrap_or_default()
    }

    #[test]
    fn the_keyboard_brings_an_installed_instrument_out_of_sight_into_it() {
        crate::pickers::tests::installed();
        let mut rig = rig();
        let none = Modifiers::NONE;
        press(&mut rig, none, Key::F10);
        while at(&rig) != "menu.add" {
            press(&mut rig, none, Key::ArrowRight);
        }
        press(&mut rig, none, Key::ArrowDown);
        // End goes to the last installed instrument, far down a list that scrolls: it is brought
        // into sight, and Enter adds it.
        press(&mut rig, none, Key::End);
        assert_eq!(at(&rig), "menu.add.installed.59");
        let app = rig.app();
        let shown = app.last_widgets.iter().rposition(|(id, _)| id == "menu.add.installed.59").is_some_and(|n| !app.last_clipped.contains(&n));
        assert!(shown, "the entry the keyboard is on is in sight");
        // Scrolled, the list keeps its place: Home is the menu's first entry, Up from the first
        // installed instrument the last built-in one, Down from the last built-in one back to it.
        press(&mut rig, none, Key::Home);
        let first = at(&rig);
        assert!(!first.starts_with("menu.add.installed"), "{first}");
        press(&mut rig, none, Key::End);
        for _ in 0..59 {
            press(&mut rig, none, Key::ArrowUp);
        }
        assert_eq!(at(&rig), "menu.add.installed.0");
        press(&mut rig, none, Key::ArrowUp);
        let built_in = at(&rig);
        assert!(!built_in.starts_with("menu.add.installed") && built_in != first, "{built_in}");
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), "menu.add.installed.0");
        press(&mut rig, none, Key::End);
        let channels = rig.app().session.project.channels.len();
        press(&mut rig, none, Key::Enter);
        let project = &rig.app().session.project;
        assert_eq!((project.channels.len(), project.channels.last().map(|c| c.plugin.name())), (channels + 1, Some("Pad 59")));
    }

    /// A 1024 × 600 window at 200 %: the built-in instruments alone are taller than the window,
    /// and both Add menus still reach the last installed instrument, by pointer and by keys.
    #[test]
    fn a_window_too_short_for_the_add_menus_still_reaches_every_instrument() {
        use serde_json::json;
        crate::pickers::tests::installed();
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(512.0, 300.0), 2.0, |app| app);
        let none = Modifiers::NONE;
        let shown = |rig: &Rig, id: &str| {
            let app = rig.app();
            app.last_widgets.iter().rposition(|(w, _)| w == id).is_some_and(|n| !app.last_clipped.contains(&n)) && rig.rect(id).bottom() <= 300.0
        };
        // By the pointer on the scroll bar, in each menu: a click on its track below the thumb
        // moves the list and leaves the menu open, and a click on an instrument it brought into
        // sight adds that one.
        for (menu, prefix) in [("rack.add", "rack.add.menu."), ("menu.add", "menu.add.")] {
            rig.click(menu);
            let in_sight = |rig: &Rig| -> Vec<(String, egui::Rect)> {
                let app = rig.app();
                let rows = app.last_widgets.iter().enumerate().filter(|(n, (w, _))| w.starts_with(prefix) && !app.last_clipped.contains(n));
                rows.map(|(_, (w, r))| (w.clone(), *r)).filter(|(_, r)| r.bottom() <= 300.0).collect()
            };
            let before = in_sight(&rig);
            let last = before.iter().map(|(_, r)| *r).max_by(|a, b| a.bottom().total_cmp(&b.bottom())).unwrap();
            let track = egui::pos2(last.right() - 3.0, last.bottom() - 4.0);
            rig.send("ui.move", json!({"x": track.x, "y": track.y}));
            rig.click_at(track, json!({}));
            rig.frames(20);
            let after = in_sight(&rig);
            assert!(rig.has(&format!("{prefix}installed.0")), "{menu} stays open after a click on its scroll bar");
            let revealed = after.iter().find(|(w, _)| w.contains("installed.") && !before.iter().any(|(b, _)| b == w));
            let (entry, rect) = revealed.cloned().unwrap_or_else(|| panic!("{menu}: the list moved ({before:?} → {after:?})"));
            let channels = rig.app().session.project.channels.len();
            rig.click_at(egui::pos2(rect.left() + 30.0, rect.center().y), json!({}));
            let project = &rig.app().session.project;
            let n: usize = entry.rsplit('.').next().and_then(|n| n.parse().ok()).unwrap();
            let name = if n == 0 { "Keys".to_string() } else { format!("Pad {n}") };
            assert_eq!((project.channels.len(), project.channels.last().map(|c| c.plugin.name().to_string())), (channels + 1, Some(name)), "{menu}");
            rig.key("Escape");
        }
        // By pointer, in each menu: the last one is scrolled to (by the control channel) and added.
        for (menu, entry) in [("rack.add", "rack.add.menu.installed.59"), ("menu.add", "menu.add.installed.59")] {
            let channels = rig.app().session.project.channels.len();
            rig.click(menu);
            assert!(rig.has(entry), "{entry}");
            rig.click(entry);
            let project = &rig.app().session.project;
            assert_eq!((project.channels.len(), project.channels.last().map(|c| c.plugin.name())), (channels + 1, Some("Pad 59")), "{menu}");
            rig.key("Escape");
        }
        // By keys: End brings the last into sight, Home the first back.
        press(&mut rig, none, Key::F10);
        while at(&rig) != "menu.add" {
            press(&mut rig, none, Key::ArrowRight);
        }
        press(&mut rig, none, Key::ArrowDown);
        let first = at(&rig);
        press(&mut rig, none, Key::End);
        assert!(at(&rig) == "menu.add.installed.59" && shown(&rig, "menu.add.installed.59"), "{}", at(&rig));
        press(&mut rig, none, Key::Home);
        assert!(at(&rig) == first && shown(&rig, &first), "{}", at(&rig));
    }

    /// A 1024 × 600 window at 200 %: the main menus taller than the window scroll, so that their
    /// last entry is reached by keys and by the wheel.
    #[test]
    fn a_window_too_short_for_a_main_menu_still_reaches_its_last_entry() {
        use serde_json::json;
        let mut session = Session::default();
        session.view.browser = false;
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, egui::vec2(512.0, 300.0), 2.0, |app| app);
        let none = Modifiers::NONE;
        let shown = |rig: &Rig, id: &str| {
            let app = rig.app();
            app.last_widgets.iter().rposition(|(w, _)| w == id).is_some_and(|n| !app.last_clipped.contains(&n)) && rig.rect(id).bottom() <= 300.0
        };
        for menu in ["menu.file", "menu.view", "menu.tools", "menu.help"] {
            press(&mut rig, none, Key::F10);
            while at(&rig) != menu {
                press(&mut rig, none, Key::ArrowRight);
            }
            press(&mut rig, none, Key::ArrowDown);
            let first = at(&rig);
            // By keys: End goes to the last entry, which the window is too short to show unscrolled.
            press(&mut rig, none, Key::End);
            let last = at(&rig);
            assert!(last != first && shown(&rig, &last), "{menu}: the keys bring {last} into sight");
            press(&mut rig, none, Key::Home);
            assert!(at(&rig) == first && shown(&rig, &first) && !shown(&rig, &last), "{menu} is taller than the window");
            // By the wheel over the menu.
            let over = rig.rect(&first).center();
            for _ in 0..30 {
                if shown(&rig, &last) {
                    break;
                }
                rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": -60.0}));
                rig.frames(4);
            }
            assert!(shown(&rig, &last), "{menu}: the wheel brings {last} into sight");
            press(&mut rig, none, Key::Escape);
            press(&mut rig, none, Key::Escape);
        }
    }

    #[test]
    fn the_menu_bar_is_opened_walked_and_left_by_keys() {
        let mut rig = rig();
        let none = Modifiers::NONE;
        // F10 puts the keyboard on the bar, where Left and Right go round the titles.
        press(&mut rig, none, Key::F10);
        assert_eq!(at(&rig), "menu.file");
        press(&mut rig, none, Key::ArrowLeft);
        assert_eq!(at(&rig), "menu.help");
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!((at(&rig).as_str(), rig.has("menu.file.new")), ("menu.edit", false));
        press(&mut rig, none, Key::ArrowLeft);
        // Down opens the menu with the keyboard on its first entry; Up and Down go round it, Home and End to its ends.
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), "menu.file.new");
        press(&mut rig, none, Key::ArrowUp);
        let (first, last) = (rig.rect("menu.file.new"), at(&rig));
        assert!(rig.rect(&last).top() > first.top() + 100.0 && rig.rect("menu.file.exit").top() <= rig.rect(&last).top(), "{last}");
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), "menu.file.new");
        press(&mut rig, none, Key::ArrowDown);
        let second = rig.rect(&at(&rig));
        assert!(second.top() > first.top() && second.top() < first.top() + 2.0 * first.height() + 8.0, "{}", at(&rig));
        press(&mut rig, none, Key::End);
        assert_eq!(at(&rig), last);
        press(&mut rig, none, Key::Home);
        assert_eq!(at(&rig), "menu.file.new");
        // A letter goes to the next entry that begins with it, and is neither a shortcut nor a note there.
        press(&mut rig, none, Key::S);
        assert!(at(&rig) == "menu.file.save" && rig.app().held.is_empty() && !rig.app().session.song_mode);
        press(&mut rig, none, Key::S);
        assert_eq!(at(&rig), "menu.file.saveAs");
        press(&mut rig, none, Key::L);
        assert!(at(&rig) == "menu.file.saveAs" && !rig.app().session.song_mode, "no entry begins with L, and L is no shortcut in a menu");
        // Right opens a submenu with the keyboard in it; Left closes it again, and so does Escape, one level at a time.
        press(&mut rig, none, Key::E);
        assert_eq!(at(&rig), "menu.file.sub.export");
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "menu.file.export");
        press(&mut rig, none, Key::ArrowDown);
        assert!(at(&rig).starts_with("menu.file.export") && at(&rig) != "menu.file.export", "{}", at(&rig));
        press(&mut rig, none, Key::ArrowLeft);
        assert!(
            at(&rig) == "menu.file.sub.export" && !rig.has("menu.file.exportMp3") && rig.has("menu.file.new"),
            "{} {} {}",
            at(&rig),
            rig.has("menu.file.exportMp3"),
            rig.has("menu.file.new")
        );
        press(&mut rig, none, Key::Enter);
        assert_eq!(at(&rig), "menu.file.export", "Enter opens a submenu as Right does");
        press(&mut rig, none, Key::Escape);
        assert!(at(&rig) == "menu.file.sub.export" && !rig.has("menu.file.exportMp3") && rig.has("menu.file.new"), "{}", at(&rig));
        // On any other entry Right and Left open the next and the previous menu of the bar.
        press(&mut rig, none, Key::Home);
        press(&mut rig, none, Key::ArrowRight);
        assert!(at(&rig) == "menu.edit.undo" && !rig.has("menu.file.new"), "{}", at(&rig));
        press(&mut rig, none, Key::ArrowLeft);
        assert_eq!(at(&rig), "menu.file.new");
        // Escape closes the menu and the keyboard is back on the bar; F10 takes it off.
        press(&mut rig, none, Key::Escape);
        assert!(!rig.has("menu.file.new") && at(&rig) == "menu.file", "{}", at(&rig));
        press(&mut rig, none, Key::F10);
        assert_eq!(at(&rig), "");

        // Alt with a title's letter opens that menu; Enter chooses the entry the keyboard is on.
        press(&mut rig, Modifiers::ALT, Key::O);
        assert!(rig.has("menu.options.metronome") && at(&rig).starts_with("menu.options."), "{}", at(&rig));
        for _ in 0..4 {
            if at(&rig) != "menu.options.metronome" {
                press(&mut rig, none, Key::M);
            }
        }
        let was = rig.app().session.metronome;
        press(&mut rig, none, Key::Enter);
        assert!(rig.app().session.metronome != was && !rig.has("menu.options.metronome"));
        // A command bound to Alt and a letter keeps it: Alt+T adds a marker, and does not open Tools.
        press(&mut rig, Modifiers::ALT, Key::T);
        assert!(rig.app().session.project.markers.len() == 1 && !rig.has("menu.tools.riffMachine"));
    }

    #[test]
    fn the_ring_is_drawn_for_the_keyboard_and_not_for_a_press_of_the_mouse() {
        let mut rig = rig();
        let visuals = rig.h.ctx.global_style().visuals.clone();
        assert!(visuals.widgets.active.bg_stroke == visuals.widgets.hovered.bg_stroke && visuals.widgets.active.bg_stroke.color != t::FOCUS());
        // Held down on a menu title and on a painted key: nothing has the keyboard, and nothing is ringed.
        for id in ["menu.file", "transport.stop"] {
            let pos = rig.rect(id).center();
            let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            rig.h.event(Event::PointerMoved(pos));
            rig.h.event(button(true));
            rig.frames(3);
            assert!(rig.app().focus.ringed.is_none() && focused(&rig).is_empty(), "{id}");
            rig.h.event(button(false));
            rig.frames(3);
            assert!(rig.app().focus.ringed.is_none(), "{id}");
            press(&mut rig, Modifiers::NONE, Key::Escape);
        }
        // With the keyboard on them, both are: egui's own button and ours.
        press(&mut rig, Modifiers::NONE, Key::F10);
        assert!(at(&rig) == "menu.file" && rig.app().focus.ringed == rig.h.ctx.memory(|m| m.focused()));
        focus(&mut rig, Role::Button, "Stop");
        assert_eq!(rig.app().focus.ringed, Some(Id::unique("transport.stop")));
    }

    #[test]
    fn no_command_takes_f10_or_tab_from_the_keyboard() {
        let mut rig = rig();
        for keys in ["F10", "Tab"] {
            let bound = rig.h.state_mut().session.execute("options.shortcut", &json!({"command": "options.metronome", "shortcut": keys}));
            assert!(bound.is_err(), "{keys}");
        }
        let metronome = rig.app().session.metronome;
        press(&mut rig, Modifiers::NONE, Key::F10);
        assert_eq!((at(&rig), rig.app().session.metronome), ("menu.file".to_string(), metronome));
    }

    #[test]
    fn the_rack_and_the_mixer_are_grids_and_a_row_is_two_tab_stops() {
        let mut rig = rig();
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        // Tab from a row's controls goes to its steps, and from those to the next row: two stops a row.
        focus(&mut rig, Role::Switch, "Kick, channel 1 › Audible");
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "rack.0.step0");
        // Along the steps: Right a step, Ctrl+Right a beat; the step says where it is in its row.
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, Modifiers::COMMAND, Key::ArrowRight);
        assert_eq!(at(&rig), "rack.0.step5");
        let step = find(&rig, Role::Button, "Kick, channel 1 › Step 6");
        assert_eq!(
            (step.accesskit_node().position_in_set(), step.accesskit_node().size_of_set(), step.accesskit_node().toggled()),
            (Some(6), Some(16), Some(Toggled::False))
        );
        press(&mut rig, none, Key::Space);
        assert_eq!(toggled(&rig, Role::Button, "Kick, channel 1 › Step 6"), Some(Toggled::True));
        // Home and End are the ends of the row, where the arrows stay; Down is the same step of the next row.
        press(&mut rig, none, Key::Home);
        assert_eq!(at(&rig), "rack.0.step0");
        press(&mut rig, none, Key::End);
        press(&mut rig, Modifiers::COMMAND, Key::ArrowRight);
        assert_eq!(at(&rig), "rack.0.step15");
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), "rack.1.step15");
        press(&mut rig, Modifiers::COMMAND, Key::ArrowLeft);
        assert_eq!(at(&rig), "rack.1.step11");
        // Tab leaves the steps as one stop; Shift+Tab comes back to the step that was left.
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "rack.2.mute");
        press(&mut rig, shift, Key::Tab);
        assert_eq!(at(&rig), "rack.1.step11");
        press(&mut rig, shift, Key::Tab);
        assert_eq!(at(&rig), "rack.1.mute", "a stop not yet visited is entered at its first control");
        // Along a row's controls: a knob is turned by Up and Down, and Left and Right go past it.
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "rack.1.volume");
        let volume = |rig: &Rig| rig.app().session.project.channels[1].volume;
        let before = volume(&rig);
        press(&mut rig, none, Key::ArrowUp);
        assert!((volume(&rig) - before - 0.01).abs() < 1e-4 && at(&rig) == "rack.1.volume");
        press(&mut rig, none, Key::ArrowRight);
        assert!((volume(&rig) - before - 0.01).abs() < 1e-4 && at(&rig) == "rack.1.insert");
        press(&mut rig, none, Key::ArrowUp);
        assert_eq!(at(&rig), "rack.0.insert");
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "rack.0.select", "the row's last control: Right stays in the row");
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "rack.0.step15", "the steps are entered where they were left");

        // The mixer: Left and Right are the same control of the next strip, to the last one, which is scrolled to.
        let last = rig.app().session.project.mixer.len() - 1;
        focus(&mut rig, Role::Slider, "Insert 1 › Volume");
        press(&mut rig, none, Key::ArrowLeft);
        assert_eq!(at(&rig), "mixer.0.volume");
        for _ in 0..last {
            press(&mut rig, none, Key::ArrowRight);
        }
        assert_eq!(at(&rig), format!("mixer.{last}.volume"));
        let lane = rig.rect("mixer.scroll");
        assert!(lane.x_range().contains(rig.rect(&format!("mixer.{last}.volume")).center().x), "the strip came into sight");
        // On a fader Up turns it; Shift+Tab steps off it, and from there the arrows walk the strip.
        let gain = |rig: &Rig| rig.app().session.project.mixer[last].volume;
        let before = gain(&rig);
        press(&mut rig, none, Key::ArrowUp);
        assert!(gain(&rig) > before && at(&rig) == format!("mixer.{last}.volume"));
        focus(&mut rig, Role::Switch, &format!("Insert {last} › Audible"));
        press(&mut rig, none, Key::ArrowUp);
        assert_eq!(at(&rig), format!("mixer.{last}.select"));
        press(&mut rig, none, Key::ArrowLeft);
        assert_eq!(at(&rig), format!("mixer.{}.select", last - 1));
        press(&mut rig, none, Key::ArrowDown);
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), format!("mixer.{}.pan", last - 1));
    }

    /// (start, key, len) of the first channel's notes in the first pattern, in order.
    fn notes(rig: &Rig) -> Vec<(u32, u8, u32)> {
        notes_of(rig, 0)
    }

    /// (start, key, len) of channel `channel`'s notes in the first pattern, in order.
    fn notes_of(rig: &Rig, channel: usize) -> Vec<(u32, u8, u32)> {
        let project = &rig.app().session.project;
        let mut notes: Vec<_> = project.patterns[0].notes.get(&project.channels[channel].id).into_iter().flatten().map(|n| (n.start, n.key, n.len)).collect();
        notes.sort_unstable();
        notes
    }

    #[test]
    fn notes_are_written_selected_moved_and_removed_with_the_piano_rolls_cursor() {
        let mut rig = rig();
        let (none, shift, alt, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT, Modifiers::COMMAND);
        rig.run("view.pianoRoll", json!({"open": true}));
        let grid = |rig: &Rig| rig.h.get_by_label_contains("Piano roll,").value();
        rig.h.get_by_label_contains("Piano roll,").focus();
        rig.frames(3);
        // The cursor starts on C5 at the pattern's start, and is told; Enter writes a note there.
        assert_eq!((at(&rig).as_str(), grid(&rig).as_deref()), ("piano.grid", Some("C5, bar 1 beat 1")));
        press(&mut rig, none, Key::Enter);
        assert_eq!(notes(&rig), [(0, 60, 2 * TICKS)]);
        // Right is a step, Ctrl+Right a bar, Up a key, Ctrl+Down an octave.
        press(&mut rig, ctrl, Key::ArrowRight);
        for _ in 0..6 {
            press(&mut rig, none, Key::ArrowRight);
        }
        press(&mut rig, none, Key::ArrowUp);
        assert_eq!((rig.app().piano.cursor, grid(&rig).as_deref()), ((384 + 6 * TICKS, 61), Some("C#5, bar 2 beat 2 step 3")));
        press(&mut rig, ctrl, Key::ArrowDown);
        press(&mut rig, ctrl, Key::ArrowLeft);
        press(&mut rig, none, Key::ArrowUp);
        press(&mut rig, none, Key::Insert);
        assert_eq!(notes(&rig), [(0, 60, 2 * TICKS), (6 * TICKS, 50, 2 * TICKS)]);
        // Shift and the arrows select what lies between where the cursor stood and where it goes.
        for _ in 0..10 {
            press(&mut rig, shift, Key::ArrowUp);
        }
        assert_eq!(rig.app().piano.selected, [1]);
        for _ in 0..6 {
            press(&mut rig, shift, Key::ArrowLeft);
        }
        assert!(rig.app().piano.selected.len() == 2 && rig.app().piano.cursor == (0, 60));
        // Alt and the arrows take the selection along (and are no shortcut here: no marker, no channel moved).
        let channels: Vec<u32> = rig.app().session.project.channels.iter().map(|c| c.id).collect();
        press(&mut rig, alt, Key::ArrowRight);
        press(&mut rig, alt, Key::ArrowUp);
        assert_eq!(notes(&rig), [(TICKS, 61, 2 * TICKS), (7 * TICKS, 51, 2 * TICKS)]);
        let project = rig.app().session.project.clone();
        assert!(project.markers.is_empty() && project.channels.iter().map(|c| c.id).collect::<Vec<_>>() == channels && rig.app().piano.cursor == (TICKS, 61));
        // + and − make them a step longer and shorter; Delete takes them away.
        press(&mut rig, none, Key::Plus);
        press(&mut rig, none, Key::Equals);
        press(&mut rig, none, Key::Minus);
        assert_eq!(notes(&rig), [(TICKS, 61, 3 * TICKS), (7 * TICKS, 51, 3 * TICKS)]);
        // A plain arrow lets the selection go; then the keys are for what is under the cursor.
        press(&mut rig, none, Key::ArrowRight);
        assert!(rig.app().piano.selected.is_empty());
        press(&mut rig, none, Key::Delete);
        assert_eq!(notes(&rig), [(7 * TICKS, 51, 3 * TICKS)]);
        // Space plays, and the typing keyboard plays on: neither is the grid's.
        press(&mut rig, none, Key::Space);
        assert!(rig.app().transport.playing);
        press(&mut rig, none, Key::Space);
        rig.h.key_down(Key::Z);
        rig.frames(3);
        assert!(!rig.app().transport.playing && rig.app().held.len() == 1);
        rig.h.key_up(Key::Z);
        // Tab leaves the grid, and the arrows are the piano roll's own no longer.
        press(&mut rig, none, Key::Tab);
        let cursor = rig.app().piano.cursor;
        assert_ne!(at(&rig), "piano.grid");
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(rig.app().piano.cursor, cursor);
    }

    #[test]
    fn a_shift_range_after_a_written_note_was_moved_starts_where_the_cursor_is() {
        let mut rig = rig();
        let (none, shift, alt) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT);
        rig.run("view.pianoRoll", json!({"open": true}));
        rig.run("note.add", json!({"start": TICKS, "key": 60, "len": TICKS}));
        rig.h.get_by_label_contains("Piano roll,").focus();
        rig.frames(3);
        // Written at step 1 and moved two steps right, over the note at step 2 and past it.
        press(&mut rig, none, Key::Insert);
        press(&mut rig, alt, Key::ArrowRight);
        press(&mut rig, alt, Key::ArrowRight);
        assert_eq!(notes(&rig), [(TICKS, 60, TICKS), (2 * TICKS, 60, 2 * TICKS)]);
        // Shift+Right selects from where the cursor stands, not from where the note was written: Delete spares the note between.
        press(&mut rig, shift, Key::ArrowRight);
        assert_eq!(rig.app().piano.selected.len(), 1);
        press(&mut rig, none, Key::Delete);
        assert_eq!(notes(&rig), [(TICKS, 60, TICKS)]);
    }

    #[test]
    fn a_shift_range_does_not_follow_the_cursor_to_another_channel() {
        let mut rig = rig();
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        rig.run("view.pianoRoll", json!({"open": true}));
        rig.run("note.add", json!({"channel": 1, "start": TICKS, "key": 60, "len": TICKS}));
        rig.h.get_by_label_contains("Piano roll,").focus();
        rig.frames(3);
        // A range from step 1 to step 4 on the first channel.
        for _ in 0..3 {
            press(&mut rig, shift, Key::ArrowRight);
        }
        // On the next channel, Shift+Right selects from step 4 on, not back to step 1: Delete spares its note at step 2.
        rig.run("channel.select", json!({"channel": 1}));
        rig.frames(3);
        press(&mut rig, shift, Key::ArrowRight);
        assert!(rig.app().piano.selected.is_empty());
        press(&mut rig, none, Key::Delete);
        assert_eq!(notes_of(&rig, 1), [(TICKS, 60, TICKS)]);
    }

    #[test]
    fn insert_and_enter_write_the_kind_of_note_the_draw_mode_says() {
        let mut rig = rig();
        let none = Modifiers::NONE;
        rig.run("view.pianoRoll", json!({"open": true}));
        rig.h.get_by_label_contains("Piano roll,").focus();
        rig.frames(3);
        let kinds = |rig: &Rig| {
            let project = &rig.app().session.project;
            project.patterns[0].notes.get(&project.channels[0].id).into_iter().flatten().map(|n| (n.start, n.slide, n.porta)).collect::<Vec<_>>()
        };
        // (What the channel had is left as it is.)
        let kit = kinds(&rig);
        rig.h.state_mut().session.view.piano.porta = true;
        press(&mut rig, none, Key::Insert);
        (rig.h.state_mut().session.view.piano.porta, rig.h.state_mut().session.view.piano.slide) = (false, true);
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::Enter);
        let written: Vec<_> = kinds(&rig).into_iter().filter(|k| !kit.contains(k)).collect();
        assert_eq!(written, [(0, false, true), (2 * TICKS, true, false)]);
        // On a note, Enter selects it and writes nothing.
        press(&mut rig, none, Key::ArrowLeft);
        press(&mut rig, none, Key::ArrowLeft);
        press(&mut rig, none, Key::Enter);
        assert_eq!(kinds(&rig).len(), kit.len() + 2);
        assert_eq!(rig.app().piano.selected.len(), 1);
    }

    #[test]
    fn overlapping_notes_are_edited_one_at_a_time_and_a_resize_at_its_limit_says_so() {
        let mut rig = rig();
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        rig.run("view.pianoRoll", json!({"open": true}));
        let grid = |rig: &Rig| rig.h.get_by_label_contains("Piano roll,").value().unwrap_or_default();
        rig.h.get_by_label_contains("Piano roll,").focus();
        rig.frames(3);
        // Two notes two steps long, a step apart, overlap: Delete takes the one just written and leaves the other.
        press(&mut rig, none, Key::Insert);
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::Insert);
        assert_eq!(notes(&rig), [(0, 60, 2 * TICKS), (TICKS, 60, 2 * TICKS)]);
        press(&mut rig, none, Key::Delete);
        assert_eq!(notes(&rig), [(0, 60, 2 * TICKS)]);
        // Where both sound, Enter selects the one the cursor stands at the head of, alone.
        press(&mut rig, none, Key::Insert);
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowLeft);
        press(&mut rig, none, Key::Enter);
        assert_eq!(
            (rig.app().piano.selected.clone(), grid(&rig)),
            (vec![1], "1 note selected. C5, bar 1 beat 1 step 2, on a note 2 steps long, 1 selected".into())
        );
        // Shortened to a step, it can go no shorter, and the grid says so instead of claiming a change.
        press(&mut rig, none, Key::Minus);
        assert!(grid(&rig).starts_with("Note 1 step long."), "{}", grid(&rig));
        let steps = rig.app().session.history().0.len();
        press(&mut rig, none, Key::Minus);
        assert!(grid(&rig).starts_with("Cannot shorten further."), "{}", grid(&rig));
        assert_eq!((notes(&rig), rig.app().session.history().0.len()), (vec![(0, 60, 2 * TICKS), (TICKS, 60, TICKS)], steps));
        // Of two selected, only the one that changed is counted.
        press(&mut rig, shift, Key::ArrowLeft);
        assert_eq!(rig.app().piano.selected.len(), 2);
        press(&mut rig, none, Key::Minus);
        assert!(grid(&rig).starts_with("1 note shortened."), "{}", grid(&rig));
        press(&mut rig, none, Key::Minus);
        assert!(grid(&rig).starts_with("Cannot shorten further."), "{}", grid(&rig));
    }

    #[test]
    fn a_note_is_written_moved_resized_and_deleted_with_keys_alone_each_step_told_and_undone() {
        let mut rig = rig();
        let (none, alt, ctrl) = (Modifiers::NONE, Modifiers::ALT, Modifiers::COMMAND);
        rig.run("view.pianoRoll", json!({"open": true}));
        let grid = |rig: &Rig| rig.h.get_by_label_contains("Piano roll,").value().unwrap_or_default();
        rig.h.get_by_label_contains("Piano roll,").focus();
        rig.frames(3);
        // Insert writes a note at the cursor, and the grid says so with where it is.
        press(&mut rig, none, Key::Insert);
        assert_eq!((notes(&rig), grid(&rig)), (vec![(0, 60, 2 * TICKS)], "Note added. C5, bar 1 beat 1, on a note 2 steps long, 1 selected".into()));
        // Alt and the arrows move it a step or a semitone, with Ctrl a bar or an octave; the cursor goes along.
        press(&mut rig, alt, Key::ArrowRight);
        press(&mut rig, alt, Key::ArrowUp);
        assert_eq!(
            (notes(&rig), grid(&rig)),
            (vec![(TICKS, 61, 2 * TICKS)], "1 note moved. C#5, bar 1 beat 1 step 2, on a note 2 steps long, 1 selected".into())
        );
        press(&mut rig, alt | ctrl, Key::ArrowRight);
        press(&mut rig, alt | ctrl, Key::ArrowDown);
        assert_eq!((notes(&rig), rig.app().piano.cursor), (vec![(384 + TICKS, 49, 2 * TICKS)], (384 + TICKS, 49)));
        // Past the edge of the grid it stays where it is, and says why.
        for _ in 0..5 {
            press(&mut rig, alt | ctrl, Key::ArrowDown);
        }
        assert!(grid(&rig).starts_with("Cannot move further. C#0"), "{}", grid(&rig));
        assert_eq!(notes(&rig), [(384 + TICKS, 1, 2 * TICKS)]);
        // = lengthens it a step, − shortens it.
        press(&mut rig, none, Key::Equals);
        press(&mut rig, none, Key::Equals);
        press(&mut rig, none, Key::Minus);
        assert_eq!(
            (notes(&rig), grid(&rig)),
            (vec![(384 + TICKS, 1, 3 * TICKS)], "Note 3 steps long. C#0, bar 2 beat 1 step 2, on a note 3 steps long, 1 selected".into())
        );
        // Every key was a step of its own to undo, by Ctrl+Z on the grid; what the key said goes with it.
        press(&mut rig, ctrl, Key::Z);
        assert_eq!((notes(&rig), grid(&rig)), (vec![(384 + TICKS, 1, 4 * TICKS)], "C#0, bar 2 beat 1 step 2, on a note 4 steps long".into()));
        // Moving the cursor away lets what was said go; Enter on the note selects it, Delete takes it away.
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(grid(&rig), "C#0, bar 2 beat 1 step 3, on a note 4 steps long");
        press(&mut rig, none, Key::Enter);
        assert_eq!(
            (rig.app().piano.selected.clone(), grid(&rig)),
            (vec![0], "1 note selected. C#0, bar 2 beat 1 step 3, on a note 4 steps long, 1 selected".into())
        );
        // To another channel and back, the project untouched: the selection and what was said are gone for good.
        let channel = rig.app().session.channel;
        rig.run("channel.select", json!({"channel": channel + 1}));
        rig.run("channel.select", json!({"channel": channel}));
        assert_eq!((rig.app().piano.selected.clone(), grid(&rig)), (vec![], "C#0, bar 2 beat 1 step 3, on a note 4 steps long".into()));
        press(&mut rig, none, Key::Delete);
        assert_eq!((notes(&rig), grid(&rig)), (vec![], "1 note deleted. C#0, bar 2 beat 1 step 3".into()));
        press(&mut rig, ctrl, Key::Z);
        assert_eq!((notes(&rig).len(), grid(&rig)), (1, "C#0, bar 2 beat 1 step 3, on a note 4 steps long".into()));
        // Rebound, Delete and Backspace leave the note alone, even with the pointer over the roll; D deletes.
        rig.run("options.shortcut", json!({"command": "pianoRoll.deleteNotes", "shortcut": "D"}));
        rig.send("ui.move", json!({"id": "piano.grid"}));
        press(&mut rig, none, Key::Enter);
        press(&mut rig, none, Key::Delete);
        press(&mut rig, none, Key::Backspace);
        assert_eq!((notes(&rig).len(), rig.app().piano.selected.clone()), (1, vec![0]));
        press(&mut rig, none, Key::D);
        assert!(notes(&rig).is_empty());
        rig.run("options.shortcut", json!({"command": "pianoRoll.deleteNotes"}));
        press(&mut rig, none, Key::Delete);
        assert!(grid(&rig).starts_with("No note here."));
        // The keys can be rebound: N writes now, and Insert is left to nothing.
        rig.run("options.shortcut", json!({"command": "pianoRoll.addNote", "shortcut": "N"}));
        press(&mut rig, none, Key::Insert);
        assert!(notes(&rig).is_empty());
        press(&mut rig, none, Key::N);
        assert_eq!(notes(&rig), [(384 + 2 * TICKS, 1, 2 * TICKS)]);
        // The grid's keys are its own: away from it, N does not write, and Alt+Right still goes to the next marker.
        rig.run("options.shortcut", json!({"command": "pianoRoll.addNote"}));
        assert_eq!(prefs::shortcut_of("marker.next"), "Alt+Right");
        // Tab is the keyboard's way off the grid: no grid command can have it, and it edits nothing on the way.
        assert!(rig.h.state_mut().session.execute("options.shortcut", &json!({"command": "pianoRoll.deleteNotes", "shortcut": "Tab"})).is_err());
        assert_eq!(prefs::shortcut_of("pianoRoll.deleteNotes"), "Delete");
        let before = rig.app().session.project.clone();
        press(&mut rig, none, Key::Tab);
        assert!(at(&rig) != "piano.grid" && rig.app().session.project == before);
        press(&mut rig, none, Key::Escape);
        press(&mut rig, none, Key::Insert);
        assert_eq!(notes(&rig).len(), 1);
    }

    #[test]
    fn the_playlists_cursor_and_pointer_never_edit_a_folded_groups_tracks() {
        let mut rig = rig();
        let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start)).collect::<Vec<_>>();
        rig.run("playlist.addClip", json!({"track": 1, "start": 0}));
        rig.run("playlist.groupTracks", json!({"from": 1, "to": 2}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        press(&mut rig, Modifiers::NONE, Key::ArrowDown);
        assert_eq!(rig.app().playlist.cursor.1, 1);
        // Folded under the cursor: Delete takes nothing out of sight, and Enter places on the
        // track shown below, where the cursor goes.
        rig.run("playlist.trackGroup", json!({"group": 1, "folded": true}));
        press(&mut rig, Modifiers::NONE, Key::Delete);
        assert_eq!(clips(&rig), [(1, 0)]);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        assert_eq!((clips(&rig), rig.app().playlist.cursor.1), (vec![(1, 0), (3, 0)], 3));
        // Shift and the arrows select only what is in sight.
        press(&mut rig, Modifiers::SHIFT, Key::ArrowUp);
        assert!(!rig.app().playlist.selected.contains(&0), "{:?}", rig.app().playlist.selected);

        // With every track folded away, a click on the grid places nothing.
        let last = rig.app().session.project.tracks.len() - 1;
        rig.run("playlist.ungroupTracks", json!({"group": 1}));
        rig.run("playlist.groupTracks", json!({"from": 0, "to": last}));
        rig.run("playlist.trackGroup", json!({"group": 1, "folded": true}));
        rig.frames(2);
        let grid = rig.rect("playlist.grid");
        rig.click_at(grid.center(), json!({}));
        assert_eq!(clips(&rig), [(1, 0), (3, 0)]);
    }

    #[test]
    fn nothing_the_keys_or_the_pointer_move_paste_or_paint_lands_on_a_folded_groups_tracks() {
        let mut rig = rig();
        let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start)).collect::<Vec<_>>();
        // A clip on the first track and one on the fourth, the second and third folded away between them.
        rig.run("playlist.addClip", json!({"track": 0, "start": 0}));
        rig.run("playlist.addClip", json!({"track": 3, "start": 0}));
        rig.run("playlist.groupTracks", json!({"from": 1, "to": 2}));
        rig.run("playlist.trackGroup", json!({"group": 1, "folded": true}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        // Alt+Down from the fourth track is a step to a track in sight, but would take the first
        // track's clip onto a folded one: nothing moves.
        (rig.h.state_mut().playlist.cursor, rig.h.state_mut().playlist.selected) = ((0, 3), vec![0, 1]);
        press(&mut rig, Modifiers::ALT, Key::ArrowDown);
        assert_eq!(clips(&rig), [(0, 0), (3, 0)]);

        // Dragged onto the folded group's row (above the fourth track), a clip keeps its track and
        // moves only in time.
        rig.h.state_mut().playlist.selected.clear();
        let (row, clip) = (rig.rect("playlist.group1.fold").center().y, rig.rect("playlist.clip1"));
        rig.drag(clip.center(), egui::pos2(clip.center().x + clip.width(), row));
        let moved = clips(&rig)[1];
        assert!(moved.0 == 3 && moved.1 > 0, "{moved:?}");

        // Pasted with the pointer over that row, the clip lands on its own track.
        rig.run("playlist.copyClips", json!({"clips": [1]}));
        rig.h.state_mut().playlist.selected.clear();
        rig.send("ui.move", json!({"x": clip.center().x, "y": row}));
        press(&mut rig, Modifiers::COMMAND, Key::V);
        assert_eq!(clips(&rig).get(2).map(|c| c.0), Some(3), "{:?}", clips(&rig));

        // A paint stroke from the fourth track up onto the row lays nothing there.
        let laid = clips(&rig).len();
        rig.click("playlist.tool.paint");
        let at = egui::pos2(clip.left() + 2.5 * clip.width(), clip.center().y);
        rig.drag(at, egui::pos2(at.x + 2.0 * clip.width(), row));
        rig.click("playlist.tool.draw");
        let painted = clips(&rig);
        assert!(painted.len() > laid && painted.iter().filter(|c| c.0 != 3).count() == 1, "{painted:?}");

        // An insertion paste (Ctrl+Shift+V and the ruler's Paste both run it) of a clip copied
        // from a track that is now folded away is refused: nothing moves, nothing is laid.
        rig.run("playlist.trackGroup", json!({"group": 1, "folded": false}));
        let copied = rig.run("playlist.addClip", json!({"track": 1, "start": 0}))["clip"].clone();
        rig.run("playlist.copyClips", json!({"clips": [copied]}));
        rig.run("playlist.trackGroup", json!({"group": 1, "folded": true}));
        rig.h.state_mut().playlist.selected.clear();
        let before = clips(&rig);
        // (The playlist's keys are for the pointer over it.)
        let over = rig.rect("playlist.grid").center();
        rig.send("ui.move", json!({"x": over.x, "y": over.y}));
        press(&mut rig, Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
        assert_eq!(clips(&rig), before);
        // Unfolded, the same keys paste.
        rig.run("playlist.trackGroup", json!({"group": 1, "folded": false}));
        press(&mut rig, Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
        assert_eq!(clips(&rig).len(), before.len() + 1);
    }

    #[test]
    fn clips_are_placed_selected_moved_and_removed_with_the_playlists_cursor() {
        let mut rig = rig();
        let (none, shift, alt, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT, Modifiers::COMMAND);
        let clips = |rig: &Rig| rig.app().session.project.clips.iter().map(|c| (c.track, c.start, c.len)).collect::<Vec<_>>();
        let grid = |rig: &Rig| rig.h.get_by_label_contains("Playlist,").value();
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        // The cursor starts on the first track at the song's start; Enter places the selected pattern there.
        assert_eq!((at(&rig).as_str(), grid(&rig).as_deref()), ("playlist.grid", Some("track 1, bar 1 beat 1")));
        press(&mut rig, none, Key::Enter);
        assert_eq!(clips(&rig), [(0, 0, 384)]);
        // Down is a track, Right a beat, Ctrl+Right a bar.
        press(&mut rig, none, Key::ArrowDown);
        press(&mut rig, ctrl, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!((rig.app().playlist.cursor, grid(&rig).as_deref()), ((480, 1), Some("track 2, bar 2 beat 2")));
        press(&mut rig, none, Key::Insert);
        assert_eq!(clips(&rig), [(0, 0, 384), (1, 480, 384)]);
        // Shift and the arrows select what lies between; Alt and the arrows take the selection along.
        press(&mut rig, shift, Key::ArrowUp);
        assert_eq!(rig.app().playlist.selected, [1]);
        press(&mut rig, shift | ctrl, Key::ArrowLeft);
        assert_eq!((rig.app().playlist.selected.len(), rig.app().playlist.cursor), (2, (96, 0)));
        press(&mut rig, alt, Key::ArrowRight);
        press(&mut rig, alt, Key::ArrowDown);
        assert_eq!(clips(&rig), [(1, 96, 384), (2, 576, 384)]);
        assert!(rig.app().session.project.markers.is_empty() && rig.app().playlist.selected.len() == 2 && rig.app().playlist.cursor == (192, 1));
        // − and + change their length by a beat, as one step to undo; Delete takes them away.
        press(&mut rig, none, Key::Minus);
        assert_eq!(clips(&rig), [(1, 96, 288), (2, 576, 288)]);
        rig.run("edit.undo", json!({}));
        assert_eq!(clips(&rig), [(1, 96, 384), (2, 576, 384)]);
        // (The undo changed the clips from outside: the selection went, and the keys are for the clip under the cursor.)
        press(&mut rig, none, Key::Plus);
        assert_eq!(clips(&rig), [(1, 96, 480), (2, 576, 384)]);
        press(&mut rig, none, Key::Delete);
        assert_eq!(clips(&rig), [(2, 576, 384)]);
        press(&mut rig, none, Key::Space);
        assert!(rig.app().transport.playing, "Space is the transport's on a grid");
        press(&mut rig, none, Key::Space);

        // Insert follows the default binding only.
        rig.run("options.shortcut", json!({"command": "playlist.cursorPlace", "shortcut": "S"}));
        press(&mut rig, none, Key::Insert);
        press(&mut rig, none, Key::Enter);
        assert_eq!(clips(&rig), [(2, 576, 384)]);
        press(&mut rig, none, Key::S);
        rig.run("options.shortcut", json!({"command": "playlist.cursorDelete", "shortcut": "Z"}));
        press(&mut rig, none, Key::Z);
        assert_eq!(clips(&rig), [(2, 576, 384)]);
        press(&mut rig, ctrl, Key::Z);
        assert_eq!(clips(&rig).len(), 2);
        rig.run("options.shortcut", json!({"command": "playlist.cursorLater", "shortcut": "S"}));
        let start = rig.app().playlist.cursor.0;
        press(&mut rig, ctrl, Key::S);
        assert_eq!(rig.app().playlist.cursor.0, start + 384);
        rig.run("options.resetShortcuts", json!({}));
        press(&mut rig, none, Key::Insert);
        assert_eq!(clips(&rig).len(), 2, "on a clip, Insert selects it");
    }

    #[test]
    fn the_focused_playlist_only_deletes_with_its_bound_key_even_under_the_pointer() {
        let mut rig = rig();
        rig.run("options.shortcut", json!({"command": "playlist.cursorDelete", "shortcut": "D"}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.h.event(Event::PointerMoved(rig.rect("playlist.grid").center()));
        rig.frames(3);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        assert!(rig.app().playlist.hovered);
        assert_eq!(rig.app().playlist.selected, [0]);
        let before = rig.app().session.project.clone();
        for key in [Key::Delete, Key::Backspace] {
            press(&mut rig, Modifiers::NONE, key);
            assert_eq!(rig.app().session.project, before);
        }
        press(&mut rig, Modifiers::NONE, Key::D);
        assert!(rig.app().session.project.clips.is_empty());
        rig.run("options.resetShortcuts", json!({}));
    }

    #[test]
    fn a_saved_tab_binding_cannot_edit_clips_on_leaving_the_playlist() {
        let mut rig = rig();
        rig.run("options.set", json!({"shortcuts": {"playlist.cursorDelete": "Tab"}}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        assert_eq!(rig.app().session.project.clips.len(), 1);
        assert!(crate::playlist::bindings().iter().all(|(_, id)| *id != "playlist.cursorDelete"));
        press(&mut rig, Modifiers::NONE, Key::Tab);
        assert_ne!(at(&rig), "playlist.grid");
        assert_eq!(rig.app().session.project.clips.len(), 1);
        rig.run("options.resetShortcuts", json!({}));
    }

    #[test]
    fn playlist_edits_follow_the_signature_at_the_cursor() {
        let mut rig = rig();
        rig.run("marker.signature", json!({"bar": 2, "name": "7/8"}));
        rig.h.get_by_label_contains("Playlist,").focus();
        rig.frames(3);
        let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
        press(&mut rig, ctrl, Key::ArrowRight);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        let len = rig.app().session.project.clips[0].len;
        press(&mut rig, Modifiers::ALT, Key::ArrowRight);
        assert_eq!(rig.app().session.project.clips[0].start, 384 + 48);
        press(&mut rig, ctrl | Modifiers::ALT, Key::ArrowRight);
        assert_eq!(rig.app().session.project.clips[0].start, 384 + 48 + 336);
        press(&mut rig, Modifiers::NONE, Key::Minus);
        assert_eq!(rig.app().session.project.clips[0].len, len - 48);
    }

    #[test]
    fn a_grid_shortcut_is_the_key_as_typed_and_ctrl_added_is_a_bar() {
        let shortcut = |text: &str| crate::control::parse_shortcut(text).unwrap();
        let bound = [
            (shortcut("Minus"), "shorter"),
            (shortcut("Alt+Plus"), "playlist.cursorStartEarlier"),
            (shortcut("Equals"), "longer"),
            (shortcut("S"), "playlist.cursorLater"),
        ];
        let (none, shift, alt, ctrl) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT, Modifiers::COMMAND | Modifiers::CTRL);
        // = is +, and Shift does not count with + and −, whichever way it was bound.
        assert_eq!(resolve(&bound, none, Key::Plus), Some(("longer", false)));
        assert_eq!(resolve(&bound, shift, Key::Plus), Some(("longer", false)));
        assert_eq!(resolve(&bound, shift, Key::Minus), Some(("shorter", false)));
        assert_eq!(resolve(&bound, alt | shift, Key::Equals), Some(("playlist.cursorStartEarlier", false)));
        assert!(matches(&shortcut("Shift+Plus"), none, Key::Equals));
        // Ctrl added to a horizontal move or trim makes it a bar; other modifiers must be as bound.
        assert_eq!(resolve(&bound, ctrl, Key::S), Some(("playlist.cursorLater", true)));
        assert_eq!(resolve(&bound, ctrl | alt, Key::Plus), Some(("playlist.cursorStartEarlier", true)));
        assert_eq!((resolve(&bound, alt, Key::S), resolve(&bound, shift, Key::S), resolve(&bound, none, Key::Q)), (None, None, None));
    }

    #[test]
    fn read_outs_are_told_small_controls_answer_around_their_drawing_and_an_automation_clip_says_how_it_is_drawn_in() {
        let mut rig = rig();
        // The performance monitor: each read-out is a control with a name, a value and a hint.
        rig.run("view.performanceMonitor", json!({}));
        let read_outs = [
            ("load", "Audio load"),
            ("peak", "Peak load"),
            ("voices", "Voices"),
            ("output", "Output"),
            ("contended", "Contended blocks"),
            ("allocations", "Allocation events"),
        ];
        // (A read-out is a line of text: its name, then what it reads.)
        let told = |rig: &Rig, name: &str| {
            rig.h
                .query_by(|node| node.role() == Role::Label && node.value().is_some_and(|said| said.starts_with(name)))
                .and_then(|node| node.accesskit_node().value())
        };
        for (id, name) in read_outs {
            assert!(rig.has(&format!("performance.{id}")) && told(&rig, name).is_some_and(|said| said.len() > name.len() + 2), "{id}: {:?}", told(&rig, name));
        }
        assert_eq!(told(&rig, "Voices").as_deref(), Some("Voices: 0"));
        rig.h.event(Event::PointerMoved(rig.rect("performance.voices").center()));
        rig.frames(3);
        assert!(rig.app().hint_shown.starts_with("Voices: "), "{}", rig.app().hint_shown);
        rig.run("view.performanceMonitor", json!({}));

        // What is drawn small answers in the room around it.
        let size = |id: &str| rig.rect(id).size();
        assert!(size("rack.0.select").x >= 14.0 && size("rack.0.select").y >= crate::widgets::MIN_HIT);
        for id in ["rack.0.insert", "rack.length", "mixer.addInsert", "mixer.layout", "rack.0.mute", "mixer.1.mute"] {
            assert!(size(id).min_elem() >= crate::widgets::MIN_HIT, "{id}: {:?}", size(id));
        }
        // (And nothing answers where its neighbour does.)
        let row = ["mute", "pan", "volume", "insert", "name", "select", "step0"].map(|part| rig.rect(&format!("rack.0.{part}")));
        assert!(row.windows(2).all(|pair| pair[0].right() <= pair[1].left() + 0.01), "{row:?}");

        // Under the pencil an automation clip says how its curve is drawn in; a pattern clip says what the tool does.
        rig.run("playlist.addClip", json!({"track": 0, "start": 0}));
        rig.run("automation.add", json!({"target": {"type": "channel-volume", "channel": rig.app().session.project.channels[0].id}, "place": true}));
        let clips = rig.app().session.project.clips.clone();
        let curve = clips
            .iter()
            .position(|clip| matches!(clip.source, loopcraft_project::ClipSource::Automation { .. }))
            .expect("the automation clip is in the playlist");
        for (clip, hint) in [(curve, "Automation clip: click to add a point, drag a point, drag the middle of a stretch to bend it"), (0, "Draw: ")] {
            rig.h.event(Event::PointerMoved(rig.rect(&format!("playlist.clip{clip}")).center()));
            rig.frames(3);
            assert!(rig.app().hint_shown.starts_with(hint), "{clip}: {}", rig.app().hint_shown);
        }
    }

    #[test]
    fn the_track_headers_arrows_step_over_folded_groups_into_sight() {
        let mut rig = rig();
        let none = Modifiers::NONE;
        // Three tracks in sight, then three folded away, four times over: one of the folds comes
        // at the foot of the view, where the next track shown is out of sight.
        for (n, from) in (3..24).step_by(6).enumerate() {
            rig.run("playlist.groupTracks", json!({"from": from, "to": from + 2}));
            rig.run("playlist.trackGroup", json!({"group": n + 1, "folded": true}));
        }
        focus(&mut rig, Role::Button, "Pattern 1");
        press(&mut rig, none, Key::Tab);
        let tracks = rig.app().session.project.tracks.len();
        // Each group's header row is a row of the grid too, with its fold arrow under the names.
        let mut shown = Vec::new();
        for t in 0..tracks {
            if t < 24 && t % 6 == 3 {
                shown.push(format!("playlist.group{}.fold", t / 6 + 1));
            }
            if t >= 24 || t % 6 < 3 {
                shown.push(format!("playlist.track{t}.name"));
            }
        }
        let in_sight = |rig: &Rig, id: &str| rig.rect("playlist.grid").y_range().contains(rig.rect(id).center().y);
        for (step, row) in shown.iter().enumerate() {
            if step > 0 {
                press(&mut rig, none, Key::ArrowDown);
            }
            assert!(at(&rig) == *row && in_sight(&rig, row), "down to {row}: at {}", at(&rig));
        }
        for row in shown.iter().rev().skip(1) {
            press(&mut rig, none, Key::ArrowUp);
            assert!(at(&rig) == *row && in_sight(&rig, row), "up to {row}: at {}", at(&rig));
        }
    }

    #[test]
    fn tab_leaves_the_track_headers_past_a_groups_header_row_and_shift_tab_comes_back() {
        let mut rig = rig();
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        // A group between tracks in sight: its header row is in the headers' one Tab stop.
        rig.run("playlist.groupTracks", json!({"from": 1, "to": 2}));
        focus(&mut rig, Role::Button, "Pattern 1");
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "playlist.track0.name");
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "playlist.grid");
        press(&mut rig, shift, Key::Tab);
        assert_eq!(at(&rig), "playlist.track0.name");
        press(&mut rig, shift, Key::Tab);
        assert_eq!(at(&rig), "playlist.pattern0");
        // The group's row is reached with the arrows; Tab from it goes on to the grid and back.
        press(&mut rig, none, Key::Tab);
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), "playlist.group1.fold");
        press(&mut rig, none, Key::ArrowRight);
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "playlist.group1.mute");
        press(&mut rig, none, Key::Space);
        assert!(rig.app().session.project.track_groups[0].muted);
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "playlist.grid");
        press(&mut rig, shift, Key::Tab);
        assert_eq!(at(&rig), "playlist.group1.mute");
        press(&mut rig, none, Key::ArrowDown);
        assert!(at(&rig).starts_with("playlist.track1."), "{}", at(&rig));
    }

    #[test]
    fn the_playlists_track_headers_are_one_tab_stop_before_its_grid() {
        let mut rig = rig();
        let none = Modifiers::NONE;
        // The pattern list is one stop, and Tab from it is the first track's header.
        focus(&mut rig, Role::Button, "Pattern 1");
        assert_eq!(at(&rig), "playlist.pattern0");
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "playlist.track0.name");
        // Up and Down go from track to track, Left and Right along a header; Space presses.
        press(&mut rig, none, Key::ArrowDown);
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "playlist.track1.more");
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "playlist.track1.arm");
        press(&mut rig, none, Key::Space);
        assert_eq!(rig.app().session.view.arrange.armed, Some(1));
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "playlist.track1.mute");
        // A track scrolled out of sight is brought into it.
        let last = rig.app().session.project.tracks.len() - 1;
        for _ in 1..last {
            press(&mut rig, none, Key::ArrowDown);
        }
        let mute = format!("playlist.track{last}.mute");
        assert!(at(&rig) == mute && rig.rect("playlist.grid").y_range().contains(rig.rect(&mute).center().y), "{}", at(&rig));
        // The next Tab stop is the grid; Shift+Tab comes back to the header that was left.
        press(&mut rig, none, Key::Tab);
        assert_eq!(at(&rig), "playlist.grid");
        press(&mut rig, Modifiers::SHIFT, Key::Tab);
        assert_eq!(at(&rig), mute);
        // Enter on a track's name renames it, as a double-click does.
        for _ in 0..3 {
            press(&mut rig, none, Key::ArrowLeft);
        }
        press(&mut rig, none, Key::Enter);
        assert!(rig.app().prompt.is_some());
    }

    #[test]
    fn enter_on_a_pattern_in_the_playlists_list_opens_it_and_space_selects_it() {
        let mut rig = rig();
        let none = Modifiers::NONE;
        rig.run("pattern.add", json!({"name": "Bassline"}));
        rig.run("note.add", json!({"channel": 0, "pattern": 1, "start": 0, "key": 60, "len": 4 * TICKS}));
        rig.run("pattern.select", json!({"pattern": 0}));
        assert!(!rig.app().session.view.piano_roll);
        // A row is a button told by its pattern's name, pressed while it is the one selected (a
        // state and a press that every desktop screen reader has).
        let pressed = |rig: &Rig| (toggled(rig, Role::Button, "Pattern 1"), toggled(rig, Role::Button, "Bassline"));
        assert_eq!(pressed(&rig), (Some(Toggled::True), Some(Toggled::False)));
        assert!(find(&rig, Role::Button, "Bassline").accesskit_node().is_selected().is_none(), "no state a Windows button cannot tell");
        focus(&mut rig, Role::Button, "Pattern 1");
        press(&mut rig, none, Key::ArrowDown);
        assert_eq!(at(&rig), "playlist.pattern1");
        // Space selects it, as a click does; Enter opens it, as a double-click does.
        press(&mut rig, none, Key::Space);
        assert!(rig.app().session.pattern == 1 && !rig.app().session.view.piano_roll);
        assert_eq!(pressed(&rig), (Some(Toggled::False), Some(Toggled::True)));
        rig.run("pattern.select", json!({"pattern": 0}));
        press(&mut rig, none, Key::Enter);
        let app = rig.app();
        assert!(app.session.pattern == 1 && app.session.view.piano_roll && app.dock.order.last() == Some(&crate::Panel::PianoRoll), "{}", app.status);

        // To a screen reader pressing the row selects it, and the key beside it, a button of its
        // own, opens it.
        rig.run("view.pianoRoll", json!({"open": false}));
        rig.run("pattern.select", json!({"pattern": 0}));
        click(&mut rig, Role::Button, "Bassline");
        assert!(rig.app().session.pattern == 1 && !rig.app().session.view.piano_roll);
        assert_eq!(pressed(&rig), (Some(Toggled::False), Some(Toggled::True)));
        rig.run("pattern.select", json!({"pattern": 0}));
        click(&mut rig, Role::Button, "Open Bassline for editing");
        let app = rig.app();
        assert!(app.session.pattern == 1 && app.session.view.piano_roll && app.dock.order.last() == Some(&crate::Panel::PianoRoll), "{}", app.status);
        // From the keyboard it is the next cell along the row.
        rig.run("view.pianoRoll", json!({"open": false}));
        focus(&mut rig, Role::Button, "Pattern 1");
        press(&mut rig, none, Key::ArrowRight);
        assert_eq!(at(&rig), "playlist.pattern0.open");
    }

    #[test]
    fn ui_widgets_gives_agents_the_values_a_screen_reader_is_told() {
        // Nothing is noted until an agent asks. (The harness always listens as a screen reader
        // does; without one, `access` tells a node of its own, which is noted the same way.)
        let mut rig = rig();
        rig.run("view.performanceMonitor", json!({}));
        rig.run("mixer.set", json!({"insert": 1, "volume": 0.5}));
        assert!(rig.app().focus.values.is_empty());
        let listed = rig.send("ui.widgets", json!({}));
        let value = |id: &str| listed.as_array().unwrap().iter().find(|w| w["id"] == id).and_then(|w| w["value"].as_str()).map(str::to_string);
        assert_eq!(value("transport.position").as_deref(), Some("Position: 1:01:00"));
        assert_eq!(value("performance.voices").as_deref(), Some("Voices: 0"));
        assert_eq!(value("mixer.1.volume").as_deref(), Some("-6.0 dB"));
        assert_eq!(value("transport.play"), None, "a button has no value");
        // Noted for the one answer only.
        rig.frames(2);
        assert!(rig.app().focus.values.is_empty());
    }

    #[test]
    fn ctrl_f6_lands_on_the_tab_that_is_shown() {
        let mut rig = rig();
        rig.run("view.pianoRoll", json!({"open": true}));
        for _ in 0..8 {
            if at(&rig).starts_with("panel.p") {
                break;
            }
            press(&mut rig, Modifiers::COMMAND, Key::F6);
        }
        assert_eq!(at(&rig), "panel.pianoRoll.tab");
    }

    #[test]
    fn a_key_that_opens_a_list_or_a_window_is_spent_on_it() {
        let mut rig = rig();
        rig.run("mixer.select", json!({"insert": 1}));
        rig.h.query_all_by_role_and_label(Role::Button, "Empty slot").next().unwrap().focus();
        rig.frames(3);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        assert!(rig.has("mixer.slot0.menu.search"), "{}", at(&rig));
        rig.h.event(Event::Text("reverb".into()));
        rig.frames(3);
        press(&mut rig, Modifiers::NONE, Key::Enter);
        // The effect's window has the keyboard on its first control, and the Enter that chose the effect did not press it.
        let effects: Vec<_> = rig.app().session.project.mixer[1].effects.iter().map(|fx| fx.plugin.kind).collect();
        assert_eq!(effects, [loopcraft_project::PluginKind::Reverb], "the Enter that opened the list did not also take its first effect");
        assert!(rig.app().plugin_windows.len() == 1 && at(&rig) == "plugin.Effect(1, 0).presets", "{}", at(&rig));
        assert!(!rig.has("plugin.Effect(1, 0).presets.menu.save"), "the presets menu stays shut");
    }

    #[test]
    fn a_hint_gives_a_name_and_a_shortcut_and_a_nudge_stays_on_the_travel() {
        assert_eq!(name_of("Play (Space)"), ("Play", Some("Space")));
        assert_eq!(name_of("Tempo: drag up or down, right-click to tap it in"), ("Tempo", None));
        assert_eq!(name_of("Mixer track volume: -3.0 dB (drag, with Alt for fine steps)"), ("Mixer track volume", None));
        assert_eq!(name_of("Master volume"), ("Master volume", None));
        assert_eq!(name_of("Mute / solo (click to mute)"), ("Mute / solo", None));
        assert_eq!(
            (place(384 + 96, 48, 384), place(0, 768, 384), place(5, 7, 384)),
            ("bar 2 step 5, 2 steps".into(), "bar 1 step 1, 2 bars".into(), "bar 1 step 1, 7 ticks".into())
        );
        assert_eq!(
            [beat_place(0, 96, 384), beat_place(384 + 192, 96, 384), beat_place(96 + 24, 96, 384), beat_place(5, 96, 384), beat_place(7, 0, 0)],
            ["bar 1 beat 1", "bar 2 beat 3", "bar 1 beat 2 step 2", "bar 1 beat 1 and 5 ticks", "bar 8 beat 1"]
        );

        assert_eq!(Nudge::By(STEP).of(0.5, 0.0), 0.51);
        assert_eq!((Nudge::By(-400.0).of(0.5, 0.0), Nudge::Max.of(0.5, 0.0), Nudge::Default.of(0.5, 0.8)), (0.0, 1.0, 0.8));
        assert_eq!((Nudge::To(f32::NAN).of(0.5, 0.0), Nudge::To(7.0).of(0.5, 0.0)), (0.5, 1.0));
    }

    #[test]
    fn a_rack_row_a_mixer_strip_and_a_page_are_groups_with_their_controls_in_them() {
        let mut rig = rig();
        // The ids an agent drives the controls by are what they were.
        for id in
            ["rack.0.mute", "rack.0.pan", "rack.0.volume", "rack.0.insert", "rack.0.name", "rack.0.select", "rack.0.step4", "mixer.1.volume", "mixer.1.pan"]
        {
            assert!(rig.has(id), "{id}");
        }
        // The labels of a group's controls, in the order a screen reader comes to them.
        let children = |rig: &Rig, group: &str| -> Vec<(Role, String)> {
            let group = rig.h.get_by_role_and_label(Role::Group, group);
            let mut found = Vec::new();
            let mut todo: Vec<_> = group.accesskit_node().children().collect();
            todo.reverse();
            while let Some(node) = todo.pop() {
                if let Some(label) = node.label() {
                    found.push((node.role(), label));
                }
                todo.extend(node.children().collect::<Vec<_>>().into_iter().rev());
            }
            found
        };
        // A channel rack row: the group is the channel, its controls say what they are within it.
        let row = children(&rig, "Kick, channel 1");
        for want in
            [(Role::Switch, "Audible"), (Role::Slider, "Panning"), (Role::Slider, "Volume"), (Role::Button, "Open instrument"), (Role::Button, "Selected")]
        {
            assert!(row.iter().any(|(role, label)| *role == want.0 && label == want.1), "{want:?} in {row:?}");
        }
        let steps: Vec<&str> = row.iter().filter(|(_, label)| label.starts_with("Step ")).map(|(_, label)| label.as_str()).collect();
        assert_eq!(steps.len(), 16, "{row:?}");
        assert_eq!((steps[0], steps[15]), ("Step 1", "Step 16"));
        assert!(row.iter().all(|(_, label)| !label.contains("Kick,")), "no control repeats its owner: {row:?}");
        // A mixer strip, the master's too.
        for track in ["Master", "Insert 1"] {
            let strip = children(&rig, track);
            for want in [(Role::Button, "Select track"), (Role::Switch, "Audible"), (Role::Slider, "Panning"), (Role::Slider, "Volume")] {
                assert!(strip.iter().any(|(role, label)| *role == want.0 && label == want.1), "{want:?} in {strip:?}");
            }
        }
        // With a track selected, the master's routing switch is named by where the sound comes from.
        rig.run("mixer.select", json!({"insert": 1}));
        rig.frames(3);
        let master = children(&rig, "Master");
        assert!(master.iter().any(|(role, label)| *role == Role::Switch && label == "Route from Insert 1"), "{master:?}");
        // Two rows are two groups: a step is found by its row.
        assert_eq!(
            rig.h.get_by_role_and_label(Role::Group, "Clap, channel 2").get_by_role_and_label(Role::Button, "Step 1").accesskit_node().toggled(),
            Some(Toggled::False)
        );

        // The page in sight of a sampler's window is a group named as its tab.
        let added = rig.run("channel.add", json!({"kind": "sampler"}))["channel"].as_u64().unwrap();
        rig.frames(2);
        rig.click(&format!("rack.{added}.name"));
        rig.frames(4);
        let page = children(&rig, "Sample");
        assert!(page.iter().any(|(role, _)| *role == Role::Slider), "{page:?}");
    }
}
