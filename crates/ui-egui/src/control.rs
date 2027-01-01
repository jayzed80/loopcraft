//! The control channel: how agents (the MCP server, the CLI bridge, the snapshot harness) drive
//! the running UI. Every connection signs in first with the control token: `loopcraft --control
//! <port>` prints the one it generated, `--control-token-file <file>` fixes one. Methods:
//!
//! | Method | Params | Result |
//! |---|---|---|
//! | `engine.execute` | `command`, `params?` | the command's result |
//! | `engine.actWithin` | `command`, `params?`, `read_roots`, `write_roots` | as `engine.execute`, the files it reads and writes held to those folders |
//! | `engine.executeWithin` | `command`, `params?`, `read_roots` | as `engine.execute`, the files it reads held to those folders; it writes none |
//! | `engine.commands` | | every command: id, label, menu, shortcut, params |
//! | `engine.inspect` | | project, selection, transport, view, file state, meters |
//! | `ui.widgets` | `prefix?` | automation key (`id`) and rect (`x`, `y`, `w`, `h`) of every control in the window's access tree; `value`, where a control has one, is what a screen reader is told of it (`+3.2 dB` on a fader or a peak read-out, `Position: 5:01:00` on the transport's display, `Voices: 3` in the performance monitor, a knob's setting in its units); `hint: false` on a control that shows nothing in the hint bar |
//! | `ui.click` | `id` (an automation key) or `x`,`y`; `button?` (primary or left, secondary or right, middle), `double?` or `count?` (2 is a double click), `hold?`, modifiers | `x`, `y` of the requested point or control centre after a successful click |
//! | `ui.pointer_down`, `ui.pointer_up` | `id` or `x`,`y`; `button?`, modifiers | press or release across settled frames |
//! | `ui.move` | `id` or `x`,`y`; `rest?` | moves the pointer there without pressing and returns its `x`, `y` |
//! | `ui.drag` | `from`, `to` (each an id, `[x, y]` or a point object), `steps?`, `button?`, modifiers | |
//! | `ui.scroll` (or `ui.wheel`) | `id` or `x`,`y`; `dx?`, `dy?`, `unit?`, modifiers | |
//! | `ui.key` | `key`, `action?` (press, down, up), `hold?`, modifiers | a key that goes `down` (or is held) comes up with `action: up` or `ui.release` |
//! | `ui.release` | `button?` or `key?` | |
//! | `ui.text` (or `ui.type`) | `text` | |
//! | `ui.focus`, `ui.drop`, `ui.ime`, `ui.capsLock` | as the framework's input methods take them | |
//! | `ui.find` | `name`, `role?`, `within?`, `index?` | the control's description from the access tree |
//! | `ui.dock.apply` | `action` | the panels the action closed |
//! | `ui.dialog.set`, `ui.dialog.confirm`, `ui.dialog.cancel` | `dialog` (`top` or an id), `field`/`value`, `choice?` | |
//! | `ui.actWithin` | `method` (one of the `ui.*` above, or `ui.screenshot`), `params?`, `read_roots`, `write_roots` | as that method; the files read and written while its input plays, and by what then waits for a chooser, a question or a render, are held to those folders; recovery copies are left to the user |
//! | `ui.pick` | one of `files`, `folder`, `save`, `cancel` | answers the open file chooser |
//! | `ui.screenshot` | `path?`, `region?` | a PNG of the window, written to `path` or inlined as base64 |
//! | `harness.advance` | `seconds` (up to 60) | plays that much of the song into nothing, and renders that much of each background job a frame is the clock of: `tick`, `playing` |
//!
//! The `ui.*` input methods are the framework's (craft-automation's `synthetic`): input is queued
//! and plays back over the following passes, one step a pass, exactly as a person's input would
//! arrive, and the reply comes once the app has processed all of it. Modifiers are the booleans
//! `ctrl`, `shift`, `alt`, `command`. The methods and parameters above that the framework spells
//! otherwise (`ui.text`, `ui.scroll`, `ui.pointer_down`, `ui.pointer_up`, `double`, `action`, a
//! drag's points as ids or `[x, y]`) are this protocol's own and are read into the framework's.
//!
//! A click by key goes to the control's own action when the control declares it (its click, or
//! its context menu for the secondary button); on a control that declares none it is a press at
//! the control's centre, as a person's click is.
//!
//! `harness.advance` is the clock of a host without an audio device (the snapshot harness, tests):
//! there nothing moves the playhead, so recording, automation and the meters stand still until it
//! is called. With a device running it skips the song ahead. What follows the playhead is read once
//! a frame: while recording, advance by less than the pattern at a time, so a wrap is seen.
//!
//! A request by key for a control the window does not show yet is brought into it first: an entry
//! of the main menu (`menu.<name>.…`) opens its menu, and a row of the scripts output, the welcome
//! window or the log (`scripts.<n>`, `welcome.<column>.<n>`, `log.<n>`) is scrolled into its list.
//! The request waits that one pass, then runs; a key still missing is an error. A control that is
//! in the window but scrolled out of sight is scrolled to by the click itself.
//!
//! Requests are answered in the app's frames. One that no frame takes on in time (the window isn't
//! being drawn: minimised, hidden, the screen off or locked) is answered with the reason and never
//! carried out late; the framework's channel keeps those deadlines (`craft::automation::control`).
//!
//! # Ids of menus and lists
//!
//! The entries of an open menu or list are controls too, listed by `ui.widgets` while it is open:
//!
//! | What | Id | Example |
//! |---|---|---|
//! | The right-click (or click) menu of a control, or of the row or strip it is in | `<control>.menu.<item>` | `rack.0.menu.rotateLeft`, `mixer.3.menu.color5`, `playlist.track2.menu.rename`, `pattern.picker.menu.mergeWithNext`, `playlist.marker.<id>.menu.loop`, `mixer.slot1.menu.reverb`, `plugin.Channel(0).presets.menu.<preset>` |
//! | An entry of a submenu of such a menu | `<control>.menu.<submenu>.<item>`, after a click on `<control>.menu.<submenu>` | `mixer.slot0.menu.replace.delay` |
//! | The rows of a drop-down | `<control>.<n>`, counted from 0 | `piano.channel.2`, `pattern.picker.1` |
//! | The lines of the welcome window, by column (`start`, `recent`, `learn`) | `welcome.<column>.<n>` | `welcome.learn.0` |
//! | The main menu bar | `menu.<name>` | `menu.file`, `menu.help` |
//! | A command in the main menu | `menu.<command id>` | `menu.file.save`, `menu.view.mixer` |
//! | A submenu of the main menu | `menu.<name>.sub.<submenu>` | `menu.file.sub.export` |
//! | An instrument in the Add menu, a link in the Help menu | `menu.add.<kind>`, `menu.<link id>` | `menu.add.pluck`, `menu.help.discord` |
//!
//! `<item>` is the entry's label in camel case (`Rotate left` is `rotateLeft`), or the id of what
//! it stands for (a plugin kind, `color<n>`). The menus of an editor's grid are not named after one
//! control, because they belong to whatever was clicked there: a clip's menu in the playlist is
//! `playlist.menu.<item>`, an automation point's `playlist.point.<item>`, and the piano roll's
//! (its Tools key and a right-click on empty space) `piano.menu.<item>`. The piano roll's View key
//! lists its entries as `piano.view.<item>`.

