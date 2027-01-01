//! Scripts: the command language written down. A `.loopscript` file holds a command a line,
//! `command.id {json params}` as `loopcraft-cli run -c` takes it, with blank lines and `#`
//! comments, and a few small additions:
//!
//! - `$name = <json>` sets a variable, and `${name}` puts its JSON in a later line (inside a JSON
//!   string, its text). `$result` is what the last command answered; `${result/clip}` reaches into
//!   it by JSON pointer.
//! - `repeat N { … }` runs the lines up to its closing `}` N times; `${i}` counts the turns from 0.
//! - `stop if $name/pointer == <json>` ends the script there when the two are equal (a pointer to
//!   nothing reads as null).
//!
//! Nothing else: no expressions, and no file or process is touched beyond what the commands
//! themselves do. A script is read whole before anything runs (unknown commands, unclosed repeats
//! are errors with their line), runs within bounds ([`MAX_LINES`], [`MAX_STEPS`], [`MAX_DEPTH`]),
//! and is one undo step unless it says `# undo: each` (or takes the project to another file, or
//! undoes or redoes: then the history is left as the commands left it). A
//! command that fails stops it, and the project is left as it was before the script.
//!
//! `script.record` keeps every command that runs from then on (not those a script runs) until
//! `script.stop` writes them out as a script; the steps of one drag of a fader or a knob are kept
//! as its last. The user's scripts live in `<data>/scripts/`. What scripts answered is kept for
//! View ▸ Script output, whose prompt runs a line at a time.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{Value, json};

use crate::commands::{Command, cmd, flag, no_history, text, toggle};
use crate::destination::Destination;
use crate::userfolder::UserFolder;
use crate::{Error, Result, Roots, Session, UNDO_LIMIT, autosave, userpresets};

pub(crate) const LABEL: &str = "Run script";

pub const COMMANDS: &[Command] = &[
    no_history(cmd(
        "script.run",
        LABEL,
        "",
        "",
        "text | path | name (one of yours: see script.list), typed? (as typed into View > Script output: kept in its history)",
        run,
    )),
    cmd("script.check", "Check script", "", "", "text | path | name: answers ok, errors and warnings; runs nothing", check),
    cmd("script.record", "Record macro", "Tools/Scripts/Record macro", "", "", record),
    cmd(
        "script.stop",
        "Stop recording",
        "Tools/Scripts/Stop recording",
        "",
        "name? (saves the macro as one of your scripts; else it waits in View > Script output for Save as script)",
        stop,
    ),
    cmd("script.save", "Save script", "", "", "name, text? (what was typed or recorded last when omitted)", save),
    cmd("script.list", "List scripts", "", "", "", |s, _| Ok(json!({"folder": folder().ok(), "scripts": names(s.grants())}))),
    cmd("view.scriptOutput", "Script output", "View/Script output", "", "open? (toggles when omitted), clear?", output),
];

/// The extension of a script file.
pub const EXTENSION: &str = "loopscript";
/// The most a script may hold: bytes, and lines.
pub const MAX_BYTES: usize = 1 << 20;
pub const MAX_LINES: usize = 10_000;
/// The most lines (and turns of a repeat) a script runs, the scripts it runs included.
pub const MAX_STEPS: usize = 100_000;
/// How deep repeats go, and scripts that run scripts.
pub const MAX_DEPTH: usize = 8;
const MAX_NESTED: usize = 4;
/// Lines kept in the output, lines typed kept, and the bytes of a result kept with its line.
const MAX_ENTRIES: usize = 500;
const MAX_HISTORY: usize = 100;
const MAX_KEPT: usize = 4096;
const MAX_LISTED: usize = 1000;

/// One line a script ran: where it stands in the script (from 1), the line as it ran (the
/// variables filled in), and what it answered or why it failed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Entry {
    pub line: usize,
    pub text: String,
    pub result: std::result::Result<Value, String>,
}

/// What the scripts that ran answered, what was typed into the output's prompt, and the macro
/// being recorded.
#[derive(Default)]
pub struct Console {
    entries: VecDeque<Entry>,
    history: VecDeque<String>,
    /// The lines typed that ran, or the macro recorded last: what Save as script writes.
    draft: Vec<String>,
    /// The variables of the lines typed, kept from one to the next.
    vars: BTreeMap<String, Value>,
    recording: Option<Vec<(String, Value)>>,
    /// Scripts running now, one inside another, and the lines they may still run between them.
    depth: usize,
    left: usize,
    /// How many times the history was stepped (undone or redone): a script that did is not one step.
    pub(crate) stepped: usize,
    /// The project each script running now started from, outermost first, with the plugins'
    /// state the saves it ran stored: where its one undo step starts. One per script, however
    /// many times it saves.
    pub(crate) bases: Vec<Arc<loopcraft_project::Project>>,
}

