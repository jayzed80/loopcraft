//! Reading a project file. A file from a later LoopCraft may hold what this one does not know: an
//! instrument, an effect, a playlist clip, an automation target or a marker of a kind added since.
//! Each such part is left out and the rest loads, as [`Project::sanitise`] says ("what this one does
//! not know was left out"); what named a part left out is cleared by the same pass. A file of this
//! version or an older one is held to the format as it stands: one it does not fit is damaged.

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{AutomationClip, Channel, Clip, ClipSource, ControllerLink, EffectSlot, Marker, Project, SurfaceControl, Target, VERSION};

impl Project {
    /// Reads a project file: open, a backup, a recovery copy. Fails for what is no project, and for
    /// a file of this version or an older one that does not fit the format.
    pub fn from_json(bytes: &[u8]) -> serde_json::Result<Project> {
        let strict = match serde_json::from_slice::<Project>(bytes) {
            Ok(project) => return Ok(project),
            Err(e) => e,
        };
        let Ok(mut doc) = serde_json::from_slice::<Value>(bytes) else { return Err(strict) };
        if doc.get("version").and_then(Value::as_u64).is_none_or(|version| version <= u64::from(VERSION)) {
            return Err(strict);
        }
        let left = LeftOut::take(&mut doc);
        let Ok(mut project) = serde_json::from_value::<Project>(doc) else { return Err(strict) };
        left.follow(&mut project);
        Ok(project)
    }
}

/// What [`LeftOut::take`] left out, by where it was.
struct LeftOut {
    /// The channels left out, in order.
    channels: Vec<usize>,
    /// The effect slots left out, as (mixer track, slot), in order.
    slots: Vec<(usize, usize)>,
    /// The automation clips left out, in order.
    automation: Vec<usize>,
}

fn fits<T: DeserializeOwned>(value: &Value) -> bool {
    T::deserialize(value).is_ok()
}

/// Leaves out of the list at `key` each element that is no `T`, once `repair` has had its go at
/// it; returns the places of those left out.
fn keep<T: DeserializeOwned>(doc: &mut Value, key: &str, repair: impl Fn(&mut Value)) -> Vec<usize> {
    let Some(Value::Array(items)) = doc.get_mut(key) else { return Vec::new() };
    let (mut gone, mut at) = (Vec::new(), 0);
    items.retain_mut(|item| {
        if !fits::<T>(item) {
            repair(item);
        }
        let fits = fits::<T>(item);
        if !fits {
            gone.push(at);
        }
        at += 1;
        fits
    });
    gone
}

/// A link to something this version does not know is a link to nothing.
fn unlink(item: &mut Value) {
    for key in ["link", "target"] {
        if let Some(target) = item.get_mut(key).filter(|target| !fits::<Target>(target)) {
            *target = Value::Null;
        }
    }
}

fn as_is(_: &mut Value) {}

impl LeftOut {
    fn take(doc: &mut Value) -> Self {
        let channels = keep::<Channel>(doc, "channels", as_is);
        let mut slots = Vec::new();
        if let Some(Value::Array(mixer)) = doc.get_mut("mixer") {
            for (insert, track) in mixer.iter_mut().enumerate() {
                slots.extend(keep::<EffectSlot>(track, "effects", unlink).into_iter().map(|slot| (insert, slot)));
            }
        }
        let automation = keep::<AutomationClip>(doc, "automation", as_is);
        keep::<ControllerLink>(doc, "controllers", as_is);
        keep::<SurfaceControl>(doc, "surface", unlink);
        keep::<Clip>(doc, "clips", as_is);
        keep::<Marker>(doc, "markers", as_is);
        if let Some(Value::Array(arrangements)) = doc.get_mut("arrangements") {
            for arrangement in arrangements {
                keep::<Clip>(arrangement, "clips", as_is);
                keep::<Marker>(arrangement, "markers", as_is);
            }
        }
        LeftOut { channels, slots, automation }
    }

