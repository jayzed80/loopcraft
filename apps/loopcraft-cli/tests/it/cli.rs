//! RFC-0018 rule 2.7: help, versions, usage errors with exit 2 on stderr, and nothing written
//! before the arguments are checked.

use std::ffi::OsString;

use crate::{invoke, workdir};

const SUBCOMMANDS: [&str; 10] = ["commands", "describe", "script", "score", "info", "run", "render", "convert", "mcp", "control"];

/// The shortest valid command line of each subcommand.
fn minimal(sub: &str) -> Vec<&str> {
    match sub {
        "describe" => vec!["describe", "transport.tempo"],
        "script" => vec!["script", "x.jsonl"],
        "score" => vec!["score", "--from-tempo", "x.json"],
        "render" => vec!["render", "-o", "x.wav"],
        "convert" => vec!["convert", "a.wav", "b.wav"],
        "control" => vec!["control", "1", "engine.inspect"],
        other => vec![other],
    }
}

pub fn usage_error(args: &[&str]) -> String {
    let got = invoke(args.iter().copied());
    assert_eq!(got.code, 2, "{args:?}: {}", got.err);
    assert_eq!(got.out, "", "{args:?} wrote to stdout");
    assert!(got.err.starts_with("error: "), "{args:?}: {}", got.err);
    got.err
}

#[test]
fn help_and_the_version_go_to_stdout_with_exit_0() {
    for args in [&["--help"][..], &["-h"], &["help"], &["--version"], &["-V"]] {
        let got = invoke(args.iter().copied());
        assert_eq!((got.code, got.err.as_str()), (0, ""), "{args:?}");
        assert!(got.out.contains("loopcraft-cli"), "{args:?}: {}", got.out);
    }
    let help = invoke(["--help"]).out;
    assert!(help.contains("Exit status:") && help.contains("128 + the signal number"), "{help}");
    for sub in SUBCOMMANDS {
        for flag in ["--help", "-h"] {
            let got = invoke([sub, flag]);
            assert_eq!((got.code, got.err.as_str()), (0, ""), "{sub} {flag}");
            assert!(got.out.contains(&format!("Usage: loopcraft-cli {sub}")), "{sub}: {}", got.out);
        }
        assert_eq!(invoke(["help", sub]).out, invoke([sub, "--help"]).out, "{sub}");
    }
}

#[test]
fn describe_keeps_explanations_out_of_the_json_line() {
    use serde_json::{Value, json};

    for (id, params) in [("playlist.tempoChange", json!({})), ("file.midiInfo", json!({"path": "<path>"})), ("file.importMidi", json!({"path": "<path>"}))] {
        let got = invoke(["describe", id]);
        assert_eq!(got.code, 0, "{}", got.err);
        let description: Value = serde_json::from_str(&got.out).unwrap();
        let example: Value = serde_json::from_str(description["jsonl"].as_str().unwrap()).unwrap();
        assert_eq!(example, json!({"id": id, "params": params}));
    }
}

#[test]
fn every_subcommand_takes_the_version_and_there_is_no_version_subcommand() {
    let want = env!("CARGO_PKG_VERSION");
    for sub in SUBCOMMANDS {
        for flag in ["--version", "-V"] {
            let got = invoke([sub, flag]);
            assert_eq!((got.code, got.out.as_str(), got.err.as_str()), (0, format!("loopcraft-cli-{sub} {want}\n").as_str(), ""), "{sub} {flag}");
        }
    }
    assert_eq!(invoke(["--version"]).out, format!("loopcraft-cli {want}\n"));
    usage_error(&["version"]);
}

#[test]
fn no_arguments_is_a_usage_error_that_prints_the_help_on_stderr() {
    let got = invoke(Vec::<OsString>::new());
    assert_eq!((got.code, got.out.as_str()), (2, ""));
    assert!(got.err.contains("Usage: loopcraft-cli <COMMAND>"), "{}", got.err);
}