use std::collections::HashMap;

use craft::automation::access::{NO_TREE, NodeTarget, access_method, node_rect, resolve};
use craft::automation::control::{ControlChannel, ControlRequest, Reply};
use craft::automation::dialogs::dialog_reply;
use craft::automation::files::pick_method;
use craft::automation::screenshot::{Finished, ScreenshotParams, settle_ms};
use craft::automation::synthetic::{Click, ClickTarget, Move, input_method, is_input_method};
use craft::behavior::PointerButton;
use craft::ui::runtime::egui::access::{Declared, is_control};
use craft::ui::runtime::motion;
use craft::ui::runtime::windows::{Released, WindowHost};
use egui::{Modifiers, ViewportId};
use loopcraft_engine::destination::Destination;
use serde_json::{Value, json};

use craft_mcp::roots::Roots;

use crate::LoopcraftApp;

/// The framework control channel the app answers on, the running server that feeds it (held so the
/// server stops when the app drops) and the scripted request held until its answer can be given.
pub(crate) struct Control {
    channel: ControlChannel,

    #[cfg(not(target_arch = "wasm32"))]
    _listening: Option<craft::automation::server::Listening>,
    held: Option<Asked>,
    /// While input is taken in, and what it leads to: how many passes ran to their end since all of it
    /// was processed.
    settled: Option<u8>,
    /// The folders that this input is held to, or the last there was: what it left held down is let go
    /// under them too.
    input_grants: Option<Roots>,
    /// Counts the screenshots admitted, so each `Reply::screenshot` token differs from every pending capture's.
    shots: u64,
    /// The folders each pending screenshot, by its token, is held to: it is written in a later pass.
    shot_grants: HashMap<u64, Option<Roots>>,
}

/// A request, and the folders that what it does may read from and write to: `ui.actWithin` names them.
struct Asked {
    request: ControlRequest,
    grants: Option<Roots>,
}

/// The method that carries another and the folders it is held to. A bridge that holds an agent to
/// file grants sends this: an app too old to know it refuses, rather than acts unchecked.
const ACT_WITHIN: &str = "ui.actWithin";

/// The passes to the end of all that input leads to, the one that processed it included: a shortcut
/// runs, a dialog closes and a chooser answers in a later one.
const SETTLING_PASSES: u8 = 3;