impl Console {
    /// Whether a script is running.
    pub(crate) fn running(&self) -> bool {
        self.depth > 0
    }

    /// The lines that ran, oldest first.
    pub fn entries(&self) -> &VecDeque<Entry> {
        &self.entries
    }

    /// The lines typed, oldest first.
    pub fn history(&self) -> &VecDeque<String> {
        &self.history
    }

    pub fn draft(&self) -> &[String] {
        &self.draft
    }

    /// How many commands the macro being recorded holds; `None` when none is.
    pub fn recording(&self) -> Option<usize> {
        self.recording.as_ref().map(Vec::len)
    }

    /// Keeps `entry` in the output, its result cut short when it is long.
    fn keep(&mut self, mut entry: Entry) {
        if let Ok(result) = &entry.result {
            let len = result.to_string().len();
            if len > MAX_KEPT {
                entry.result = Ok(json!(format!("({len} bytes: too long to keep here)")));
            }
        }
        entry.text = entry.text.chars().take(MAX_KEPT).collect();
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }
}

impl Session {
    /// The scripts' output, what was typed and the macro being recorded.
    pub fn scripts(&self) -> &Console {
        &self.scripts
    }
}

// ---- reading a script ----

/// Why a script cannot run, and the line (from 1) that says so.
type Fault = (usize, String);

#[derive(Debug)]
struct Line {
    at: usize,
    what: Do,
}

#[derive(Debug)]
enum Do {
    /// A command, and its parameters as written.
    Run(&'static str, String),
    /// `$name = value`.
    Set(String, String),
    /// `repeat count { body }`.
    Repeat(String, Vec<Line>),
    /// `stop if left == right`.
    Stop(String, String),
}

struct Script {
    lines: Vec<Line>,
    /// `# undo: each`: every command is an undo step of its own.
    each: bool,
}

fn parse(text: &str) -> std::result::Result<Script, Fault> {
    if text.len() > MAX_BYTES {
        return Err((1, format!("a script holds {MAX_BYTES} bytes at most")));
    }
    if text.lines().count() > MAX_LINES {
        return Err((MAX_LINES + 1, format!("a script holds {MAX_LINES} lines at most")));
    }
    let mut each = false;
    let lines = block(&mut text.lines().enumerate().map(|(n, line)| (n + 1, line.trim())), None, &mut each)?;
    Ok(Script { lines, each })
}

/// The lines up to the `}` that closes the repeat begun on line `open` (to the end without one).
fn block<'a>(rows: &mut impl Iterator<Item = (usize, &'a str)>, open: Option<(usize, usize)>, each: &mut bool) -> std::result::Result<Vec<Line>, Fault> {
    let mut out = Vec::new();
    while let Some((at, row)) = rows.next() {
        let bad = |why: &str| Err((at, why.to_string()));
        if row.is_empty() {
            continue;
        }
        if let Some(comment) = row.strip_prefix('#') {
            *each |= comment.split_whitespace().collect::<String>().eq_ignore_ascii_case("undo:each");
            continue;
        }
        if row == "}" {
            return if open.is_some() { Ok(out) } else { bad("a '}' with no repeat to close") };
        }
        let (word, rest) = row.split_once(char::is_whitespace).map_or((row, ""), |(word, rest)| (word, rest.trim()));
        let what = match word {
            "repeat" => {
                let Some(count) = rest.strip_suffix('{').map(str::trim).filter(|count| !count.is_empty()) else {
                    return bad("write a repeat as `repeat 4 {`, its lines, and a line holding only `}`");
                };
                if let Err(why) = turns(count).map(drop).or_else(|why| if count.contains("${") { Ok(()) } else { Err(why) }) {
                    return bad(&why);
                }
                let depth = open.map_or(0, |(_, depth)| depth + 1);
                if depth >= MAX_DEPTH {
                    return bad(&format!("repeats go {MAX_DEPTH} deep at most"));
                }
                Do::Repeat(count.to_string(), block(rows, Some((at, depth)), each)?)
            }
            "stop" => {
                let condition = rest.strip_prefix("if").filter(|c| c.starts_with(char::is_whitespace)).and_then(|c| c.split_once("=="));
                match condition.map(|(left, right)| (left.trim(), right.trim())) {
                    Some((left, right)) if left.len() > 1 && left.starts_with('$') && !right.is_empty() => Do::Stop(left.to_string(), right.to_string()),
                    _ => return bad("write it as `stop if $result/clip == 3`"),
                }
            }
            _ if row.starts_with('$') => {
                let Some((name, value)) = row.trim_start_matches('$').split_once('=').map(|(name, value)| (name.trim(), value.trim())) else {
                    return bad("write a variable as `$name = <json>`");
                };
                let named = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !named || value.is_empty() {
                    return bad(&format!("write a variable as `$name = <json>`, the name of letters, digits and _ ('{name}')"));
                }
                if matches!(name, "result" | "i") {
                    return bad(&format!("${name} is set by the script itself: pick another name"));
                }
                Do::Set(name.to_string(), value.to_string())
            }
            id => match crate::COMMANDS.iter().find(|c| c.id == id) {
                Some(command) => Do::Run(command.id, rest.to_string()),
                None => return bad(&format!("unknown command '{id}' (see `loopcraft-cli commands`)")),
            },
        };
        out.push(Line { at, what });
    }
    match open {
        Some((at, _)) => Err((at, "the repeat is not closed: end it with a line holding only `}`".into())),
        None => Ok(out),
    }
}

