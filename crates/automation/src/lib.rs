//! Agent access to LoopCraft: a Model Context Protocol server (JSON-RPC 2.0, one message per
//! line on stdio) in front of a [`Backend`]. [`Headless`] runs commands on an in-process session;
//! [`Bridge`] forwards to a running app's control channel (`loopcraft --control <port>`), which
//! adds the UI tools: finding controls, clicking, dragging, typing and screenshots.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod access;

use std::io::{BufRead, Write};
use std::net::SocketAddr;
use std::path::PathBuf;

use craft_automation::args::{ControlOptions, EnvNames, FlagNames, Source, Sources};
use craft_automation::client::{ConnectError, ControlClient};
use loopcraft_engine::Session;
use serde_json::{Value, json};

/// Something that answers control-protocol methods (`engine.execute`, `ui.click`, …).
pub trait Backend {
    fn call(&mut self, method: &str, params: &Value) -> Result<Value, String>;
}

/// An in-process session with no window: commands and inspection only.
pub struct Headless(pub Session);

impl Backend for Headless {
    fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.0
            .control(method, params)
            .unwrap_or_else(|| Err(format!("'{method}' needs the running app: start `loopcraft --control 9878`, then use `loopcraft-cli mcp --bridge 9878 --control-token <the token it printed>`")))
    }
}

/// A connection to a running app's control channel, signed in with its control token. Wire format,
/// the framework's: one JSON object per line, `{"id": 1, "method": "…", "params": {…}}` →
/// `{"id": 1, "ok": true, "result": …}`. An app that was closed and started again is connected to
/// at the next call.
pub struct Bridge {
    port: u16,
    token: String,
    /// `None` once the connection is lost.
    client: Option<ControlClient>,
}

impl Bridge {
    /// Connects to the app's control channel on `port` on this machine and signs in with `token`.
    pub fn connect(port: u16, token: &str) -> Result<Self, ConnectError> {
        let client = ControlClient::connect(address(port), token)?;
        Ok(Self { port, token: token.to_owned(), client: Some(client) })
    }

    /// The connection when it can carry a call, else a new one. Nothing has been sent at this point.
    fn usable_client(&mut self) -> Result<&mut ControlClient, String> {
        let client = match self.client.take().filter(ControlClient::is_usable) {
            Some(client) => client,
            // The app may be gone: another program on its port must not be sent the token.
            None => ControlClient::connect_challenged(address(self.port), &self.token).map_err(|why| self.not_reconnected(&why))?,
        };
        Ok(self.client.insert(client))
    }

    fn not_reconnected(&self, why: &ConnectError) -> String {
        let port = self.port;
        match why {
            ConnectError::Refused(why) => {
                format!(
                    "the app on port {port} refused the sign-in: {why}; check that it is `loopcraft --control {port}` with the control token this server was given"
                )
            }
            _ => format!("cannot reach the app on port {port}: {why}; start it with `loopcraft --control {port}` and the same control token, then try again"),
        }
    }
}

fn address(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

impl Backend for Bridge {
    fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let client = self.usable_client()?;
        let result = client.call(method, params.clone());
        if client.is_broken() {
            // Never sent again: the app may have carried it out before the connection was lost.
            return result.map_err(|why| {
                format!("the connection to the app failed: {why}; '{method}' may or may not have run, so check with `inspect` before trying again")
            });
        }
        result
    }
}

/// The token a bridge signs in with: `token` or the content of `token_file`, as the command line
/// gave them, else `LOOPCRAFT_CONTROL_TOKEN` or `LOOPCRAFT_CONTROL_TOKEN_FILE`. Neither, both, or
/// a malformed token is an error that names the flags and variables, never the token; a client
/// never makes a token up.
pub fn client_token(token: Option<String>, token_file: Option<PathBuf>) -> Result<String, String> {
    let given = |set: bool| set.then_some(Source::Flag);
    let sources = Sources { token: given(token.is_some()), token_file: given(token_file.is_some()), ..Sources::default() };
    let flags = ControlOptions { token, token_file, sources, ..ControlOptions::default() };
    let names = EnvNames::for_app("LOOPCRAFT");
    let options = ControlOptions::resolve_tokens(flags, &names).map_err(|e| e.to_string())?;
    craft_automation::security::client_token(options.token.as_deref(), options.token_file.as_deref(), &FlagNames::default(), &names).map_err(|e| e.to_string())
}

