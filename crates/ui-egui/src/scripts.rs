//! View ▸ Script output. The window lists what the scripts that ran answered, newest first (a click
//! shows a line's whole answer below the list), under a prompt that runs a line at a time: Tab
//! completes a command id, Up and Down go through what was typed, and the line under the prompt
//! names what the command takes. What ran, what was typed and the macro recorded are the engine's
//! (`loopcraft_engine::scripts`); only the prompt's own state is kept here, on the app.
//!
//! Each of the user's scripts is a row of the keymap too ([`defs`]), under Tools ▸ Scripts: its
//! key, its menu row and its line in the Keyboard tab are that row's, and running it is [`run`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use craft::behavior::{ColumnKey, ColumnWidth, Selection, SelectionChange, keyed};
use craft::keymap::{CommandDef, CommandRef, Overrides, Platform, Scope};
use craft::theme::variant::Tone;
use craft::ui::bars::{Bar, BarKind, StatusMessage};
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, CollectionResponse, ColumnSpec, Props as _, Scroll, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
    Sizing,
};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{CellStatus, List, ListRow, RowEvent};
use craft::ui::runtime::env::Label;
use craft::ui::style::TypeRole;
use craft::ui::text::{SelectableText, TextField};
use craft_mcp::roots::Roots;
use egui::Ui;
use loopcraft_engine::scripts::{Console, Entry};
use loopcraft_engine::{COMMANDS, Session, prefs};
use serde_json::json;

use crate::LoopcraftApp;

/// The most command ids the line under the prompt names.
const OFFERED: usize = 6;

/// The entry list's columns: the line number, the line and what it answered.
const NUMBER: ColumnKey = ColumnKey::new("number");
const LINE: ColumnKey = ColumnKey::new("line");
const OUTCOME: ColumnKey = ColumnKey::new("outcome");

/// What the prompt keeps on the app: its text, how far back in what was typed Up has gone, the
/// line picked (counted from the newest) and the text a completion or a recall puts in the field
/// in the next pass.
#[derive(Default)]
pub(crate) struct Prompt {
    text: String,
    back: usize,
    picked: Option<usize>,
    replace: Option<String>,
}

/// What a pass of the window asked for: the keys the prompt reported, Enter or Run, the entry
/// list's events and the footer's buttons.
struct Asked {
    tab: Option<bool>,
    up_down: Option<bool>,
    run: bool,
    list: CollectionResponse<usize, RowEvent>,
    footer: Footer,
}

/// The footer's buttons pressed this pass, and the record toggle's new state.
#[derive(Default)]
struct Footer {
    clear: bool,
    save: bool,
    record: Option<bool>,
}

/// Script output and prompt body, sized by its container.
pub(crate) fn body(app: &mut LoopcraftApp, ui: &mut Ui) {
    let mut prompt = std::mem::take(&mut app.script_prompt);
    // PLAN: assumed `Control::revealing(&self) -> Option<impl ToString>` (shell-w5, S-C3 list reveal)
    let revealing = app.control.as_ref().and_then(|c| c.revealing()).map(|key| key.to_string());
    let console = app.session.scripts();
    let shown = Stack::new().fill().show(ui, |ui, _| {
        let (tab, up_down, run) = self::prompt(ui, &mut prompt);
        Text::new(offer(&prompt.text))
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .automation_key("scripts.hint")
            .tooltip("What the command typed takes, or the ids that complete it (Tab)")
            .show(ui);
        let list = entries(ui, console.entries(), prompt.picked, revealing.as_deref());
        answer(ui, console.entries(), prompt.picked);
        let footer = footer(ui, console);
        Asked { tab, up_down, run, list, footer }
    });
    // A replacement goes into the field in the one pass after it was asked for, and is taken in
    // the pass that applied it: a frame's second pass gets no input, so it reports no keys and
    // has no replacement to apply again.
    if let Some(asked) = shown.inner {
        prompt.replace = None;
        settle(app, &mut prompt, asked);
        // The replacement goes into the field in the next pass: ask for that pass.
        if prompt.replace.is_some() {
            ui.ctx().request_repaint();
        }
    }
    app.script_prompt = prompt;
}