/// What a reference (`name`, `name/json/pointer`) stands for, or why it stands for nothing.
type Lookup<'a> = dyn FnMut(&str) -> std::result::Result<Value, String> + 'a;

/// `text` with each `${reference}` replaced by what `lookup` makes of it: its JSON, or inside a
/// JSON string its text. A reference may hold references (`${steps/${i}}`).
fn fill(text: &str, lookup: &mut Lookup) -> std::result::Result<String, String> {
    fill_in(text, lookup, 0)
}

/// [`fill`] at `depth` references deep: within one (`depth` > 0) every value is its text.
fn fill_in(text: &str, lookup: &mut Lookup, depth: usize) -> std::result::Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let (mut quoted, mut escaped) = (false, false);
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("${") {
            if depth >= MAX_DEPTH {
                return Err(format!("references go {MAX_DEPTH} deep at most"));
            }
            let end = closing(after).ok_or("a '${' is not closed with '}'")?;
            let reference = fill_in(after.get(..end).unwrap_or_default(), lookup, depth + 1)?;
            let value = lookup(reference.trim())?;
            match (&value, quoted || depth > 0) {
                (Value::String(text), true) if depth > 0 => out.push_str(text),
                (_, false) => out.push_str(&value.to_string()),
                (Value::String(text), true) => out.push_str(&escape(text)),
                (_, true) => out.push_str(&escape(&value.to_string())),
            }
            if out.len() > MAX_BYTES {
                return Err(format!("the line grows past {MAX_BYTES} bytes with its variables filled in"));
            }
            (rest, escaped) = (after.get(end + 1..).unwrap_or_default(), false);
            continue;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
        }
        out.push(c);
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
    }
    Ok(out)
}

/// Where the `}` that closes a reference lies in what follows its `${`, past the references it holds.
fn closing(after: &str) -> Option<usize> {
    let (mut depth, mut previous) = (0usize, ' ');
    for (at, c) in after.char_indices() {
        match c {
            '{' if previous == '$' => depth += 1,
            '}' if depth == 0 => return Some(at),
            '}' => depth -= 1,
            _ => {}
        }
        previous = c;
    }
    None
}

/// `text` as it is written inside a JSON string.
fn escape(text: &str) -> String {
    let quoted = Value::from(text).to_string();
    quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"')).unwrap_or_default().to_string()
}

fn json_of(text: &str) -> std::result::Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("'{text}' is not JSON: {e}"))
}

/// How many turns a repeat takes: a whole number of them, or one for each item of a list.
fn turns(count: &str) -> std::result::Result<usize, String> {
    let no = || format!("'{}' is no count: write a whole number of 0 or more, or a list", count.trim());
    match serde_json::from_str::<Value>(count) {
        Ok(Value::Array(items)) => Ok(items.len()),
        Ok(number) => number.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(no),
        Err(_) => Err(no()),
    }
}

/// A command's parameters as written (nothing is `{}`): a JSON object.
fn parameters(text: &str) -> std::result::Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(object @ Value::Object(_)) => Ok(object),
        Ok(_) => Err(format!("the parameters are no JSON object: {text}")),
        Err(e) => Err(format!("the parameters are not JSON: {e}")),
    }
}