/// Whether `method` does something in later passes, as a person would: all others are done once answered.
fn acts(method: &str) -> bool {
    method.starts_with("ui.") && !matches!(method, "ui.widgets" | "ui.screenshot" | "ui.find")
}

/// Whether `ui.actWithin` can carry `method`. An answer of `ui.pick` waits for the next chooser,
/// whoever opens that and whenever.
fn is_held(method: &str) -> bool {
    method == "ui.screenshot" || acts(method) && !matches!(method, ACT_WITHIN | "ui.pick")
}

/// The folders `request` is held to, where it names them.
fn grants(request: &ControlRequest) -> Result<Option<Roots>, String> {
    if request.method != ACT_WITHIN {
        return Ok(None);
    }
    loopcraft_engine::grants_in(&request.params).map(Some)
}

/// Whether `request`, or the one it carries, [`acts`] and is held to other folders than `roots`.
fn acts_beside(request: &ControlRequest, roots: Option<&Roots>) -> bool {
    let carried = request.params["method"].as_str().filter(|_| request.method == ACT_WITHIN);
    acts(carried.unwrap_or(&request.method)) && !grants(request).is_ok_and(|own| own.as_ref() == roots)
}

/// Lets go of all that input holds down, and says whether that is still to be done.
fn release_held(host: &WindowHost) -> bool {
    if host.injected_idle() {
        host.inject_release(WINDOW, None, Released::All);
    }
    !host.injected_idle()
}

impl Asked {
    /// Takes the method that `ui.actWithin` carries out of it. An error gives the request back.
    fn of(mut request: ControlRequest) -> Result<Asked, (ControlRequest, String)> {
        let grants = match grants(&request) {
            Ok(None) => return Ok(Asked { request, grants: None }),
            Ok(grants) => grants,
            Err(why) => return Err((request, why)),
        };
        let method = request.params["method"].as_str().filter(|method| is_held(method));
        let Some(method) = method.map(str::to_owned) else {
            return Err((request, "'method' must be a ui method that acts at once, or ui.screenshot".into()));
        };
        (request.method, request.params) = (method, request.params["params"].take());
        Ok(Asked { request, grants })
    }
}

/// The most `harness.advance` plays in one request.
const MAX_ADVANCE_SECS: f64 = 60.0;

/// The window the control channel drives: the app's main window.
const WINDOW: ViewportId = ViewportId::ROOT;

/// The lists whose rows exist only while they are scrolled into view, by the prefix of their keys.
const LIST_ROWS: [&str; 4] = ["scripts.", "welcome.", "log.", "midiImport.parts."];

/// Shortcut cells are virtual rows keyed by a command, including parameterized script commands.
pub(crate) const SHORTCUT_CELL: &str = "settings.keyboard.cell.";

/// How a control that a request names by key, and that the window's tree lacks, comes into it.
enum Reveal {
    /// An entry of the main menu: its menu title (`menu.<name>`), which the window shows, is clicked.
    Menu(String),
    /// A shortcut cell or a row of one of the [`LIST_ROWS`] lists: the list scrolls to it ([`Control::revealing`]).
    Row,
    /// A control of mixer strip `n` (`mixer.<n>.…`) scrolled out of the strip row: the row scrolls to it
    /// (`mixer::State::reveal`), and the request waits while it is on its way (`mixer::State::revealing`).
    Strip(usize),
}

impl Reveal {
    /// The way `key` is revealed, from its shape alone: `menu.file.save` opens `menu.file`, and a key
    /// of a [`LIST_ROWS`] list that ends in a row number (`welcome.learn.0`, `log.12`) is a row.
    fn of(key: &str) -> Option<Reveal> {
        if let Some(rest) = key.strip_prefix("menu.") {
            let (name, _) = rest.split_once('.')?;
            return Some(Reveal::Menu(format!("menu.{name}")));
        }
        if let Some(rest) = key.strip_prefix("mixer.") {
            let (n, _) = rest.split_once('.')?;
            return n.parse().ok().map(Reveal::Strip);
        }
        if key.starts_with(SHORTCUT_CELL) {
            return Some(Reveal::Row);
        }
        let row = key.rsplit('.').next().is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        (row && LIST_ROWS.iter().any(|prefix| key.starts_with(prefix))).then_some(Reveal::Row)
    }
}

/// LoopCraft has no document canvas: no point is given in document coordinates.
fn no_document(_page: usize, _at: egui::Pos2) -> Option<egui::Pos2> {
    None
}

