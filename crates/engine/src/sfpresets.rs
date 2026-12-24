//! The SoundFont Player's presets by name, bank and program: `soundfont.presets` lists (and
//! narrows) those of the file a channel plays, `soundfont.preset` picks one. The player's window
//! draws its preset list from [`matching`], so the list and the command narrow alike.
//!
//! A preset is its place in the file ordered by bank and program (the order the player's
//! `preset` knob counts in), as the SoundFont 2.04 specification's `phdr` records give them.

use loopcraft_dsp::{Preset, SoundFont};
use loopcraft_project::{PluginKind, soundfont};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, index, missing, need_index, no_history, num, text};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    no_history(cmd(
        "soundfont.presets",
        "List SoundFont presets",
        "",
        "",
        "channel?, query? (words each found in the name or in bank:program, as 000:012)",
        list,
    )),
    cmd(
        "soundfont.preset",
        "Choose SoundFont preset",
        "",
        "",
        "channel?, and one of: index (place in the list), bank and program, name (whole, any case)",
        choose,
    ),
];

/// A preset's bank and program as the list shows them: `000:012`.
pub fn number(preset: &Preset) -> String {
    format!("{:03}:{:03}", preset.bank, preset.program)
}

/// The most presets the player's knob reaches: the index of the last one, plus one.
pub fn reach() -> usize {
    PluginKind::SoundFont.params().get(soundfont::PRESET).map_or(0, |d| d.max.max(0.0) as usize + 1)
}

/// The presets of `font` the player can play that `query` names, with their places: every word of
/// it (any case) is in the preset's name or its `bank:program` number. An empty query names all.
pub fn matching<'a>(font: &'a SoundFont, query: &str) -> Vec<(usize, &'a Preset)> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let fits = |preset: &Preset| {
        let hay = format!("{} {}", number(preset), preset.name.to_lowercase());
        words.iter().all(|w| hay.contains(w.as_str()))
    };
    font.presets.iter().take(reach()).enumerate().filter(|(_, p)| fits(p)).collect()
}

/// The addressed channel's index and the font its SoundFont Player plays.
fn font_of(s: &Session, p: &Value) -> Result<(usize, std::sync::Arc<SoundFont>)> {
    let i = index(p, "channel", s.channel)?;
    let ch = s.project.channels.get(i).ok_or_else(|| missing("channel", i))?;
    if ch.plugin.kind != PluginKind::SoundFont {
        return Err(Error::BadParam(format!("channel '{}' is not a SoundFont Player", ch.name)));
    }
    if ch.plugin.sample.is_empty() {
        return Err(Error::BadParam(format!("channel '{}' has no SoundFont loaded", ch.name)));
    }
    let font = s.soundfont(&ch.plugin.sample).ok_or_else(|| Error::NotFound(format!("SoundFont '{}'", ch.plugin.sample)))?;
    Ok((i, font.clone()))
}

fn entry(index: usize, preset: &Preset) -> Value {
    json!({"index": index, "bank": preset.bank, "program": preset.program, "number": number(preset), "name": preset.name})
}

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, font) = font_of(s, p)?;
    let query = text(p, "query").unwrap_or("");
    let current = s.project.channels.get(i).map_or(0, |ch| ch.plugin.get(soundfont::PRESET).round() as usize);
    let presets: Vec<Value> = matching(&font, query).into_iter().map(|(n, preset)| entry(n, preset)).collect();
    Ok(json!({
        "channel": i,
        "file": font.name,
        "current": current.min(font.presets.len().saturating_sub(1)),
        "total": font.presets.len(),
        "presets": presets,
    }))
}

