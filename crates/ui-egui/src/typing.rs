//! The typing keyboard: which notes the computer keyboard's keys play, and when each ends.
//!
//! A platform can keep a key-up to itself, or send one while the key is still down. So the keys that
//! are down are recorded here, from every event of the window in its order, whatever has the focus.

use std::collections::HashMap;

use eframe::egui::{self, Event, ImeEvent, Key, Modifiers};

/// How long a key counts as down without a sign of it, once its key-up may not come: longer than the
/// slowest auto-repeat of Windows (0.5 s).
const SIGN_SECS: f64 = 0.6;

/// Whether one key-up can stand for two keys of the same name, as egui-winit sends it for a digit and its keypad twin.
const SHARED_KEY_UPS: bool = cfg!(not(target_arch = "wasm32"));

/// A note to start (`true`) or to end.
pub type Change = (u8, bool);

/// The piano keys that are down on the computer keyboard.
#[derive(Default)]
pub struct TypingKeys {
    held: Vec<Held>,
    /// The window's events that no pass got yet.
    pending: Vec<Arrived>,
    /// Whether this frame's events were read and no pass got them. Another pass of a frame gets none.
    is_read: bool,
    focused: bool,
    /// Whether an input method composes text: it keeps the keys to itself.
    composing: bool,
}

struct Held {
    name: Name,
    /// The note that sounds. None for a key that something else took, and one whose note ended first.
    note: Option<u8>,
    /// When the key counts as up if it gives no sign before, as its key-up may not come. None while it will.
    up_by: Option<f64>,
    /// Whether its press may come in a later pass: the framework kept it from the pass of its frame.
    may_come: bool,
}

impl Held {
    fn is_silent(&self, now: f64) -> bool {
        self.up_by.is_some_and(|at| at <= now)
    }
}

/// A pass, and what of the window's events it got.
pub struct Pass<'a> {
    pub events: &'a [Event],
    /// The last events of the window, which wait for the next pass.
    pub waiting: &'a [Event],
    pub focused: bool,
}

impl Pass<'_> {
    fn loses_focus(&self) -> bool {
        !self.focused || self.events.iter().any(|event| matches!(event, Event::WindowFocused(false)))
    }
}

/// How an event names a key: by what the layout makes of it, and by its place on a US keyboard.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Name {
    key: Key,
    place: Option<Key>,
}

impl Name {
    /// Whether both are one key: by the place, or by the letter when either has no place.
    fn is(self, other: Self) -> bool {
        self.place.zip(other.place).map_or(self.key == other.key, |(place, other)| place == other)
    }

    /// Whether a key-up under this name ends `held`.
    fn ends(self, held: Self) -> bool {
        self.is(held) || SHARED_KEY_UPS && self.key == held.key
    }

    /// Whether Ctrl and this key can be the shortcut of `letter`. Some layouts type other letters with Cmd.
    fn types(self, letter: Key) -> bool {
        self.key == letter || self.place == Some(letter)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct KeyEvent {
    name: Name,
    pressed: bool,
    modifiers: Modifiers,
}

impl KeyEvent {
    fn of(event: &Event) -> Option<Self> {
        match event {
            Event::Key { key, physical_key, pressed, modifiers, .. } => {
                Some(Self { name: Name { key: *key, place: *physical_key }, pressed: *pressed, modifiers: *modifiers })
            }
            _ => None,
        }
    }
}

/// What an event means for the keys.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Step {
    Key(KeyEvent),
    /// The key-up for an auto-repeat that egui-winit made a Cut, Copy or Paste of. The key is still down, and no
    /// key-up comes when it does come up.
    ClipboardUp(KeyEvent),
    /// The Cut, Copy or Paste of a letter.
    Clipboard(Key),
    Composing(bool),
    /// The window loses the focus, and the keys come up in the other one.
    Leaves,
    /// It loses it to a menu that the framework shows in a window of its own. The keys come back with the focus.
    LeavesForItsMenu,
}

/// An event of the window, in its place among the others. It is followed in each frame until a pass gets it.
struct Arrived {
    step: Step,
    /// When it came.
    at: f64,
    /// Whether it was the auto-repeat of a key that was down. None until it is followed once.
    is_repeat: Option<bool>,
    /// Whether only the pass has it: the framework added it, or gives it later than it came.
    is_late: bool,
}

impl Arrived {
    fn new(step: Step, at: f64) -> Self {
        Self { step, at, is_repeat: None, is_late: false }
    }

    fn shows(&self, name: Name) -> bool {
        match self.step {
            Step::Clipboard(letter) => name.types(letter),
            Step::Key(event) | Step::ClipboardUp(event) => event.name.is(name),
            _ => false,
        }
    }

    /// The step as a pass gives it: without the Cut, Copy or Paste that says what a key-up stands for.
    fn delivered(&self) -> Step {
        if let Step::ClipboardUp(event) = self.step { Step::Key(event) } else { self.step }
    }
}

/// Who gets a press.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    /// Not known until a pass gets it.
    Waits,
    /// No pass: the framework took it, or gives it later.
    Framework,
    Piano,
    Other,
}

impl TypingKeys {
    /// Takes the new events of the window, before the framework does: a focused text field keeps some of them.
    /// `late_paste` is whether a Paste comes some time after its keys, as on Wayland.
    pub fn read(&mut self, events: &[Event], focused: bool, late_paste: bool, now: f64) {
        let mut before = None;
        for event in events {
            self.pending.extend(step(before, event, late_paste).map(|step| Arrived::new(step, now)));
            before = Some(event);
        }
        let is_told = events.contains(&Event::WindowFocused(false));
        if std::mem::replace(&mut self.focused, focused) && !focused && !is_told {
            self.pending.push(Arrived::new(Step::Leaves, now));
        }
        self.is_read = true;
    }