/// The reveal `request` needs: it is an input request that names a control by key, the window's tree
/// lacks that key, and the key has a way in (for a menu entry, a menu title the tree has). `None`
/// lets the request run as it is, and a key still missing is the framework's error.
fn needs_reveal(request: &ControlRequest, host: &WindowHost) -> Option<Reveal> {
    if !is_input(request) {
        return None;
    }
    let Ok(Some(NodeTarget::Key(key))) = NodeTarget::from_params(&request.params) else { return None };
    let tree = host.access_tree_view(WINDOW)?;
    if !tree.find_key(&key).is_empty() {
        return None;
    }
    match Reveal::of(&key)? {
        Reveal::Menu(title) => (!tree.find_key(&title).is_empty()).then_some(Reveal::Menu(title)),
        reveal @ (Reveal::Row | Reveal::Strip(_)) => Some(reveal),
    }
}

/// The input methods of this protocol that the framework's input methods name otherwise.
const PROTOCOL_INPUT: [&str; 4] = ["ui.text", "ui.scroll", "ui.pointer_down", "ui.pointer_up"];

/// Whether `request` is input: a framework input method or one of [`PROTOCOL_INPUT`].
fn is_input(request: &ControlRequest) -> bool {
    is_input_method(request) || PROTOCOL_INPUT.contains(&request.method.as_str())
}

/// The reply of an input method: queued input replies once the app has processed it. `None` for
/// a method that is not an input method.
fn input_reply(method: &str, params: &Value, host: &WindowHost) -> Option<Reply> {
    let (driver, params) = match driver_request(method, params, host) {
        Ok(request) => request,
        Err(error) => return Some(Reply::from_result(Err(error))),
    };
    Some(match input_method(driver, &params, host, WINDOW, &no_document)? {
        Ok(()) => match requested_point(method, &params, host) {
            Some(at) => Reply::AfterInputWith(json!({"x": at.x, "y": at.y})),
            None => Reply::AfterInput,
        },
        Err(error) => Reply::from_result(Err(error)),
    })
}

/// Report the point at dispatch, before a click changes the target's layout. A node action
/// (which need not move the pointer) reports its centre when the node has a screen rect.
fn requested_point(method: &str, params: &Value, host: &WindowHost) -> Option<egui::Pos2> {
    let at = match method {
        "ui.move" => Move::from_params(params).ok()?.at,
        "ui.click" => match Click::from_params(params).ok()?.target {
            ClickTarget::At(at) => at,
            ClickTarget::Node(node) => return Some(node_rect(host, WINDOW, &node).ok()?.center()),
            _ => return None,
        },
        _ => return None,
    };
    at.resolve_with_nodes(&no_document, &|target| target.rect(host, WINDOW), &|node| node_rect(host, WINDOW, node)).ok()
}

/// The framework input request (`synthetic::input_method`'s method and params) that an input
/// request of this protocol is; a method that is no input passes through unchanged, and
/// `input_method` declines it.
fn driver_request<'a>(method: &'a str, params: &Value, host: &WindowHost) -> Result<(&'a str, Value), String> {
    let mut p = params.clone();
    // Existing LoopCraft scripts spell the platform shortcut modifier "ctrl".
    // Preserve explicit Craft combinations, including physical Control on a Mac.
    if let Some(fields) = p.as_object_mut()
        && !fields.contains_key("modifiers")
        && !fields.contains_key("command")
        && fields.get("ctrl") == Some(&Value::Bool(true))
    {
        fields.remove("ctrl");
        fields.insert("command".into(), Value::Bool(true));
    }
    if let Some(fields) = p.as_object_mut()
        && fields.get("button").and_then(Value::as_str) == Some("primary")
    {
        fields.insert("button".into(), json!("left"));
    }
    Ok(match method {
        "ui.text" => ("ui.type", p),
        "ui.scroll" => ("ui.wheel", p),
        // A held press at a node is pressed at its place.
        "ui.pointer_down" => ("ui.click", with(p, "hold", json!(true))),
        "ui.pointer_up" => {
            if p.get("button").is_none() {
                p = with(p, "button", json!("left"));
            }
            // A release takes no modifiers: they come up with the button.
            if let Some(fields) = p.as_object_mut() {
                for flag in ["modifiers", "shift", "alt", "command", "ctrl"] {
                    fields.remove(flag);
                }
            }
            ("ui.release", p)
        }
        "ui.click" => {
            let double = p.as_object_mut().and_then(|fields| fields.remove("double"));
            if double.as_ref().and_then(Value::as_bool) == Some(true) {
                p = with(p, "count", json!(2));
            }
            (method, by_own_action_or_at_centre(p, host))
        }
        "ui.key" => match p.as_object_mut().and_then(|fields| fields.remove("action")) {
            None => (method, p),
            Some(action) => match action.as_str() {
                Some("press") => (method, p),
                Some("down") => (method, with(p, "hold", json!(true))),
                Some("up") => ("ui.release", json!({"key": p.get("key").cloned().unwrap_or(Value::Null)})),
                _ => return Err(format!("action {action} is not press, down or up")),
            },
        },
        "ui.drag" => {
            for end in ["from", "to"] {
                let point = match p.get(end) {
                    Some(Value::String(id)) => json!({"id": id}),
                    Some(Value::Array(xy)) => json!({"x": xy.first().cloned().unwrap_or(Value::Null), "y": xy.get(1).cloned().unwrap_or(Value::Null)}),
                    _ => continue,
                };
                p = with(p, end, point);
            }
            (method, p)
        }
        _ => (method, p),
    })
}