// ---- running one ----

#[derive(Default)]
struct Runner {
    vars: BTreeMap<String, Value>,
    entries: Vec<Entry>,
    commands: usize,
}

impl Runner {
    /// The value `reference` (`name` or `name/json/pointer`) names. A pointer to nothing is an
    /// error, or null when `lenient`.
    fn lookup(&self, reference: &str, lenient: bool) -> std::result::Result<Value, String> {
        let (name, pointer) = reference.split_once('/').map_or((reference, None), |(name, pointer)| (name, Some(pointer)));
        let value = match self.vars.get(name) {
            Some(value) => value,
            None if name == "result" => &Value::Null,
            None if name == "i" => return Err("${i} counts the turns of a repeat, and there is none here".into()),
            None => return Err(format!("no variable ${name} is set")),
        };
        match pointer.map(|pointer| (pointer, value.pointer(&format!("/{pointer}")))) {
            None => Ok(value.clone()),
            Some((_, Some(found))) => Ok(found.clone()),
            Some(_) if lenient => Ok(Value::Null),
            Some((pointer, None)) => Err(format!("${name} has nothing at /{pointer}")),
        }
    }

    /// `text` with the references filled in.
    fn filled(&self, text: &str) -> std::result::Result<String, String> {
        fill(text, &mut |r| self.lookup(r, false))
    }

