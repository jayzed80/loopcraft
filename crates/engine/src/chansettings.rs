//! Channel settings commands: what a channel does to its notes whatever instrument plays them
//! (polyphony, cut groups, arpeggiator, echoes, timing, tuning and levels), and layering. The
//! settings are the table [`ChannelSettings::FIELDS`]; a new entry there is a parameter here.

use std::collections::{HashMap, HashSet};

use loopcraft_project::{Channel, ChannelSettings, Project};
use serde_json::{Value, json};

use crate::commands::{Command, channel_mut, cmd, index, missing, toggle};
use crate::{Error, Result, Session};

pub const COMMANDS: &[Command] = &[
    cmd(
        "channel.settings",
        "Channel note settings",
        "",
        "",
        "channel?, then any of: max_voices (0 = no limit), mono, porta (ms), cut, cut_by (groups, 0 = none), arp (off|up|down|up-down|random or 0–4), \
         arp_range (octaves), arp_rate, arp_gate, arp_repeat, echoes, echo_time, echo_feedback, echo_pitch (semitones), echo_pan, swing (share of the \
         project's), offset (ms), gate (length scale), coarse (semitones), fine (cents), vel_amount, key_low, key_high, fixed_vel (0 = off), \
         bend_range (semitones the pitch wheel bends either way). Rates and \
         times are step divisions: an index or a label such as \"1/2 step\". Numbers are clamped to their range",
        settings,
    ),
    cmd("channel.layer", "Layer channels", "", "", "channel?, children (channel indexes it also plays; [] clears the layer)", layer),
    cmd("view.channelSettings", "Channel settings in instrument windows", "", "", "open? (toggles when omitted)", |s, p| {
        toggle(s, p, |v| &mut v.channel_settings)
    }),
];

fn settings(s: &mut Session, p: &Value) -> Result<Value> {
    let ch = channel_mut(s, p)?;
    for (key, value) in p.as_object().into_iter().flatten().filter(|(key, _)| !matches!(key.as_str(), "channel" | "drag")) {
        let known = || ChannelSettings::FIELDS.iter().map(|f| f.desc.id).collect::<Vec<_>>().join(", ");
        let field = ChannelSettings::FIELDS.iter().find(|f| f.desc.id == key).ok_or_else(|| Error::BadParam(format!("'{key}' is not one of: {}", known())))?;
        let choices = field.desc.choices;
        let number = match value {
            Value::Bool(on) => Some(f64::from(u8::from(*on))),
            Value::String(label) => choices.iter().position(|c| c.eq_ignore_ascii_case(label)).map(|n| n as f64),
            other => other.as_f64(),
        };
        // A number too large for the setting's type is no number here.
        if !number.is_some_and(|n| ch.settings.set(key, n as f32)) {
            let wanted = if choices.is_empty() { "a number".to_string() } else { format!("one of {} (or its index)", choices.join(", ")) };
            return Err(Error::BadParam(format!("'{key}' must be {wanted}")));
        }
    }
    Ok(json!(ch.settings))
}

/// The ids of the channels that notes given to those with the ids `from` reach through layers,
/// `from` included.
fn reached(channels: &[Channel], from: impl IntoIterator<Item = u32>) -> HashSet<u32> {
    let layers: HashMap<u32, &[u32]> = channels.iter().map(|c| (c.id, c.settings.layer.as_slice())).collect();
    let (mut seen, mut todo) = (HashSet::new(), Vec::from_iter(from));
    while let Some(id) = todo.pop() {
        // (Only a hand-edited file has a circle: each channel is followed once.)
        if seen.insert(id) {
            todo.extend(layers.get(&id).copied().unwrap_or_default());
        }
    }
    seen
}

/// The ids of the channels that play a note of some pattern: their own, or one of a channel they
/// are layered under.
pub(crate) fn played(project: &Project) -> HashSet<u32> {
    let noted = project.patterns.iter().flat_map(|pat| &pat.notes).filter(|(_, notes)| !notes.is_empty());
    reached(&project.channels, noted.map(|(id, _)| *id))
}

fn layer(s: &mut Session, p: &Value) -> Result<Value> {
    let parent = index(p, "channel", s.channel)?;
    let channels = &s.project.channels;
    let own = channels.get(parent).ok_or_else(|| missing("channel", parent))?.id;
    let children = p.get("children").and_then(Value::as_array).ok_or_else(|| Error::BadParam("'children' (a list of channel indexes) is required".into()))?;
    let mut ids = Vec::new();
    for child in children {
        let i = crate::commands::whole(child).ok_or_else(|| Error::BadParam("'children' must be channel indexes".into()))?;
        let ch = channels.get(i).ok_or_else(|| missing("channel", i))?;
        if reached(channels, [ch.id]).contains(&own) {
            return Err(Error::BadParam(format!("channel {i} ('{}') plays channel {parent} itself: a layer cannot go round in a circle", ch.name)));
        }
        if !ids.contains(&ch.id) {
            ids.push(ch.id);
        }
    }
    channel_mut(s, p)?.settings.layer.clone_from(&ids);
    Ok(json!({"channel": parent, "layer": ids}))
}