/// A click by key on a control that does not declare what the click asks of it (its click, or its
/// context menu for the secondary button) is a press at the control's centre, as a person's is: the
/// framework presses a node's place when the request names a fraction of it.
fn by_own_action_or_at_centre(p: Value, host: &WindowHost) -> Value {
    let Ok(Some(target)) = NodeTarget::from_params(&p) else { return p };
    // A numbered mixer fader includes its scale, which can put the centre outside the track.
    // Press the moving cap unless the caller picked a particular place on the control.
    if let NodeTarget::Key(key) = &target
        && matches!(Reveal::of(key), Some(Reveal::Strip(_)))
        && key.ends_with(".volume")
        && p.get("fx").is_none()
        && p.get("fy").is_none()
    {
        return pointer_at_node(with(p, "id", json!(format!("{key}.thumb"))));
    }
    let secondary = matches!(p.get("button").and_then(Value::as_str), Some("right" | "secondary"));
    // Mute lamps have a direct secondary action (solo) as well as a keyboard context menu.
    // A keyed right-click must land on the lamp, just as a coordinate right-click does.
    if secondary
        && let NodeTarget::Key(key) = &target
        && let Some((panel, suffix)) = key.split_once('.')
        && matches!(panel, "rack" | "mixer")
        && suffix.strip_suffix(".mute").is_some_and(|index| index.parse::<usize>().is_ok())
    {
        return pointer_at_node(p);
    }
    let action = if secondary { Declared::ContextMenu } else { Declared::Click };
    let declared = host.access_tree_view(WINDOW).is_some_and(|tree| resolve(&tree, &target, action).is_ok());
    if declared { p } else { pointer_at_node(p) }
}

/// A pointer request at a node, pressed at its centre unless it names a fraction of it.
fn pointer_at_node(p: Value) -> Value {
    if p.get("fx").is_some() || p.get("fy").is_some() {
        return p;
    }
    with(with(p, "fx", json!(0.5)), "fy", json!(0.5))
}

/// `p` with `field` set to `value`; params that are no object stay as they are, for the framework
/// to refuse.
fn with(mut p: Value, field: &str, value: Value) -> Value {
    if let Some(fields) = p.as_object_mut() {
        fields.insert(field.to_owned(), value);
    }
    p
}

/// `ui.widgets`: every keyed control of the window's access tree, with its rect, the value it tells
/// and whether it shows a hint; `prefix` keeps the keys that start with it.
fn widgets(host: &WindowHost, p: &Value) -> Result<Value, String> {
    let prefix = p.get("prefix").and_then(Value::as_str).unwrap_or("");
    let tree = host.access_tree_view(WINDOW).ok_or_else(|| NO_TREE.to_owned())?;
    let listed = tree.keys().into_iter().filter_map(|node| {
        let id = tree.key_of(node).filter(|id| id.starts_with(prefix))?;
        let r = tree.bounds_of(node)?;
        let mut widget = json!({"id": id, "x": r.left(), "y": r.top(), "w": r.width(), "h": r.height()});
        // Keep the control channel's readouts. The load button describes all its readings
        // in both display modes. The spin button leaves the tempo unit out of its number.
        if id == "monitor.load"
            && let Some(summary) = tree.description_of(node)
        {
            widget["value"] = json!(summary);
        } else if let Some(value) = tree.value_of(node) {
            widget["value"] = if id == "transport.tempo" && !value.ends_with(" BPM") { json!(format!("{value} BPM")) } else { json!(value) };
        }
        // Only a control a user operates has something to hint; a window root, a panel or a
        // read-out has not.
        if is_control(&tree, node) && !tree.hinted(node) {
            widget["hint"] = json!(false);
        }
        Some(widget)
    });
    Ok(listed.collect())
}

/// The settle delay of a screenshot admitted now: popups that animate in have finished.
fn settle_delay(ctx: &egui::Context) -> f64 {
    settle_ms(ctx.global_style().animation_time)
}

impl Control {
    /// The control state over `channel`, holding the server that feeds it when the launcher started one.
    pub(crate) fn new(channel: ControlChannel, #[cfg(not(target_arch = "wasm32"))] listening: Option<craft::automation::server::Listening>) -> Self {
        Control {
            channel,
            #[cfg(not(target_arch = "wasm32"))]
            _listening: listening,
            held: None,
            settled: None,
            input_grants: None,
            shots: 0,
            shot_grants: HashMap::new(),
        }
    }

