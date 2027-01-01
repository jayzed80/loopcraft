//! The starter templates under File ▸ New from template, beside `basic`, `empty` and the user's
//! own ([`crate::bounce::template`]). Built in code like the demo songs: layouts to start from,
//! at the tempo the preferences give a new project.

use loopcraft_project::{EffectSlot, Note, PluginKind, Project, Rgb};
use serde_json::Value;

use crate::commands::{Command, cmd, no_history};
use crate::demo::{BLUE, GREEN, ORANGE, PURPLE, RED, TEAL, effect, hits, note};
use crate::songs::{GREY, channel, name_tracks, pattern, strip};
use crate::{Error, Result, Roots, Session, prefs};

/// A built-in template: `id` is what the command line takes, `title` what the menu shows.
pub struct Template {
    pub id: &'static str,
    pub title: &'static str,
    pub build: fn() -> Project,
    /// Whether Record takes audio from the input once the template is open.
    record_audio: bool,
}

const fn template(id: &'static str, title: &'static str, build: fn() -> Project) -> Template {
    Template { id, title, build, record_audio: false }
}

pub const TEMPLATES: &[Template] = &[
    template("drum-machine-bass", "Drum machine + bass", drum_machine_bass),
    template("four-track-beat", "Four-track beat", four_track_beat),
    template("synth-sketch", "Synth sketch", synth_sketch),
    Template { record_audio: true, ..template("recording-session", "Recording session", recording_session) },
    template("mixing", "Mixing", mixing),
    template("empty-master-chain", "Empty with master chain", empty_master_chain),
];

pub const COMMANDS: &[Command] = &[
    no_history(cmd("file.newFromTemplate.drumMachineBass", "New: Drum machine + bass", "File/New from template/Drum machine + bass", "", "", |s, _| {
        open(s, "drum-machine-bass")
    })),
    no_history(cmd("file.newFromTemplate.fourTrackBeat", "New: Four-track beat", "File/New from template/Four-track beat", "", "", |s, _| {
        open(s, "four-track-beat")
    })),
    no_history(cmd("file.newFromTemplate.synthSketch", "New: Synth sketch", "File/New from template/Synth sketch", "", "", |s, _| open(s, "synth-sketch"))),
    no_history(cmd("file.newFromTemplate.recordingSession", "New: Recording session", "File/New from template/Recording session", "", "", |s, _| {
        open(s, "recording-session")
    })),
    no_history(cmd("file.newFromTemplate.mixing", "New: Mixing", "File/New from template/Mixing", "", "", |s, _| open(s, "mixing"))),
    no_history(cmd(
        "file.newFromTemplate.emptyMasterChain",
        "New: Empty with master chain",
        "File/New from template/Empty with master chain",
        "",
        "",
        |s, _| open(s, "empty-master-chain"),
    )),
];

/// The built-in template of that id or title, whatever the case.
pub fn find(name: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.id.eq_ignore_ascii_case(name) || t.title.eq_ignore_ascii_case(name))
}

/// Every template `file.newFromTemplate` takes: the two plain ones, the starters, then the user's own.
pub fn names(grants: Option<&Roots>) -> Vec<String> {
    ["basic", "empty"].into_iter().chain(TEMPLATES.iter().map(|t| t.title)).map(str::to_string).chain(crate::bounce::templates(grants)).collect()
}

/// Starts a project from a built-in template.
pub(crate) fn start(s: &mut Session, template: &Template) -> Result<()> {
    s.replace_project((template.build)(), None)?;
    s.record_audio |= template.record_audio;
    Ok(())
}

fn open(s: &mut Session, id: &str) -> Result<Value> {
    start(s, find(id).ok_or_else(|| Error::NotFound(format!("template '{id}'")))?)?;
    Ok(Value::Null)
}

fn base() -> Project {
    Project { channels: Vec::new(), ..prefs::new_project() }
}

const VIOLET: Rgb = [150, 120, 190];
const PINK: Rgb = [190, 110, 150];

