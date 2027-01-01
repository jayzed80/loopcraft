//! The performance window (Tools ▸ Performance mode, `perform.toggle`): the playlist as pads to
//! launch, open while performance mode is on (closing it leaves performance mode). A row per
//! playlist track that holds clips, a column per place the clips start; each pad is a clip in its
//! pattern's or channel's colour, with a ring that goes round as it plays and an outline that
//! blinks while it waits for its line. Above the columns are the scenes, left of the rows each
//! track's stop key, and on top Stop all, the launch quantisation, Queue (launches on a track wait
//! one after another), Record (the performance written into the playlist) and the MIDI channel
//! whose notes launch the pads.
//!
//! A pad launches while it is pressed and is let go as it is released (which stops a gate clip);
//! a right-click picks its launch mode. To the keyboard the pads are one Tab stop: the arrows go
//! from pad to pad and Enter or Space launch. Ids: `perform.<track>.slot<n>` (a pad, by playlist
//! track and column), `perform.<track>.stop`, `perform.scene<n>`, `perform.stopAll`,
//! `perform.quantize`, `perform.queue`, `perform.record`, `perform.midi`.

use std::collections::HashMap;

use craft::audio::ui::launcher::{ClipLauncher, LauncherEvent, LauncherScene, LauncherSlot, LauncherTrack, SlotState};
use craft::theme::{Rgba, Srgba};
use craft::ui::buttons::{Button, SwitchMeaning, ToggleButton};
use craft::ui::contract::{Bind, Entry, LeastWidth, Pad, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Shade, Text};
use craft::ui::layout::RowAlign;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::pickers::Select;
use craft::ui::runtime::derived::derived;
use craft::ui::style::SurfaceKind;
use egui::Ui;
use loopcraft_engine::perform::{Grid, LaunchMode, Quantize};
use serde_json::{Value, json};

use crate::{LoopcraftApp, midi, playlist, widgets};