    /// Answers the screenshots that are over. A file is written as a command's is, for whoever asked.
    pub(crate) fn finish_shots(&mut self, finished: Vec<Finished>) {
        for shot in finished {
            let grants = self.shot_grants.remove(&shot.token);
            let mut write = |path: &str, png: &[u8]| {
                let grants = grants.as_ref().ok_or("it is not known who asked for the screenshot")?;
                Destination::new(path, grants.as_ref()).and_then(|to| to.write(png)).map_err(|e| e.to_string())
            };
            self.channel.finish_captures(vec![shot], &mut write);
        }
    }

    /// The next request that starts now. Input is held to its own roots and to no others, so it waits
    /// until input with others is done with, and lets go of what that still holds down.
    fn next_request(&mut self, host: &WindowHost) -> Option<ControlRequest> {
        let (settled, grants) = (self.settled, self.input_grants.as_ref());
        self.channel.next_request_if(|request| !acts_beside(request, grants) || settled.is_none() && !release_held(host))
    }

    /// The key of the request held while its control is brought into the window. A list whose rows
    /// have the key's prefix passes it as its `reveal`, so the row is scrolled into view.
    pub(crate) fn revealing(&self) -> Option<&str> {
        self.held.as_ref()?.request.params.get("id")?.as_str()
    }
}

/// `Ctrl+Shift+S` → an egui shortcut (Ctrl is Cmd on macOS).
pub(crate) fn parse_shortcut(text: &str) -> Option<egui::KeyboardShortcut> {
    let mut modifiers = Modifiers::NONE;
    let mut key = None;
    for part in text.split('+') {
        match part {
            "Ctrl" => modifiers |= Modifiers::COMMAND,
            "Shift" => modifiers |= Modifiers::SHIFT,
            "Alt" => modifiers |= Modifiers::ALT,
            name => key = egui::Key::from_name(name),
        }
    }
    Some(egui::KeyboardShortcut::new(modifiers, key?))
}

/// The other way: the one spelling the preferences keep (`Ctrl+Shift+Alt+Key`, keys by name).
pub(crate) fn format_shortcut(modifiers: Modifiers, key: egui::Key) -> String {
    let held = [(modifiers.command, "Ctrl"), (modifiers.shift, "Shift"), (modifiers.alt, "Alt")];
    held.into_iter().filter_map(|(held, name)| held.then_some(name)).chain([key.name()]).collect::<Vec<_>>().join("+")
}

impl LoopcraftApp {
    /// Before the frame: the input requests at the front of the queue start in the frame about to
    /// run. One that waits for its control to be revealed, and everything behind a held request,
    /// stays for [`Self::serve_control`], so requests run in the order they came.
    pub(crate) fn take_control_input(&mut self, ctx: &egui::Context) {
        let Some(control) = self.control.as_mut() else { return };
        // Input with grants, and the first after it, starts in `serve_control`.
        if control.held.is_some() || control.input_grants.is_some() {
            return;
        }
        let (host, settle) = (WindowHost::of(ctx), settle_delay(ctx));
        while let Some(request) = control.channel.next_request_if(|request| is_input(request) && needs_reveal(request, &host).is_none()) {
            let reply = input_reply(&request.method, &request.params, &host).unwrap_or_else(|| unknown(&request.method));
            control.channel.settle(request, reply, None, settle);
            control.settled = Some(0);
            self.session.show_to(None);
        }
    }