    /// Plays a pass. `unclaimed` holds the key events of it that nothing else took.
    pub fn play(&mut self, on: bool, pass: &Pass<'_>, unclaimed: &[Event], now: f64) -> Vec<Change> {
        let mut changes = Vec::new();
        self.end_all_if(!on, &mut changes);
        if !std::mem::take(&mut self.is_read) {
            return changes;
        }
        let delivered = steps(pass.events);
        let mut to_piano = vec![false; delivered.len()];
        for pair in side_by_side(&delivered, &steps(unclaimed)) {
            if let (Some(at), Some(_)) = pair {
                to_piano[at] = on;
            }
        }

        let mut pending = std::mem::take(&mut self.pending);
        self.pending = pending.split_off(pending.len().saturating_sub(steps(pass.waiting).len()));
        let keeps_focus = !pass.loses_focus();
        let own: Vec<_> = pending.iter().map(Arrived::delivered).collect();
        for (own, place) in side_by_side(&own, &delivered) {
            let press = place.map_or(Press::Framework, |at| if to_piano[at] { Press::Piano } else { Press::Other });
            if let Some(arrived) = own.map(|at| &mut pending[at]) {
                if keeps_focus && matches!(arrived.step, Step::Leaves) {
                    arrived.step = Step::LeavesForItsMenu;
                }
                self.follow(arrived, press, &mut changes);
            } else if let Some(place) = place {
                // The key-ups the framework asked macOS for, the control channel's keys, and what it held back.
                self.follow(&mut Arrived { is_late: true, ..Arrived::new(delivered[place], now) }, press, &mut changes);
            }
        }
        let to_come = std::mem::take(&mut self.pending);
        self.end_silent_keys(now, |held| to_come.iter().any(|arrived| arrived.shows(held.name)), &mut changes);
        self.pending = to_come;
        changes
    }

    /// Ends the notes of a frame that runs no pass, as in a hidden window.
    pub fn without_a_pass(&mut self, on: bool, now: f64) -> Vec<Change> {
        let mut changes = Vec::new();
        self.end_all_if(!on, &mut changes);
        let mut pending = std::mem::take(&mut self.pending);
        pending.iter_mut().for_each(|arrived| self.follow(arrived, Press::Waits, &mut changes));
        self.pending = pending;
        self.end_silent_keys(now, |_| false, &mut changes);
        changes
    }

    /// When to look at the keys again if no event comes before.
    pub fn next_look(&self) -> Option<f64> {
        self.held.iter().filter(|held| held.note.is_some() || !self.composing).filter_map(|held| held.up_by).reduce(f64::min)
    }

    fn follow(&mut self, arrived: &mut Arrived, press: Press, changes: &mut Vec<Change>) {
        let at = arrived.at;
        match arrived.step {
            Step::Key(event) if event.pressed => arrived.is_repeat = Some(self.press(event, press, arrived, changes)),
            Step::Key(event) => self.release(event.name, at, changes),
            Step::ClipboardUp(event) => self.expect_a_sign(at, |held| event.name.is(held.name)),
            Step::Clipboard(letter) => self.expect_a_sign(at, |held| held.up_by.is_some() && held.name.types(letter)),
            Step::Composing(true) => {
                // macOS doesn't tell the app of keys that come up while an input method composes text.
                self.composing = true;
                self.end_all_if(true, changes);
                self.expect_a_sign(at, |_| true);
            }
            Step::Composing(false) => {
                self.composing = false;
                // A key that is still down repeats as a key again.
                self.expect_a_sign(at, |held| held.up_by.is_some() && held.note.is_none());
            }
            Step::Leaves => self.leave(changes),
            Step::LeavesForItsMenu => self.expect_a_sign(at, |_| true),
        }
    }

    /// Plays a press for the piano, unless it is an auto-repeat. Returns whether it is one.
    fn press(&mut self, event: KeyEvent, press: Press, arrived: &Arrived, changes: &mut Vec<Change>) -> bool {
        let name = event.name;
        let Some(note) = typing_note(name.key, name.place) else { return false };
        if self.composing && arrived.is_repeat.is_none() {
            // The input method keeps the repeats: a key that was silent for long is pressed again.
            self.let_go(|held| held.name.is(name) && held.is_silent(arrived.at), changes);
        }
        let is_down = self.held.iter().any(|held| held.name.is(name));
        let was_held_back = arrived.is_late && press == Press::Piano && self.held.iter().any(|held| held.name.is(name) && held.may_come);
        let is_repeat = arrived.is_repeat.unwrap_or(is_down) && !was_held_back;
        let may_come = press == Press::Framework;
        if !is_repeat && press != Press::Waits {
            self.let_go(|held| held.name.is(name), changes);
            let plays = press == Press::Piano && !event.modifiers.any();
            let note = plays.then_some(loopcraft_project::ROOT_KEY + note);
            self.held.push(Held { name, note, up_by: None, may_come });
            changes.extend(note.map(|note| (note, true)));
        } else if !is_down {
            self.held.push(Held { name, note: None, up_by: None, may_come });
        } else if is_repeat {
            for held in self.held.iter_mut().filter(|held| held.name.is(name)) {
                // Its key-up will come.
                held.up_by = None;
                held.may_come &= !arrived.is_late;
            }
        }
        is_repeat
    }