/// Applies what the pass asked for: the app's own rules for Tab, Up and Down, Enter, the line
/// picked and the footer's buttons.
fn settle(app: &mut LoopcraftApp, prompt: &mut Prompt, asked: Asked) {
    if asked.tab == Some(true) {
        let mut text = prompt.text.clone();
        complete(&mut text);
        if text != prompt.text {
            prompt.replace = Some(text);
        }
    }
    if let Some(up) = asked.up_down {
        let history = app.session.scripts().history();
        let back = if up { (prompt.back + 1).min(history.len()) } else { prompt.back.saturating_sub(1) };
        if back != prompt.back {
            prompt.back = back;
            let text = if back == 0 { String::new() } else { history.get(history.len() - back).cloned().unwrap_or_default() };
            if text != prompt.text {
                prompt.replace = Some(text);
            }
        }
    }
    let count = app.session.scripts().entries().len();
    let newest = |key: usize| count.saturating_sub(key + 1);
    let was = prompt.picked;
    for event in &asked.list.events {
        match event {
            CollectionEvent::Selection { change, .. } => match change {
                SelectionChange::Set(keys) => prompt.picked = keys.last().map(|key| newest(*key)),
                SelectionChange::Toggle(key) => prompt.picked = (prompt.picked != Some(newest(*key))).then_some(newest(*key)),
                SelectionChange::Clear => prompt.picked = None,
                _ => {}
            },
            // A click on the line already picked puts it down.
            CollectionEvent::Activate(key) if was == Some(newest(*key)) => prompt.picked = None,
            _ => {}
        }
    }
    if asked.run {
        submit(app, prompt);
    }
    let footer = asked.footer;
    if footer.clear {
        app.exec("view.scriptOutput", json!({"clear": true}));
    }
    if footer.save {
        app.ask("Save as script", "", "script.save", json!({}));
    }
    if let Some(on) = footer.record {
        app.exec(if on { "script.record" } else { "script.stop" }, json!({}));
    }
}

/// The prompt and its Run button: the Tab and the Up or Down the field reported, and whether
/// Enter or Run asked for the line to run.
fn prompt(ui: &mut Ui, prompt: &mut Prompt) -> (Option<bool>, Option<bool>, bool) {
    let replace = prompt.replace.clone();
    let shown = Row::new().fill_width().show(ui, |ui, _| {
        let field = TextField::new("Command", Bind::bound(&mut prompt.text))
            .tab_reports()
            .up_down_reports()
            .submits()
            .placeholder("transport.tempo {\"bpm\": 128}")
            .limit(Some(loopcraft_engine::scripts::MAX_BYTES))
            .sizing(Sizing::FillWidth)
            .automation_key("scripts.prompt")
            .tooltip("Type a command and its JSON parameters, or a line of a script; Enter runs it");
        // The whole text gives way to the completion or the line brought back, the caret after it.
        let field = match replace.clone() {
            Some(text) => field.select_all(true).replace_selection(text),
            None => field,
        };
        let edit = field.show(ui);
        let run = Button::new("Run").automation_key("scripts.run").tooltip("Run the line typed (Enter)").show(ui).clicked();
        (edit.tab, edit.up_down, edit.submitted || run)
    });
    shown.inner.unwrap_or((None, None, false))
}

/// Runs the line typed, as a script of one line kept in the history.
fn submit(app: &mut LoopcraftApp, prompt: &mut Prompt) {
    let line = prompt.text.trim().to_string();
    if line.is_empty() {
        return;
    }
    app.exec("script.run", json!({"text": line, "typed": true}));
    (prompt.text, prompt.back, prompt.picked) = (String::new(), 0, None);
}