fn limiter() -> EffectSlot {
    effect(PluginKind::Limiter, &[("ceiling", -1.0)])
}

/// What a mix is finished with: a parametric EQ, a gentle compressor, a maximizer and a loudness meter.
fn master_chain() -> Vec<EffectSlot> {
    vec![
        effect(PluginKind::ParametricEq, &[]),
        effect(PluginKind::Compressor, &[("threshold", -12.0), ("ratio", 2.0), ("attack", 30.0)]),
        effect(PluginKind::Maximizer, &[("gain", 0.0), ("ceiling", -1.0)]),
        effect(PluginKind::Loudness, &[]),
    ]
}

/// A reverb and a delay bus at `at` and `at + 1`: what is sent there comes back all wet.
fn buses(p: &mut Project, at: usize) {
    strip(p, at, "Reverb", GREY, vec![effect(PluginKind::Reverb, &[("wet", 1.0), ("dry", 0.0)])], &[]);
    strip(p, at + 1, "Delay", GREY, vec![effect(PluginKind::Delay, &[("wet", 1.0)])], &[]);
}

/// A kick on the beats, hats between them and a clap on two and four, on the drum machine's keys.
fn four_on_the_floor() -> Vec<Note> {
    [hits(&[0, 4, 8, 12], 0.9), [2, 6, 10, 14].map(|s| note(s, 1, 62, 0.5)).to_vec(), [4, 12].map(|s| note(s, 1, 64, 0.7)).to_vec()].concat()
}

/// The drum machine and the bass line synth, with a bar to start from.
fn drum_machine_bass() -> Project {
    let mut p = base();
    let drums = p.add_channel(channel("Drums", RED, PluginKind::DrumMachine, 1, 0.7, &[]));
    let bass = p.add_channel(channel("Bass", BLUE, PluginKind::BassLine, 2, 0.6, &[]));
    let id = |p: &Project, at: Option<usize>| at.and_then(|at| p.channels.get(at)).map_or(0, |c| c.id);
    let notes = vec![(id(&p, drums), four_on_the_floor()), (id(&p, bass), [2, 6, 10, 14].map(|s| note(s, 2, 36, 0.75)).to_vec())];
    p.patterns = vec![pattern("Pattern 1", RED, notes)];
    strip(&mut p, 1, "Drums", RED, Vec::new(), &[]);
    strip(&mut p, 2, "Bass", BLUE, vec![effect(PluginKind::Compressor, &[])], &[]);
    strip(&mut p, 0, "Master", GREY, vec![limiter()], &[]);
    p
}

/// Drums, bass, chords and lead: a pattern, a playlist track and a mixer track for each.
fn four_track_beat() -> Project {
    let mut p = base();
    let parts = [
        ("Drums", RED, PluginKind::DrumMachine),
        ("Bass", BLUE, PluginKind::BassLine),
        ("Chords", PURPLE, PluginKind::SuperSaw),
        ("Lead", GREEN, PluginKind::TripleOsc),
    ];
    p.patterns.clear();
    for (insert, (name, color, kind)) in (1..).zip(parts) {
        let at = p.add_channel(channel(name, color, kind, insert, 0.6, &[]));
        let id = at.and_then(|at| p.channels.get(at)).map_or(0, |c| c.id);
        // The drums come with a bar to start from; the rest is yours.
        p.patterns.push(pattern(name, color, if insert == 1 { vec![(id, four_on_the_floor())] } else { Vec::new() }));
        strip(&mut p, insert, name, color, Vec::new(), &[]);
    }
    name_tracks(&mut p, &parts.map(|(name, color, _)| (name, color)));
    strip(&mut p, 0, "Master", GREY, vec![limiter()], &[]);
    p
}

