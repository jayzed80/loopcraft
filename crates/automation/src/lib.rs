//! Agent access to LoopCraft: a Model Context Protocol server (JSON-RPC 2.0, one message per
//! line on stdio) in front of a [`Backend`]. [`Headless`] runs commands on an in-process session;
//! [`Bridge`] forwards to a running app's control channel (`loopcraft --control <port>`), which
//! adds the UI tools: finding controls, clicking, dragging, typing and screenshots.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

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
            .unwrap_or_else(|| Err(format!("'{method}' needs the running app: start `loopcraft --control 9878`, then use `loopcraft-cli mcp --bridge 9878`")))
    }
}

/// A connection to a running app's control channel. Wire format, one JSON object per line:
/// `{"id": 1, "method": "…", "params": {…}}` → `{"id": 1, "ok": true, "result": …}`.
pub struct Bridge {
    stream: BufReader<TcpStream>,
    next_id: u64,
}

impl Bridge {
    pub fn connect(port: u16) -> std::io::Result<Self> {
        Ok(Bridge { stream: BufReader::new(TcpStream::connect(("127.0.0.1", port))?), next_id: 0 })
    }
}

impl Backend for Bridge {
    fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        self.next_id += 1;
        let request = json!({"id": self.next_id, "method": method, "params": params});
        let io = |e: std::io::Error| format!("lost the connection to the app: {e}");
        writeln!(self.stream.get_mut(), "{request}").map_err(io)?;
        let mut line = String::new();
        if self.stream.read_line(&mut line).map_err(io)? == 0 {
            return Err("the app closed the connection".into());
        }
        let reply: Value = serde_json::from_str(&line).map_err(|e| format!("bad reply from the app: {e}"))?;
        if reply["ok"] == true { Ok(reply["result"].clone()) } else { Err(reply["error"].as_str().unwrap_or("the app reported an error").to_string()) }
    }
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

const POINT: &str = r#"{"description": "A control's automation id (see ui_widgets) or [x, y] in UI points"}"#;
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
            description: "Click a control by automation id, or a point; `double` for a double-click. A row scrolled out of sight in a menu or a list is scrolled to first (running app only).",
            properties: r#""id": {"type": "string"}, "x": {"type": "number"}, "y": {"type": "number"}, "button": {"enum": ["primary", "secondary", "middle"]}, "double": {"type": "boolean"}, MODIFIERS"#,
            required: &[],
        },
        Tool {
            name: "ui_drag",
            method: "ui.drag",
            description: "Press at `from`, move to `to`, release (running app only).",
            properties: r#""from": POINT, "to": POINT, "steps": {"type": "integer"}, "button": {"enum": ["primary", "secondary", "middle"]}, MODIFIERS"#,
            required: &["from", "to"],
        },
        Tool {
            name: "ui_scroll",
            method: "ui.scroll",
            description: "Scroll the wheel over a control or point; with ctrl it zooms (running app only).",
            properties: r#""id": {"type": "string"}, "x": {"type": "number"}, "y": {"type": "number"}, "dx": {"type": "number"}, "dy": {"type": "number"}, MODIFIERS"#,
            required: &[],
        },
        Tool {
            name: "ui_key",
            method: "ui.key",
            description: "Press a key, e.g. Space, F7, Z with ctrl; Escape closes the tool window in front and Enter is its primary button. `action` down and up hold a key, e.g. a note of the typing keyboard (running app only).",
            properties: r#""key": {"type": "string"}, "action": {"enum": ["press", "down", "up"]}, MODIFIERS"#,
            required: &["key"],
        },
        Tool {
            name: "ui_text",
            method: "ui.text",
            description: "Type text into the focused field (running app only).",
            properties: r#""text": {"type": "string"}"#,
            required: &["text"],
        },
        Tool {
            name: "ui_screenshot",
            method: "ui.screenshot",
            description: "Save a PNG of the app window (running app only).",
            properties: r#""path": {"type": "string", "description": "Where to write the PNG"}"#,
            required: &["path"],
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
