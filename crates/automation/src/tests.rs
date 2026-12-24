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

mod bridge {
    use super::*;
    use craft_automation::security::{AuthStep, ServerHandshake};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// One run of the app: signs one client in, answers `answered` calls, reads one more without
    /// answering when `loses_a_reply`, and quits. Joining it gives the methods it was asked for.
    fn app(port: u16, answered: usize, loses_a_reply: bool) -> (u16, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let run = std::thread::spawn(move || {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            sign_in(&mut stream);
            let mut asked = Vec::new();
            for _ in 0..answered {
                let request = read_request(&mut stream);
                writeln!(stream.get_mut(), "{}", json!({"id": request["id"], "ok": true, "result": request["params"]})).unwrap();
                asked.push(request["method"].as_str().unwrap().to_owned());
            }
            if loses_a_reply {
                asked.push(read_request(&mut stream)["method"].as_str().unwrap().to_owned());
                stream.get_ref().shutdown(std::net::Shutdown::Both).unwrap();
                asked.extend(resent(&listener));
            }
            asked
        });
        (port, run)
    }

    /// What a new connection asks of the app within a short while of losing a reply.
    fn resent(listener: &TcpListener) -> Option<String> {
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let stream = listener.accept().ok()?.0;
        stream.set_nonblocking(false).unwrap();
        let mut stream = BufReader::new(stream);
        sign_in(&mut stream);
        Some(read_request(&mut stream)["method"].as_str().unwrap_or_default().to_owned())
    }

    fn sign_in(stream: &mut BufReader<std::net::TcpStream>) {
        let mut handshake = ServerHandshake::new();
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            let (reply, step) = handshake.reply(&line, TOKEN);
            writeln!(stream.get_mut(), "{reply}").unwrap();
            match step {
                AuthStep::Authenticated => return,
                AuthStep::Challenged => {}
                AuthStep::Rejected => panic!("refused {line}"),
            }
        }
    }

    fn read_request(stream: &mut BufReader<std::net::TcpStream>) -> Value {
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// Waits for `run` to end and for the bridge's side to see that its connection was closed.
    fn quit(run: JoinHandle<Vec<String>>, bridge: &Bridge) -> Vec<String> {
        let asked = run.join().unwrap();
        while bridge.client.as_ref().is_some_and(ControlClient::is_usable) {
            std::thread::yield_now();
        }
        asked
    }

    #[test]
    fn the_bridge_reaches_the_app_again_after_a_restart() {
        let (port, first) = app(0, 1, false);
        let mut bridge = Bridge::connect(port, TOKEN).unwrap();
        assert_eq!(bridge.call("engine.inspect", &json!({"run": 1})), Ok(json!({"run": 1})));
        assert_eq!(quit(first, &bridge), ["engine.inspect"]);
        // While no app is there each call says how to start it.
        for _ in 0..2 {
            let error = bridge.call("engine.inspect", &json!({})).unwrap_err();
            assert!(error.contains(&format!("start it with `loopcraft --control {port}`")), "{error}");
        }
        let (_, second) = app(port, 2, false);
        for run in [2, 3] {
            assert_eq!(bridge.call("engine.inspect", &json!({"run": run})), Ok(json!({"run": run})));
        }
        assert_eq!(quit(second, &bridge), ["engine.inspect"; 2], "both over one new connection");
    }

    #[test]
    fn a_call_whose_reply_was_lost_is_never_sent_again() {
        let (port, first) = app(0, 0, true);
        let mut bridge = Bridge::connect(port, TOKEN).unwrap();
        let error = bridge.call("engine.execute", &json!({"command": "channel.add"})).unwrap_err();
        assert!(error.contains("may or may not have run"), "{error}");
        assert_eq!(quit(first, &bridge), ["engine.execute"]);
        let (_, second) = app(port, 1, false);
        assert_eq!(bridge.call("engine.inspect", &json!({})), Ok(json!({})));
        assert_eq!(quit(second, &bridge), ["engine.inspect"], "only the new call reaches the new app");
    }

    #[test]
    fn another_program_on_the_port_is_not_sent_the_token() {
        let (port, first) = app(0, 0, false);
        let mut bridge = Bridge::connect(port, TOKEN).unwrap();
        quit(first, &bridge);
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let stranger = std::thread::spawn(move || {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let request = read_request(&mut stream);
            writeln!(stream.get_mut(), "{}", json!({"id": request["id"], "ok": true, "result": {}})).unwrap();
            let mut rest = String::new();
            let _ = stream.read_line(&mut rest);
            format!("{request}{rest}")
        });
        let error = bridge.call("engine.inspect", &json!({})).unwrap_err();
        assert!(error.contains("refused the sign-in"), "{error}");
        let seen = stranger.join().unwrap();
        assert!(!seen.contains(TOKEN) && !seen.contains("engine.inspect"), "{seen}");
    }
}