struct Tool {
    name: &'static str,
    /// A control-protocol method (`engine.…`, `ui.…`), or a command id the tool runs through
    /// `engine.execute` with its arguments as the parameters.
    method: &'static str,
    description: &'static str,
    /// JSON Schema `properties` and `required`, as JSON text.
    properties: &'static str,
    required: &'static [&'static str],
}

const POINT: &str =
    r#"{"type": "object", "description": "A point: {\"id\": a control's automation id (see ui_widgets)} or {\"x\": …, \"y\": …} in UI points"}"#;
const MODIFIERS: &str = r#""ctrl": {"type": "boolean"}, "shift": {"type": "boolean"}, "alt": {"type": "boolean"}"#;

fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "execute",
            method: "engine.execute",
            description: "Run a LoopCraft command by id (see the `commands` tool for ids and parameters). Everything the menus, toolbar and editors do is a command: transport, channels, steps, notes, patterns, playlist clips, mixer, effects, files, export. Indexes left out of `params` fall back to the current selection.",
            properties: r#""command": {"type": "string", "description": "Command id, e.g. channel.step"}, "params": {"type": "object", "description": "Command parameters"}"#,
            required: &["command"],
        },
        Tool {
            name: "commands",
            method: "engine.commands",
            description: "List every command: id, label, menu path, shortcut and parameters.",
            properties: "",
            required: &[],
        },
        Tool {
            name: "inspect",
            method: "engine.inspect",
            description: "The whole state as JSON: the project (channels, patterns and notes, playlist, mixer and effects), the selection, transport, open windows, file and undo state, meters. Use it to verify your edits.",
            properties: "",
            required: &[],
        },
        Tool {
            name: "run_script",
            method: "script.run",
            description: "Run a LoopCraft script: a command a line (`channel.step {\"step\": 4}`), `#` comments, `$name = <json>` variables used as `${name}`, `$result` (the last answer; `${result/clip}` by JSON pointer), `repeat N { … }` counting `${i}` from 0, and `stop if $result/x == <json>`. It runs whole or not at all and answers each line's result. Edits normally form one undo step. They keep their individual history entries with `# undo: each`, when the script opens a project or saves it under another name, or when `edit.undo`, `edit.redo` or `edit.step` moves through history. `script.check` (through execute) checks one without running it.",
            properties: r#""text": {"type": "string", "description": "The script"}, "path": {"type": "string", "description": "A .loopscript file instead"}, "name": {"type": "string", "description": "One of the user's scripts instead (script.list)"}"#,
            required: &[],
        },
        Tool {
            name: "ui_widgets",
            method: "ui.widgets",
            description: "Automation id and rectangle of every control on screen (running app only).",
            properties: r#""prefix": {"type": "string", "description": "Only ids starting with this, e.g. rack. or mixer.3."}"#,
            required: &[],
        },
        Tool {
            name: "ui_click",
            method: "ui.click",
            description: "Click a control by automation id, or a point; `count` 2 for a double-click. A menu entry or a list row not yet on screen is brought there first (running app only).",
            properties: r#""id": {"type": "string"}, "x": {"type": "number"}, "y": {"type": "number"}, "button": {"enum": ["left", "right", "middle"]}, "count": {"type": "integer"}, MODIFIERS"#,
            required: &[],
        },
        Tool {
            name: "ui_drag",
            method: "ui.drag",
            description: "Press at `from`, move to `to`, release (running app only).",
            properties: r#""from": POINT, "to": POINT, "steps": {"type": "integer"}, "button": {"enum": ["left", "right", "middle"]}, MODIFIERS"#,
            required: &["from", "to"],
        },
        Tool {
            name: "ui_scroll",
            method: "ui.wheel",
            description: "Turn the wheel over a control or point; with ctrl it zooms (running app only).",
            properties: r#""id": {"type": "string"}, "x": {"type": "number"}, "y": {"type": "number"}, "dx": {"type": "number"}, "dy": {"type": "number"}, MODIFIERS"#,
            required: &[],
        },
        Tool {
            name: "ui_key",
            method: "ui.key",
            description: "Press a key, e.g. Space, F7, Z with ctrl; Escape closes the tool window in front and Enter is its primary button. `hold` keeps a key down, e.g. a note of the typing keyboard, until ui.release with that key (running app only).",
            properties: r#""key": {"type": "string"}, "hold": {"type": "boolean"}, MODIFIERS"#,
            required: &["key"],
        },
        Tool {
            name: "ui_release",
            method: "ui.release",
            description: "Let go of a mouse button or of a key held with `hold` (running app only).",
            properties: r#""key": {"type": "string"}, "button": {"enum": ["left", "right", "middle"]}"#,
            required: &[],
        },
        Tool {
            name: "ui_text",
            method: "ui.type",
            description: "Type text into the focused field (running app only).",
            properties: r#""text": {"type": "string"}"#,
            required: &["text"],
        },
        Tool {
            name: "ui_screenshot",
            method: "ui.screenshot",
            description: "A PNG of the app window, written to `path` or returned inline as base64 (running app only).",
            properties: r#""path": {"type": "string", "description": "Where to write the PNG"}"#,
            required: &[],
        },
    ]
}