/// Four synths to play, each on its own mixer track with sends to a reverb and a delay.
fn synth_sketch() -> Project {
    let mut p = base();
    let parts = [
        ("Pad", PURPLE, PluginKind::Wavetable),
        ("Keys", TEAL, PluginKind::Additive),
        ("Lead", GREEN, PluginKind::TripleOsc),
        ("Bass", BLUE, PluginKind::BassLine),
    ];
    for (insert, (name, color, kind)) in (1..).zip(parts) {
        p.add_channel(channel(name, color, kind, insert, 0.6, &[]));
        // The bass stays dry.
        strip(&mut p, insert, name, color, Vec::new(), if insert == 4 { &[] } else { &[(5, 0.25), (6, 0.1)] });
    }
    buses(&mut p, 5);
    strip(&mut p, 0, "Master", GREY, vec![limiter()], &[]);
    p
}

/// A session to record into: named tracks, a strip for each source and a reverb to sing to.
/// Record takes audio from the input as it opens.
fn recording_session() -> Project {
    let mut p = base();
    let gate = || effect(PluginKind::Gate, &[("threshold", -50.0)]);
    let compressor = || effect(PluginKind::Compressor, &[("threshold", -18.0), ("ratio", 3.0)]);
    let sources = [
        ("Vocals", PINK, vec![gate(), effect(PluginKind::Eq, &[("low", -6.0)]), compressor()]),
        ("Guitar", ORANGE, vec![effect(PluginKind::Tuner, &[]), gate(), compressor()]),
        ("Keys", TEAL, vec![compressor()]),
        ("Room", VIOLET, Vec::new()),
    ];
    name_tracks(&mut p, &sources.each_ref().map(|(name, color, _)| (*name, *color)));
    for (insert, (name, color, effects)) in (1..).zip(sources) {
        strip(&mut p, insert, name, color, effects, if insert == 1 { &[(5, 0.2)] } else { &[] });
    }
    strip(&mut p, 5, "Reverb", GREY, vec![effect(PluginKind::Reverb, &[("wet", 1.0), ("dry", 0.0)])], &[]);
    strip(&mut p, 0, "Master", GREY, vec![limiter(), effect(PluginKind::Loudness, &[])], &[]);
    p
}

/// A mixer laid out for stems: eight named groups with an EQ and a compressor each, sends to a
/// reverb and a delay bus, and a master chain.
fn mixing() -> Project {
    let mut p = base();
    let groups =
        [("Drums", RED), ("Bass", BLUE), ("Guitars", ORANGE), ("Keys", TEAL), ("Synths", PURPLE), ("Vocals", PINK), ("Backing", VIOLET), ("FX", GREEN)];
    name_tracks(&mut p, &groups);
    for (insert, (name, color)) in (1..).zip(groups) {
        let chain = vec![effect(PluginKind::ParametricEq, &[]), effect(PluginKind::Compressor, &[])];
        // The low end stays dry.
        strip(&mut p, insert, name, color, chain, if insert <= 2 { &[] } else { &[(9, 0.2), (10, 0.1)] });
    }
    buses(&mut p, 9);
    strip(&mut p, 0, "Master", GREY, master_chain(), &[]);
    p
}

/// Nothing but a master chain.
fn empty_master_chain() -> Project {
    let mut p = base();
    strip(&mut p, 0, "Master", GREY, master_chain(), &[]);
    p
}

#[cfg(test)]
mod tests {
    use loopcraft_audio::{PlayMode, render_offline};
    use serde_json::json;

    use super::*;