/// The Performance tool-window body: the bar of controls, then the clip launcher of the playlist's
/// pads, or a message while the playlist has no clips.
pub(crate) fn body(app: &mut LoopcraftApp, ui: &mut Ui) {
    let project = app.session.project.clone();
    let grid = derived(ui.ctx(), egui::Id::unique("perform.grid"), &app.session.revision, || Grid::of(&project));
    let perform = app.session.perform.clone();
    let mut asked: Vec<(&'static str, Value)> = Vec::new();

    // The bar.
    // The field says what it sets: `Launch: 1 bar`.
    let quantize_entries: Vec<Entry<Quantize>> =
        Quantize::ALL.iter().enumerate().map(|(i, q)| Entry::new(*q, format!("Launch: {}", q.label())).key(i.to_string())).collect();
    let channel_entries: Vec<Entry<u8>> = (0..=16u8)
        .map(|channel| {
            let label = if channel == 0 { "MIDI pads: off".to_string() } else { format!("MIDI pads: ch {channel}") };
            Entry::new(channel, label).key(channel.to_string())
        })
        .collect();
    let recording = perform.take.is_some();
    let mut on = recording;
    let mut quantize = perform.quantize;
    let mut channel = perform.midi.map_or(0u8, |c| c + 1);
    Row::new().show(ui, |ui, _| {
        if Button::new("Stop all")
            .least_width(LeastWidth::DialogButton)
            .automation_key("perform.stopAll")
            .tooltip("Stop all: every track stops at the next line of the quantisation")
            .show(ui)
            .clicked()
        {
            asked.push(("perform.stop", json!({})));
        }
        let picked = Select::new("Launch quantisation", Bind::bound(&mut quantize), &quantize_entries)
            .automation_key("perform.quantize")
            .tooltip("Launch quantisation: the line a launch, a stop or a scene waits for")
            .show(ui);
        if let Some(value) = picked.value().copied() {
            asked.push(("perform.quantize", json!({"value": value})));
        }
        let queue = ToggleButton::new("Queue", Bind::given(perform.queue))
            .automation_key("perform.queue")
            .tooltip("Queue launches: a clip launched on a track that waits for clips starts after them, at the next line, instead of in their place")
            .show(ui);
        if let Some(on) = queue.value() {
            asked.push(("perform.queue", json!({"on": on})));
        }
        let face = if on { "Recording" } else { "Record" };
        // Keep the MIDI selector in place when Record changes to Recording.
        Stack::new().sizing(Sizing::RoleWidth(LeastWidth::DialogButton)).show(ui, |ui, _| {
            ToggleButton::new("Record", Bind::bound(&mut on))
                .painted(face)
                .sizing(Sizing::FillWidth)
                .meaning(SwitchMeaning::Record)
                .automation_key("perform.record")
                .tooltip("Record the performance: what is launched is written into the playlist where it plays, one undo step when recording stops")
                .show(ui);
        });
        let picked = Select::new("MIDI pads", Bind::bound(&mut channel), &channel_entries)
            .automation_key("perform.midi")
            .tooltip("The MIDI channel whose notes launch the pads: from C3 (note 36) on, eight to a track")
            .show(ui);
        if let Some(value) = picked.value().copied() {
            asked.push(("perform.midi", json!({"channel": value})));
        }
    });
    if on != recording {
        asked.push(("perform.record", json!({"on": on})));
    }

    if grid.tracks.is_empty() {
        // Centred in a well, where the pads would be.
        Stack::new().fill_width().surface(SurfaceKind::Sunken).pad(Pad::Roomy).show(ui, |ui, _| {
            Row::new().fill_width().align(RowAlign::Center).show(ui, |ui, _| {
                Text::new("The playlist has no clips to launch yet").shade(Shade::Muted).show(ui);
            });
        });
    } else {
        let bars = project.bars();
        let scenes: Vec<LauncherScene> = grid
            .columns
            .iter()
            .map(|&start| {
                let bar = bars.locate(start).0 + 1;
                LauncherScene {
                    name: format!("Bar {bar}").into(),
                    hint: format!("Scene {bar}: launch the clips that start at bar {bar}, on every track, together").into(),
                }
            })
            .collect();
        let mut places: HashMap<usize, (usize, usize)> = HashMap::new();
        let rows: Vec<Vec<Option<LauncherSlot<usize>>>> = grid
            .tracks
            .iter()
            .enumerate()
            .map(|(row, &track)| {
                let lane = app.heard.lanes.get(track).copied().unwrap_or_default();
                let muted = !project.track_audible(track);
                (0..grid.columns.len())
                    .map(|column| {
                        let clip = grid.cell(row, column)?;
                        let c = project.clips.get(clip)?;
                        places.insert(clip, (track, column));
                        let (name, rgb) = playlist::clip_name(&project, &c.source);
                        let mode = perform.mode(clip);
                        let playing = lane.playing.filter(|play| play.clip == clip);
                        let waiting = lane.waits().find(|queued| queued.clip == Some(clip) || queued.clip.is_none() && playing.is_some());
                        let along = |origin: f64| {
                            let along = (app.heard.tick - origin) / f64::from(c.len.max(1));
                            (if mode.loops() { along.rem_euclid(1.0) } else { along }) as f32
                        };
                        let (state, word) = match (playing, waiting) {
                            (Some(play), Some(q)) if q.clip.is_none() => {
                                (SlotState::Stopping { along: along(play.origin) }, "playing, stopping at the next line")
                            }
                            (Some(play), Some(_)) => (SlotState::Playing { along: along(play.origin) }, "playing, queued to return"),
                            (Some(play), None) => (SlotState::Playing { along: along(play.origin) }, "playing"),
                            (None, Some(_)) => (SlotState::Queued, "queued"),
                            (None, None) => (SlotState::Stopped, "stopped"),
                        };
                        Some(LauncherSlot {
                            key: clip,
                            hint: format!(
                                "{name}: press to launch it at the next line, let go to stop it if it is a gate clip; right-click for its launch mode"
                            )
                            .into(),
                            name: name.into(),
                            mode: mode.label().into(),
                            color: Srgba::from(Rgba::rgb(rgb[0], rgb[1], rgb[2])),
                            muted,
                            state,
                            state_word: word.into(),
                        })
                    })
                    .collect()
            })
            .collect();
        let tracks: Vec<LauncherTrack<usize>> = grid
            .tracks
            .iter()
            .zip(&rows)
            .map(|(&track, slots)| {
                let named = project.tracks.get(track).map(|t| t.name.clone()).filter(|name| !name.is_empty());
                let name = named.unwrap_or_else(|| format!("Track {}", track + 1));
                LauncherTrack {
                    id: track,
                    playing: app.heard.lanes.get(track).is_some_and(|lane| lane.playing.is_some()),
                    stop_hint: format!("Stop {name} at the next line").into(),
                    name: name.into(),
                    slots,
                }
            })
            .collect();

        let out = ClipLauncher::new("Performance", &scenes, &tracks).automation_key("perform").show(ui);
        for event in &out.events {
            match event {
                LauncherEvent::Press(clip) => asked.push(("perform.launch", json!({"clip": clip}))),
                LauncherEvent::Release(clip) if perform.mode(*clip) == LaunchMode::Gate => {
                    asked.push(("perform.launch", json!({"clip": clip, "release": true})))
                }
                LauncherEvent::Scene(column) => asked.push(("perform.scene", json!({"slot": column}))),
                LauncherEvent::StopTrack(track) => asked.push(("perform.stop", json!({"track": track}))),
                _ => {}
            }
        }
        if let Some(request) = &out.menu {
            let clip = request.key;
            let current = perform.mode(clip);
            let menu = places.get(&clip).map(|(track, column)| format!("perform.{track}.slot{column}.menu"));
            Menu::context("Launch mode", &out.response).show(ui, |ui, _| {
                for choice in LaunchMode::ALL {
                    let mut row = MenuItem::new(choice.label()).radio_mark(choice == current);
                    if let Some(menu) = &menu {
                        row = row.automation_key(format!("{menu}.{}", widgets::menu_id(choice.label())));
                    }
                    if row.show(ui).ran {
                        asked.push(("perform.mode", json!({"clip": clip, "mode": choice})));
                    }
                }
            });
        }
    }

    for (command, params) in asked {
        app.exec(command, params);
    }
}

/// A note from a MIDI input on the pads' channel launches the pad it lands on ([`Grid::pad`]) and
/// lets go of it. Whether the note was the pads': a keyboard plays the others.
pub(crate) fn midi(app: &mut LoopcraftApp, note: midi::MidiNote) -> bool {
    let perform = &app.session.perform;
    if !perform.on || perform.midi != Some(note.channel) {
        return false;
    }
    if let Some((track, slot)) = Grid::of(&app.session.project).pad(note.key) {
        app.exec("perform.launch", json!({"track": track, "slot": slot, "release": note.vel == 0}));
    }
    true
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;
    use loopcraft_project::PPQ;

    use super::*;
    use crate::rig::Rig;

    const BAR: u32 = 4 * PPQ;

    /// The app performing a song of two patterns: A and B on track 0, A on track 2.
    fn rig() -> Rig {
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.execute("pattern.add", &json!({})).unwrap();
        for pattern in 0..2 {
            session.execute("channel.step", &json!({"channel": 0, "pattern": pattern, "step": 0, "on": true})).unwrap();
        }
        for (track, start, pattern) in [(0, 0, 0), (0, BAR, 1), (2, 0, 0)] {
            session.execute("playlist.addClip", &json!({"track": track, "start": start, "len": BAR, "pattern": pattern})).unwrap();
        }
        session.execute("tools.performanceMode", &json!({})).unwrap();
        Rig::with(session, 1.0 / 60.0)
    }

    /// The clip each lane waits for and plays.
    fn lane(rig: &Rig, track: usize) -> (Option<usize>, Option<usize>) {
        rig.app().session.with_renderer(|r| r.lanes().get(track).map_or((None, None), |l| (l.queued.and_then(|q| q.clip), l.playing.map(|p| p.clip))))
    }

    /// What the pad `id` tells assistive technology of its state.
    fn told(rig: &mut Rig, id: &str) -> String {
        rig.value(id).unwrap_or_default()
    }

    #[test]
    fn pads_scenes_and_stops_launch_from_the_window() {
        let mut rig = rig();
        // The pads by track and column, the scenes, a stop key per track.
        for id in
            ["perform.0.slot0", "perform.0.slot1", "perform.2.slot0", "perform.scene0", "perform.scene1", "perform.0.stop", "perform.2.stop", "perform.stopAll"]
        {
            assert!(rig.has(id), "{id}");
        }
        assert!(!rig.has("perform.2.slot1") && !rig.has("perform.1.slot0"), "an empty place is no pad, a track without clips no row");
        assert_eq!(told(&mut rig, "perform.0.slot1"), "stopped");
        // A pad pressed launches its clip and starts the transport.
        rig.click("perform.0.slot1");
        assert!(rig.app().session.with_renderer(|r| r.playing));
        assert!(matches!(lane(&rig, 0), (Some(1), _) | (_, Some(1))));
        assert!(["queued", "playing"].contains(&told(&mut rig, "perform.0.slot1").as_str()));
        // A scene launches column 0 on both tracks together.
        rig.click("perform.scene0");
        assert_eq!((lane(&rig, 0).0, lane(&rig, 2).0), (Some(0), Some(2)));
        // The quantisation, a launch mode, stop all and recording, from the window.
        rig.click("perform.quantize");
        rig.click("perform.quantize.4");
        assert_eq!(rig.app().session.perform.quantize, Quantize::Bars4);
        rig.click("perform.queue");
        assert!(rig.app().session.perform.queue);
        let pad = rig.rect("perform.2.slot0").center();
        rig.pick(pad, "perform.2.slot0.menu", "gate");
        assert_eq!(rig.app().session.perform.mode(2), LaunchMode::Gate);
        rig.click("perform.2.stop");
        assert_eq!(lane(&rig, 2), (None, None), "a stop calls off the launch the track waited for");
        let channel = rig.rect("perform.midi");
        rig.click("perform.record");
        assert!(rig.app().session.perform.take.is_some());
        assert_eq!(rig.rect("perform.midi"), channel, "recording keeps the MIDI selector in place");
        rig.click("perform.record");
        assert!(rig.app().session.perform.take.is_none());
        rig.click("perform.stopAll");
        // Closing the window (Escape, while it is in front) leaves performance mode.
        rig.key("Escape");
        assert!(!rig.app().session.perform.on && !rig.has("perform.0.slot0"));
    }

    #[test]
    fn playing_pad_reports_a_queued_return_and_an_explicit_stop() {
        let mut rig = rig();
        rig.click("perform.queue");
        rig.click("perform.0.slot0");
        rig.app().session.with_renderer(|r| r.render(&mut [0.0; 512]));
        rig.click("perform.0.slot1");
        rig.click("perform.0.slot0");
        assert_eq!(told(&mut rig, "perform.0.slot0"), "playing, queued to return");
        rig.click("perform.0.stop");
        assert_eq!(told(&mut rig, "perform.0.slot0"), "playing, stopping at the next line");
    }

    #[test]
    fn releasing_a_loop_pad_keeps_the_queue_full_hint() {
        let mut rig = rig();
        rig.click("perform.queue");
        for _ in 0..loopcraft_audio::perform::MAX_QUEUED {
            rig.run("perform.launch", json!({"clip": 0}));
        }
        rig.click("perform.0.slot1");
        assert!(rig.rendered_hint().contains("already waits for"), "{}", rig.rendered_hint());
    }

    #[test]
    fn a_midi_note_on_the_pads_channel_launches_a_pad() {
        let mut rig = rig();
        rig.run("perform.midi", json!({"channel": 10}));
        let app = rig.h.state_mut();
        let note = |channel, key, vel| midi::MidiNote { channel, key, vel };
        assert!(midi(app, note(9, 44, 100)), "the second row of eight is the second track that has clips");
        assert!(app.session.with_renderer(|r| r.lanes()[2].queued.is_some_and(|q| q.clip == Some(2))));
        assert!(!midi(app, note(0, 44, 100)), "another channel plays as a keyboard does");
        assert!(midi(app, note(9, 100, 100)), "a note of the pads' channel that lands on no pad is still theirs");
    }
}
