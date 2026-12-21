use super::*;

/// A minimal MCP client over the line protocol.
struct Client {
    backend: Headless,
    next_id: u64,
}

impl Client {
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params});
        let mut out = Vec::new();
        serve(&mut self.backend, format!("{request}\n").as_bytes(), &mut out).unwrap();
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["id"], self.next_id);
        reply
    }

    /// Calls a tool and returns its parsed text content; panics when the tool reports an error.
    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.rpc("tools/call", json!({"name": name, "arguments": arguments}))["result"].clone();
        assert_eq!(result["isError"], false, "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn execute(&mut self, command: &str, params: Value) -> Value {
        self.tool("execute", json!({"command": command, "params": params}))
    }
}

fn client() -> Client {
    Client { backend: Headless(Session::default()), next_id: 0 }
}

#[test]
fn handshake_and_tool_schemas() {
    let mut c = client();
    let init = c.rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "loopcraft");
    let listed = c.rpc("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone();
    assert_eq!(listed.len(), tools().len());
    for tool in &listed {
        let schema = &tool["inputSchema"];
        for required in schema["required"].as_array().unwrap() {
            assert!(schema["properties"].get(required.as_str().unwrap()).is_some(), "{}: {required} is not a property", tool["name"]);
        }
    }
    assert!(listed.iter().find(|t| t["name"] == "ui_drag").unwrap()["inputSchema"]["properties"]["shift"].is_object());
}

/// An agent makes a beat, arranges it, checks its work and renders it, using only MCP.
#[test]
fn an_agent_makes_a_beat_end_to_end() {
    let mut c = client();
    let commands = c.tool("commands", json!({}));
    assert!(commands.as_array().unwrap().iter().any(|cmd| cmd["id"] == "channel.step"));

    c.execute("transport.tempo", json!({"bpm": 140}));
    for step in [0, 4, 8, 12] {
        c.execute("channel.step", json!({"channel": 0, "step": step}));
    }
    for step in [4, 12] {
        c.execute("channel.step", json!({"channel": 1, "step": step}));
    }
    let bass = c.execute("channel.add", json!({"kind": "triple-osc", "name": "Bass"}))["channel"].as_u64().unwrap();
    c.execute("channel.set", json!({"channel": bass, "insert": 5}));
    for (i, key) in [33, 33, 36, 31].into_iter().enumerate() {
        c.execute("note.add", json!({"channel": bass, "start": i * 96, "len": 72, "key": key}));
    }
    c.execute("mixer.addEffect", json!({"insert": 5, "kind": "distortion"}));
    for bar in 0..4 {
        c.execute("playlist.addClip", json!({"track": 0, "start": bar * 384}));
    }

    let state = c.tool("inspect", json!({}));
    let project = &state["project"];
    assert_eq!(project["tempo"], 140.0);
    assert_eq!(project["clips"].as_array().unwrap().len(), 4);
    assert_eq!(project["channels"][bass as usize]["name"], "Bass");
    assert_eq!(project["mixer"][5]["effects"][0]["plugin"]["kind"], "distortion");
    let bass_id = project["channels"][bass as usize]["id"].to_string();
    assert_eq!(project["patterns"][0]["notes"][&bass_id].as_array().unwrap().len(), 4);
    assert_eq!(state["transport"]["song_ticks"], 4 * 384);

    let wav = std::env::temp_dir().join(format!("loopcraft-mcp-test-{}.wav", std::process::id()));
    let export = c.execute("file.export", json!({"path": wav.to_str().unwrap(), "sample_rate": 22050, "tail": 0.5}));
    let seconds = export["seconds"].as_f64().unwrap();
    assert!((6.8..7.5).contains(&seconds), "four bars at 140 bpm: {seconds}");
    assert!(export["peak"].as_f64().unwrap() > 0.1);
    std::fs::remove_file(wav).unwrap();
}

/// A script runs whole as one tool call, and a bad one is an error naming its line.
#[test]
fn a_script_runs_in_one_call() {
    let mut c = client();
    let script = "transport.tempo {\"bpm\": 128}\nrepeat 4 {\n  channel.step {\"channel\": 0, \"step\": ${i}}\n}";
    let ran = c.tool("run_script", json!({"text": script}));
    assert_eq!((ran["commands"].as_u64(), ran["log"][0]["result"]["Ok"]["bpm"].as_f64()), (Some(5), Some(128.0)));
    let state = c.tool("inspect", json!({}));
    assert_eq!((state["project"]["tempo"].as_f64(), state["file"]["can_undo"].as_bool()), (Some(128.0), Some(true)));
    let result = c.rpc("tools/call", json!({"name": "run_script", "arguments": {"text": "transport.tempo {\"bpm\": 90}\nno.such"}}))["result"].clone();
    assert_eq!(result["isError"], true);
    assert!(result["content"][0]["text"].as_str().unwrap().starts_with("line 2: unknown command 'no.such'"), "{result}");
    assert_eq!(c.tool("inspect", json!({}))["project"]["tempo"], 128.0, "nothing of a script that fails is left");
}

#[test]
fn undo_after_a_script_that_steps_history_reverts_its_last_edit() {
    let mut c = client();
    c.execute("transport.tempo", json!({"bpm": 110}));
    c.tool("run_script", json!({"text": "edit.undo\ntransport.tempo {\"bpm\": 120}\ntransport.tempo {\"bpm\": 130}"}));
    assert_eq!(c.tool("inspect", json!({}))["project"]["tempo"], 130.0);
    c.execute("edit.undo", json!({}));
    assert_eq!(c.tool("inspect", json!({}))["project"]["tempo"], 120.0);
}

#[test]
fn errors_are_reported_not_fatal() {
    let mut c = client();
    for (name, arguments) in
        [("execute", json!({"command": "nope"})), ("execute", json!({})), ("ui_click", json!({"id": "rack.0.mute"})), ("no_such_tool", json!({}))]
    {
        let result = c.rpc("tools/call", json!({"name": name, "arguments": arguments}))["result"].clone();
        assert_eq!(result["isError"], true, "{name}");
        assert!(!result["content"][0]["text"].as_str().unwrap().is_empty());
    }
    assert_eq!(c.rpc("bogus/method", json!({}))["error"]["code"], -32601);

    let mut out = Vec::new();
    serve(&mut c.backend, &b"not json\n\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n[1,2]\n"[..], &mut out).unwrap();
    let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 1, "only the parse error gets a reply");
    assert_eq!(lines[0]["error"]["code"], -32700);
}