/// The ids of the commands that begin with what is typed, while the first word is being typed.
fn completions(text: &str) -> Option<Vec<&'static str>> {
    let typing = text.trim_start();
    if typing.is_empty() || typing.contains(char::is_whitespace) || typing.starts_with('$') {
        return None;
    }
    let lower = typing.to_lowercase();
    Some(COMMANDS.iter().map(|c| c.id).filter(|id| id.to_lowercase().starts_with(&lower)).collect())
}

/// Tab: the id typed so far grows to what all the commands it may be share, and a whole one
/// takes a space for its parameters.
fn complete(text: &mut String) {
    let Some(ids) = completions(text) else { return };
    let Some(first) = ids.first() else { return };
    if ids.len() == 1 {
        *text = format!("{first} ");
        return;
    }
    let shared = ids.iter().fold(first.len(), |len, id| first.bytes().zip(id.bytes()).take(len).take_while(|(a, b)| a == b).count());
    if let Some(prefix) = first.get(..shared).filter(|prefix| prefix.len() > text.trim().len()) {
        *text = prefix.to_string();
    }
}

/// The line under the prompt: what the command typed takes, or the ids that complete it.
fn offer(text: &str) -> String {
    let word = text.split_whitespace().next().unwrap_or_default();
    if let Some(c) = COMMANDS.iter().find(|c| c.id == word) {
        return format!("{}: {}", c.label, if c.params.is_empty() { "no parameters" } else { c.params });
    }
    match completions(text) {
        None if word.is_empty() => "Type a command, like transport.tempo {\"bpm\": 128}. Tab completes an id; Up and Down bring back what you typed.".into(),
        None => String::new(),
        Some(ids) if ids.is_empty() => format!("No command begins with '{}'", word),
        Some(ids) => {
            let more = ids.len().saturating_sub(OFFERED);
            let shown = ids.iter().take(OFFERED).copied().collect::<Vec<_>>().join("   ");
            if more > 0 { format!("Tab: {shown}   and {more} more") } else { format!("Tab: {shown}") }
        }
    }
}

/// What the scripts that ran answered, newest first. A row's key is the entry's position from the
/// oldest; its automation key counts from the newest (`scripts.0` is the newest), as `picked` does.
fn entries(ui: &mut Ui, entries: &VecDeque<Entry>, picked: Option<usize>, revealing: Option<&str>) -> CollectionResponse<usize, RowEvent> {
    let count = entries.len();
    let newest_first: Vec<usize> = (0..count).rev().collect();
    let source = keyed(&newest_first, |key: &usize| *key);
    let columns = vec![
        ColumnSpec::new(NUMBER, Label::Empty, ColumnWidth::Content).numeric(),
        ColumnSpec::new(LINE, Label::Empty, ColumnWidth::fill(0.55)),
        ColumnSpec::new(OUTCOME, Label::Empty, ColumnWidth::fill(0.45)),
    ];
    let key_of = |n: usize| count.checked_sub(n + 1);
    let reveal = revealing.and_then(|key| key.strip_prefix("scripts.")).and_then(|n| n.parse::<usize>().ok()).and_then(key_of);
    let selection = picked.and_then(key_of).map(Selection::single).unwrap_or_default();
    let mut list = List::<usize>::new("Lines run")
        .select(SelectMode::Single)
        .activate(ActivateOn::Click)
        .header(false)
        .columns(columns)
        .selection(Bind::given(selection))
        .empty("Nothing has run yet. Run a line above, a script from Tools > Scripts, or record a macro there.")
        .automation_key("scripts.list");
    if let Some(key) = reveal {
        list = list.reveal(key);
    }
    list.show_items(ui, &source, &mut |key, icx| {
        let n = count.saturating_sub(key + 1);
        let Some(entry) = entries.get(*key) else { return ListRow::new("") };
        let outcome = summary(entry);
        let hint: String = format!("Line {}: {} = {outcome}", entry.line, entry.text).chars().take(300).collect();
        let row = ListRow::new(entry.text.clone()).cells(icx.cells()).cell(NUMBER, entry.line.to_string()).cell_muted(NUMBER);
        let row = match &entry.result {
            Err(why) => row.cell_status(OUTCOME, CellStatus::new(Tone::Bad, why.clone())),
            Ok(_) => row.cell(OUTCOME, outcome).cell_muted(OUTCOME),
        };
        row.tooltip(hint).automation_key(format!("scripts.{n}"))
    })
}