    fn release(&mut self, name: Name, at: f64, changes: &mut Vec<Change>) {
        if name.place.is_none() {
            // A browser's key-ups for all keys once Ctrl comes up: each may still be down.
            self.expect_a_sign(at, |held| held.name.place.is_some() && name.ends(held.name));
            self.let_go(|held| held.name.place.is_none() && name.ends(held.name), changes);
        } else {
            self.let_go(|held| name.ends(held.name), changes);
        }
    }

    /// Counts the keys that `which` picks as down for now, though their key-up may not come.
    fn expect_a_sign(&mut self, at: f64, which: impl Fn(&Held) -> bool) {
        for held in self.held.iter_mut().filter(|held| which(held)) {
            held.up_by = Some(at + SIGN_SECS);
        }
    }

    /// Counts the keys without a sign for long as up, but not one that `shows` itself in an event to come.
    fn end_silent_keys(&mut self, now: f64, shows: impl Fn(&Held) -> bool, changes: &mut Vec<Change>) {
        let is_up = |held: &Held| held.is_silent(now) && !shows(held);
        if !self.composing {
            self.let_go(is_up, changes);
        } else {
            let ends = self.held.iter_mut().filter(|held| is_up(held)).filter_map(|held| held.note.take());
            changes.extend(ends.map(|note| (note, false)));
        }
    }

    /// Ends the notes of the keys that `which` picks, and forgets those keys.
    fn let_go(&mut self, which: impl Fn(&Held) -> bool, changes: &mut Vec<Change>) {
        changes.extend(self.held.extract_if(.., |held| which(held)).filter_map(|held| held.note).map(|note| (note, false)));
    }

    /// Lets every key go: they come up in the other window.
    fn leave(&mut self, changes: &mut Vec<Change>) {
        self.let_go(|_| true, changes);
        self.composing = false;
    }

    /// Ends every note, if `condition`. The keys stay down, so their auto-repeat starts none.
    fn end_all_if(&mut self, condition: bool, changes: &mut Vec<Change>) {
        if condition {
            self.held.iter_mut().for_each(|held| held.may_come = false);
            changes.extend(self.held.iter_mut().filter_map(|held| held.note.take()).map(|note| (note, false)));
        }
    }
}

/// What `event` means for the keys, after the event `before`.
fn step(before: Option<&Event>, event: &Event, late_paste: bool) -> Option<Step> {
    let step = match event {
        Event::Key { .. } => {
            let key = KeyEvent::of(event)?;
            if stands_for_a_repeat(before, key, late_paste) { Step::ClipboardUp(key) } else { Step::Key(key) }
        }
        Event::Ime(ImeEvent::Preedit { text, .. }) => Step::Composing(!text.is_empty()),
        Event::Ime(ImeEvent::Commit(_)) => Step::Composing(false),
        Event::WindowFocused(false) => Step::Leaves,
        _ => Step::Clipboard(clipboard_letter(event)?),
    };
    Some(step)
}

fn clipboard_letter(event: &Event) -> Option<Key> {
    match event {
        Event::Cut => Some(Key::X),
        Event::Copy => Some(Key::C),
        Event::Paste(_) | Event::PasteImage(_) => Some(Key::V),
        _ => None,
    }
}

/// Whether `key` is the key-up of an auto-repeat that egui-winit made the clipboard event `before` of.
fn stands_for_a_repeat(before: Option<&Event>, key: KeyEvent, late_paste: bool) -> bool {
    let has_its_event = before.and_then(clipboard_letter).is_some_and(|letter| key.name.types(letter));
    !key.pressed && key.modifiers.command && (has_its_event || late_paste && key.name.types(Key::V))
}

/// What `events` mean for the keys, as a pass gives them.
fn steps(events: &[Event]) -> Vec<Step> {
    events.iter().filter_map(|event| step(None, event, false)).collect()
}

/// Two lists of steps as one, in the order of both: for each step its place in `some`, in `others`, or in both.
/// Much can have come to a window while it was hidden, so this counts the steps instead of comparing them all.
fn side_by_side(some: &[Step], others: &[Step]) -> Vec<(Option<usize>, Option<usize>)> {
    // How many of each step are left in either list.
    let mut left: HashMap<Step, [usize; 2]> = HashMap::new();
    some.iter().for_each(|step| left.entry(*step).or_default()[0] += 1);
    others.iter().for_each(|step| left.entry(*step).or_default()[1] += 1);
    let mut pairs = Vec::with_capacity(some.len().max(others.len()));
    let (mut i, mut j) = (0, 0);
    while i < some.len() || j < others.len() {
        let is_added = others.get(j).is_some_and(|step| left[step][1] > left[step][0]);
        let (takes_one, takes_other) = if is_added { (false, true) } else { (i < some.len(), some.get(i) == others.get(j)) };
        pairs.push((takes_one.then_some(i), takes_other.then_some(j)));
        if takes_one {
            left.entry(some[i]).or_default()[0] -= 1;
            i += 1;
        }
        if takes_other {
            left.entry(others[j]).or_default()[1] -= 1;
            j += 1;
        }
    }
    pairs
}