fn choose(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, font) = font_of(s, p)?;
    let reachable = &font.presets[..font.presets.len().min(reach())];
    let found = if p.get("index").is_some_and(|v| !v.is_null()) {
        let n = need_index(p, "index")?;
        reachable.get(n).map(|preset| (n, preset)).ok_or_else(|| Error::NotFound(format!("preset {n} (the player reaches {})", reachable.len())))?
    } else if p.get("bank").is_some() || p.get("program").is_some() {
        // Both, as whole numbers, or the request is refused: never passed over for the name.
        let whole = |key: &str| num(p, key).filter(|v| v.fract() == 0.0);
        let (Some(bank), Some(program)) = (whole("bank"), whole("program")) else {
            return Err(Error::BadParam("'bank' and 'program' must both be given, as whole numbers".into()));
        };
        reachable
            .iter()
            .enumerate()
            .find(|(_, preset)| f64::from(preset.bank) == bank && f64::from(preset.program) == program)
            .ok_or_else(|| Error::NotFound(format!("preset at bank {bank} program {program}")))?
    } else if let Some(name) = text(p, "name") {
        let name = name.trim().to_lowercase();
        reachable.iter().enumerate().find(|(_, preset)| preset.name.trim().to_lowercase() == name).ok_or_else(|| Error::NotFound(format!("preset '{name}'")))?
    } else {
        return Err(Error::BadParam("give 'index', 'bank' and 'program', or 'name'".into()));
    };
    let (n, preset) = found;
    let picked = entry(n, preset);
    let ch = s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))?;
    ch.plugin.set(soundfont::PRESET, n as f32);
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        let mut s = Session::default();
        let font = |name: &str, bank, program| Preset { name: name.into(), bank, program, regions: Vec::new() };
        let presets = vec![font("Grand Piano", 0, 0), font("Bright Piano", 0, 1), font("Marimba", 0, 12), font("Strings", 0, 48), font("Standard Kit", 128, 0)];
        s.add_soundfont("gm.sf2", SoundFont { name: "GM".into(), presets, ..SoundFont::default() });
        s.execute("channel.add", &json!({"kind": "sound-font", "sample": "gm.sf2"})).unwrap();
        s.channel = s.project.channels.len() - 1;
        s
    }

    fn names(v: &Value) -> Vec<String> {
        v["presets"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn presets_are_listed_and_narrowed_by_name_and_number() {
        let mut s = session();
        let all = s.execute("soundfont.presets", &json!({})).unwrap();
        assert_eq!((all["total"].as_u64(), all["current"].as_u64(), all["file"].as_str()), (Some(5), Some(0), Some("GM")));
        assert_eq!(all["presets"][4]["number"], "128:000");
        assert_eq!(names(&s.execute("soundfont.presets", &json!({"query": "PIANO"})).unwrap()), ["Grand Piano", "Bright Piano"]);
        assert_eq!(names(&s.execute("soundfont.presets", &json!({"query": "piano bri"})).unwrap()), ["Bright Piano"]);
        assert_eq!(names(&s.execute("soundfont.presets", &json!({"query": "128:"})).unwrap()), ["Standard Kit"]);
        assert_eq!(names(&s.execute("soundfont.presets", &json!({"query": "000:012"})).unwrap()), ["Marimba"]);
        assert!(names(&s.execute("soundfont.presets", &json!({"query": "tuba"})).unwrap()).is_empty());
    }

    #[test]
    fn a_preset_is_chosen_by_index_number_or_name_and_undone() {
        let mut s = session();
        let ch = s.channel;
        let preset = |s: &Session| s.project.channels[ch].plugin.get(soundfont::PRESET);
        assert_eq!(s.execute("soundfont.preset", &json!({"name": "marimba"})).unwrap()["index"], 2);
        assert_eq!(preset(&s), 2.0);
        s.execute("soundfont.preset", &json!({"bank": 128, "program": 0})).unwrap();
        assert_eq!(preset(&s), 4.0);
        s.execute("soundfont.preset", &json!({"index": 3})).unwrap();
        assert_eq!((preset(&s), s.execute("soundfont.presets", &json!({})).unwrap()["current"].as_u64()), (3.0, Some(3)));
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(preset(&s), 4.0);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(preset(&s), 2.0);
    }

    #[test]
    fn a_preset_chosen_while_recording_automation_writes_the_preset_lane() {
        let mut s = session();
        let ch = s.channel;
        for (id, p) in [
            ("playlist.addClip", json!({"pattern": 0, "track": 0, "start": 0})),
            ("playlist.setClip", json!({"clip": 0, "len": 4 * 384})),
            ("transport.mode", json!({"mode": "song"})),
            ("options.recordAutomation", json!({})),
            ("transport.record", json!({"on": true})),
            ("transport.play", json!({})),
        ] {
            s.execute(id, &p).unwrap();
        }
        let mut block = vec![0.0f32; 2 * 4800];
        (0..4).for_each(|_| s.with_renderer(|r| r.render(&mut block)));
        let (steps, automation) = (s.history().0.len(), s.project.automation.clone());
        s.execute("soundfont.preset", &json!({"name": "Marimba"})).unwrap();
        let target = loopcraft_project::Target::ChannelParam { channel: s.project.channels[ch].id, param: soundfont::PRESET };
        // It is the last tweaked parameter, and the pass wrote its lane.
        assert_eq!(s.controllers.last_tweaked.as_ref().map(|t| &t.target), Some(&target));
        assert!(s.project.automation.iter().any(|clip| clip.target == target), "no Preset lane");
        assert_eq!(s.history().0.len(), steps + 1);
        // One undo takes back the preset and its curve.
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((s.project.channels[ch].plugin.get(soundfont::PRESET), &s.project.automation), (0.0, &automation));
    }

    #[test]
    fn bad_requests_are_refused_and_change_nothing() {
        let mut s = session();
        let before = s.project.clone();
        for bad in [
            json!({"index": 5}),
            json!({"index": -1}),
            json!({"index": 1.5}),
            json!({"index": "two"}),
            json!({"bank": 9, "program": 9}),
            json!({"name": "tuba"}),
            json!({}),
            json!({"channel": 99, "index": 0}),
            // A bank and program that are not two numbers are refused, not passed over for the name.
            json!({"bank": "128", "program": 0, "name": "Marimba"}),
            json!({"bank": 0, "name": "Marimba"}),
            json!({"program": null, "name": "Marimba"}),
            json!({"bank": 0, "program": 12.5, "name": "Marimba"}),
        ] {
            assert!(s.execute("soundfont.preset", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.project, before);
        // A synth plays no SoundFont; a player without a file (or with one that did not load) has none to list.
        s.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
        let synth = s.project.channels.len() - 1;
        assert!(s.execute("soundfont.presets", &json!({"channel": synth})).is_err());
        s.execute("channel.add", &json!({"kind": "sound-font"})).unwrap();
        assert!(s.execute("soundfont.presets", &json!({"channel": synth + 1})).is_err());
        s.execute("channel.add", &json!({"kind": "sound-font", "sample": "gone.sf2"})).unwrap();
        assert!(s.execute("soundfont.preset", &json!({"channel": synth + 2, "index": 0})).is_err());
    }
}