    /// Runs `lines`; whether a `stop if` ended the script.
    fn block(&mut self, s: &mut Session, lines: &[Line]) -> std::result::Result<bool, Fault> {
        for line in lines {
            let at = line.at;
            let fault = |why: String| (at, why);
            step(s).map_err(fault)?;
            match &line.what {
                Do::Run(id, params) => {
                    let text = self.filled(params).map_err(fault)?;
                    let params = parameters(&text).map_err(|why| (at, format!("{id}: {why}")))?;
                    let answer = s.execute(id, &params).map_err(|e| (at, format!("{id}: {e}")))?;
                    let text = if text.trim().is_empty() { id.to_string() } else { format!("{id} {}", text.trim()) };
                    self.entries.push(Entry { line: at, text, result: Ok(answer.clone()) });
                    self.vars.insert("result".into(), answer);
                    self.commands += 1;
                }
                Do::Set(name, value) => {
                    let text = self.filled(value).map_err(fault)?;
                    let value = json_of(&text).map_err(fault)?;
                    self.entries.push(Entry { line: at, text: format!("${name} = {text}"), result: Ok(value.clone()) });
                    self.vars.insert(name.clone(), value);
                }
                Do::Repeat(count, body) => {
                    let turns = self.filled(count).and_then(|count| turns(&count)).map_err(fault)?;
                    let outer = self.vars.remove("i");
                    let mut outcome = Ok(false);
                    for turn in 0..turns {
                        // A turn is a step too: an empty repeat of a billion still ends.
                        if let Err(why) = step(s) {
                            outcome = Err(fault(why));
                            break;
                        }
                        self.vars.insert("i".into(), json!(turn));
                        match self.block(s, body) {
                            Ok(false) => {}
                            other => {
                                outcome = other;
                                break;
                            }
                        }
                    }
                    match outer {
                        Some(i) => self.vars.insert("i".into(), i),
                        None => self.vars.remove("i"),
                    };
                    if outcome? {
                        return Ok(true);
                    }
                }
                Do::Stop(left, right) => {
                    let (left, right) = (self.filled(left).map_err(fault)?, self.filled(right).map_err(fault)?);
                    let (value, wanted) = (self.lookup(left.trim_start_matches('$'), true).map_err(fault)?, json_of(&right).map_err(fault)?);
                    // 120 is 120.0: numbers are equal by their value, not by how they were written.
                    let same = match (value.as_f64(), wanted.as_f64()) {
                        (Some(a), Some(b)) => a == b,
                        _ => value == wanted,
                    };
                    if same {
                        self.entries.push(Entry { line: at, text: format!("stop if {left} == {right}"), result: Ok(json!({"stopped": true})) });
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

/// Counts a line run against what the running scripts may run.
fn step(s: &mut Session) -> std::result::Result<(), String> {
    s.scripts.left = s.scripts.left.checked_sub(1).ok_or(format!("the script has run {MAX_STEPS} lines, the most it may: is a repeat too long?"))?;
    Ok(())
}

/// The script a command names: its `text`, a file at `path`, or one of the user's by `name`.
fn source(s: &Session, p: &Value) -> Result<String> {
    let path = match (text(p, "text"), text(p, "path"), text(p, "name")) {
        (Some(text), ..) if text.len() > MAX_BYTES => return Err(Error::BadParam(format!("a script holds {MAX_BYTES} bytes at most"))),
        (Some(text), ..) => return Ok(text.to_string()),
        (None, Some(path), _) => PathBuf::from(path),
        (None, None, Some(name)) => {
            let path = file(name)?;
            s.may_read(&path)?;
            if !path.is_file() {
                return Err(Error::NotFound(format!("you have no script called '{}' (see script.list)", name.trim())));
            }
            path
        }
        (None, None, None) => return Err(Error::BadParam("'text', 'path' or 'name' (one of your scripts) is required".into())),
    };
    s.may_read(&path)?;
    let shown = path.display();
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES as u64) {
        return Err(Error::Io(format!("{shown}: a script holds {MAX_BYTES} bytes at most")));
    }
    let bytes = s.read_file(&path)?;
    String::from_utf8(bytes).map_err(|_| Error::Io(format!("{shown}: not a text file")))
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let text = source(s, p)?;
    let typed = flag(p, "typed")? == Some(true);
    if typed {
        let history = &mut s.scripts.history;
        if history.back() != Some(&text) {
            if history.len() >= MAX_HISTORY {
                history.pop_front();
            }
            history.push_back(text.clone());
        }
    }
    if s.scripts.depth >= MAX_NESTED {
        return Err(Error::BadParam(format!("scripts run scripts {MAX_NESTED} deep at most")));
    }
    let line_of = |at: usize| text.lines().nth(at.saturating_sub(1)).unwrap_or_default().trim().to_string();
    let failed = |s: &mut Session, (at, why): Fault| {
        s.scripts.keep(Entry { line: at, text: line_of(at), result: Err(why.clone()) });
        Error::Io(format!("line {at}: {why}"))
    };
    let script = match parse(&text) {
        Ok(script) => script,
        Err(fault) => return Err(failed(s, fault)),
    };
    let (before, selected, undo, redo) = (s.project.clone(), (s.pattern, s.channel, s.insert), s.undo.clone(), s.redo.clone());
    let (pattern_ids, bank) = (s.pattern_ids.clone(), s.bank.clone());
    let (program, pending) = (s.controllers.program, s.controllers.outbox.len());
    let (armed, track_edits, mixer_edits) = (s.view.arrange.armed, s.track_edits, s.mixer_edits);
    let (path, dirty, stepped) = (s.path.clone(), s.dirty, s.scripts.stepped);
    let vars = s.scripts.vars.clone();
    if s.scripts.depth == 0 {
        s.scripts.left = MAX_STEPS;
    }
    let mut runner = Runner { vars: if typed { std::mem::take(&mut s.scripts.vars) } else { BTreeMap::new() }, ..Runner::default() };
    s.scripts.depth += 1;
    s.scripts.bases.push(before.clone());
    // What a switch of arrangement takes of a performance take is kept until the script is over.
    let held = s.perform.held.take();
    let performing = s.perform.clone();
    let outcome = runner.block(s, &script.lines);
    let split = std::mem::replace(&mut s.perform.held, held);
    s.scripts.depth -= 1;
    let base = s.scripts.bases.pop().unwrap_or_else(|| before.clone());
    for entry in &runner.entries {
        s.scripts.keep(entry.clone());
    }
    let stopped = match outcome {
        Ok(stopped) => {
            if s.scripts.depth > 0 && s.perform.held.is_none() {
                s.perform.held = split;
            }
            stopped
        }
        Err(fault) => {
            // All or nothing: the project goes back to what it was, with its file, its history and
            // the track armed on it. Saved or opened on the way, it may differ from its file now:
            // it counts as unsaved.
            s.dirty |= dirty || !Arc::ptr_eq(&before, &s.project);
            // Only the plugins it let go of take the settings they ran with: they load again.
            let mut restored = before;
            crate::hosting::carry_removed(s, &base, &mut restored);
            (s.project, (s.pattern, s.channel, s.insert), s.undo, s.redo, s.last_drag, s.path) = (restored, selected, undo, redo, None, path);
            s.pattern_ids = pattern_ids;
            s.restore_files(bank);
            s.view.arrange.armed = armed;
            s.controllers.program = program;
            s.controllers.outbox.truncate(pending);
            s.scripts.vars = vars;
            // Putting back mixer tracks the script renumbered renumbers them again: the meters'
            // peaks gathered meanwhile, and those selected together, are by the script's order.
            if s.mixer_edits != mixer_edits {
                s.together.clear();
                s.mixer_edits = s.mixer_edits.wrapping_add(1);
            }
            s.sync();
            // What was played before a switch it rolled back is recorded again with the take.
            crate::perform::rolled_back(s, performing, split);
            return Err(failed(s, fault));
        }
    };
    let result = runner.vars.get("result").cloned();
    if typed {
        s.scripts.vars = runner.vars;
    }
    // One undo step for all the script did, unless it says otherwise, or it took the project to
    // another file (opened one, saved it under another name): what is undone stays with its file.
    // A script that undid or redid leaves the history as it would be by hand: an undo is no edit.
    if !script.each && s.path == path && s.scripts.stepped == stepped {
        // The plugins' own state a save stored on the way is no edit either: the step starts from
        // it. A state the script loaded is one, and stays in the step.
        let before = base;
        // A script that only took the armed track elsewhere among tracks like it changed it too.
        let changed =
            !Arc::ptr_eq(&before, &s.project) && (!crate::same_project(&before, &s.project) || s.view.arrange.armed != armed || s.pattern_ids != pattern_ids);
        (s.undo, s.last_drag) = (undo, None);
        if changed {
            // Its undo or redo disarms if it put tracks elsewhere.
            let selection = crate::HistorySelection { pattern: selected.0, insert: selected.2, leaving_pattern: s.pattern };
            s.undo.push((before, LABEL, s.track_edits != track_edits, pattern_ids, selection));
            if s.undo.len() > UNDO_LIMIT {
                s.undo.remove(0);
            }
            s.redo.clear();
        } else {
            s.redo = redo;
        }
    }
    if typed {
        s.scripts.draft.push(text.trim().to_string());
    }
    Ok(json!({"log": runner.entries, "commands": runner.commands, "stopped": stopped, "result": result}))
}

// ---- checking one ----

/// Goes through `lines` as a run would, without running anything: the variables are set where
/// they are, but stand for nothing.
fn audit(lines: &[Line], known: &mut BTreeSet<String>, looped: bool, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    for line in lines {
        let at = line.at;
        let mut stand_in = |reference: &str| {
            let name = reference.split('/').next().unwrap_or_default();
            match name {
                "i" if !looped => Err("${i} counts the turns of a repeat, and there is none here".to_string()),
                _ if name == "result" || name == "i" || known.contains(name) => Ok(json!(0)),
                _ => Err(format!("no variable ${name} is set before this line")),
            }
        };
        match &line.what {
            Do::Run(id, params) => {
                match fill(params, &mut stand_in).and_then(|text| parameters(&text).or_else(|why| if params.contains("${") { Ok(json!({})) } else { Err(why) }))
                {
                    Err(why) => errors.push(format!("line {at}: {id}: {why}")),
                    Ok(params) => {
                        let takes = crate::COMMANDS.iter().find(|c| c.id == *id).map_or("", |c| c.params);
                        let words: BTreeSet<&str> = takes.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).collect();
                        let unknown = params.as_object().into_iter().flat_map(|map| map.keys()).filter(|key| *key != "drag" && !words.contains(key.as_str()));
                        for key in unknown {
                            let takes = if takes.is_empty() { "nothing".to_string() } else { takes.to_string() };
                            warnings.push(format!("line {at}: {id} takes no '{key}' (it takes {takes})"));
                        }
                    }
                }
            }
            Do::Set(name, value) => {
                if let Err(why) = fill(value, &mut stand_in).and_then(|text| json_of(&text)) {
                    errors.push(format!("line {at}: {why}"));
                }
                known.insert(name.clone());
            }
            Do::Repeat(count, body) => {
                if let Err(why) = fill(count, &mut stand_in) {
                    errors.push(format!("line {at}: {why}"));
                }
                audit(body, known, true, errors, warnings);
            }
            Do::Stop(left, right) => {
                let head = left.split('/').next().unwrap_or_default();
                let checked = fill(left, &mut stand_in)
                    .and_then(|_| if head.contains("${") { Ok(Value::Null) } else { stand_in(head.trim_start_matches('$')) })
                    .and_then(|_| fill(right, &mut stand_in))
                    .and_then(|right| json_of(&right));
                if let Err(why) = checked {
                    errors.push(format!("line {at}: {why}"));
                }
            }
        }
    }
}

fn check(s: &mut Session, p: &Value) -> Result<Value> {
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    match parse(&source(s, p)?) {
        Ok(script) => audit(&script.lines, &mut BTreeSet::new(), false, &mut errors, &mut warnings),
        Err((at, why)) => errors.push(format!("line {at}: {why}")),
    }
    Ok(json!({"ok": errors.is_empty(), "errors": errors, "warnings": warnings}))
}

// ---- recording ----

/// Commands whose drags set a value: of the steps of one drag on one target, the last stands for
/// all. (Other drags add or move by steps, a note or a clip each, and are kept step by step.)
const SETTERS: &[&str] = &[
    "transport.tempo",
    "transport.masterPitch",
    "mixer.set",
    "mixer.effect",
    "mixer.send",
    "channel.set",
    "channel.param",
    "channel.settings",
    "automation.shape",
    "automation.lfo",
    "playlist.clipProps",
];
/// The parameters that say what a command acts on.
const TARGETS: &[&str] = &["channel", "channels", "insert", "inserts", "slot", "param", "index", "clip", "clips", "automation", "pattern", "to"];

/// Whether `id` with `params` makes the step recorded before it (`last`) one of the same drag.
fn supersedes(last: &(String, Value), id: &str, params: &Value) -> bool {
    let (Some(now), Some(was)) = (params.as_object(), last.1.as_object()) else { return false };
    let drag = now.get("drag").filter(|drag| !drag.is_null());
    last.0 == id
        && SETTERS.contains(&id)
        && drag.is_some()
        && drag == was.get("drag")
        && now.len() == was.len()
        && now.keys().all(|key| was.contains_key(key))
        && TARGETS.iter().all(|key| now.get(*key) == was.get(*key))
}

/// Notes a command that just ran (see [`Session::execute`]) in the macro being recorded.
pub(crate) fn capture(s: &mut Session, id: &str, params: &Value, ok: bool) {
    // A parameter moved while automation is recorded writes its curve on the way: every step counts then.
    let merge = !s.record.record_automation;
    let console = &mut s.scripts;
    let Some(calls) = console.recording.as_mut() else { return };
    if !ok || console.depth > 0 || id.starts_with("script.") || id == "view.scriptOutput" {
        return;
    }
    if merge && calls.last().is_some_and(|last| supersedes(last, id, params)) {
        calls.pop();
    }
    if calls.len() < MAX_LINES {
        calls.push((id.to_string(), params.clone()));
    }
}

/// A command and its parameters as a line of a script.
fn line(id: &str, params: &Value) -> String {
    if params.is_null() || params.as_object().is_some_and(serde_json::Map::is_empty) { id.to_string() } else { format!("{id} {params}") }
}

fn record(s: &mut Session, _: &Value) -> Result<Value> {
    if s.scripts.recording.is_some() {
        return Err(Error::BadParam("a macro is being recorded already: script.stop ends it".into()));
    }
    s.scripts.recording = Some(Vec::new());
    Ok(json!({"recording": true}))
}

fn stop(s: &mut Session, p: &Value) -> Result<Value> {
    let to = text(p, "name").map(|name| s.destination(file(name)?)).transpose()?;
    let calls = s.scripts.recording.as_ref().ok_or_else(|| Error::BadParam("no macro is being recorded: script.record starts one".into()))?;
    let lines: Vec<String> = calls.iter().map(|(id, params)| line(id, params)).collect();
    let text = lines.join("\n");
    if let Some(to) = &to {
        write(to, &text)?;
    } else {
        s.view.tools.script_output = true;
    }
    s.scripts.recording = None;
    s.scripts.draft = lines;
    Ok(json!({"text": text, "commands": s.scripts.draft.len(), "path": to.as_ref().map(Destination::path)}))
}

// ---- the user's scripts ----

/// Where the user's scripts are kept.
pub fn folder() -> Result<PathBuf> {
    Ok(autosave::data_dir().ok_or_else(|| Error::Io("no user data folder to keep scripts in".into()))?.join("scripts"))
}

/// [`folder`], where the `grants` let it be read.
fn opened(grants: Option<&Roots>) -> Result<UserFolder<'_>> {
    UserFolder::open(folder()?, grants)
}

/// The file of the user's script `name`.
fn file(name: &str) -> Result<PathBuf> {
    Ok(folder()?.join(format!("{}.{EXTENSION}", userpresets::file_name(name, "a script")?)))
}

/// What a look through the whole scripts folder found (see [`scan`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// The scripts there, by name as their files spell it (case and all).
    pub names: BTreeSet<String>,
    /// Entries named like a script that could not be looked at just now: they may be scripts.
    pub unsure: BTreeSet<String>,
    /// Whether every entry of the folder was read.
    pub whole: bool,
}

/// Looks through the whole scripts folder, however many scripts it holds; `None` when the folder
/// is outside the `grants` or could not be opened just now (one that is not there holds none). An
/// entry that cannot be looked at is told apart from the rest: one whose file is not there (a link
/// to nothing, a file deleted meanwhile) is no script, any other trouble leaves it unsure, as does
/// a link that leads out of the `grants`. Either way the others are listed.
pub(crate) fn scan(grants: Option<&Roots>) -> Option<Listing> {
    let folder = opened(grants).ok()?;
    let mut listing = Listing { whole: true, ..Listing::default() };
    for entry in folder.entries().ok()? {
        let Ok(path) = entry else {
            // The rest of the folder cannot be read.
            listing.whole = false;
            break;
        };
        if path.extension().is_none_or(|ext| ext != EXTENSION) {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()).filter(|name| userpresets::file_name(name, "").is_ok()) else { continue };
        if !folder.lets(&path) {
            listing.unsure.insert(name.to_string());
            continue;
        }
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => listing.names.insert(name.to_string()),
            Ok(_) => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => listing.unsure.insert(name.to_string()),
        };
    }
    Some(listing)
}

/// Every one of the user's scripts that is surely there, by its name as its file spells it,
/// however many there are; `None` when the folder could not be opened just now (see [`scan`]).
pub fn all_names(grants: Option<&Roots>) -> Option<BTreeSet<String>> {
    scan(grants).map(|listing| listing.names)
}

/// Whether the user's script `name` is known to be gone, `listing` being [`scan`]'s: the name is
/// not one a script is saved under as it is written, or the whole folder was read and no file in
/// it is spelled so (a file renamed `FASTER` is no longer `Faster`, even where the system finds it
/// by either). A folder, or an entry of that name, that could not be looked at says nothing, and
/// the script is not taken for gone.
pub(crate) fn gone(name: &str, listing: Option<&Listing>) -> bool {
    name != name.trim()
        || userpresets::file_name(name, "").is_err()
        || listing.is_some_and(|listing| listing.whole && !listing.names.contains(name) && !listing.unsure.contains(name))
}

/// The user's scripts that the `grants` let be read, by name.
pub fn names(grants: Option<&Roots>) -> Vec<String> {
    let Ok(folder) = opened(grants) else { return Vec::new() };
    let mut names: Vec<String> = folder
        .entries()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|path| path.extension().is_some_and(|ext| ext == EXTENSION) && folder.lets(path) && path.is_file())
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
        .filter(|name| userpresets::file_name(name, "").is_ok())
        .take(MAX_LISTED)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

fn write(to: &Destination, text: &str) -> Result<()> {
    to.make_folder()?;
    to.write(format!("{text}\n").as_bytes())
}

fn save(s: &mut Session, p: &Value) -> Result<Value> {
    let name = text(p, "name").ok_or_else(|| Error::BadParam("'name' is required".into()))?;
    let path = file(name)?;
    let text = text(p, "text").map_or_else(|| s.scripts.draft.join("\n"), str::to_string);
    if text.trim().is_empty() {
        return Err(Error::BadParam("nothing to save: type commands into View > Script output, record a macro, or give 'text'".into()));
    }
    if text.len() > MAX_BYTES {
        return Err(Error::BadParam(format!("a script holds {MAX_BYTES} bytes at most")));
    }
    let to = s.destination(path)?;
    write(&to, &text)?;
    Ok(json!({"name": name.trim(), "path": to.path()}))
}

fn output(s: &mut Session, p: &Value) -> Result<Value> {
    let mut out = if flag(p, "clear")? == Some(true) {
        s.scripts.entries.clear();
        json!({"open": s.view.tools.script_output})
    } else {
        toggle(s, p, |v| &mut v.tools.script_output)?
    };
    let console = &s.scripts;
    out["entries"] = json!(console.entries);
    out["recording"] = json!(console.recording());
    out["draft"] = json!(console.draft);
    Ok(out)
}

#[cfg(test)]
#[path = "tests_scripts.rs"]
mod tests;