    /// The user's mouse button, among the `events` of a window, would finish what an agent holds down with
    /// it: that is let go for the agent. In the main window it is where the user pressed, so nothing the
    /// user has hold of moves.
    pub(crate) fn let_go_for_user(&self, ctx: &egui::Context, events: &[egui::Event]) {
        let pressed_at = events.iter().find_map(|event| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, .. } => Some(*pos),
            _ => None,
        });
        if let Some(at) = pressed_at
            && self.control.as_ref().is_some_and(|control| control.input_grants.is_some())
        {
            let at = (ctx.viewport_id() == WINDOW).then_some(at);
            WindowHost::of(ctx).inject_release(WINDOW, at, Released::Button(PointerButton::Primary));
        }
    }

    /// The logic phase of a pass: finished screenshots and answered dialogs reply, then the requests
    /// that arrived run through the method table ([`Self::answer`]).
    ///
    /// A request whose control must first be revealed waits in `held`, and nothing behind it runs
    /// meanwhile. It runs at the first later call that finds no injected input still queued: a list
    /// row a pass later (the list scrolled to it in the pass that held it), a mixer strip's control
    /// once the strip row no longer reports it on its way into view, a menu entry once the
    /// click on its title, which starts in the next pass, has been applied. Each call takes only
    /// the requests that arrived since the one before, so a frame that runs a second pass applies
    /// nothing twice; the second pass only counts as the pass a held request waits.
    ///
    /// The roots that input came with are in force from its start until all it leads to is done
    /// ([`Self::settle_input`]). Input with others, or with none, stays in the channel until then.
    pub(crate) fn serve_control(&mut self, ctx: &egui::Context) {
        let Some(mut control) = self.control.take() else { return };
        let (host, settle) = (WindowHost::of(ctx), settle_delay(ctx));
        control.channel.captures.note_windows(&host, None);
        let finished = control.channel.captures.drain(motion::now(), None);
        control.finish_shots(finished);
        control.channel.poll_held(&self.dialogs);
        control.channel.poll_access_trees(ctx);
        // No request asked for the input of this pass: what was held down is let go, for whoever pressed it.
        if control.settled.is_none() && host.injected_pass() {
            let grants = control.input_grants.clone();
            self.begin_input(grants, &mut control);
        }
        if let Some(asked) = control.held.take() {
            let strip =
                matches!(NodeTarget::from_params(&asked.request.params), Ok(Some(NodeTarget::Key(key))) if matches!(Reveal::of(&key), Some(Reveal::Strip(_))));
            if host.injected_idle() && !(strip && self.mixer.revealing()) {
                self.start(asked, &host, ctx, &mut control);
            } else {
                control.held = Some(asked);
            }
        }
        while control.held.is_none()
            && let Some(request) = control.next_request(&host)
        {
            let asked = match Asked::of(request) {
                Ok(asked) => asked,
                Err((request, why)) => {
                    control.channel.settle(request, Reply::from_result(Err(why)), None, settle);
                    continue;
                }
            };
            let reveal = needs_reveal(&asked.request, &host);
            let held = match &reveal {
                Some(Reveal::Menu(title)) => {
                    matches!(input_reply("ui.click", &json!({"id": title}), &host), Some(Reply::AfterInput | Reply::AfterInputWith(_)))
                }
                Some(Reveal::Row) => true,
                Some(Reveal::Strip(n)) => {
                    self.mixer.reveal(*n);
                    true
                }
                None => false,
            };
            if held {
                self.begin_input(asked.grants.clone(), &mut control);
                control.held = Some(asked);
            } else {
                self.start(asked, &host, ctx, &mut control);
            }
        }
        if control.held.is_some() {
            ctx.request_repaint();
        }
        self.control = Some(control);
    }

    /// Runs a request through the method table, held to its grants. They stay in force for input.
    fn start(&mut self, asked: Asked, host: &WindowHost, ctx: &egui::Context, control: &mut Control) {
        let Asked { request, grants } = asked;
        let reply = if acts(&request.method) {
            self.begin_input(grants, control);
            self.answer(&request, host, ctx, control)
        } else {
            self.session.hold_to(grants);
            let reply = self.answer(&request, host, ctx, control);
            self.session.hold_to(control.settled.and(control.input_grants.clone()));
            reply
        };
        control.channel.settle(request, reply, None, settle_delay(ctx));
    }

    /// Holds the session to the `grants` of input that starts now, until all it leads to is done.
    fn begin_input(&mut self, grants: Option<Roots>, control: &mut Control) {
        self.session.hold_to(grants.clone());
        self.session.show_to(grants.clone());
        (control.settled, control.input_grants) = (Some(0), grants);
    }

    /// At the end of a pass: once the input and what it leads to is done, the user is held to nothing
    /// and other input can start.
    fn settle_input(&mut self, ctx: &egui::Context) {
        let Some(control) = self.control.as_mut() else { return };
        let Some(settled) = control.settled else { return };
        let settled = if WindowHost::of(ctx).injected_idle_at_pass_end() { settled + 1 } else { 0 };
        control.settled = (settled < SETTLING_PASSES).then_some(settled);
        if control.settled.is_none() {
            self.session.hold_to(None);
        } else if control.input_grants.is_some() {
            ctx.request_repaint();
        }
    }

    /// The end of the root UI pass: due screenshots are issued, and input that the pass finished
    /// processing replies. Passes keep coming while a screenshot is pending, as its pixels arrive
    /// only with a later frame.
    pub(crate) fn control_pass_end(&mut self, ctx: &egui::Context) {
        self.settle_input(ctx);
        let Some(control) = self.control.as_mut() else { return };
        let host = WindowHost::of(ctx);
        control.channel.captures.note_pass();
        let finished = control.channel.captures.issue(&host, motion::now(), None);
        control.finish_shots(finished);
        control.channel.poll_input(&host);
        if control.channel.captures.any_pending() {
            ctx.request_repaint();
        } else {
            // (Of those that the framework refused.)
            control.shot_grants.clear();
        }
    }

    /// The method table: the session's `engine.*` methods, the app's own, then the framework's
    /// input, access, dock, dialog and pick methods, each of which passes on a method it lacks.
    fn answer(&mut self, request: &ControlRequest, host: &WindowHost, ctx: &egui::Context, control: &mut Control) -> Reply {
        let (method, p) = (request.method.as_str(), &request.params);
        if let Some(result) = self.session.control(method, p) {
            return Reply::from_result(result);
        }
        match method {
            "ui.widgets" => return Reply::from_result(widgets(host, p)),
            "ui.screenshot" => {
                return match ScreenshotParams::from_params(p) {
                    Ok(params) => {
                        control.shots += 1;
                        control.shot_grants.insert(control.shots, self.session.grants().cloned());
                        Reply::screenshot(control.shots, params, WINDOW)
                    }
                    Err(error) => Reply::from_result(Err(error)),
                };
            }
            "harness.advance" => return Reply::from_result(self.advance(p)),
            _ => {}
        }
        if let Some(reply) = input_reply(method, p, host) {
            return reply;
        }
        if let Some(result) = access_method(method, p, host, WINDOW) {
            return Reply::from_result(result);
        }
        // PLAN: assumed `crate::dock::Desk::dock_method(app: &mut LoopcraftApp, method: &str, params: &Value) -> Option<Result<Value, String>>` (shell-w8, L-104).
        if let Some(result) = crate::dock::Desk::dock_method(self, method, p) {
            return Reply::from_result(result);
        }
        if let Some(reply) = dialog_reply(&mut self.dialogs, ctx, method, p) {
            return reply;
        }

        if let Some(result) = pick_method(self.host.files(), method, p) {
            return Reply::from_result(result);
        }
        unknown(method)
    }

    /// `harness.advance`: plays `seconds` of the song into nothing.
    fn advance(&mut self, p: &Value) -> Result<Value, String> {
        let seconds = p.get("seconds").and_then(Value::as_f64).filter(|s| s.is_finite() && *s >= 0.0).ok_or("'seconds' is required (0 or more)")?;
        let mut frames = (seconds.min(MAX_ADVANCE_SECS) * f64::from(self.session.with_renderer(|r| r.sample_rate()))) as usize;
        // Renders in the background that no thread has move with the clock.
        self.session.advance_jobs(frames);
        // A block at a time, as a device would ask for it; what is played is let go.
        let mut block = [0.0f32; 2048];
        while frames > 0 {
            let now = frames.min(block.len() / 2);
            self.session.with_renderer(|r| r.render(&mut block[..now * 2]));
            frames -= now;
        }
        let (tick, playing) = self.session.with_renderer(|r| (r.pos_ticks(), r.playing));
        Ok(json!({"tick": tick, "playing": playing}))
    }
}

