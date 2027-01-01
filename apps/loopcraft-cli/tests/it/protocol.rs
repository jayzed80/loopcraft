//! The subcommands that talk to something over a stream: `mcp` on stdio (through the real
//! binary, which owns stdin and stdout) and `control` to a running app's port.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};

use crate::invoke;

fn mcp() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_loopcraft-cli"));
    cmd.args(["mcp", "--automation-read-root", ".", "--automation-write-root", "."]);
    cmd
}

#[test]
fn mcp_writes_nothing_but_protocol_messages_to_stdout() {
    let mut child = mcp().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"t","version":"1"}}}}}}"#).unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
    let lines: Vec<_> = String::from_utf8(output.stdout).unwrap().lines().map(str::to_string).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in lines {
        assert_eq!(serde_json::from_str::<serde_json::Value>(&line).unwrap()["jsonrpc"], "2.0", "{line}");
    }
}

#[test]
fn mcp_ends_quietly_when_stdin_is_closed() {
    let output = mcp().stdin(Stdio::null()).output().unwrap();
    assert_eq!((output.status.code(), output.stdout.is_empty(), output.stderr.is_empty()), (Some(0), true, true));
}

/// A port nothing listens on.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn control_and_the_bridge_name_the_port_when_the_app_is_not_there() {
    let port = free_port().to_string();
    let got = invoke(["control", port.as_str(), "--control-token", &"a".repeat(64), "engine.inspect"]);
    assert_eq!((got.code, got.out.as_str()), (1, ""));
    assert!(got.err.starts_with(&format!("error: cannot reach the app on port {port}")), "{}", got.err);
    let output = mcp().args(["--bridge", port.as_str(), "--control-token", &"a".repeat(64)]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("cannot reach the app") && err.contains("loopcraft --control"), "{err}");
    assert!(output.stdout.is_empty());
}

#[test]
fn control_prints_the_reply_or_fails_with_the_apps_message() {
    for (reply, code, out, err) in [
        (r#"{"id":2,"ok":true,"result":{"tempo":90}}"#, 0, "{\"tempo\":90}\n", ""),
        (r#"{"id":2,"ok":false,"error":"no such method"}"#, 1, "", "error: no such method\n"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut request).unwrap();
            let auth: serde_json::Value = serde_json::from_str(&request).unwrap();
            assert_eq!(auth["method"], "auth");
            assert_eq!(auth["params"]["token"], "a".repeat(64));
            writeln!(&stream, "{}", serde_json::json!({"id": 1, "ok": true, "result": {}})).unwrap();
            request.clear();
            reader.read_line(&mut request).unwrap();
            let request: serde_json::Value = serde_json::from_str(&request).unwrap();
            writeln!(&stream, "{reply}").unwrap();
            request
        });
        let got = invoke(["control", port.as_str(), "--control-token", &"a".repeat(64), "engine.inspect", r#"{"deep": true}"#]);
        assert_eq!((got.code, got.out.as_str(), got.err.as_str()), (code, out, err));
        let request = server.join().unwrap();
        assert_eq!((request["method"].as_str(), request["params"]["deep"].as_bool()), (Some("engine.inspect"), Some(true)));
    }
}

#[test]
fn control_and_mcp_arguments_are_checked_first() {
    for args in [
        vec!["mcp"],
        vec!["mcp", "--automation-read-root", "."],
        vec!["mcp", "--automation-write-root", "."],
        vec!["control", "99999", "engine.inspect"],
        vec!["control", "port", "engine.inspect"],
        vec!["control", "9878"],
        vec!["control", "9878", "engine.inspect", "{not json"],
        vec!["mcp", "--automation-read-root", ".", "--automation-write-root", ".", "--bridge", "9878", "--demo"],
        vec!["mcp", "--automation-read-root", ".", "--automation-write-root", ".", "--bridge", "9878", "song.loopproj"],
        vec!["mcp", "--automation-read-root", ".", "--automation-write-root", ".", "--bridge", "port"],
    ] {
        let got = invoke(args.iter().copied());
        assert_eq!((got.code, got.out.as_str()), (2, ""), "{args:?}: {}", got.err);
        assert!(got.err.starts_with("error: "), "{args:?}: {}", got.err);
    }
}

#[test]
fn mcp_keeps_direct_and_scripted_saves_inside_the_write_root() {
    let dir = crate::workdir("mcp-grants");
    let output = dir.join("output");
    std::fs::create_dir(&output).unwrap();
    let outside = dir.join("forbidden.loopproj");
    let inside = output.join("allowed.loopproj");
    let mut child = binary_with_grants(&dir, &output);
    let mut stdin = child.stdin.take().unwrap();
    let fail = serde_json::json!({"path": outside});
    for (id, command, params) in [
        (1, "file.save", fail.clone()),
        (2, "script.run", serde_json::json!({"text": format!("file.save {fail}")})),
        (3, "file.save", serde_json::json!({"path": inside})),
    ] {
        let arguments = serde_json::json!({"command": command, "params": params});
        writeln!(stdin, "{}", serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"execute","arguments":arguments}})).unwrap();
    }
    drop(stdin);
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let replies = String::from_utf8(result.stdout).unwrap();
    let failures: Vec<_> = replies.lines().map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap()["result"]["isError"].as_bool()).collect();
    assert_eq!(failures, [Some(true), Some(true), Some(false)], "{replies}");
    assert!(!outside.exists() && inside.is_file());
}