fn tool_list() -> Value {
    tools()
        .iter()
        .map(|t| {
            let properties = t.properties.replace("MODIFIERS", MODIFIERS).replace("POINT", POINT);
            // The property tables above are literals; a typo there shows up as an empty schema in tests.
            let properties: Value = serde_json::from_str(&format!("{{{properties}}}")).unwrap_or_else(|_| json!({}));
            json!({"name": t.name, "description": t.description, "inputSchema": {"type": "object", "properties": properties, "required": t.required}})
        })
        .collect()
}

fn call_tool(backend: &mut dyn Backend, params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let result = match tools().iter().find(|t| t.name == name) {
        Some(tool) => {
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            if tool.method.starts_with("engine.") || tool.method.starts_with("ui.") {
                backend.call(tool.method, &arguments)
            } else {
                backend.call("engine.execute", &json!({"command": tool.method, "params": arguments}))
            }
        }
        None => Err(format!("unknown tool '{name}'")),
    };
    let (text, is_error) = match result {
        Ok(v) => (serde_json::to_string(&v).unwrap_or_default(), false),
        Err(e) => (e, true),
    };
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

/// Answers one JSON-RPC message; `None` for notifications.
pub fn handle_message(backend: &mut dyn Backend, message: &Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let params = message.get("params").unwrap_or(&Value::Null);
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "loopcraft", "version": env!("CARGO_PKG_VERSION")},
            "instructions": "LoopCraft is a pattern-based music workstation. Use `commands` to learn the command set, `execute` to make music, `inspect` to check the result, and file.export to render audio.",
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tool_list()}),
        "tools/call" => call_tool(backend, params),
        other => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {other}")}})),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Serves MCP until `input` ends. Malformed lines get a JSON-RPC parse error, never a crash, and
/// never the end of the session: a line that is not UTF-8 is a parse error like any other.
pub fn serve(backend: &mut dyn Backend, mut input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? > 0 {
        let message = serde_json::from_slice::<Value>(&line);
        let blank = line.iter().all(u8::is_ascii_whitespace);
        line.clear();
        if blank {
            continue;
        }
        let reply = match message {
            Ok(message) => handle_message(backend, &message),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_fuzz;