/// An answer on one line, or why the line failed.
fn summary(entry: &Entry) -> String {
    match &entry.result {
        Ok(serde_json::Value::Null) => "ok".into(),
        Ok(answer) => answer.to_string(),
        Err(why) => why.clone(),
    }
}

/// The whole answer of the line picked, laid out to be read.
fn answer(ui: &mut Ui, entries: &VecDeque<Entry>, picked: Option<usize>) {
    let entry = picked.and_then(|n| entries.get(entries.len().checked_sub(n + 1)?));
    let text = match entry.map(|entry| &entry.result) {
        None => "Click a line to read its whole answer here.".to_string(),
        Some(Ok(answer)) => serde_json::to_string_pretty(answer).unwrap_or_default(),
        Some(Err(why)) => why.clone(),
    };
    Stack::new().fill().scroll(Scroll::vertical()).show(ui, |ui, _| {
        let shown = SelectableText::new("Answer", &text).multiline().automation_key("scripts.result");
        let shown = match entry.map(|entry| entry.result.is_err()) {
            Some(true) => shown.tone(Tone::Bad),
            Some(false) => shown,
            None => shown.shade(Shade::Muted),
        };
        shown.show(ui);
    });
}

/// What is being recorded or how the lines went, and the window's buttons.
fn footer(ui: &mut Ui, console: &Console) -> Footer {
    let recording = console.recording();
    let status = match recording {
        Some(n) => StatusMessage::new(format!("Recording a macro: {n} command{}", if n == 1 { "" } else { "s" })).tone(Tone::Bad),
        None => {
            let (lines, failed) = (console.entries().len(), console.entries().iter().filter(|e| e.result.is_err()).count());
            StatusMessage::new(format!("{lines} line{}, {failed} failed", if lines == 1 { "" } else { "s" }))
        }
    };
    let mut pressed = Footer::default();
    // The group may run twice in a pass (measuring, then showing): a press is kept from whichever run saw it.
    Bar::new("Script output", BarKind::Status)
        .leading(|ui, _| {
            status.show(ui);
        })
        .trailing(|ui, _| {
            pressed.clear |= Button::new("Clear").automation_key("scripts.clear").tooltip("Forget the lines listed here").show(ui).clicked();
            pressed.save |= Button::new("Save as script")
                .automation_key("scripts.save")
                .tooltip("Keep the lines typed that ran, or the macro just recorded, as one of your scripts")
                .show(ui)
                .clicked();
            // One button whose caption and pressed state follow the recording.
            let (caption, hint) = if recording.is_some() {
                ("Stop", "Stop recording: the macro shows here, ready to save")
            } else {
                ("Record macro", "Keep every command you run from now on as a script")
            };
            let toggled = ToggleButton::new(caption, Bind::given(recording.is_some())).automation_key("scripts.record").tooltip(hint).show(ui);
            pressed.record = pressed.record.or(toggled.value().copied());
        })
        .show(ui, |_, _| {});
    pressed
}

/// Runs the user's script `name`, as one undo step; a failure shows in the Script output window.
/// Tools ▸ Scripts and the script's keyboard shortcut both fire its command ([`command`]), and the
/// app runs every such command here.
pub(crate) fn run(app: &mut LoopcraftApp, name: &str) {
    if app.exec("script.run", json!({"name": name})).is_none() {
        app.session.view.tools.script_output = true;
    }
}