#[cfg(test)]
mod tests {
    use loopcraft_audio::{PlayMode, render_offline};

    use super::*;

    fn run(s: &mut Session, id: &str, params: Value) -> Value {
        s.execute(id, &params).unwrap_or_else(|e| panic!("{id} {params}: {e}"))
    }

    #[test]
    fn settings_are_set_by_name_clamped_and_undone() {
        let mut s = Session::default();
        let out = run(
            &mut s,
            "channel.settings",
            json!({"channel": 2, "arp": "Up-Down", "arp_rate": "1/2 step", "mono": true, "echoes": 99, "coarse": -7.4, "offset": -1e6}),
        );
        let set = &s.project.channels[2].settings;
        assert_eq!((set.arp(), set.arp_rate(), set.mono(), set.echoes(), set.coarse(), set.offset()), (3, 2, true, 16, -7, -100.0));
        assert_eq!((out["arp"].as_f64(), out["echoes"].as_f64()), (Some(3.0), Some(16.0)), "the answer is the settings as they now are");
        assert_eq!(s.inspect()["project"]["channels"][2]["settings"]["mono"], 1.0, "and inspect shows them");
        assert_eq!(s.project.channels[0].settings, ChannelSettings::default(), "one channel's");
        // The selected channel when none is named; a knob drag is one undo step.
        for value in [0.2, 0.4, 0.6] {
            run(&mut s, "channel.settings", json!({"swing": value, "drag": "swing"}));
        }
        assert_eq!(s.project.channels[0].settings.swing(), 0.6);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.channels[0].settings.swing(), 1.0);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.channels[2].settings, ChannelSettings::default());
        // Every setting of the table is a parameter, at both ends of its range.
        for f in ChannelSettings::FIELDS {
            for (given, want) in [(f.desc.max + 1.0, f.desc.max), (f.desc.min - 1.0, f.desc.min)] {
                assert_eq!(run(&mut s, "channel.settings", json!({f.desc.id: given}))[f.desc.id].as_f64(), Some(f64::from(want)), "{}", f.desc.id);
            }
        }
    }

    #[test]
    fn bad_settings_are_reported_and_change_nothing() {
        let mut s = Session::default();
        let before = s.project.clone();
        for bad in [
            json!({"nope": 1}),
            json!({"arp": "sideways"}),
            json!({"arp": [1]}),
            json!({"porta": "fast"}),
            json!({"gate": null}),
            json!({"fine": 1e300}),
            json!({"channel": 99, "mono": true}),
            json!({"channel": -1}),
            // One bad value spoils the lot: the good one before it is not kept.
            json!({"echoes": 3, "mono": "maybe"}),
        ] {
            let error = s.execute("channel.settings", &bad).unwrap_err();
            assert!(matches!(error, Error::BadParam(_) | Error::NotFound(_)), "{bad}: {error}");
        }
        assert!(s.execute("channel.settings", &json!({"arp": "sideways"})).unwrap_err().to_string().contains("Up-down"), "the error names the choices");
        assert!(std::sync::Arc::ptr_eq(&before, &s.project) && !s.can_undo());
    }

    #[test]
    fn a_layer_takes_channels_once_and_refuses_circles() {
        let mut s = Session::default();
        let ids: Vec<u32> = s.project.channels.iter().map(|c| c.id).collect();
        assert_eq!(run(&mut s, "channel.layer", json!({"channel": 0, "children": [1, 2, 1]}))["layer"], json!([ids[1], ids[2]]));
        run(&mut s, "channel.layer", json!({"channel": 2, "children": [3]}));
        let before = s.project.clone();
        for bad in [
            json!({"channel": 0, "children": [0]}),
            json!({"channel": 3, "children": [0]}),
            json!({"channel": 3, "children": [1, 2]}),
            json!({"channel": 0, "children": [9]}),
            json!({"channel": 9, "children": []}),
            json!({"channel": 0, "children": ["Clap"]}),
            json!({"channel": 0, "children": 1}),
            json!({"channel": 0}),
        ] {
            assert!(s.execute("channel.layer", &bad).is_err(), "{bad}");
        }
        assert!(std::sync::Arc::ptr_eq(&before, &s.project));
        // A removed channel leaves the layers it was in; clearing empties one.
        run(&mut s, "channel.remove", json!({"channel": 1}));
        assert_eq!(s.project.channels[0].settings.layer, [ids[2]]);
        s.channel = 0;
        assert_eq!(run(&mut s, "channel.layer", json!({"children": []}))["layer"], json!([]));
        assert!(s.project.channels[0].settings.layer.is_empty());
    }

    #[test]
    fn settings_shape_what_is_heard_and_exported() {
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        run(&mut s, "channel.step", json!({"channel": 2, "step": 0}));
        let play = |s: &Session| render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Pattern(0), 1.0);
        let energy = |s: &Session, from: usize| play(s).channels[0][from..from + 800].iter().map(|x| x * x).sum::<f32>();
        assert!(energy(&s, 0) > 0.0 && energy(&s, 2000) == 0.0);
        // An echo two steps on, and the kick layered under the hat.
        run(&mut s, "channel.settings", json!({"channel": 2, "echoes": 1, "echo_time": "2 steps"}));
        assert!(energy(&s, 2000) > 0.0 && energy(&s, 4000) == 0.0);
        let hat = energy(&s, 0);
        run(&mut s, "channel.layer", json!({"channel": 2, "children": [0]}));
        assert!(energy(&s, 0) > hat * 2.0);
        // Live notes go the same way.
        run(&mut s, "channel.noteOn", json!({"channel": 2}));
        assert_eq!(s.with_renderer(|r| r.voice_count()), 3, "the hat, its echo and the kick");
        run(&mut s, "channel.noteOff", json!({"channel": 2}));
        assert_eq!(run(&mut s, "view.channelSettings", json!({}))["open"], true);
        assert_eq!(s.inspect()["view"]["channel_settings"], true);
        assert_eq!(run(&mut s, "view.channelSettings", json!({"open": false}))["open"], false);
    }

    #[test]
    fn a_layered_channel_arpeggiates_by_its_own_setting() {
        // A silent parent with `parent_arp`, and under it a child with `child_arp`, given `keys` at once.
        let render = |parent_arp: &str, child_arp: &str, keys: &[u8]| {
            let mut s = Session::default();
            let parent = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
            let child = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
            run(&mut s, "channel.set", json!({"channel": parent, "volume": 0.0}));
            run(&mut s, "channel.settings", json!({"channel": parent, "arp": parent_arp}));
            run(&mut s, "channel.settings", json!({"channel": child, "arp": child_arp}));
            run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
            for &key in keys {
                run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": key, "len": 96}));
            }
            render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Pattern(0), 0.0).channels
        };
        let chord = [60, 64, 67];
        // The child holds the whole chord, however the parent plays it.
        assert!(render("up", "off", &chord) == render("off", "off", &chord), "an arpeggiating parent leaves its child the chord");
        assert!(render("up", "off", &chord) != render("up", "off", &chord[..1]));
        // And arpeggiates it by its own setting, as its parent would.
        assert!(render("off", "up", &chord) == render("up", "up", &chord), "a child arpeggiates the chord, not each key");
    }

    #[test]
    fn a_layered_arpeggio_runs_over_the_keys_in_its_range_while_any_is_held() {
        // A silent parent with Arp off, and under it a child arpeggiating up a step at a time
        // with `child` settings, given `notes` (key, length) at once.
        let render = |child_settings: Value, notes: &[(u8, u32)]| {
            let mut s = Session::default();
            let parent = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
            let child = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
            run(&mut s, "channel.set", json!({"channel": parent, "volume": 0.0}));
            run(&mut s, "channel.settings", json!({"channel": child, "arp": "up", "arp_rate": "2 steps"}));
            let mut settings = child_settings;
            settings["channel"] = child.clone();
            run(&mut s, "channel.settings", settings);
            run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
            for &(key, len) in notes {
                run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": key, "len": len}));
            }
            render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Pattern(0), 0.0).channels
        };
        // A key below the child's range leaves it the rest of the chord to arpeggiate.
        let low = json!({"key_low": 64});
        let ranged = render(low.clone(), &[(60, 96), (64, 96), (67, 96)]);
        assert!(ranged == render(low.clone(), &[(64, 96), (67, 96)]), "the key out of range is left out");
        assert!(ranged != render(low, &[]), "the child plays the keys in its range");
        // A short first key does not cut the arpeggio short while the second is held.
        let held = render(json!({"arp": "up"}), &[(60, 12), (64, 96)]);
        assert!(held == render(json!({"arp": "up"}), &[(60, 96), (64, 96)]), "the arpeggio lasts while any key is held");
    }
}