    #[test]
    fn every_starter_template_is_sound_routed_and_renders() {
        let dir = std::env::temp_dir().join(format!("loopcraft-starters-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::default();
        let listed = s.execute("file.templates", &json!({})).unwrap();
        for template in TEMPLATES {
            let built = (template.build)();
            assert!(listed.as_array().unwrap().contains(&json!(template.title)), "{}", template.title);

            // Nothing to repair, and it opens by id, by title and from its menu entry as it was built.
            let mut repaired = built.clone();
            assert_eq!((repaired.sanitise(), &repaired), (Vec::new(), &built), "{}", template.id);
            let entry = crate::COMMANDS.iter().find(|c| c.menu == format!("File/New from template/{}", template.title)).unwrap().id;
            for (command, params) in [
                ("file.newFromTemplate", json!({"template": template.id})),
                ("file.newFromTemplate", json!({"template": template.title.to_uppercase()})),
                (entry, json!({})),
            ] {
                s.execute("file.openDemo", &json!({})).unwrap();
                s.record_audio = false;
                s.execute(command, &params).unwrap();
                assert!(*s.project == built && !s.dirty && s.path.is_none(), "{command} {params}");
                assert_eq!(s.record_audio, template.id == "recording-session", "only a recording session takes audio");
            }

            // Every channel plays into a mixer track that is there and named, every send arrives,
            // and there is a ceiling on the master.
            assert!(built.channels.iter().all(|c| c.insert > 0 && built.mixer.get(c.insert).is_some_and(|i| i.name == c.name)), "{}", template.id);
            assert!(built.mixer.iter().flat_map(|i| &i.sends).all(|send| built.mixer.get(send.to).is_some_and(|bus| send.to > 0 && !bus.effects.is_empty())));
            assert!(built.mixer[0].effects.iter().any(|fx| matches!(fx.plugin.kind, PluginKind::Limiter | PluginKind::Maximizer)), "{}", template.id);
            assert!(!built.patterns.is_empty() && built.clips.is_empty() && built.title.is_empty());

            // It comes back from a file as it was saved.
            let path = s.execute("file.save", &json!({"path": dir.join(template.id).to_str().unwrap()})).unwrap()["path"].as_str().unwrap().to_string();
            s.execute("file.new", &json!({})).unwrap();
            assert_eq!(s.execute("file.open", &json!({"path": path})).unwrap()["warnings"], json!([]));
            assert_eq!(*s.project, built);

            // Its first pattern renders: no sample that is no number, under full scale, and where
            // the template comes with a bar of drums, a kick on the first beat.
            let audio = render_offline(s.project.clone(), s.bank(), 22050, PlayMode::Pattern(0), 0.5);
            assert!(audio.channels.iter().flatten().all(|x| x.is_finite()) && audio.peak() <= 0.9, "{}: peak {}", template.id, audio.peak());
            let starts = built.patterns[0].notes.values().any(|notes| !notes.is_empty());
            assert_eq!(starts, matches!(template.id, "drum-machine-bass" | "four-track-beat"), "{}", template.id);
            let kick = audio.channels[0].iter().take(22050 / 20).fold(0.0f32, |peak, x| peak.max(x.abs()));
            assert!(if starts { kick > 0.2 } else { audio.peak() == 0.0 }, "{}: {kick} on the first beat, peak {}", template.id, audio.peak());
        }
        std::fs::remove_dir_all(&dir).unwrap();

        // A template of the user's own wins over a starter of the same name; the starter's menu
        // entry stays the starter's. (Last, and in this one test: the data folder is shared.)
        s.execute("file.newFromTemplate", &json!({"template": "basic"})).unwrap();
        s.execute("transport.tempo", &json!({"bpm": 77})).unwrap();
        s.execute("file.saveAsTemplate", &json!({"name": "Mixing"})).unwrap();
        s.execute("file.new", &json!({})).unwrap();
        s.execute("file.newFromTemplate", &json!({"template": "Mixing"})).unwrap();
        assert_eq!((s.project.tempo, s.project.channels.len()), (77.0, 4));
        s.execute("file.newFromTemplate.mixing", &json!({})).unwrap();
        assert!(s.project.channels.is_empty() && s.project.mixer[9].name == "Reverb");
    }

    #[test]
    fn the_plain_templates_still_open_and_an_unknown_one_says_what_there_is() {
        let mut s = Session::default();
        s.execute("file.newFromTemplate", &json!({})).unwrap();
        assert!(s.project.channels.is_empty());
        s.execute("file.newFromTemplate", &json!({"template": "basic"})).unwrap();
        assert_eq!(s.project.channels.len(), 4);
        let unknown = s.execute("file.newFromTemplate", &json!({"template": "no such template"})).unwrap_err().to_string();
        assert!(unknown.contains("basic, empty, Drum machine + bass") && s.project.channels.len() == 4, "{unknown}");
    }
}
