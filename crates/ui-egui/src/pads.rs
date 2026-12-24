//! The Drum Pads' own part of its editor window: sixteen pads in four rows of four, numbered from
//! the bottom left, and beside them the sample of the pad that was last touched, with the start
//! and end of what it plays to drag. The knobs under them are that pad's settings, then the kit's.
//!
//! A pad is struck by pressing it: the note goes through [`LoopcraftApp::input_key`], as a key of the
//! typing keyboard does, so it sounds, records and steps like one; the higher on the pad, the
//! harder. A pad lights while a note of it plays. A file dragged out of the browser onto a pad
//! becomes its sample; a right-click has the rest (load, clear, edit, copy, paste, swap).
//! Controls go by the pad's index: `plugin.<target>.pad<n>`, `…pad<n>.<setting>`, `…pad<n>.wave`.

use craft::audio::ui::pads::{Pad, PadEvent, PadGrid, PadOrder, pad_key};
use craft::behavior::{Selection, keyed};
use craft::ui::contract::{Bind, CollectionEvent, DropAt, DropKind, DropPlace, Props as _, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::Divider;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use egui::Ui;
use loopcraft_engine::pianoroll::InputSource;
use loopcraft_project::{ClipSource, ParamDesc, Plugin, PluginKind, Project, STEP, drum_pads as dp};
use serde_json::{Value, json};

use crate::dialogs::Then;
use crate::plugin::Place;
use crate::{DragPayload, FileDialog, LoopcraftApp, plots};

/// The knobs under the pads: one pad's settings in two rows, then the kit's two.
pub(crate) const ROWS: &[usize] = &[6, 5, 2];
/// How softly the bottom edge of a pad strikes it; its top edge strikes it in full.
const SOFTEST: f32 = 0.25;

/// The pad the window of the kit on channel `channel` (its id) shows the sample and the settings
/// of: the one last touched, the first until one is.
pub(crate) fn selected(app: &LoopcraftApp, channel: u32) -> usize {
    app.pad_selected.get(&channel).copied().unwrap_or(0).min(dp::PADS - 1)
}

/// The parameters the knobs show: the pad's own, then the kit's.
pub(crate) fn shown(pad: usize) -> Vec<usize> {
    (pad * dp::STRIDE..(pad + 1) * dp::STRIDE).chain([dp::MASTER, dp::VELOCITY]).collect()
}

/// A parameter of the kit as its knob has it: a pad's goes by `<tag>.pad<n>.<setting>` and is
/// named without its pad, which the knob stands under.
pub(crate) fn knob(tag: &str, index: usize, d: &ParamDesc) -> (String, ParamDesc) {
    if index >= dp::MASTER {
        return (format!("{tag}.{}", d.id), *d);
    }
    let (setting, name) = (d.id.split_once('_').map_or(d.id, |(_, setting)| setting), d.name.splitn(3, ' ').nth(2).unwrap_or(d.name));
    (format!("{tag}.pad{}.{setting}", index / dp::STRIDE), ParamDesc { name, ..*d })
}

/// The name of the pad `key` plays on `plugin`; `None` on another key, and for another instrument.
pub(crate) fn key_pad(plugin: &Plugin, key: u8) -> Option<String> {
    dp::pad_of(key).filter(|_| plugin.kind == PluginKind::DrumPads).map(|pad| dp::label(plugin, pad))
}

/// The pads of channel `channel` (its id `id`) that sound now, a bit each: those held on a
/// keyboard or a pad, and those a note of the playing pattern or song has under the playhead.
/// shortcut: a clip longer than its pattern shows the pattern's first pass only; follow the loop
/// if kits are ever watched through one.
fn sounding(app: &LoopcraftApp, project: &Project, id: u32) -> u16 {
    let mut lit = app.held.iter().filter(|held| held.1.id() == Some(id)).filter_map(|held| dp::pad_of(held.0)).fold(0u16, |lit, pad| lit | 1 << pad);
    if !app.rolling() {
        return lit;
    }
    let tick = app.transport.tick;
    let mut mark = |pattern: usize, at: f64| {
        let notes = project.patterns.get(pattern).and_then(|pattern| pattern.notes.get(&id));
        for note in notes.into_iter().flatten().filter(|note| !note.muted) {
            // A hit shows for a step at least: most are shorter than a frame takes.
            let from = f64::from(note.start);
            if at >= from
                && at < from + f64::from(note.len.max(STEP))
                && let Some(pad) = dp::pad_of(note.key)
            {
                lit |= 1 << pad;
            }
        }
    };
    if app.session.song_mode {
        for clip in project.clips.iter().filter(|clip| !clip.muted) {
            if let ClipSource::Pattern { index } = clip.source
                && tick >= f64::from(clip.start)
                && tick < f64::from(clip.end())
            {
                mark(index, tick - f64::from(clip.start) + f64::from(clip.offset));
            }
        }
    } else {
        mark(app.session.pattern, tick);
    }
    lit
}

/// The pads and the selected pad's sample, laid out in the caller's container, for the kit
/// `plugin` of channel `channel` (its row); `tag` names the window's controls. Their height is
/// the pads' content's.
pub(crate) fn section(app: &mut LoopcraftApp, ui: &mut Ui, channel: usize, plugin: &Plugin, tag: &str) {
    let project = app.session.project.clone();
    let Some(id) = project.channels.get(channel).map(|c| c.id) else { return };
    let lit = sounding(app, &project, id);
    // The pads at the start and the sample of the pad they show beside them, sharing the row.
    Row::new().fill_width().show(ui, |ui, _| {
        Stack::new().fill().show(ui, |ui, _| bank(app, ui, (channel, id), plugin, tag, lit));
        Stack::new().fill().show(ui, |ui, _| plots::pad_well(app, ui, Place::Channel(channel), plugin, tag));
    });
}

/// The sixteen pads, `lit` a bit each: one collection, one Tab stop, the selected pad marked. A
/// press strikes a pad (harder the higher) and its release lets it go, however long it is held;
/// Enter or Space strikes the pad the keyboard is on. A strike or a right-click makes the pad the
/// selected one. A file of the browser dropped on a pad loads into it. The grid reports each
/// strike, release, menu request and drop once, in the pass of its input: a second pass of a
/// frame reports none, so it strikes, selects and loads nothing.
fn bank(app: &mut LoopcraftApp, ui: &mut Ui, (channel, id): (usize, u32), plugin: &Plugin, tag: &str, lit: u16) {
    let chosen = selected(app, id);
    let mut selection = Selection::single(chosen);
    let pads: Vec<usize> = (0..dp::PADS).collect();
    let source = keyed(&pads, |pad: &usize| *pad);
    let takes = move |payload: &DragPayload, at: &DropAt<usize>| at.key().is_some_and(|pad| payload.on_pad(channel, *pad).is_some());
    let out = PadGrid::new("Pads")
        .automation_key(tag)
        .in_columns(4)
        .order(PadOrder::BottomUp)
        .selection(Bind::bound(&mut selection))
        .takes_drop(DropKind::new(DropPlace::Onto, takes))
        .show_items(ui, &source, &mut |pad, _| face(plugin, tag, *pad, lit & (1u16 << *pad) != 0));
    // A click picks a pad; a strike or a menu request names it below.
    let mut touched = selection.items.first().copied().filter(|pad| *pad != chosen);
    for event in &out.events {
        match event {
            CollectionEvent::Item(pad, PadEvent::Strike { at }) => {
                // A key plays the selected channel: the kit is that, from here on.
                if app.session.channel != channel {
                    app.exec("channel.select", json!({"channel": channel}));
                }
                app.input_key(InputSource::Pad, dp::key_of(*pad), true, Some(SOFTEST + (1.0 - SOFTEST) * at.y.clamp(0.0, 1.0)));
                touched = Some(*pad);
            }
            CollectionEvent::Item(pad, PadEvent::Release) => app.input_key(InputSource::Pad, dp::key_of(*pad), false, None),
            CollectionEvent::ContextMenu(request) => touched = Some(request.key),
            CollectionEvent::Dropped { at, payload, .. } => {
                if let (Some(pad), Some(dragged)) = (at.key(), payload.get::<DragPayload>())
                    && let Some((command, params)) = dragged.on_pad(channel, *pad)
                {
                    app.exec(command, params);
                }
            }
            _ => {}
        }
    }
    if let Some(pad) = touched {
        app.pad_selected.insert(id, pad);
    }
    if let Some(request) = &out.menu {
        menu(app, ui, &out.response, (channel, id), plugin, (tag, request.key));
    }
}

/// The face of pad `pad` of `plugin`: its number, its sample's name while it has one, its choke
/// group in the corner, lit while it sounds, dim while it is empty or muted.
fn face(plugin: &Plugin, tag: &str, pad: usize, lit: bool) -> Pad {
    let loaded = plugin.samples.get(pad).is_some_and(|file| !file.is_empty());
    let muted = plugin.get(pad * dp::STRIDE + dp::MUTE) >= 0.5;
    let mut face = Pad::new((pad + 1).to_string()).automation_key(pad_key(tag, pad)).selection_edge().lit(lit).dim(!loaded || muted);
    if loaded {
        face = face.name(dp::label(plugin, pad));
    }
    let group = plugin.get(pad * dp::STRIDE + dp::CHOKE) as usize;
    if group > 0 {
        face = face.corner(format!("C{group}"));
    }
    face
}

/// The menu of pad `pad`, hung from the pads' `opener` while the grid reports its request: load,
/// clear or edit its sample, copy the pad, paste the copied pad of this kit onto it, swap it with
/// another. Its rows are `<tag>.pad<n>.menu.<item>`, the swaps `….menu.swap.<other>`.
fn menu(app: &mut LoopcraftApp, ui: &mut Ui, opener: &egui::Response, (channel, id): (usize, u32), plugin: &Plugin, (tag, pad): (&str, usize)) {
    let menu = format!("{tag}.pad{pad}.menu");
    let loaded = plugin.samples.get(pad).is_some_and(|file| !file.is_empty());
    let copied = app.pad_copied.filter(|(kit, _)| *kit == id).map(|(_, from)| from);
    let here = json!({"channel": channel, "pad": pad});
    let names: Vec<String> = (0..dp::PADS).map(|other| dp::label(plugin, other)).collect();
    let row =
        |ui: &mut Ui, item: &str, label: String, enabled: bool| MenuItem::new(label).automation_key(format!("{menu}.{item}")).enabled(enabled).show(ui).ran;
    let (mut load, mut copy, mut asked): (bool, bool, Option<(&'static str, Value)>) = (false, false, None);
    Menu::context("Pad", opener).show(ui, |ui, _| {
        load = row(ui, "load", "Load…".into(), true);
        if row(ui, "clear", "Clear".into(), true) {
            asked = Some(("pads.clear", here.clone()));
        }
        if row(ui, "edit", "Edit sample…".into(), loaded) {
            asked = Some(("audio.edit", here.clone()));
        }
        Divider::horizontal().show(ui);
        copy = row(ui, "copy", "Copy pad".into(), true);
        if row(ui, "paste", "Paste pad".into(), copied.is_some())
            && let Some(from) = copied
        {
            asked = Some(("pads.copy", json!({"channel": channel, "from": from, "to": pad})));
        }
        Menu::submenu_row_keyed(ui, "Swap with", format!("{menu}.swap"), true, None, |ui, _| {
            for (other, name) in names.iter().enumerate().filter(|(other, _)| *other != pad) {
                if row(ui, &format!("swap.{other}"), format!("{}  {name}", other + 1), true) {
                    asked = Some(("pads.swap", json!({"channel": channel, "a": pad, "b": other})));
                }
            }
        });
    });
    if load {
        app.pick(FileDialog::ImportAudio, Then::Run("pads.load", here, false));
    }
    if copy {
        app.pad_copied = Some((id, pad));
    }
    if let Some((command, params)) = asked {
        app.exec(command, params);
    }
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use loopcraft_dsp::AudioBuffer;
    use loopcraft_engine::Session;

    use super::*;
    use crate::PluginTarget;
    use crate::rig::Rig;

    /// The app with a kit as its last channel, `kick` on its first pad and `hat` on its fourth, its window open.
    fn rig() -> (Rig, usize, String) {
        let mut session = Session::default();
        for name in ["kick", "hat", "snare"] {
            session.add_sample(name, AudioBuffer { sample_rate: 8000, channels: vec![(0..800).map(|i| (i as f32 * 0.1).sin() * 0.5).collect()] });
        }
        session.execute("channel.add", &json!({"kind": "drum-pads"})).unwrap();
        for (pad, path) in [(0, "kick"), (3, "hat")] {
            session.execute("pads.load", &json!({"pad": pad, "path": path})).unwrap();
        }
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        session.execute("channel.select", &json!({"channel": 0})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        (rig, channel, format!("plugin.Channel({channel})"))
    }

    fn kit(rig: &Rig, channel: usize) -> Plugin {
        rig.app().session.project.channels[channel].plugin.clone()
    }

    #[test]
    fn pads_are_struck_selected_and_edited_from_their_window() {
        let (mut rig, channel, tag) = rig();
        let key = |pad: usize| format!("{tag}.pad{pad}");
        // Sixteen pads numbered from the bottom left: the fifth over the first, the fourth at the
        // end of its row, the thirteenth at the top start.
        assert!((0..dp::PADS).all(|pad| rig.has(&key(pad))) && !rig.has(&key(dp::PADS)));
        let (first, fourth, fifth, top) = (rig.rect(&key(0)), rig.rect(&key(3)), rig.rect(&key(4)), rig.rect(&key(12)));
        assert!(fifth.center().y < first.center().y && (fifth.center().x - first.center().x).abs() < 1.0);
        assert!(fourth.center().x > first.center().x && (fourth.center().y - first.center().y).abs() < 1.0);
        assert!(top.center().y < fifth.center().y && (top.center().x - first.center().x).abs() < 1.0);
        // The first pad's knobs and sample, and the kit's knobs.
        for shown in ["pad0.level", "pad0.choke", "pad0.wave", "level", "velocity"] {
            assert!(rig.has(&format!("{tag}.{shown}")), "{shown}");
        }
        assert!(!rig.has(&format!("{tag}.pad3.level")));
        let wave = rig.rect(&format!("{tag}.pad0.wave"));
        let edit = rig.rect(&format!("{tag}.pad0.edit"));
        assert!(wave.top() >= edit.bottom() && (wave.bottom() - first.bottom()).abs() <= 1.0, "{edit:?} {wave:?} beside {first:?}");

        // Pressing the fourth pad holds its key on the kit's channel until the press ends; the
        // higher the press, the harder.
        let mut press = |at: egui::Pos2| {
            let done = rig.post("ui.drag", json!({"from": [at.x, at.y], "to": [at.x + 2.0, at.y]}));
            rig.frames(5);
            let held = rig.app().held.clone();
            rig.frames(20);
            assert!(done.try_recv().is_ok_and(|reply| reply["ok"] == true) && rig.app().held.is_empty(), "the key is let go");
            assert!(held.len() == 1 && (held[0].0, held[0].1.index(&rig.app().session.project)) == (dp::key_of(3), Some(channel)), "{held:?}");
            held[0].3.unwrap_or(0.0)
        };
        let hard = press(fourth.center_top() + vec2(0.0, 2.0));
        let soft = press(fourth.center_bottom() - vec2(0.0, 2.0));
        assert!(hard > soft, "{hard} against {soft}");
        assert_eq!(rig.app().session.channel, channel, "the kit is the selected channel from then on");
        // The pad that was touched is the one the knobs and the sample are of.
        assert!(rig.has(&format!("{tag}.pad3.level")) && rig.has(&format!("{tag}.pad3.wave")) && !rig.has(&format!("{tag}.pad0.level")));

        // The start of what the pad plays is dragged right and its end left on its sample, each
        // drag one undo step.
        let get = |rig: &Rig, param: usize| kit(rig, channel).get(3 * dp::STRIDE + param);
        let (width, was) = (rig.rect(&format!("{tag}.pad3.wave")).width(), (get(&rig, dp::START), get(&rig, dp::END)));
        let steps = rig.app().session.history().0.len();
        let start = rig.rect(&format!("{tag}.pad3.wave.start")).center();
        rig.drag(start, start + vec2(width / 4.0, 0.0));
        assert!(get(&rig, dp::START) > was.0 && rig.app().session.history().0.len() == steps + 1, "{}", get(&rig, dp::START));
        let end = rig.rect(&format!("{tag}.pad3.wave.end")).center();
        rig.drag(end, end - vec2(width / 4.0, 0.0));
        assert!(get(&rig, dp::END) < was.1 && rig.app().session.history().0.len() == steps + 2, "{}", get(&rig, dp::END));

        // The menu: copy a pad onto another, swap two, clear one, open one in the audio editor.
        let menu = |pad: usize| format!("{tag}.pad{pad}.menu");
        rig.pick(fourth.center(), &menu(3), "copy");
        rig.pick(rig.rect(&key(8)).center(), &menu(8), "paste");
        let pasted = kit(&rig, channel);
        let (eighth, third) = (8 * dp::STRIDE + dp::START, 3 * dp::STRIDE + dp::START);
        assert_eq!((pasted.samples[8].as_str(), pasted.get(eighth)), (pasted.samples[3].as_str(), pasted.get(third)));
        rig.pick(first.center(), &menu(0), "swap.8");
        let swapped = kit(&rig, channel);
        assert_eq!((swapped.samples[0].as_str(), swapped.samples[8].as_str()), (pasted.samples[8].as_str(), pasted.samples[0].as_str()));
        rig.pick(first.center(), &menu(0), "clear");
        assert!(kit(&rig, channel).samples[0].is_empty());
        rig.pick(fourth.center(), &menu(3), "edit");
        let editor = rig.app().session.view.audio_editor.clone();
        assert_eq!((editor.channel, editor.pad), (Some(rig.app().session.project.channels[channel].id), 3));
        assert!(rig.has("audioedit.fit"), "the audio editor is open on the pad's sample");
    }

    #[test]
    fn the_pads_are_one_tab_stop_walked_by_the_arrows_and_struck_by_enter() {
        let (mut rig, channel, tag) = rig();
        assert!(rig.has(&format!("{tag}.pad0.level")) && !rig.has(&format!("{tag}.pad4.level")));
        // A click on a pad takes the keyboard there, lets go of what it struck, and the knobs
        // follow it.
        rig.click(&format!("{tag}.pad4"));
        assert_eq!(rig.focused(), Some(format!("{tag}.pad4")));
        assert!(rig.app().held.is_empty() && rig.has(&format!("{tag}.pad4.level")) && !rig.has(&format!("{tag}.pad0.level")));
        let empty = rig.rect(&format!("{tag}.pad4.sample"));
        let top = rig.rect(&format!("{tag}.pad12"));
        let bottom = rig.rect(&format!("{tag}.pad0"));
        assert!(empty.top() <= top.center().y && empty.bottom() >= bottom.center().y, "{empty:?} beside {top:?} to {bottom:?}");
        // Enter strikes the pad for as long as it is held: a key of the kit's channel goes down
        // and comes up.
        rig.send("ui.key", json!({"key": "Enter", "action": "down"}));
        let held = rig.app().held.clone();
        assert!(held.len() == 1 && (held[0].0, held[0].1.index(&rig.app().session.project)) == (dp::key_of(4), Some(channel)), "{held:?}");
        rig.send("ui.key", json!({"key": "Enter", "action": "up"}));
        assert!(rig.app().held.is_empty());
        // A tap of Space strikes it too, and lets it go.
        rig.key("Space");
        assert!(rig.app().held.is_empty() && rig.has(&format!("{tag}.pad4.level")));
        assert_eq!(rig.app().session.channel, channel);
    }

    #[test]
    fn a_kit_names_its_keys_and_takes_files_dropped_on_it() {
        let (rig, channel, tag) = rig();
        let plugin = kit(&rig, channel);
        // A pad's key is named as its pad is; a key past the pads, or of another instrument, is not.
        assert!((0..dp::PADS).all(|pad| key_pad(&plugin, dp::key_of(pad)) == Some(dp::label(&plugin, pad))));
        assert!(key_pad(&plugin, dp::key_of(0) - 1).is_none() && key_pad(&plugin, dp::key_of(dp::PADS - 1) + 1).is_none());
        assert!(key_pad(&Plugin::new(PluginKind::Sampler), dp::key_of(0)).is_none());
        // A knob of a pad goes by its pad; the kit's own by the kit.
        let params = PluginKind::DrumPads.params();
        let choke = 2 * dp::STRIDE + dp::CHOKE;
        assert!(knob(&tag, choke, &params[choke]).0.starts_with(&format!("{tag}.pad2.")));
        assert_eq!(knob(&tag, dp::VELOCITY, &params[dp::VELOCITY]).0, format!("{tag}.{}", params[dp::VELOCITY].id));
        // An audio file from the browser: on a pad it is that pad's, on the kit's row of the rack the first free pad's.
        let (audio, font) = (DragPayload::File("snare".into(), "audio".into()), DragPayload::File("keys.sf2".into(), "soundfont".into()));
        assert_eq!(audio.on_pad(channel, 5), Some(("pads.load", json!({"channel": channel, "pad": 5, "path": "snare"}))));
        assert!(font.on_pad(channel, 5).is_none() && audio.loads_into(PluginKind::DrumPads) && !font.loads_into(PluginKind::DrumPads));
        let (mut rig, on_rack) = (rig, audio.on_rack(Some(channel), 0).unwrap());
        rig.run(on_rack.0, on_rack.1);
        assert_eq!(kit(&rig, channel).samples, ["kick", "snare", "", "hat"]);
    }
}