/// The command that runs the user's script `name`: `script.run` with the script's name. It is the
/// script's row in the keymap ([`defs`]), what its key fires and what its Tools ▸ Scripts row is
/// bound to.
pub(crate) fn command(name: &str) -> CommandRef {
    CommandRef::with_params("script.run", json!({"name": name}))
}

/// The script `command` runs, when it is a script's own command ([`command`]).
pub(crate) fn named(command: &CommandRef) -> Option<&str> {
    if command.id != "script.run" {
        return None;
    }
    command.params.get("name")?.as_str()
}

/// The keymap's rows for the user's scripts `names`: one each, named by the script, under
/// Tools ▸ Scripts in the app scope. A script has no key of its own.
pub(crate) fn defs(names: &[String]) -> Vec<CommandDef> {
    names.iter().map(|name| CommandDef::new(command(name), name.clone(), Scope::app()).with_path(vec![MENU.0.into(), MENU.1.into(), name.clone()])).collect()
}

/// The keys bound to the user's scripts (the preferences' `script_shortcuts`), added to
/// `overrides` under each script's command. One the keymap cannot read is left out: the script
/// then has none.
pub(crate) fn bind(shortcuts: &BTreeMap<String, String>, platform: Platform, overrides: &mut Overrides) {
    let home = Scope::app();
    for (name, text) in shortcuts {
        if let Some(binding) = crate::binding_of(text, platform) {
            overrides.insert(command(name).key(), vec![binding.text(&home)]);
        }
    }
}

/// Where the user's scripts are in the menus and in the Keyboard tab.
const MENU: (&str, &str) = ("Tools", "Scripts");
/// While the Keyboard tab is open, the most often the scripts folder is read again, in seconds.
const RELIST_SECS: f64 = 1.0;

/// The user's scripts as the keymap lists them ([`defs`]). They are read as the app starts, when
/// the preferences change (a key bound to a script, or taken from one), as the Keyboard tab opens,
/// and at most every [`RELIST_SECS`] while it stays open: a script saved meanwhile gets its row
/// there.
#[derive(Default)]
pub(crate) struct Listed {
    names: Vec<String>,
    /// The preferences revision and the time (seconds) they were last read at.
    read: Option<(u64, f64, Option<Roots>)>,
    /// The Keyboard tab was open when they were last looked at.
    keyboard: bool,
}

impl Listed {
    /// The scripts, in the order Tools ▸ Scripts lists them.
    pub(crate) fn names(&self) -> &[String] {
        &self.names
    }

    /// Has the scripts read again at the next [`Self::refresh`]: one was saved, so Tools ▸ Scripts
    /// lists a row the keymap must know.
    pub(crate) fn stale(&mut self) {
        self.read = None;
    }

    /// Reads the scripts again when it is time to (`keyboard`: the Keyboard tab is open, `now`:
    /// the frame's clock); whether the list changed, so that the keymap is built again.
    pub(crate) fn refresh(&mut self, session: &Session, keyboard: bool, now: f64) -> bool {
        let opened = keyboard && !std::mem::replace(&mut self.keyboard, keyboard);
        let revision = prefs::revision();
        let due = match self.read {
            None => true,
            Some((seen, at, ref viewer)) => seen != revision || viewer.as_ref() != session.viewer() || opened || (keyboard && now - at >= RELIST_SECS),
        };
        if !due {
            return false;
        }
        self.read = Some((revision, now, session.viewer().cloned()));
        let names = listed(session.viewer());
        if names == self.names {
            return false;
        }
        self.names = names;
        true
    }
}