/// The reply to a method no part of the table has.
fn unknown(method: &str) -> Reply {
    Reply::from_result(Err(format!("unknown method '{method}'")))
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;
    use serde_json::json;

    use crate::rig::Rig;

    #[test]
    fn clicks_and_moves_report_their_requested_points_after_delivery() {
        let mut rig = Rig::sized(Session::default(), 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, |app| app);
        let load = json!({"id": "monitor.load"});
        let centre = rig.rect("monitor.load").center();
        let point = json!({"x": centre.x, "y": centre.y});
        assert_eq!(rig.send("ui.move", load.clone()), point);
        assert_eq!(rig.send("ui.click", load), point);
        assert!(!rig.has("monitor.memory"));
        let button = rig.rect("monitor.load");
        let inside = json!({"x": button.left() + 3.0, "y": button.center().y});
        assert_eq!(rig.send("ui.move", inside.clone()), inside);
        assert_eq!(rig.send("ui.click", inside.clone()), inside);
        assert!(rig.has("monitor.memory"));
        let missing = rig.request("ui.move", json!({"id": "missing.control"}));
        assert_eq!(missing["ok"], false);
        assert!(missing.get("result").is_none());
    }

    #[test]
    fn widget_list_reports_tempo_units_and_both_monitor_views() {
        let mut rig = Rig::sized(Session::default(), 1.0 / 60.0, egui::vec2(1600.0, 900.0), 1.0, |app| app);
        let value = |rig: &mut Rig, key: &str| {
            let list = rig.send("ui.widgets", json!({"prefix": key}));
            list.as_array().unwrap().iter().find(|row| row["id"] == key).unwrap()["value"].as_str().unwrap().to_owned()
        };
        let tempo = value(&mut rig, "transport.tempo");
        let bpm = tempo.strip_suffix(" BPM").unwrap().parse::<f32>().unwrap();
        assert!((bpm - rig.app().session.project.tempo).abs() < 0.001);
        for details in [false, true] {
            assert_eq!(rig.has("monitor.memory"), !details);
            let load = value(&mut rig, "monitor.load");
            for part in ["Load", "%", "memory", "dropouts", "voices", "Hz", "fps"] {
                assert!(load.contains(part), "reading lacks {part}");
            }
            rig.click("monitor.load");
        }
    }
}