/// The semitone above C5 that a key of the typing keyboard plays: `key` is the name the layout
/// gives it, `physical` its place on a US keyboard (none for a key sent by name, from the control
/// channel or a test: its name is its place). `None` for a key that plays nothing, and for a
/// keypad digit that moves the cursor with Num Lock off (it has a digit's place).
pub fn typing_note(key: egui::Key, physical: Option<egui::Key>) -> Option<u8> {
    use egui::Key as K;
    let moves = [K::ArrowDown, K::ArrowLeft, K::ArrowRight, K::ArrowUp, K::Home, K::End, K::PageUp, K::PageDown, K::Insert, K::Delete];
    if moves.contains(&key) {
        return None;
    }
    let key = physical.unwrap_or(key);
    const KEYS: [(K, u8); 25] = [
        (K::Z, 0),
        (K::S, 1),
        (K::X, 2),
        (K::D, 3),
        (K::C, 4),
        (K::V, 5),
        (K::G, 6),
        (K::B, 7),
        (K::H, 8),
        (K::N, 9),
        (K::J, 10),
        (K::M, 11),
        (K::Q, 12),
        (K::Num2, 13),
        (K::W, 14),
        (K::Num3, 15),
        (K::E, 16),
        (K::R, 17),
        (K::Num5, 18),
        (K::T, 19),
        (K::Num6, 20),
        (K::Y, 21),
        (K::Num7, 22),
        (K::U, 23),
        (K::I, 24),
    ];
    KEYS.iter().find(|(k, _)| *k == key).map(|&(_, offset)| offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Act {
        Press(Key),
        Release(Key),
        /// The auto-repeat of the last key pressed.
        Repeat,
        Ctrl(bool),
        /// An input method starts, or ends, composing text.
        Compose(bool),
        /// The window loses the focus, and every key comes up before it gets it back.
        Focus(bool),
        /// A second goes by, and the key that repeats does so all the while.
        Wait,
        /// A text field gets the focus, or loses it.
        Field(bool),
        /// A mouse button: what comes after it waits for the next frame.
        Click,
        /// Tab: it waits for the next frame with what comes after, if other events came before.
        Tab,
        /// The framework holds back what comes after for a frame, and doesn't tell.
        HoldBack,
    }

    /// What the platforms do differently.
    #[derive(Clone, Copy)]
    struct Platform {
        name: &'static str,
        /// Whether a key-up reaches the window while an input method composes text.
        key_up_while_composing: bool,
        /// Whether the Paste of Ctrl+V comes in a later frame, as on Wayland.
        late_paste: bool,
        /// Whether the keys keep their key events with Ctrl, and all get a key-up when it comes up.
        browser: bool,
    }

    /// What comes after an act.
    #[derive(Clone, Copy, Debug)]
    enum Then {
        /// The next act, in the same frame.
        Next,
        /// The end of a frame that runs a pass.
        Pass,
        /// The end of a frame of a hidden window, which runs none.
        Hidden,
    }

    /// A person at a keyboard, the window layer that turns keys into egui's events, and the typing keyboard.
    struct Desk {
        platform: Platform,
        /// What comes after each act, over and over.
        frames: &'static [Then],
        acts: usize,
        typing: TypingKeys,
        now: f64,
        batch: Vec<Event>,
        /// A Paste on its way.
        pasting: Option<Event>,
        /// The events that no pass got yet, and those of them that the framework holds back.
        kept: Vec<Event>,
        held_back: Vec<Event>,
        in_field: bool,
        down: Vec<Key>,
        repeating: Option<Key>,
        ctrl: bool,
        composing: bool,
        focused: bool,
        /// The keys the window layer sent as down, and those it made a clipboard event of since.
        sent: HashSet<Key>,
        clipped: HashSet<Key>,
        /// The keys pressed with Ctrl or into the input method. The window may hear of one first by its repeat
        /// after that, which is the same as a new press, so it may play then.
        untold: HashSet<Key>,
        may_play: Vec<Key>,
        may_start: usize,
        /// Whether a note lasted longer than it may after its key.
        late: bool,
        /// The keys that came up without a key-up, and since when nothing says that they may be down.
        unseen: HashMap<Key, f64>,
        /// The notes that started and ended, and those that should have.
        log: Vec<Change>,
        expected_log: Vec<Change>,
        /// The notes that sound, and since when each does without its key.
        sounding: HashMap<u8, Option<f64>>,
        starts: usize,
        /// The notes that sound, and how many started, had the window seen every key.
        expected: Vec<Key>,
        expected_starts: usize,
    }

    fn note(key: Key) -> u8 {
        loopcraft_project::ROOT_KEY + typing_note(key, Some(key)).expect("a piano key")
    }

    fn is_tab(event: &Event) -> bool {
        matches!(event, Event::Key { key: Key::Tab, .. })
    }

    /// Stands for what makes the framework hold back the events after it, such as a request of a screen reader.
    fn holds_back(event: &Event) -> bool {
        matches!(event, Event::PointerGone)
    }

    fn modifiers(ctrl: bool) -> Modifiers {
        if ctrl { Modifiers::COMMAND | Modifiers::CTRL } else { Modifiers::NONE }
    }

    impl Desk {
        fn new(platform: Platform, frames: &'static [Then]) -> Self {
            Self {
                platform,
                frames,
                acts: 0,
                typing: TypingKeys::default(),
                now: 0.0,
                batch: Vec::new(),
                pasting: None,
                kept: Vec::new(),
                held_back: Vec::new(),
                in_field: false,
                down: Vec::new(),
                repeating: None,
                ctrl: false,
                composing: false,
                focused: true,
                sent: HashSet::new(),
                clipped: HashSet::new(),
                untold: HashSet::new(),
                may_play: Vec::new(),
                may_start: 0,
                late: false,
                unseen: HashMap::new(),
                log: Vec::new(),
                expected_log: Vec::new(),
                sounding: HashMap::new(),
                starts: 0,
                expected: Vec::new(),
                expected_starts: 0,
            }
        }

        /// Whether a person can do `act` now.
        fn can(&self, act: Act) -> bool {
            // What else comes in the frame of a press held back can end its note too soon.
            let only_keys = !self.held_back.is_empty() || self.batch.iter().chain(&self.kept).any(holds_back);
            if only_keys && matches!(act, Act::Repeat | Act::Ctrl(_) | Act::Compose(_) | Act::Focus(_)) {
                return false;
            }
            match act {
                Act::Press(key) => self.focused && !self.down.contains(&key),
                Act::Release(key) => self.down.contains(&key),
                Act::Repeat => self.repeating.is_some(),
                Act::Ctrl(down) => self.focused && self.ctrl != down,
                Act::Compose(starts) => self.focused && self.composing != starts,
                Act::Focus(back) => self.focused != back,
                Act::Field(focus) => self.focused && self.in_field != focus,
                Act::Wait | Act::Click | Act::Tab => true,
                Act::HoldBack => !self.frames.iter().any(|then| matches!(then, Then::Hidden)),
            }
        }

        fn act(&mut self, act: Act) {
            match act {
                Act::Press(key) => {
                    if self.unseen.remove(&key).is_some_and(|since| self.now - since < SIGN_SECS) {
                        self.wait(false);
                    }
                    self.down.push(key);
                    self.repeating = Some(key);
                    if self.ctrl || self.composing {
                        self.untold.insert(key);
                    } else if !self.in_field {
                        self.expected.push(key);
                        self.expected_starts += 1;
                        self.expected_log.push((note(key), true));
                    }
                    self.send_press(key);
                }
                Act::Release(key) => {
                    self.down.retain(|down| *down != key);
                    self.repeating = self.repeating.filter(|repeating| *repeating != key);
                    self.expected.retain(|sounding| *sounding != key);
                    self.expected_log.push((note(key), false));
                    self.may_play.retain(|sounding| *sounding != key);
                    self.send_release(key);
                }
                Act::Repeat => self.repeating.into_iter().for_each(|key| self.send_press(key)),
                Act::Ctrl(down) => {
                    self.ctrl = down;
                    self.batch.push(Event::ModifiersChanged(modifiers(down)));
                    if self.platform.browser && !down {
                        self.let_all_go();
                    }
                }
                Act::Compose(starts) => {
                    self.composing = starts;
                    self.preedit(if starts { "ㅎ" } else { "" });
                    if starts {
                        self.expected.clear();
                        self.may_play.clear();
                    } else {
                        self.unseen.values_mut().for_each(|since| *since = self.now);
                    }
                }
                Act::Focus(back) => {
                    self.focused = back;
                    if !back {
                        (self.ctrl, self.composing, self.repeating) = (false, false, None);
                        for keys in [&mut self.sent, &mut self.clipped, &mut self.untold] {
                            keys.clear();
                        }
                        self.unseen.clear();
                        self.down.clear();
                        self.expected.clear();
                        self.may_play.clear();
                    }
                    self.batch.push(Event::WindowFocused(back));
                }
                Act::Wait => return self.wait(false),
                Act::Field(focus) => {
                    self.wait(false);
                    self.in_field = focus;
                    return;
                }
                Act::Click => {
                    let (pos, button) = (egui::Pos2::ZERO, egui::PointerButton::Primary);
                    self.batch.push(Event::PointerButton { pos, button, pressed: true, modifiers: modifiers(self.ctrl) });
                }
                Act::Tab => self.key(Key::Tab, true),
                Act::HoldBack => self.batch.push(Event::PointerGone),
            }
            match self.frames[self.acts % self.frames.len()] {
                Then::Next => {}
                Then::Pass => self.frame(false),
                Then::Hidden => self.frame(true),
            }
            self.acts += 1;
        }

        fn preedit(&mut self, text: &str) {
            self.batch.push(Event::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None }));
        }

        fn key(&mut self, key: Key, pressed: bool) {
            self.batch.push(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: modifiers(self.ctrl) });
        }

        /// What a browser sends when Ctrl comes up.
        fn let_all_go(&mut self) {
            for key in std::mem::take(&mut self.sent) {
                self.batch.push(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
                self.clipped.insert(key);
            }
        }

        /// A key going down or repeating, as egui-winit gives it. An input method keeps it.
        fn send_press(&mut self, key: Key) {
            if self.composing {
                return;
            }
            let clip = match key {
                Key::X => Some(Event::Cut),
                Key::C => Some(Event::Copy),
                Key::V => Some(Event::Paste(String::new())),
                _ => None,
            };
            let Some(clip) = clip.filter(|_| self.ctrl && !self.platform.browser) else {
                self.clipped.remove(&key);
                if self.untold.remove(&key) && !self.ctrl {
                    self.may_play.push(key);
                    self.may_start += 1;
                }
                self.sent.insert(key);
                return self.key(key, true);
            };
            if self.platform.late_paste && key == Key::V {
                self.pasting = Some(clip);
            } else {
                self.batch.push(clip);
            }
            if self.sent.remove(&key) {
                self.key(key, false);
            }
            self.clipped.insert(key);
        }

        fn send_release(&mut self, key: Key) {
            self.untold.remove(&key);
            if self.composing && !self.platform.key_up_while_composing {
                self.unseen.insert(key, self.now);
                return;
            }
            let clipped = self.clipped.remove(&key);
            if self.sent.remove(&key) || self.platform.browser {
                self.key(key, false);
                // It looks the same as the first repeat of Ctrl+V when the Paste comes later.
                if self.ctrl && key == Key::V && self.platform.late_paste {
                    self.unseen.insert(key, self.now);
                }
            } else if clipped {
                self.unseen.insert(key, self.now);
            }
        }

        fn frame(&mut self, hidden: bool) {
            self.now += 1.0 / 60.0;
            self.typing.read(&self.batch, self.focused, self.platform.late_paste, self.now);
            self.kept.append(&mut self.batch);
            self.batch.extend(self.pasting.take());
            let changes = if hidden {
                self.typing.without_a_pass(true, self.now)
            } else {
                let (delivered, waiting) = self.deliver();
                let unclaimed = if self.in_field { &[][..] } else { &delivered };
                let pass = Pass { events: &delivered, waiting: &waiting, focused: self.focused };
                let changes = self.typing.play(true, &pass, unclaimed, self.now);
                let again = Pass { events: &[], ..pass };
                assert_eq!(self.typing.play(true, &again, &[], self.now), [], "another pass of the frame");
                changes
            };
            for (note, on) in changes {
                let ends = self.sounding.remove(&note);
                assert_ne!(ends.is_some(), on, "a note starts and ends once");
                self.log.push((note, on));
                if on {
                    self.sounding.insert(note, None);
                    self.starts += 1;
                }
            }
            let waits = !self.kept.is_empty() || !self.held_back.is_empty();
            assert!(waits || self.typing.next_look().is_none_or(|at| at > self.now), "a look at the keys that finds nothing");
            let in_time = self.now - SIGN_SECS - 0.1;
            for (on, since) in &mut self.sounding {
                let has_its_key = self.expected.iter().chain(&self.may_play).any(|key| note(*key) == *on);
                *since = if has_its_key { None } else { since.or(Some(self.now)) };
                self.late |= since.is_some_and(|since| since < in_time);
            }
        }

        /// The events of a pass, and those that wait for the next one: after a click, and from a Tab on.
        fn deliver(&mut self) -> (Vec<Event>, Vec<Event>) {
            let click = self.kept.iter().position(|event| matches!(event, Event::PointerButton { .. })).map(|at| at + 1);
            let tab = self.kept.iter().skip(1).position(is_tab).map(|at| at + 1);
            let waiting = click.into_iter().chain(tab).min().map_or(Vec::new(), |at| self.kept.split_off(at));
            let mut delivered = std::mem::take(&mut self.held_back);
            delivered.append(&mut self.kept);
            self.kept.clone_from(&waiting);
            if let Some(at) = delivered.iter().position(holds_back) {
                self.held_back = delivered.split_off(at + 1);
            }
            // The framework reads what an input method composes from them itself.
            delivered.retain(|event| !matches!(event, Event::Ime(_)));
            if self.in_field {
                // Its editor takes the presses from the pass, and sometimes the key-ups.
                let takes_key_ups = self.acts.is_multiple_of(2);
                delivered.retain(|event| !matches!(event, Event::Key { pressed, .. } if *pressed || takes_key_ups));
            }
            (delivered, waiting)
        }

        /// Lets a second go by. A note can end then with its key down, if its key-up won't come and it doesn't repeat.
        fn wait(&mut self, hidden: bool) {
            self.frame(hidden);
            while !hidden && !(self.kept.is_empty() && self.held_back.is_empty()) {
                self.frame(false);
            }
            for _ in 0..10 {
                self.now += 0.08;
                self.repeating.into_iter().for_each(|key| self.send_press(key));
                self.frame(hidden);
            }
            let shows = |key: &Key| !self.clipped.contains(key) || self.repeating == Some(*key);
            let (sure, unsure): (Vec<Key>, Vec<Key>) = self.expected.iter().partition(|key| shows(key));
            self.expected = sure;
            self.may_play.extend(unsure);
        }

        /// Checks what sounds in the end, and what did before.
        fn check(mut self, acts: &[Act]) {
            if matches!(self.frames[self.acts.wrapping_sub(1) % self.frames.len()], Then::Hidden) {
                self.wait(true);
            }
            self.wait(false);
            let case = format!("{acts:?}, {}, {:?}", self.platform.name, self.frames);
            let missing: Vec<_> = self.expected.iter().filter(|key| !self.sounding.contains_key(&note(**key))).collect();
            assert!(missing.is_empty(), "{case}: {missing:?} ended too soon");
            assert!(!self.late, "{case}: a note stays on");
            let is_told = |act: &Act| matches!(act, Act::Press(_) | Act::Release(_) | Act::Repeat | Act::Click | Act::Tab | Act::Wait);
            if acts.iter().all(is_told) && !self.frames.iter().any(|then| matches!(then, Then::Hidden)) {
                assert_eq!(self.log, self.expected_log, "{case}: the notes in their order");
            }
            let starts = self.expected_starts..=self.expected_starts + self.may_start;
            assert!(starts.contains(&self.starts), "{case}: {} notes started, not {starts:?}", self.starts);
        }
    }

    /// Runs `check` with every order of up to `left` more acts.
    fn every_order(acts: &mut Vec<Act>, all: &[Act], left: usize, check: &mut impl FnMut(&[Act]) -> bool) {
        for act in all {
            acts.push(*act);
            if check(acts) && left > 1 {
                every_order(acts, all, left - 1, check);
            }
            acts.pop();
        }
    }

    const LINUX: Platform = Platform { name: "Linux", key_up_while_composing: true, late_paste: false, browser: false };
    const WAYLAND: Platform = Platform { name: "Wayland", key_up_while_composing: true, late_paste: true, browser: false };
    const MACOS: Platform = Platform { name: "macOS", key_up_while_composing: false, late_paste: false, browser: false };
    const BROWSER: Platform = Platform { name: "a browser", key_up_while_composing: true, late_paste: false, browser: true };

    /// Checks every order of `length` of the acts `all`, on every platform and with the events cut into frames in
    /// several ways. Gives how many there were.
    fn check_every_order(all: &[Act], length: usize) -> usize {
        use Then::{Hidden, Next, Pass};
        let frames: [&[Then]; 6] = [&[Pass], &[Next], &[Hidden], &[Next, Pass], &[Pass, Hidden, Hidden, Hidden], &[Hidden, Next, Pass]];
        let mut runs = 0;
        for platform in [LINUX, WAYLAND, MACOS, BROWSER] {
            for frames in frames {
                every_order(&mut Vec::new(), all, length, &mut |acts| {
                    let mut desk = Desk::new(platform, frames);
                    for act in acts {
                        if !desk.can(*act) {
                            return false;
                        }
                        desk.act(*act);
                    }
                    desk.check(acts);
                    runs += 1;
                    true
                });
            }
        }
        runs
    }

    #[test]
    fn a_note_starts_and_ends_once_with_its_key_in_every_order_of_events() {
        use Act::{Click, Compose, Ctrl, Field, Focus, HoldBack, Press, Release, Repeat, Tab, Wait};
        for clip in [Key::X, Key::V] {
            let keys = [Press(Key::Z), Release(Key::Z), Press(clip), Release(clip), Repeat, Ctrl(true), Ctrl(false)];
            let others = [Compose(true), Compose(false), Focus(false), Focus(true), Wait];
            assert!(check_every_order(&[&keys[..], &others].concat(), 5) > 100_000);
            assert!(check_every_order(&[&keys[..], &others, &[Field(true), Field(false), Click, Tab, HoldBack]].concat(), 4) > 50_000);
        }
    }

    #[test]
    fn a_note_starts_and_ends_once_with_its_key_in_long_orders_of_events() {
        use Act::{Compose, Ctrl, Focus, HoldBack, Press, Release, Repeat, Tab, Wait};
        let (z, x, v) = (Key::Z, Key::X, Key::V);
        let orders: [(Platform, &[Then], &[Act]); 7] = [
            // X comes up unseen, long before Ctrl does.
            (LINUX, &[Then::Pass], &[Press(x), Ctrl(true), Repeat, Release(x), Wait, Ctrl(false), Press(x)]),
            // The framework splits a batch twice.
            (LINUX, &[Then::Next], &[Press(z), Release(z), Tab, Press(x), Release(x), Tab, Press(v)]),
            (LINUX, &[Then::Next], &[Press(z), Release(z), HoldBack, Press(x), Release(x), HoldBack, Press(v)]),
            // The window gets a key again that it took for one still down.
            (LINUX, &[Then::Hidden], &[Press(v), Ctrl(true), Release(v), Ctrl(false), Press(v), Ctrl(true), Release(v)]),
            (MACOS, &[Then::Hidden], &[Press(z), Compose(true), Release(z), Compose(false), Press(z), Focus(false)]),
            // Ctrl comes up in another window.
            (MACOS, &[Then::Pass], &[Ctrl(true), Focus(false), Focus(true), Press(z), Compose(true), Release(z), Compose(false), Wait, Press(z)]),
            (WAYLAND, &[Then::Pass], &[Press(v), Ctrl(true), Repeat, Wait, Wait, Ctrl(false), Repeat, Release(v), Press(v)]),
        ];
        for (platform, frames, acts) in orders {
            let mut desk = Desk::new(platform, frames);
            for act in acts {
                assert!(desk.can(*act), "{act:?} in {acts:?}");
                desk.act(*act);
            }
            desk.check(acts);
        }
    }

    #[test]
    fn a_note_whose_key_came_up_unseen_does_not_wait_for_ctrl() {
        let acts = [Act::Press(Key::X), Act::Ctrl(true), Act::Repeat, Act::Release(Key::X), Act::Ctrl(false)];
        let mut desk = Desk::new(LINUX, &[Then::Pass]);
        for act in acts {
            desk.now += 0.25;
            desk.act(act);
        }
        desk.check(&acts);
    }

    fn key(key: Key, place: Key, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: Some(place), pressed, repeat: false, modifiers }
    }

    fn all_of(events: &[Event]) -> Pass<'_> {
        Pass { events, waiting: &[], focused: true }
    }

    /// Runs a pass for each of `frames`, whose events all reach it, and gives the notes of each.
    fn play_frames(frames: &[Vec<Event>]) -> Vec<Vec<Change>> {
        let mut typing = TypingKeys::default();
        let frames = frames.iter().zip(1..).map(|(events, frame)| {
            let now = f64::from(frame) / 60.0;
            typing.read(events, true, false, now);
            typing.play(true, &all_of(events), events, now)
        });
        frames.collect()
    }

    #[test]
    fn a_digit_ends_its_note_though_the_keypad_sends_the_key_up() {
        // Both are down, and egui-winit sends one key-up for them, when the last one comes up.
        let (digit, keypad) = (Key::Num2, Key::Numpad2);
        let [digit_down, keypad_down] = [digit, keypad].map(|place| key(digit, place, true, Modifiers::NONE));
        let up = key(digit, keypad, false, Modifiers::NONE);
        let note = note(digit);
        assert_eq!(play_frames(&[vec![digit_down.clone()], vec![keypad_down.clone()], vec![up.clone()]]), [vec![(note, true)], vec![], vec![(note, false)]]);
        assert_eq!(play_frames(&[vec![keypad_down], vec![digit_down], vec![up]]), [vec![], vec![(note, true)], vec![(note, false)]]);
    }

    #[test]
    fn a_note_lasts_through_ctrl_on_a_layout_that_types_other_letters_with_it() {
        // Dvorak with the QWERTY shortcuts of macOS: the key in the place of X types Q, and cuts with Cmd.
        let (down, command) = (key(Key::Q, Key::X, true, Modifiers::NONE), modifiers(true));
        let repeat = vec![Event::Cut, key(Key::Q, Key::X, false, command)];
        let ctrl = |down| Event::ModifiersChanged(modifiers(down));
        let up = key(Key::Q, Key::X, false, Modifiers::NONE);
        let frames = [vec![down.clone()], vec![ctrl(true)], repeat, vec![Event::Cut], vec![ctrl(false)], vec![down], vec![up]];
        let note = note(Key::X);
        assert_eq!(play_frames(&frames).concat(), [(note, true), (note, false)]);
    }

    #[test]
    fn a_key_up_that_the_framework_adds_does_not_take_the_next_note() {
        // macOS keeps the key-up to itself while composing, the framework asks for it, and the key is tapped again.
        let [down, up] = [true, false].map(|pressed| key(Key::Z, Key::Z, pressed, Modifiers::NONE));
        let composing = |text: &str| Event::Ime(ImeEvent::Preedit { text: text.into(), active_range_chars: None });
        let mut typing = TypingKeys::default();
        let mut changes = Vec::new();
        for (now, events) in [(0.1, vec![down.clone()]), (0.2, vec![composing("ㅎ")]), (0.3, vec![composing("")]), (0.4, vec![down.clone(), up.clone()])] {
            typing.read(&events, true, false, now);
            let added = (events.len() == 2).then(|| up.clone());
            let delivered: Vec<_> = added.into_iter().chain(events).collect();
            changes.extend(typing.play(true, &all_of(&delivered), &delivered, now));
        }
        let note = note(Key::Z);
        assert_eq!(changes, [(note, true), (note, false), (note, true), (note, false)]);
    }

    #[test]
    fn a_note_lasts_while_the_framework_shows_a_menu_in_a_window_of_its_own() {
        let [down, up] = [true, false].map(|pressed| key(Key::Z, Key::Z, pressed, Modifiers::NONE));
        // The pass doesn't hear that the window lost the focus.
        for (hidden, expected) in [(true, vec![(note(Key::Z), true)]), (false, vec![(note(Key::Z), true), (note(Key::Z), false)])] {
            let mut typing = TypingKeys::default();
            let mut changes = Vec::new();
            for (now, events) in [(0.1, vec![down.clone()]), (0.2, vec![Event::WindowFocused(false)]), (0.3, vec![Event::WindowFocused(true)])] {
                let focused = events != [Event::WindowFocused(false)];
                typing.read(&events, focused, false, now);
                let events = if focused || !hidden { events } else { Vec::new() };
                changes.extend(typing.play(true, &Pass { events: &events, waiting: &[], focused: focused || hidden }, &events, now));
            }
            if hidden {
                typing.read(std::slice::from_ref(&down), true, false, 0.4);
                changes.extend(typing.play(true, &all_of(std::slice::from_ref(&down)), std::slice::from_ref(&down), 0.4));
            }
            assert_eq!(changes, expected, "hidden {hidden}");
            typing.read(std::slice::from_ref(&up), true, false, 2.0);
            changes.extend(typing.play(true, &all_of(std::slice::from_ref(&up)), &[], 2.0));
            assert_eq!(changes, [(note(Key::Z), true), (note(Key::Z), false)], "hidden {hidden}");
        }
    }

    #[test]
    fn a_key_plays_again_after_a_composition_whose_end_is_not_told() {
        let [down, up] = [true, false].map(|pressed| key(Key::Z, Key::Z, pressed, Modifiers::NONE));
        let composing = Event::Ime(ImeEvent::Preedit { text: "ㅎ".into(), active_range_chars: None });
        let mut typing = TypingKeys::default();
        let mut changes = Vec::new();
        for (now, event) in [(0.1, down.clone()), (0.2, composing), (2.0, down), (2.1, up)] {
            typing.read(std::slice::from_ref(&event), true, false, now);
            changes.extend(typing.play(true, &all_of(std::slice::from_ref(&event)), std::slice::from_ref(&event), now));
        }
        let note = note(Key::Z);
        assert_eq!(changes, [(note, true), (note, false), (note, true), (note, false)]);
    }

    #[test]
    fn a_press_held_back_plays_however_often_its_key_repeats_meanwhile() {
        let x = key(Key::X, Key::X, true, Modifiers::NONE);
        for repeats in [0, 1, 32, 33, 1000] {
            let mut typing = TypingKeys::default();
            typing.read(std::slice::from_ref(&x), true, false, 0.1);
            assert_eq!(typing.play(true, &all_of(&[]), &[], 0.1), []);
            typing.read(&vec![x.clone(); repeats], true, false, 0.2);
            let all = vec![x.clone(); repeats + 1];
            assert_eq!(typing.play(true, &all_of(&all), &all, 0.2), [(note(Key::X), true)], "{repeats} repeats");
        }
    }

    #[test]
    fn the_events_of_a_long_time_are_matched_fast() {
        let event = |at: usize| Event::Key { key: Key::ALL[at % 7], physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let own: Vec<_> = (0..200_000).map(event).collect();
        // The framework took two, far apart, and added a key-up.
        let mut delivered = own.clone();
        delivered.remove(199_899);
        delivered.remove(100);
        delivered.insert(0, key(Key::Z, Key::Z, false, Modifiers::NONE));
        let pairs = side_by_side(&steps(&own), &steps(&delivered));
        assert_eq!((pairs[0], pairs[100], pairs.len()), ((None, Some(0)), (Some(99), Some(100)), own.len() + 1));
        assert_eq!(pairs.iter().filter(|(own, place)| own.is_some() && place.is_some()).count(), own.len() - 2);
        assert!(pairs.is_sorted_by_key(|(own, _)| own.unwrap_or(0)));
    }
}