/// Every one of the user's scripts, however many (the menu lists so many; a key may be bound to
/// any), and every script a key is bound to, in the order the menu lists them. A folder that
/// cannot be read through gives the menu's.
fn listed(grants: Option<&Roots>) -> Vec<String> {
    let mut names: BTreeSet<String> =
        loopcraft_engine::scripts::all_names(grants).unwrap_or_else(|| loopcraft_engine::scripts::names(grants).into_iter().collect());
    names.extend(prefs::script_shortcuts().into_keys());
    let mut names: Vec<String> = names.into_iter().collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use loopcraft_engine::Session;
    use serde_json::Value;

    use super::*;
    use crate::rig::Rig;

    fn rig() -> Rig {
        let mut session = Session::default();
        session.view.browser = false;
        Rig::with(session, 1.0 / 60.0)
    }

    #[test]
    fn the_prompt_runs_a_typed_command_completes_ids_and_recalls_lines() {
        let mut rig = rig();
        rig.run("view.scriptOutput", json!({}));
        assert!(rig.keys("scripts.").iter().any(|key| key == "scripts.prompt"), "the window is open");
        // The caret is in the prompt as the window opens: typing goes there, not to the keyboard's notes.
        rig.text("transport.tem");
        rig.key("Tab");
        assert_eq!(rig.value("scripts.prompt").as_deref(), Some("transport.tempo "), "Tab completes the one id");
        rig.text("{\"bpm\": 141}");
        rig.key("Enter");
        let session = &rig.app().session;
        assert_eq!(session.project.tempo, 141.0);
        let last = session.scripts().entries().back().unwrap();
        assert_eq!((last.text.as_str(), &last.result), ("transport.tempo {\"bpm\": 141}", &Ok(json!({"bpm": 141.0}))));
        assert_eq!(rig.value("scripts.prompt").unwrap_or_default(), "", "a line run leaves the prompt empty");
        assert!(rig.keys("scripts.").iter().any(|key| key == "scripts.0"), "the line is listed");

        // A line that fails is listed with why; Up brings back what was typed, the newest first.
        let failing = "channel.select {\"channel\": 99}";
        rig.text(failing);
        rig.key("Enter");
        assert!(rig.app().session.scripts().entries().back().unwrap().result.is_err());
        rig.key("ArrowUp");
        assert_eq!(rig.value("scripts.prompt").as_deref(), Some(failing));
        rig.key("ArrowUp");
        assert_eq!(rig.value("scripts.prompt").as_deref(), Some("transport.tempo {\"bpm\": 141}"));
        rig.key("ArrowUp");
        assert_eq!(rig.value("scripts.prompt").as_deref(), Some("transport.tempo {\"bpm\": 141}"), "Up stops at the oldest line");
        rig.key("ArrowDown");
        assert_eq!(rig.value("scripts.prompt").as_deref(), Some(failing));
        rig.key("Enter");
        assert_eq!(rig.app().session.scripts().history().len(), 2, "the same line twice is kept once");
        assert_eq!(rig.app().session.scripts().entries().len(), 3);

        // Picking a line shows its whole answer; Save as script keeps what ran.
        rig.click("scripts.2");
        assert_eq!(rig.app().script_prompt.picked, Some(2));
        assert!(rig.value("scripts.result").unwrap_or_default().contains("141"), "the oldest line's answer shows");
        rig.click("scripts.save");
        rig.text("Tempo");
        rig.click("prompt.ok");
        assert_eq!(loopcraft_engine::scripts::names(None), ["Tempo"]);
        assert!(rig.app().status.is_empty(), "{}", rig.app().status);
    }

    #[test]
    fn completion_and_the_line_under_the_prompt() {
        let mut text = "script.ch".to_string();
        complete(&mut text);
        assert_eq!(text, "script.check ");
        let mut text = "script.".to_string();
        complete(&mut text);
        assert_eq!(text, "script.", "more than one: no longer shared");
        let mut text = "view.script".to_string();
        complete(&mut text);
        assert_eq!(text, "view.scriptOutput ");

        let run = COMMANDS.iter().find(|c| c.id == "script.run").unwrap();
        assert!(!run.params.is_empty());
        assert!(offer("script.run {").contains(run.params), "an exact id names what it takes");
        let candidates = completions("transport.te").unwrap();
        assert!(!candidates.is_empty() && candidates.len() <= OFFERED);
        let offered = offer("transport.te");
        for id in candidates {
            assert!(offered.contains(id), "{id} is offered: {offered}");
        }
        let none = offer("zzz");
        assert!(!COMMANDS.iter().any(|c| none.contains(c.id)), "{none}");
        assert!(!offer("").is_empty());
        assert_ne!(none, offer(""));
    }

    /// A script bound in the preferences runs from its keys pressed on the control channel, as one
    /// undo step, and the next start of the app still has it bound.
    #[test]
    fn a_script_runs_by_its_shortcut_and_keeps_it_across_a_restart() {
        use crate::rig::{Rig, sandbox};
        let dir = sandbox("script-keys");
        let press = |rig: &mut Rig| rig.send("ui.key", json!({"key": "D", "ctrl": true, "shift": true}));
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let tempo = rig.app().session.project.tempo;
        rig.run("script.save", json!({"name": "Double time", "text": "transport.tempo {\"bpm\": 174}\ntransport.tempo {\"bpm\": 175}"}));
        rig.run("options.shortcut", json!({"script": "Double time", "shortcut": "Ctrl+Shift+D"}));
        press(&mut rig);
        assert_eq!(rig.app().session.project.tempo, 175.0, "{}", rig.app().status);
        // The same run as Tools ▸ Scripts: all of it is one undo step.
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.tempo, tempo);
        // A script that is gone says why where scripts say it, and changes nothing.
        std::fs::remove_file(loopcraft_engine::scripts::folder().unwrap().join("Double time.loopscript")).unwrap();
        press(&mut rig);
        assert!(rig.app().session.view.tools.script_output && rig.app().session.project.tempo == tempo);
        drop(rig);

        // The next start reads the binding from disk; the script is back by then.
        Session::default().execute("script.save", &json!({"name": "Double time", "text": "transport.tempo {\"bpm\": 99}"})).unwrap();
        loopcraft_engine::prefs::reload();
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        assert_eq!(loopcraft_engine::prefs::script_shortcuts().get("Double time").map(String::as_str), Some("Ctrl+Shift+D"));
        press(&mut rig);
        assert_eq!(rig.app().session.project.tempo, 99.0);

        // A combination a command has cannot be given to a script behind the editor's back: the
        // command keeps it, before and after the next start.
        let out = rig.run("options.set", json!({"script_shortcuts": {"Double time": "Ctrl+M"}}));
        assert_eq!(out["script_shortcuts"], json!({}));
        drop(rig);
        loopcraft_engine::prefs::reload();
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.send("ui.key", json!({"key": "M", "ctrl": true}));
        assert!(rig.app().session.metronome && rig.app().session.project.tempo != 99.0, "Ctrl+M is the metronome's");
        drop(rig);
        // Nor under another name of the same key, written into the file by hand.
        std::fs::write(dir.join("prefs.json"), br#"{"version": 3, "script_shortcuts": {"Double time": "Ctrl+KeyM"}}"#).unwrap();
        loopcraft_engine::prefs::reload();
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        assert!(loopcraft_engine::prefs::script_shortcuts().is_empty());
        rig.send("ui.key", json!({"key": "M", "ctrl": true}));
        assert!(rig.app().session.metronome && rig.app().session.project.tempo != 99.0, "Ctrl+M is still the metronome's");
        drop(rig);
        // A command's key kept under another name by an earlier version still runs it, and is
        // kept in its one spelling from then on.
        std::fs::write(dir.join("prefs.json"), br#"{"version": 3, "shortcuts": {"options.metronome": "Ctrl+Shift+KeyQ"}}"#).unwrap();
        loopcraft_engine::prefs::reload();
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        assert_eq!(loopcraft_engine::prefs::shortcut_of("options.metronome"), "Ctrl+Shift+Q");
        rig.send("ui.key", json!({"key": "Q", "ctrl": true, "shift": true}));
        assert!(rig.app().session.metronome, "{}", rig.app().status);
        rig.run("options.set", json!({"ui_scale": 1.0}));
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("prefs.json")).unwrap()).unwrap();
        assert_eq!(saved["shortcuts"], json!({"options.metronome": "Ctrl+Shift+Q"}));
        drop(rig);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each script's row in the Keyboard tab has controls of its own, whatever its name: a script
    /// called `Faster.reset` is no part of the row of `Faster`, and each binds and resets its own.
    #[test]
    fn script_rows_of_the_keyboard_tab_are_told_and_pressed_apart() {
        use crate::rig::{Rig, sandbox};
        let dir = sandbox("script-rows");
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        for name in ["Faster", "Faster.reset"] {
            rig.run("script.save", json!({"name": name, "text": "transport.stop"}));
        }
        rig.run("options.shortcut", json!({"script": "Faster", "shortcut": "Ctrl+Shift+Y"}));
        rig.run("options.keyboard", json!({}));
        rig.click("settings.keyboard.search");
        rig.text("Faster");
        let cell = |name: &str| format!("settings.keyboard.cell.{}", command(name).key());
        let reset = |name: &str| format!("{}.reset", cell(name));
        let listed = rig.keys("settings.keyboard.cell.");
        assert!(listed.contains(&cell("Faster")) && listed.contains(&cell("Faster.reset")), "{listed:?}");
        // Every row has a reset, which works only on a script with a key.
        let resets = |rig: &Rig, name: &str| {
            let tree = rig.tree();
            tree.find_key(&reset(name)).into_iter().any(|node| !tree.is_disabled_key(node))
        };
        assert!(listed.contains(&reset("Faster")) && listed.contains(&reset("Faster.reset")), "{listed:?}");
        assert_eq!((resets(&rig, "Faster"), resets(&rig, "Faster.reset")), (true, false));

        // The cell of `Faster.reset` takes keys for that script alone; the reset of `Faster` clears `Faster` alone.
        rig.click(&cell("Faster.reset"));
        rig.send("ui.key", json!({"key": "U", "ctrl": true, "shift": true}));
        let key = loopcraft_engine::prefs::script_shortcut;
        assert_eq!((key("Faster"), key("Faster.reset")), ("Ctrl+Shift+Y".to_string(), "Ctrl+Shift+U".to_string()));
        rig.click(&reset("Faster"));
        assert_eq!((key("Faster"), key("Faster.reset")), (String::new(), "Ctrl+Shift+U".to_string()));
        assert!(!resets(&rig, "Faster") && resets(&rig, "Faster.reset"));
        drop(rig);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A macro recorded from clicks in the window replays on a new project to the same project.
    #[test]
    fn a_macro_recorded_from_the_ui_replays_to_the_same_project() {
        // On the windows layout, where the mixer floats wide enough to show its first strips (the tiled one is a narrow column).
        let mut session = Session::default();
        session.view.browser = false;
        let mut rig = Rig::windows(session, 1.0 / 60.0, |app| app);
        rig.run("script.record", json!({}));
        for step in ["rack.0.step0", "rack.0.step8", "rack.1.step4"] {
            rig.click(step);
        }
        rig.run("view.mixer", json!({"open": true}));
        let fader = rig.rect("mixer.2.volume.thumb");
        rig.drag(fader.center(), fader.center() - vec2(0.0, 24.0));
        let stopped = rig.run("script.stop", json!({}));
        let text = stopped["text"].as_str().unwrap().to_string();
        assert_eq!(text.lines().filter(|line| line.starts_with("mixer.set")).count(), 1, "the drag is one line:\n{text}");
        assert!(rig.app().session.view.tools.script_output, "the macro shows in the window");

        let mut fresh = Session::default();
        fresh.execute("script.run", &json!({"text": text})).unwrap();
        let (made, replayed) = (&*rig.app().session.project, &*fresh.project);
        assert_ne!(made.mixer[2].volume, Session::default().project.mixer[2].volume, "the drag moved the fader");
        assert_eq!(replayed.mixer[2].volume, made.mixer[2].volume);
        assert_eq!(replayed, made);
    }
}
