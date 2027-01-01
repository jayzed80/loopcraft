//! Scripts: read, run, checked and recorded, and the manual's examples run.

use super::*;

fn run(s: &mut Session, text: &str) -> Value {
    s.execute("script.run", &json!({"text": text})).unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// Runs `text`, which must fail, and leave the project and its history as they were.
fn fails(s: &mut Session, text: &str) -> String {
    let (project, history) = (s.project.clone(), s.history());
    let why = s.execute("script.run", &json!({"text": text})).map(|v| panic!("{text} ran: {v}")).unwrap_err().to_string();
    assert!(Arc::ptr_eq(&project, &s.project) && s.history() == history, "{text}: something was left behind");
    why
}

fn command(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

/// Where the notes of channel `channel` start in the first pattern.
fn starts(s: &Session, channel: usize) -> Vec<u32> {
    let id = s.project.channels[channel].id;
    s.project.patterns[0].notes.get(&id).map(|notes| notes.iter().map(|n| n.start).collect()).unwrap_or_default()
}

#[test]
fn comments_variables_results_repeats_and_stop() {
    let mut s = Session::default();
    let out = run(
        &mut s,
        r#"
# A comment, and blank lines.

transport.tempo {"bpm": 100}
$bpm = ${result/bpm}
$name = "Beat \"one\""
pattern.set {"name": "${name} at ${bpm}"}
repeat 4 {
  channel.step {"channel": 0, "step": ${i}}
}
$steps = [8, 12]
repeat ${steps} {
    channel.step {"channel": 1, "step": ${steps/${i}}, "on": true}
}
repeat 99 {
  transport.tempo {"bpm": 120}
  stop if $result/bpm == 120
}
transport.tempo {"bpm": 50}
"#,
    );
    assert_eq!(s.project.patterns[0].name, "Beat \"one\" at 100.0");
    assert_eq!((starts(&s, 0), starts(&s, 1)), (vec![0, 24, 48, 72], vec![192, 288]));
    assert_eq!((s.project.tempo, &out["stopped"], &out["commands"]), (120.0, &json!(true), &json!(9)), "the line after the stop did not run");
    let log = out["log"].as_array().unwrap();
    assert_eq!((&log[0]["line"], &log[0]["text"], &log[0]["result"]["Ok"]["bpm"]), (&json!(4), &json!("transport.tempo {\"bpm\": 100}"), &json!(100.0)));
    assert_eq!((&log[1]["text"], &log[1]["result"]["Ok"]), (&json!("$bpm = 100.0"), &json!(100.0)));
    assert_eq!(log[4]["text"], "channel.step {\"channel\": 0, \"step\": 0}", "the line as it ran, its variables filled in");
    assert_eq!(log.last().unwrap()["text"], "stop if $result/bpm == 120");
    // A repeat of none runs nothing; a pointer to nothing is null to `stop if`.
    let out = run(&mut s, "repeat 0 {\n  transport.tempo {\"bpm\": 60}\n}\nstop if $result/none == null\ntransport.tempo {\"bpm\": 61}");
    assert_eq!((s.project.tempo, &out["stopped"]), (120.0, &json!(true)));
}

#[test]
fn a_script_is_one_undo_step_unless_it_asks_for_each() {
    let mut s = Session::default();
    let before = s.project.clone();
    run(&mut s, "transport.tempo {\"bpm\": 90}\nchannel.step {\"step\": 0}\nchannel.step {\"step\": 4}");
    assert_eq!(s.history().0, ["Run script"]);
    let after = s.project.clone();
    command(&mut s, "edit.undo", json!({}));
    assert_eq!(*s.project, *before);
    command(&mut s, "edit.redo", json!({}));
    assert_eq!(*s.project, *after);

    run(&mut s, "# undo: each\ntransport.tempo {\"bpm\": 91}\nchannel.step {\"step\": 8}");
    assert_eq!(s.history().0, ["Run script", "Set tempo", "Toggle step"]);
    // A script that changes nothing is no step, and leaves what could be redone.
    command(&mut s, "edit.undo", json!({}));
    run(&mut s, "transport.stop\nchannel.step {\"step\": 12}\nchannel.step {\"step\": 12}");
    assert_eq!(s.history(), (vec!["Run script", "Set tempo"], vec!["Toggle step"]));

    // A script that takes the project to another file leaves the history as its commands left
    // it: what is undone stays with its file.
    let file = |name: &str| json!(std::env::temp_dir().join(format!("loopcraft-scripts-{name}-{}.loopproj", std::process::id())));
    run(&mut s, &format!("channel.step {{\"step\": 2}}\nfile.saveAs {{\"path\": {}}}", file("one")));
    assert_eq!((s.history().0.last(), s.dirty), (Some(&"Toggle step"), false));
    // One that fails after saving elsewhere is back with its own file, and unsaved.
    let path = s.path.clone();
    fails(&mut s, &format!("channel.step {{\"step\": 3}}\nfile.saveAs {{\"path\": {}}}\nchannel.select {{\"channel\": 99}}", file("two")));
    assert_eq!((&s.path, s.dirty), (&path, true));
    for name in ["one", "two"] {
        let _ = std::fs::remove_file(file(name).as_str().unwrap());
    }
}

#[test]
fn a_script_that_undoes_or_redoes_is_no_edit() {
    let mut s = Session::default();
    let start = s.project.tempo;
    // A line at a time, as `run -c` and View > Script output run them: each is a script.
    run(&mut s, "transport.tempo {\"bpm\": 120}");
    run(&mut s, "edit.undo");
    assert_eq!((s.project.tempo, s.history()), (start, (vec![], vec!["Run script"])));
    assert_eq!(run(&mut s, "edit.redo")["result"]["changed"], true);
    assert_eq!((s.project.tempo, s.history()), (120.0, (vec!["Run script"], vec![])));
    // A second undo steps back further than the first, not back over it.
    run(&mut s, "transport.tempo {\"bpm\": 130}");
    run(&mut s, "edit.undo\nedit.undo");
    assert_eq!((s.project.tempo, s.history().1.len()), (start, 2));
    // Edits beside a step are each a step, as by hand; one run by a script inside is seen too.
    run(&mut s, "edit.step {\"steps\": 1}\ntransport.tempo {\"bpm\": 140}");
    assert_eq!(s.history(), (vec!["Run script", "Set tempo"], vec![]));
    run(&mut s, "script.run {\"text\": \"edit.undo\"}");
    assert_eq!((s.project.tempo, s.history().1), (120.0, vec!["Set tempo"]));
}

#[test]
fn undo_in_a_script_ends_the_current_drag() {
    let mut s = Session::default();
    let start = s.project.tempo;
    command(&mut s, "transport.tempo", json!({"bpm": 110}));
    let out = run(
        &mut s,
        r#"transport.tempo {"bpm": 120, "drag": "tempo"}
edit.undo
transport.tempo {"bpm": 130, "drag": "tempo"}
edit.undo
edit.undo"#,
    );
    assert_eq!(out["result"]["changed"], true);
    assert_eq!(s.project.tempo, start);
    command(&mut s, "edit.redo", json!({}));
    assert_eq!(s.project.tempo, 110.0);
}

#[test]
fn errors_name_their_line_and_leave_the_project_as_it_was() {
    let mut s = Session::default();
    run(&mut s, "transport.tempo {\"bpm\": 100}");
    for (script, why) in [
        ("transport.tempo {\"bpm\": 90}\n\nno.such {}", "line 3: unknown command 'no.such'"),
        ("repeat 2 {\n  transport.play", "line 1: the repeat is not closed"),
        ("transport.stop\n}", "line 2: a '}' with no repeat to close"),
        ("$9x = 1", "line 1: write a variable as `$name = <json>`"),
        ("$result = 1", "line 1: $result is set by the script itself"),
        ("repeat x {\n}", "line 1: 'x' is no count"),
        ("repeat -1 {\n}", "line 1: '-1' is no count"),
        ("repeat 2\n}", "line 1: write a repeat as"),
        ("stop when tired", "line 1: write it as `stop if"),
        ("transport.tempo {\"bpm\": 90}\ntransport.tempo {bpm: 90}", "line 2: transport.tempo: the parameters are not JSON"),
        ("transport.tempo [90]", "line 1: transport.tempo: the parameters are no JSON object"),
        ("transport.tempo {\"bpm\": ${nope}}", "line 1: no variable $nope is set"),
        ("transport.stop\ntransport.tempo {\"bpm\": ${result/bpm}}", "line 2: $result has nothing at /bpm"),
        ("transport.tempo {\"bpm\": ${i}}", "line 1: ${i} counts the turns of a repeat"),
        ("transport.tempo {\"bpm\": ${bpm", "line 1: a '${' is not closed"),
        ("$x = {", "line 1: '{' is not JSON"),
        ("transport.tempo {\"bpm\": 90}\nchannel.select {\"channel\": 99}", "line 2: channel.select: not found: channel 99"),
        (
            "$c = [0, 99]\nrepeat ${c} {\n  transport.tempo {\"bpm\": 80}\n  channel.select {\"channel\": ${c/${i}}}\n}",
            "line 4: channel.select: not found: channel 99",
        ),
    ] {
        let got = fails(&mut s, script);
        assert!(got.starts_with(why), "{script:?}: {got}");
    }
    assert_eq!(s.project.tempo, 100.0);
    // The output keeps the line that failed, with its number.
    let last = s.scripts().entries().back().unwrap();
    assert_eq!((last.line, last.text.as_str()), (4, "channel.select {\"channel\": ${c/${i}}}"));
    assert!(last.result.as_ref().is_err_and(|why| why.starts_with("channel.select: not found")));
}

#[test]
fn scripts_run_within_bounds() {
    let mut s = Session::default();
    let lines = "transport.stop\n".repeat(MAX_LINES + 1);
    assert!(fails(&mut s, &lines).contains(&format!("{MAX_LINES} lines at most")));
    assert!(s.execute("script.run", &json!({"text": "#".repeat(MAX_BYTES + 1)})).unwrap_err().to_string().contains("bytes at most"));
    // An empty repeat of a billion still ends.
    assert!(fails(&mut s, "repeat 1000000000 {\n}").contains(&format!("has run {MAX_STEPS} lines")));
    let nested = format!("{}{}", "repeat 1 {\n".repeat(MAX_DEPTH + 1), "}\n".repeat(MAX_DEPTH + 1));
    assert!(fails(&mut s, &nested).contains("deep at most"));
    // A variable that doubles each turn is stopped before it fills the memory.
    assert!(fails(&mut s, "$a = [1]\nrepeat 64 {\n  $a = [${a}, ${a}]\n}").contains("grows past"));
    let deep = format!("transport.tempo {{\"bpm\": {}x{}}}", "${".repeat(20), "}".repeat(20));
    assert!(fails(&mut s, &deep).contains("references go"));
    // A script that runs itself.
    command(&mut s, "script.save", json!({"name": "loop", "text": "transport.stop\nscript.run {\"name\": \"loop\"}"}));
    assert!(fails(&mut s, "script.run {\"name\": \"loop\"}").contains("deep at most"));
    assert_eq!(s.scripts().depth, 0);
}

#[test]
fn check_finds_what_would_go_wrong_and_runs_nothing() {
    let mut s = Session::default();
    let check = |s: &mut Session, text: &str| command(s, "script.check", json!({"text": text}));
    let project = s.project.clone();
    let good = check(&mut s, "$steps = [0, 8]\nrepeat ${steps} {\n  channel.step {\"step\": ${steps/${i}}}\n}\nstop if $result/x == 1");
    assert_eq!(good, json!({"ok": true, "errors": [], "warnings": []}));
    assert_eq!(check(&mut s, "transport.play\nno.such")["errors"], json!(["line 2: unknown command 'no.such' (see `loopcraft-cli commands`)"]));
    let bad =
        check(&mut s, "channel.step {\"step\": }\ntransport.tempo {\"bpm\": ${later}}\n$later = 1\nchannel.step {\"stp\": 4}\ntransport.tempo {\"bpm\": ${i}}");
    let errors = bad["errors"].as_array().unwrap();
    assert_eq!((&bad["ok"], errors.len()), (&json!(false), 3), "{bad}");
    assert!(errors[0].as_str().unwrap().starts_with("line 1: channel.step: the parameters are not JSON"));
    assert_eq!(errors[1], "line 2: transport.tempo: no variable $later is set before this line");
    assert!(errors[2].as_str().unwrap().starts_with("line 5: transport.tempo: ${i}"));
    assert!(bad["warnings"][0].as_str().unwrap().starts_with("line 4: channel.step takes no 'stp' (it takes channel?, pattern?, step"), "{bad}");
    for (script, why) in [
        ("stop if $missing == 1", "no variable $missing is set before this line"),
        ("stop if $i == 1", "${i} counts the turns of a repeat"),
        ("repeat 2 {\n  stop if $missing/${i} == 2\n}", "no variable $missing is set before this line"),
        ("$step1 = 7\nstop if $step${missing} == 7", "no variable $missing is set before this line"),
    ] {
        let checked = check(&mut s, script);
        let errs = checked["errors"].as_array().unwrap();
        assert_eq!(checked["ok"], false, "{script}: {checked}");
        assert!(errs.iter().any(|e| e.as_str().is_some_and(|e| e.contains(why))), "{script}: {checked}");
    }
    for script in [
        "repeat 2 {\n  stop if $i == 1\n}",
        "$x = 1\nstop if $x == 1",
        "$steps = [1, 2]\nrepeat ${steps} {\n  stop if $steps/${i} == 2\n}",
        "$n = 1\n$step1 = 7\nstop if $step${n} == 7",
    ] {
        assert_eq!(check(&mut s, script), json!({"ok": true, "errors": [], "warnings": []}), "{script}");
    }
    assert!(Arc::ptr_eq(&project, &s.project) && s.scripts().entries().is_empty());
    let dynamic = run(&mut Session::default(), "$n = 1\n$step1 = 7\nstop if $step${n} == 7");
    assert_eq!(dynamic["stopped"], true);
    assert!(matches!(s.execute("script.check", &json!({})), Err(Error::BadParam(_))));
}

#[test]
fn a_recorded_macro_replays_to_the_same_project() {
    let mut s = Session::default();
    assert!(s.execute("script.stop", &json!({})).is_err(), "nothing is recorded");
    command(&mut s, "script.record", json!({}));
    assert!(s.execute("script.record", &json!({})).is_err() && s.checked("script.record") == Some(true));
    command(&mut s, "channel.step", json!({"step": 0}));
    // A fader's drag is kept as where it ended; a drag on another fader is another line.
    for volume in [0.2, 0.3, 0.4] {
        command(&mut s, "channel.set", json!({"channel": 1, "volume": volume, "drag": "volume#1"}));
    }
    command(&mut s, "channel.set", json!({"channel": 2, "volume": 0.5, "drag": "volume#1"}));
    // Notes painted in one drag are each kept.
    for start in [0, 96] {
        command(&mut s, "note.add", json!({"channel": 3, "start": start, "key": 60, "drag": "note#2"}));
    }
    // What fails, and what a script runs, is not kept twice.
    assert!(s.execute("channel.select", &json!({"channel": 99})).is_err());
    run(&mut s, "transport.tempo {\"bpm\": 133}");
    command(&mut s, "view.scriptOutput", json!({"open": false}));
    assert_eq!(s.scripts().recording(), Some(5));
    let bad = s.execute("script.stop", &json!({"name": "a/b"}));
    assert!(bad.is_err() && s.scripts().recording() == Some(5), "a bad name keeps the recording");
    let stopped = command(&mut s, "script.stop", json!({}));
    assert_eq!(
        stopped["text"],
        [
            "channel.step {\"step\":0}",
            "channel.set {\"channel\":1,\"drag\":\"volume#1\",\"volume\":0.4}",
            "channel.set {\"channel\":2,\"drag\":\"volume#1\",\"volume\":0.5}",
            "note.add {\"channel\":3,\"drag\":\"note#2\",\"key\":60,\"start\":0}",
            "note.add {\"channel\":3,\"drag\":\"note#2\",\"key\":60,\"start\":96}",
        ]
        .join("\n")
    );
    assert!(s.view.tools.script_output && s.scripts().draft().len() == 5 && s.checked("script.record") == Some(false));

    // Saved and run on a new project, it makes the project the steps made (the tempo was the script's).
    command(&mut s, "script.save", json!({"name": "My macro"}));
    assert_eq!(command(&mut s, "script.list", json!({}))["scripts"], json!(["My macro"]));
    let mut fresh = Session::default();
    fresh.execute("transport.tempo", &json!({"bpm": 133})).unwrap();
    command(&mut fresh, "script.run", json!({"name": " My macro "}));
    assert_eq!(*fresh.project, *s.project);
    assert!(matches!(fresh.execute("script.run", &json!({"name": "None such"})), Err(Error::NotFound(_))));
}

#[test]
fn typed_lines_keep_their_history_variables_and_draft() {
    let mut s = Session::default();
    let typed = |s: &mut Session, text: &str| s.execute("script.run", &json!({"text": text, "typed": true}));
    typed(&mut s, "$x = 4").unwrap();
    typed(&mut s, "channel.step {\"step\": ${x}}").unwrap();
    assert!(typed(&mut s, "channel.step {\"step\": ${y}}").is_err());
    assert_eq!(starts(&s, 0), [96]);
    let console = s.scripts();
    assert_eq!((console.history().len(), console.draft()), (3, &["$x = 4".to_string(), "channel.step {\"step\": ${x}}".to_string()][..]));
    let shown = command(&mut s, "view.scriptOutput", json!({}));
    assert_eq!((&shown["open"], shown["entries"].as_array().unwrap().len()), (&json!(true), 3));
    assert_eq!(shown["entries"][2]["result"]["Err"], "no variable $y is set");
    let cleared = command(&mut s, "view.scriptOutput", json!({"clear": true}));
    assert_eq!((&cleared["open"], &cleared["entries"]), (&json!(true), &json!([])));
    command(&mut s, "script.save", json!({"name": "typed"}));
    assert_eq!(command(&mut s, "script.run", json!({"name": "typed"}))["commands"], 1);
    assert!(s.execute("script.save", &json!({"name": "empty", "text": " "})).is_err());
}

#[test]
fn typed_scripts_roll_back_variables_on_failure_and_clear_loop_index() {
    let mut s = Session::default();
    let typed = |s: &mut Session, text: &str| s.execute("script.run", &json!({"text": text, "typed": true}));
    for script in ["repeat 3 {\n  stop if $i == 1\n}", "repeat 2 {\n  repeat 3 {\n    stop if $i == 1\n  }\n}"] {
        typed(&mut s, script).unwrap();
        let err = typed(&mut s, "transport.tempo {\"bpm\": ${i}}").unwrap_err().to_string();
        assert!(err.contains("${i} counts the turns of a repeat"), "{script}: {err}");
    }

    typed(&mut s, "$x = 120").unwrap();
    assert!(typed(&mut s, "$x = 140\n$y = 1\nchannel.select {\"channel\": 99}").is_err());
    typed(&mut s, "transport.tempo {\"bpm\": ${x}}").unwrap();
    assert_eq!(s.project.tempo, 120.0);
    let err = typed(&mut s, "transport.tempo {\"bpm\": ${y}}").unwrap_err().to_string();
    assert!(err.contains("no variable $y is set"), "{err}");

    assert!(typed(&mut s, "repeat 2 {\n  $z = 1\n  channel.select {\"channel\": 99}\n}").is_err());
    let err = typed(&mut s, "transport.tempo {\"bpm\": ${i}}").unwrap_err().to_string();
    assert!(err.contains("${i} counts the turns of a repeat"), "{err}");
    let err = typed(&mut s, "transport.tempo {\"bpm\": ${z}}").unwrap_err().to_string();
    assert!(err.contains("no variable $z is set"), "{err}");

    typed(&mut s, "transport.tempo {\"bpm\": 128}").unwrap();
    let nested = typed(&mut s, r#"script.run {"text": "stop if $result == null\ntransport.tempo {\"bpm\": 140}", "typed": true}"#).unwrap();
    assert_eq!((s.project.tempo, &nested["result"]["stopped"]), (128.0, &json!(true)));
}

/// The fenced `loopscript` blocks of a manual page.
fn examples(page: &str) -> Vec<String> {
    page.split("```loopscript\n").skip(1).filter_map(|block| block.split_once("```").map(|(code, _)| code.to_string())).collect()
}

#[test]
fn the_manual_examples_run() {
    let page = include_str!("../../../docs/manual/scripts.md");
    let all = examples(page);
    let named = |start: &str| all.iter().find(|e| e.contains(start)).unwrap_or_else(|| panic!("no example with {start}")).clone();
    for example in &all {
        assert_eq!(command(&mut Session::default(), "script.check", json!({"text": example}))["ok"], true, "{example}");
    }

    let mut s = Session::default();
    run(&mut s, &named("Kick on every beat"));
    assert_eq!((starts(&s, 0).len(), starts(&s, 1).len(), starts(&s, 2).len(), starts(&s, 3)), (4, 2, 4, vec![168, 240, 360]));

    let demo = || {
        let mut s = Session::default();
        command(&mut s, "file.openDemo", json!({}));
        s
    };
    let mut s = demo();
    let channels = s.project.channels.len();
    run(&mut s, &named("Bass"));
    let bass = s.project.channels.last().unwrap();
    assert!(s.project.channels.len() == channels + 1 && bass.name == "Bass" && bass.insert > 0);

    let mut s = demo();
    run(&mut s, &named("generatorsInUse {\"open\": false}\nrepeat"));
    let inserts: BTreeSet<usize> = s.project.channels.iter().map(|c| c.insert).collect();
    assert_eq!(inserts.len(), s.project.channels.len(), "a mixer track each");

    let mut s = demo();
    let before = s.project.clone();
    run(&mut s, &named("note.humanize"));
    assert!(*s.project != *before && s.history().0 == ["Run script"]);

    let mut s = demo();
    let folder = std::env::temp_dir().join(format!("loopcraft-scripts-export-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let export = named("file.export");
    let mine = export.lines().map(|line| if line.starts_with("$folder") { format!("$folder = {}", json!(folder)) } else { line.to_string() });
    run(&mut s, &mine.collect::<Vec<_>>().join("\n"));
    for n in 0..s.project.patterns.len() {
        assert!(folder.join(format!("pattern {n}.wav")).is_file(), "pattern {n}");
    }
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_script_that_undoes_starts_new_steps_after_an_earlier_drag() {
    // A drag made by hand before the script does not swallow the script's edit with the same key.
    let mut s = Session::default();
    let first = s.project.tempo;
    command(&mut s, "transport.tempo", json!({"bpm": 100, "drag": "tempo"}));
    run(&mut s, "edit.undo\ntransport.tempo {\"bpm\": 110, \"drag\": \"tempo\"}");
    command(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.tempo, first);
    command(&mut s, "edit.redo", json!({}));
    assert_eq!(s.project.tempo, 110.0);
    // Edits after a scripted undo are each undone on their own.
    run(&mut s, "edit.undo\ntransport.tempo {\"bpm\": 120}\ntransport.tempo {\"bpm\": 130}");
    command(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.tempo, 120.0);
    command(&mut s, "edit.undo", json!({}));
    assert_eq!(s.project.tempo, first);
}