    /// Renumbers what names an effect slot or an automation clip by its place, so it names the same
    /// one; what named one left out names none, which [`Project::sanitise`] then clears.
    fn follow(&self, project: &mut Project) {
        let slots = &self.slots;
        let reslot = |target: &mut Target| {
            let (Target::EffectMix { insert, slot }
            | Target::EffectEnabled { insert, slot }
            | Target::EffectParam { insert, slot, .. }
            | Target::EffectPluginParam { insert, slot, .. }) = target
            else {
                return;
            };
            let first = slots.partition_point(|gone| gone.0 < *insert);
            *slot = match slots.binary_search(&(*insert, *slot)) {
                Ok(_) => usize::MAX,
                Err(at) => *slot - (at - first),
            };
        };
        project.automation.iter_mut().map(|clip| &mut clip.target).for_each(reslot);
        project.controllers.iter_mut().map(|link| &mut link.target).for_each(reslot);
        project.mixer.iter_mut().flat_map(|insert| &mut insert.effects).filter_map(|slot| slot.link.as_mut()).for_each(reslot);
        project.surface.iter_mut().filter_map(|control| control.target.as_mut()).for_each(reslot);
        let gone = &self.automation;
        for clip in project.clip_lists().flatten() {
            if let ClipSource::Automation { index } = &mut clip.source {
                *index = match gone.binary_search(index) {
                    Ok(_) => usize::MAX,
                    Err(before) => *index - before,
                };
            }
        }
        // Channels go by their rows: the ids in the file can be missing or the same.
        if !self.channels.is_empty() {
            let rows = 0..project.channels.len() + self.channels.len();
            let now: Vec<Option<usize>> = rows.map(|row| self.channels.binary_search(&row).err().map(|before| row - before)).collect();
            project.follow_rows(&now);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{AutomationClip, Clip, ClipSource, EffectSlot, Plugin, PluginKind, Project, Target, VERSION};

    fn newer(project: &Project, change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut doc = serde_json::to_value(project).unwrap();
        doc["version"] = json!(VERSION + 1);
        change(&mut doc);
        serde_json::to_vec(&doc).unwrap()
    }

    fn clip(start: u32, source: ClipSource) -> Clip {
        serde_json::from_value(json!({"track": 0, "start": start, "len": 96, "source": source})).unwrap()
    }

    fn curve(name: &str, target: Target) -> AutomationClip {
        AutomationClip { name: name.into(), target, ..AutomationClip::default() }
    }

    /// An unknown instrument, effect, clip source and automation target are each left out on their
    /// own, and what named them by their place is renumbered or cleared, not pointed at another.
    #[test]
    fn a_newer_file_loses_only_what_this_version_does_not_know() {
        let mut p = Project::default();
        let effect = |kind| EffectSlot { plugin: Plugin::new(kind), ..EffectSlot::default() };
        p.mixer[1].effects = vec![effect(PluginKind::Reverb), effect(PluginKind::Delay)];
        let (first, last) = (p.channels[0].id, p.channels.last().unwrap().id);
        p.automation = vec![
            curve("unknown", Target::ChannelVolume { channel: first }),
            curve("reverb", Target::EffectMix { insert: 1, slot: 0 }),
            curve("delay", Target::EffectMix { insert: 1, slot: 1 }),
            curve("synth", Target::ChannelVolume { channel: last }),
        ];
        p.clips = (0..4).map(|index| clip(index as u32 * 96, ClipSource::Automation { index })).collect();
        p.clips.push(clip(0, ClipSource::Pattern { index: 0 }));
        let unknown = newer(&p, |doc| {
            *doc["channels"].as_array_mut().unwrap().last_mut().unwrap().pointer_mut("/plugin/kind").unwrap() = json!("future-synth");
            doc["mixer"][1]["effects"][0]["plugin"]["kind"] = json!("future-reverb");
            doc["automation"][0]["target"] = json!({"type": "future-target"});
            doc["clips"][4]["source"] = json!({"type": "future-source", "index": 0});
        });
        let mut opened = Project::from_json(&unknown).unwrap_or_else(|e| panic!("refused: {e}"));
        let warnings = opened.sanitise();
        assert!(warnings.iter().any(|w| w.contains("newer LoopCraft")), "{warnings:?}");

        assert_eq!(opened.channels.len() + 1, p.channels.len(), "only the unknown instrument is left out");
        assert!(opened.channels.iter().all(|c| c.id != last));
        assert_eq!(opened.mixer[1].effects.len(), 1, "only the unknown effect is left out");
        assert_eq!(opened.mixer[1].effects[0].plugin.kind, PluginKind::Delay);
        // Of the curves only the one of the delay is left: it names the delay at its new place.
        let curves: Vec<_> = opened.automation.iter().map(|c| (c.name.as_str(), c.target.clone())).collect();
        assert_eq!(curves, [("delay", Target::EffectMix { insert: 1, slot: 0 })]);
        // Its playlist clip follows it; the clips of the curves left out and of the unknown source go.
        assert_eq!(opened.clips.iter().map(|c| (c.start, c.source.clone())).collect::<Vec<_>>(), [(2 * 96, ClipSource::Automation { index: 0 })]);
    }

    /// Places are counted within their own mixer track, past every one left out before them.
    #[test]
    fn what_named_a_slot_after_several_left_out_names_the_same_one() {
        let mut p = Project::default();
        let effect = || EffectSlot { plugin: Plugin::new(PluginKind::Reverb), ..EffectSlot::default() };
        for insert in [1, 2] {
            p.mixer[insert].effects = (0..4).map(|_| effect()).collect();
        }
        p.automation = [(1, 1), (1, 3), (2, 0), (2, 3)].map(|(insert, slot)| curve(&format!("{insert}.{slot}"), Target::EffectMix { insert, slot })).to_vec();
        let unknown = newer(&p, |doc| {
            for (insert, slot) in [(1, 0), (1, 2), (2, 1), (2, 2)] {
                doc["mixer"][insert]["effects"][slot]["plugin"]["kind"] = json!("future-effect");
            }
        });
        let opened = Project::from_json(&unknown).unwrap();
        let now: Vec<_> = opened.automation.iter().map(|c| c.target.clone()).collect();
        assert_eq!(now, [(1, 0), (1, 1), (2, 0), (2, 1)].map(|(insert, slot)| Target::EffectMix { insert, slot }));
    }

    /// An Envelope Controller stays on its channel when one before it is left out, also where the
    /// file gives it and another channel no id; one on the channel left out is on none, whatever
    /// the ids are.
    #[test]
    fn an_envelope_controller_follows_its_channel_past_one_left_out() {
        use crate::plugins::envelope_controller as ev;
        for (row, now) in [(3, 2.0), (2, 1.0), (1, 0.0)] {
            let mut p = Project::default();
            let mut plugin = Plugin::new(PluginKind::EnvelopeController);
            plugin.set(ev::CHANNEL, row as f32);
            p.mixer[1].effects = vec![EffectSlot { plugin, ..EffectSlot::default() }];
            let unknown = newer(&p, |doc| {
                doc["channels"][0]["plugin"]["kind"] = json!("future-synth");
                if row > 1 {
                    for channel in [1, 2] {
                        doc["channels"][channel].as_object_mut().unwrap().remove("id");
                    }
                } else {
                    doc["channels"][0].as_object_mut().unwrap().remove("id");
                    doc["channels"][1]["id"] = json!(u32::MAX);
                }
            });
            let opened = Project::from_json(&unknown).unwrap();
            assert_eq!(opened.mixer[1].effects[0].plugin.get(ev::CHANNEL), now, "row {row}");
        }
    }

    /// A link to an unknown target is cleared, and what holds it stays.
    #[test]
    fn a_link_to_an_unknown_target_is_cleared() {
        let mut p = Project::default();
        p.mixer[1].effects = vec![EffectSlot { plugin: Plugin::new(PluginKind::PeakController), ..EffectSlot::default() }];
        p.surface = vec![crate::SurfaceControl { name: "Knob".into(), target: Some(Target::Tempo), ..Default::default() }];
        let unknown = newer(&p, |doc| {
            doc["mixer"][1]["effects"][0]["link"] = json!({"type": "future-target"});
            doc["surface"][0]["target"] = json!({"type": "future-target"});
        });
        let opened = Project::from_json(&unknown).unwrap();
        assert_eq!((opened.mixer[1].effects.len(), &opened.mixer[1].effects[0].link), (1, &None));
        assert_eq!((opened.surface.len(), &opened.surface[0].target), (1, &None));
    }

    /// Only a file from a later version gets this: one of this version that names an unknown
    /// instrument is damaged, as is what is no project at all, whatever its version says.
    #[test]
    fn a_damaged_file_is_still_refused() {
        let p = Project::default();
        let mut doc = serde_json::to_value(&p).unwrap();
        doc["channels"][0]["plugin"]["kind"] = json!("future-synth");
        assert!(Project::from_json(&serde_json::to_vec(&doc).unwrap()).is_err(), "this version");
        let later = VERSION + 1;
        for text in [format!(r#"{{"version": {later}, "tempo": "fast"}}"#), format!(r#"[{{"version": {later}}}]"#), format!(r#"{{"version": {later}, "#)] {
            assert!(Project::from_json(text.as_bytes()).is_err(), "{text}");
        }
    }
}