/// The project that the server starts with: one opened as another copy of a recovery copy would be
/// written, and one unpacked beside its zip.
#[test]
fn mcp_holds_the_project_it_starts_with_to_the_grants() {
    let dir = crate::workdir("mcp-start");
    let (read, write, data) = (dir.join("read"), dir.join("write"), dir.join("read/LoopCraft"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir(&write).unwrap();
    let song = crate::project(&read, "song.loopproj");
    let copy = data.join("autosave.loopproj");
    std::fs::copy(&song, &copy).unwrap();
    let wav = read.join("a.wav");
    let made = crate::invoke(["render".into(), "--demo".into(), "-o".into(), wav.clone().into_os_string()]);
    assert_eq!(made.code, 0, "{}", made.err);
    let zip = read.join("song.zip");
    let lines =
        [format!("channel.add {}", serde_json::json!({"kind": "sampler", "sample": wav})), format!("file.exportZip {}", serde_json::json!({"path": zip}))];
    let made = crate::invoke(["run", "-c", &lines.join("\n")]);
    assert_eq!(made.code, 0, "{}", made.err);
    let files = || {
        let mut files: Vec<_> = [&read, &data].map(|dir| std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path())).into_iter().flatten().collect();
        files.sort();
        files
    };
    let before = files();
    for (project, may_write, opens) in [(&song, &write, true), (&copy, &write, false), (&copy, &read, false), (&zip, &write, false), (&zip, &read, true)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_loopcraft-cli"));
        command.arg("mcp").arg("--automation-read-root").arg(&read).arg("--automation-write-root").arg(may_write).arg(project);
        let result = command.env("LOCALAPPDATA", &read).stdin(Stdio::null()).output().unwrap();
        let said = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.success(), opens, "{project:?}: {said}");
        assert!(opens || said.contains("outside the"), "{project:?}: {said}");
        assert_eq!(files() != before, project == &zip && opens, "{project:?}: {said}");
    }
}

/// The server reads the preferences as it starts, and leaves the scripts named in them to the user.
#[test]
fn mcp_starts_without_a_look_at_the_users_scripts() {
    let dir = crate::workdir("mcp-scripts");
    let (granted, data) = (dir.join("granted"), dir.join("LoopCraft"));
    std::fs::create_dir(&granted).unwrap();
    std::fs::create_dir(&data).unwrap();
    let prefs = data.join("prefs.json");
    std::fs::write(&prefs, r#"{"script_shortcuts": {"Gone": "Alt+K"}}"#).unwrap();
    let before = std::fs::read(&prefs).unwrap();
    for by_agent in [true, false] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_loopcraft-cli"));
        if by_agent {
            command.arg("mcp").arg("--automation-read-root").arg(&granted).arg("--automation-write-root").arg(&granted);
        } else {
            command.args(["run", "-c", "transport.stop"]);
        }
        let result = command.env("LOCALAPPDATA", &dir).stdin(Stdio::null()).output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(std::fs::read(&prefs).unwrap() == before, by_agent);
    }
}

fn binary_with_grants(read: &std::path::Path, write: &std::path::Path) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_loopcraft-cli"))
        .args(["mcp", "--automation-read-root"])
        .arg(read)
        .arg("--automation-write-root")
        .arg(write)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