#[test]
fn an_unknown_flag_or_subcommand_is_refused_by_every_subcommand() {
    for sub in SUBCOMMANDS {
        let mut args = minimal(sub);
        args.push("--fromat");
        let message = usage_error(&args);
        assert!(message.contains("--fromat"), "{sub}: {message}");
    }
    usage_error(&["rendre"]);
    usage_error(&["--fromat"]);
}

#[test]
fn a_flag_given_twice_is_refused_unless_it_is_repeatable() {
    usage_error(&["render", "-o", "a.wav", "-o", "b.wav"]);
    usage_error(&["render", "-o", "a.wav", "--rate", "8000", "--rate", "9000"]);
    usage_error(&["commands", "--json", "--json"]);
    usage_error(&["run", "--demo", "--demo"]);
    // `-c` and `--script` repeat.
    let got = invoke(["run", "-c", r#"transport.tempo {"bpm": 90}"#, "-c", r#"transport.tempo {"bpm": 100}"#]);
    assert_eq!(got.code, 0, "{}", got.err);
    assert_eq!(got.out.lines().count(), 2, "{}", got.out);
}

#[test]
fn c_and_script_run_in_the_order_given() {
    let dir = workdir("order");
    let script = dir.join("one.loopscript");
    std::fs::write(&script, "transport.swing {\"amount\": 0.2}\n").unwrap();
    let got = invoke([
        OsString::from("run"),
        "-c".into(),
        r#"transport.tempo {"bpm": 90}"#.into(),
        "--script".into(),
        script.clone().into(),
        "-c".into(),
        "transport.play".into(),
    ]);
    assert_eq!(got.code, 0, "{}", got.err);
    let commands: Vec<String> =
        got.out.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["command"].as_str().unwrap().to_string()).collect();
    assert_eq!(commands, ["transport.tempo", "transport.swing", "transport.play"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_command_exits_1_with_the_message_on_stderr() {
    let got = invoke(["run", "-c", "no.such.command"]);
    assert_eq!((got.code, got.out.as_str()), (1, ""));
    assert!(got.err.starts_with("error: -c: "), "{}", got.err);
    let got = invoke(["info", "missing.loopproj"]);
    assert_eq!(got.code, 1);
    assert!(got.err.starts_with("error: ") && got.err.contains("missing.loopproj"), "{}", got.err);
}

#[test]
fn a_value_starting_with_a_dash_is_written_after_a_double_dash_and_negative_numbers_are_taken_where_they_mean_something() {
    // After `--` a name is a file name, not a flag.
    let got = invoke(["info", "--", "-odd.loopproj"]);
    assert_eq!(got.code, 1);
    assert!(got.err.contains("-odd.loopproj"), "{}", got.err);
    // A value flag never takes the next flag as its value.
    usage_error(&["render", "-o", "--pattern"]);
    // `--normalize` takes a level at or below 0.
    let dir = workdir("negative");
    let out = dir.join("n.wav");
    let got = invoke([
        OsString::from("render"),
        "-o".into(),
        out.clone().into(),
        "--pattern".into(),
        "--tail".into(),
        "cut".into(),
        "--rate".into(),
        "8000".into(),
        "--normalize".into(),
        "-6".into(),
    ]);
    assert_eq!(got.code, 0, "{}", got.err);
    assert!(out.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bad_values_conflicts_and_missing_targets_are_refused_before_any_file_is_written() {
    let dir = workdir("refused");
    let out = dir.join("never.wav");
    let o = out.to_str().unwrap();
    for (extra, expect) in [
        (&["--bits", "17"][..], "16, 24 or 32"),
        (&["--rate", "0"], "--rate"),
        (&["--rate", "fast"], "--rate"),
        (&["--kbps", "-3"], "unexpected argument"),
        (&["--tail", "soon"], "seconds"),
        (&["--tail", "-1"], "unexpected argument"),
        (&["--normalize", "3"], "0 dBFS or below"),
        (&["--normalize", "loud"], "--normalize"),
        (&["--mode", "bogus"], "--mode"),
        (&["--demo", "nonesuch"], "not a demo song"),
        (&["--pattern", "--mode", "song"], "cannot be used with"),
        (&["--stems", "folder"], "cannot be used with"),
    ] {
        let mut args = vec!["render", "-o", o];
        args.extend(extra);
        let message = usage_error(&args);
        assert!(message.contains(expect), "{extra:?}: {message}");
    }
    assert!(usage_error(&["render"]).contains("required"));
    assert!(!out.exists());
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_demo_name_is_checked_and_a_project_beside_it_is_a_conflict() {
    assert_eq!(invoke(["info", "--demo"]).code, 0);
    assert_eq!(invoke(["info", "--demo", "after-hours"]).code, 0);
    assert!(usage_error(&["info", "--demo", "song.loopproj"]).contains("not a demo song"));
    assert!(usage_error(&["info", "song.loopproj", "--demo"]).contains("cannot be used with"));
}

#[test]
fn convert_refuses_flags_its_kind_of_conversion_does_not_use() {
    let dir = workdir("convert-flags");
    let (wav_in, project_in) = (dir.join("a.wav"), crate::project(&dir, "p.loopproj"));
    crate::wav(&wav_in);
    let (w, p) = (wav_in.to_str().unwrap(), project_in.to_str().unwrap());
    let outw = dir.join("out.wav");
    let ow = outw.to_str().unwrap();
    let outm = dir.join("out.mid");
    let om = outm.to_str().unwrap();
    for (args, expect) in [
        (vec!["convert", w, ow, "--split", "single"], "--split is for notes"),
        (vec!["convert", w, ow, "--expand"], "--expand is for notes"),
        (vec!["convert", w, ow, "--quantize", "24"], "--quantize is for notes"),
        (vec!["convert", p, om, "--bits", "16"], "--bits is for audio to WAV"),
        (vec!["convert", p, om, "--quantize", "24"], "--quantize is for a MIDI file as the input"),
        (vec!["convert", p, om, "--soundfont", "x.sf2"], "--soundfont is for a MIDI file as the input"),
        (vec!["convert", p, om, "--no-tempo"], "--no-tempo is for a MIDI file as the input"),
        (vec!["convert", w, ow, "--in-place"], "--in-place is for an OUTPUT that is the INPUT"),
        (vec!["convert", w, ow, "--patterns", "perBars:0"], "perBars:N"),
        (vec!["convert", w, ow, "--bits", "12"], "16, 24 or 32"),
    ] {
        let message = usage_error(&args);
        assert!(message.contains(expect), "{args:?}: {message}");
    }
    assert!(!outw.exists() && !outm.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_output_that_would_replace_an_input_is_refused_without_in_place() {
    let dir = workdir("replace");
    let project = crate::project(&dir, "p.loopproj");
    let p = project.to_str().unwrap();
    let before = std::fs::read(&project).unwrap();
    // convert, run --save and render, by the same name and by another spelling of it.
    let again = dir.join(".").join("p.loopproj");
    let again = again.to_str().unwrap();
    for args in [vec!["convert", p, p], vec!["convert", p, again], vec!["run", p, "--save"], vec!["run", p, "--save", again], vec!["render", p, "-o", again]] {
        let message = usage_error(&args);
        assert!(message.contains("would replace"), "{args:?}: {message}");
    }
    assert_eq!(std::fs::read(&project).unwrap(), before, "a refused command changes nothing");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "and leaves no backup");
    // With the flag, it replaces; `--in-place` needs `--save`, and a project.
    let got = invoke(["run", p, "-c", r#"transport.tempo {"bpm": 100}"#, "--save", "--in-place"]);
    assert_eq!(got.code, 0, "{}", got.err);
    assert_ne!(std::fs::read(&project).unwrap(), before);
    usage_error(&["run", p, "--in-place"]);
    usage_error(&["run", "--in-place", "--save", "x.loopproj"]);
    usage_error(&["run", p, "--save", "other.loopproj", "--in-place"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn convert_audio_writes_a_wav_and_in_place_replaces_the_input() {
    let dir = workdir("convert-audio");
    let (input, output) = (dir.join("a.wav"), dir.join("b.wav"));
    crate::wav(&input);
    let got = invoke([OsString::from("convert"), input.clone().into(), output.clone().into(), "--bits".into(), "24".into()]);
    assert_eq!(got.code, 0, "{}", got.err);
    let report: serde_json::Value = serde_json::from_str(&got.out).unwrap();
    assert_eq!((report["frames"].as_u64(), report["channels"].as_u64()), (Some(64), Some(1)));
    assert!(output.exists());
    let got = invoke([OsString::from("convert"), input.clone().into(), input.clone().into(), "--in-place".into()]);
    assert_eq!(got.code, 0, "{}", got.err);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn convert_between_a_project_and_a_midi_file() {
    let dir = workdir("convert-notes");
    let project = crate::project(&dir, "p.loopproj");
    let (mid, back) = (dir.join("p.mid"), dir.join("q.loopproj"));
    let got = invoke([
        OsString::from("convert"),
        project.clone().into(),
        mid.clone().into(),
        "--split".into(),
        "single".into(),
        "--what".into(),
        "pattern".into(),
        "--expand".into(),
    ]);
    assert_eq!(got.code, 0, "{}", got.err);
    assert!(mid.exists());
    // A file with no notes cannot become a project: a failure (1), not a usage error.
    let got = invoke([OsString::from("convert"), mid.into(), back.into(), "--patterns".into(), "perBars:2".into(), "--quantize".into(), "24".into()]);
    assert_eq!(got.code, 1);
    assert!(got.err.starts_with("error: "), "{}", got.err);
    // Audio on one side only is no conversion of notes.
    let got = invoke([OsString::from("convert"), project.into(), dir.join("x.wav").into()]);
    assert_eq!(got.code, 1);
    assert!(got.err.contains("see `render` for sound"), "{}", got.err);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_valid_unicode_reaches_the_command() {
    use std::os::unix::ffi::OsStringExt;
    let dir = workdir("non-unicode");
    let input = dir.join(OsString::from_vec(b"caf\xe9.wav".to_vec()));
    crate::wav(&input);
    // Read and written by the file system directly: it works.
    let output = dir.join(OsString::from_vec(b"out-\xff.wav".to_vec()));
    let got = invoke([OsString::from("convert"), input.clone().into(), output.clone().into()]);
    assert_eq!(got.code, 0, "{}", got.err);
    assert!(output.exists());
    // The engine's commands take their paths as JSON text: the command says so and names the file.
    let got = invoke([OsString::from("info"), input.into()]);
    assert_eq!(got.code, 1);
    assert!(got.err.contains("the path is not valid Unicode") && got.err.contains("caf"), "{}", got.err);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn commands_lists_one_line_each_and_json_alone_on_stdout() {
    let plain = invoke(["commands"]);
    assert_eq!((plain.code, plain.err.as_str()), (0, ""));
    assert!(plain.out.lines().any(|l| l.starts_with("transport.tempo")), "{}", plain.out);
    let json = invoke(["commands", "--json"]);
    assert_eq!((json.code, json.err.as_str()), (0, ""));
    assert!(serde_json::from_str::<serde_json::Value>(&json.out).is_ok(), "{}", json.out);
    // A filter holds for both.
    let some = invoke(["commands", "Tempo"]).out;
    assert!(some.contains("transport.tempo") && !some.contains("file.open"), "{some}");
    let some: serde_json::Value = serde_json::from_str(&invoke(["commands", "Tempo", "--json"]).out).unwrap();
    assert_eq!(some.as_array().unwrap().len(), invoke(["commands", "Tempo"]).out.lines().count());
}

#[test]
fn info_prints_json() {
    let got = invoke(["info", "--demo"]);
    assert_eq!((got.code, got.err.as_str()), (0, ""));
    assert!(serde_json::from_str::<serde_json::Value>(&got.out).is_ok(), "{}", got.out);
}

#[test]
fn a_closed_stdout_is_not_an_error() {
    struct Closed;
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut err = Vec::new();
    assert_eq!(loopcraft_cli::run(["commands"], &mut Closed, &mut err), 0);
    assert_eq!(loopcraft_cli::run(["--help"], &mut Closed, &mut err), 0);
    assert!(err.is_empty());
}
