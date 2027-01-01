//! The playlist's tempo and signature lane, under the ruler: the tempo along the song as a line
//! (the project's, and under a tempo automation clip that clip's curve) with the tempo and the
//! signature at the playhead beside it, and every change of time signature as a flag. Drag a flag
//! to move the change by bars, double-click it to type another signature, right-click it to
//! delete it; right-click the lane to add a signature or a tempo change there, to put the time
//! selection in a signature, or to open the tempo curve in the automation editor. Everything it
//! does is a command (`marker.signature`, `playlist.timeSignature`, `marker.set`, `marker.remove`,
//! `playlist.tempoChange`, `playlist.editTempo`).

use craft::behavior::EditEvent;
use craft::timeline::ui::{ClipLane, MarkerEdit, MarkerGestures, MarkerRow, MarkerStrip, time_axis};
use craft::timeline::{ClipId, LineInk, MarkerId, TrackId, ValueLineInfo};
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Divider, Text};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Env;
use craft::ui::style::TypeRole;
use egui::Ui;
use loopcraft_engine::tempolane::tempo_at;
use loopcraft_project::{Bars, MarkerKind, Project, Tick};
use serde_json::json;

use crate::{LoopcraftApp, grid, markerlane};

/// Points of the view's zoom between two readings of the tempo along the lane.
const STEP_PX: f32 = 3.0;
/// The flag of the signature the song starts in, which is no marker of the project: the strip
/// shows it at the start among the changes, keyed `playlist.tempo.signature.marker.<OWN>` as every
/// flag is. A marker's id is its place in the project's list, which never reaches `u64::MAX`.
const OWN: MarkerId = MarkerId(u64::MAX);
/// The flags' keys: `playlist.tempo.signature.marker.<i>`, `i` the change's place among the markers.
const FLAGS: &str = "playlist.tempo.signature";
const LANE_HINT: &str = "Tempo and time signature: right-click to add a signature or a tempo change here, or to edit the tempo curve";
const FLAG_HINT: &str = "Time signature: drag a change to move it by bars, double-click to type another, right-click for more";

/// No clip of the lane has a line of its own: the lane shows the tempo as its track's line.
fn no_clip_line<'a>(_: ClipId) -> Option<ValueLineInfo<'a>> {
    None
}

/// The lane's read-out, in the header column beside it: the tempo and the signature where the
/// playhead is (the song's, in song mode).
pub(crate) fn readout(app: &LoopcraftApp, ui: &mut Ui, project: &Project) {
    let playhead = if app.session.song_mode { app.transport.tick } else { 0.0 };
    let bars = project.bars();
    let there = bars.at(playhead.max(0.0) as Tick);
    Text::new(format!("{:.1} BPM  {}/{}", tempo_at(project, playhead), there.beats, there.unit)).role(TypeRole::Caption).show(ui);
}

/// The tempo and signature lane the playlist places in its track stack: reads the time axis from
/// the `TimelineView` env.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project) {
    let bars = project.bars();

    // The tempo over the times the view shows, between the lowest and the highest of it, read every few points of
    // the view's zoom.
    let readings: Vec<(craft::time::Tick, f64)> = time_axis(&Env::of(ui).view())
        .map(|axis| {
            let (from, span) = (axis.visible.start.seconds(), axis.visible.duration.seconds().max(0.0));
            let steps = (span * axis.view.points_per_second / f64::from(STEP_PX)).ceil().clamp(1.0, f64::from(u32::MAX)) as u32;
            (0..=steps)
                .map(|n| craft::time::Tick::from_seconds_f64(from + span * f64::from(n) / f64::from(steps)))
                .map(|at| (at, tempo_at(project, f64::from(grid::app_tick(at).max(0.0)))))
                .collect()
        })
        .unwrap_or_default();
    let (low, high) = readings.iter().fold((f64::MAX, f64::MIN), |(low, high), (_, bpm)| (low.min(*bpm), high.max(*bpm)));
    let position = |bpm: f64| if high - low < 1e-6 { 0.5 } else { ((bpm - low) / (high - low)) as f32 };
    let trace: Vec<(craft::time::Tick, f32)> = readings.iter().map(|(at, bpm)| (*at, position(*bpm))).collect();
    let line = ValueLineInfo::new(&trace, &[], "playlist.tempo.line").name("Tempo").trace(&trace).ink(LineInk::Accent);
    // The lane's one track names the gap a right-click opens its menu on, and hosts the tempo as the track's line.
    let lane = ClipLane::new(&[]).track(TrackId(0)).tool(None).lines(&no_clip_line, Some(line)).automation_key("playlist.tempo").tooltip(LANE_HINT).show(ui);
    // The signature flags stand over the lane, in its row: only their tags take presses, so the
    // lane between them keeps its menu.
    flags(app, ui, project, &bars, lane.response.rect);

    // The lane's menu, at the time it was opened at: the lane holds it while the menu is open.
    let Some((_, Some(at))) = &lane.context_held else { return };
    let at = grid::app_tick(*at).max(0.0) as Tick;
    Menu::context("Tempo", &lane.response).show(ui, |ui, _| {
        if MenuItem::new("Add signature change here…").automation_key("playlist.tempo.menu.signature").show(ui).ran {
            let s = bars.at(at);
            app.ask("Time signature", &format!("{}/{}", s.beats, s.unit), "marker.signature", json!({"tick": at}));
        }
        // The song after the time selection keeps its signature.
        let time = app.session.view.arrange.time;
        if MenuItem::new("Set signature of selection…").enabled(time.is_some()).automation_key("playlist.tempo.menu.selection").show(ui).ran
            && let Some((start, end)) = time
        {
            let s = bars.at(start);
            app.ask("Time signature", &format!("{}/{}", s.beats, s.unit), "playlist.timeSignature", json!({"start": start, "end": end}));
        }
        if MenuItem::new("Add tempo change here").automation_key("playlist.tempo.menu.tempo").show(ui).ran {
            // On the beat it was opened in.
            let s = bars.at(at);
            app.exec("playlist.tempoChange", json!({"tick": at - s.offset(at) % s.beat.max(1)}));
        }
        Divider::horizontal().show(ui);
        if MenuItem::new("Edit tempo curve…").automation_key("playlist.tempo.menu.edit").show(ui).ran {
            app.exec("playlist.editTempo", json!({}));
        }
    });
}

/// The arrangement's opening flag replaces the project flag at tick zero. Later changes move by bars.
fn flags(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, bars: &Bars, lane: egui::Rect) {
    // The lane's flags are in the accent, as the line of the tempo they stand on.
    let accent = markerlane::accent(ui);
    let flag = |id: MarkerId, tick: Tick, name: String| craft::timeline::Marker {
        id,
        start: grid::tick(tick as f32),
        name,
        color: markerlane::color(MarkerKind::Signature),
        custom: Some(accent),
        ..craft::timeline::Marker::default()
    };
    let opening = markerlane::opening_signature(project);
    let own = opening.is_none().then(|| flag(OWN, 0, format!("{}/{}", bars.base.beats, bars.base.unit)));
    let changes = project.markers.iter().enumerate().filter(|(_, m)| m.kind == MarkerKind::Signature);
    let shown: Vec<craft::timeline::Marker> = own.into_iter().chain(changes.map(|(i, m)| flag(MarkerId(i as u64), m.tick, m.name.clone()))).collect();
    // A change moves in bars of the preceding meter. Give moved_to the raw position,
    // since snapping to the current song grid first can put it a bar away.
    let out = MarkerStrip::new("Time signatures", &shown)
        .gestures(MarkerGestures::Point)
        .row(MarkerRow::OverLane)
        .marker_keys(FLAGS)
        .fixed(&[opening.unwrap_or(OWN)])
        .tooltip(FLAG_HINT)
        .show_at(ui, lane);
    let name_of = |id: MarkerId| shown.iter().find(|m| m.id == id).map(|m| m.name.clone());
    for edit in &out.edits {
        match edit {
            MarkerEdit::Open(id) => {
                if let Some(name) = name_of(*id) {
                    change(app, *id, &name);
                }
            }
            // Only the project flag has no backing marker to remove.
            MarkerEdit::Delete(id) if *id != OWN => {
                app.exec("marker.remove", json!({"marker": id.0}));
                return;
            }
            _ => {}
        }
    }
    // One undo step a drag, applied on its release; a press that never moved commits no span.
    if let Some(EditEvent::Commit { after, .. }) = &out.span
        && let Ok(i) = usize::try_from(after.id.0)
        && let Some(to) = moved_to(project, bars, i, grid::app_tick(after.start).max(0.0) as Tick)
    {
        app.exec("marker.set", json!({"marker": i, "tick": to}));
    }
    // The strip holds the flag a right-click named for as long as the menu it opened stays open.
    let Some(id) = out.context_held else { return };
    let Some(name) = name_of(id) else { return };
    Menu::context("Time signature", &out.response).show(ui, |ui, _| {
        if MenuItem::new("Change…").automation_key(format!("{FLAGS}.menu.edit")).show(ui).ran {
            change(app, id, &name);
        }
        if id != OWN && MenuItem::new("Delete").automation_key(format!("{FLAGS}.menu.delete")).show(ui).ran {
            app.exec("marker.remove", json!({"marker": id.0}));
        }
    });
}

/// Asks for another signature for flag `id`: the project's own, or the change it is.
fn change(app: &mut LoopcraftApp, id: MarkerId, name: &str) {
    if id == OWN {
        app.ask("Time signature", name, "pattern.timeSignature", json!({}));
    } else {
        app.ask("Time signature", name, "marker.set", json!({"marker": id.0}));
    }
}

/// Where the signature change `i`, dropped at `tick`, moves: to the bar line of the signature
/// before it nearest `tick`, after that one's own first bar and before the next change, so that a
/// drag passes no other change (and replaces none). `None` when it stays where it is.
fn moved_to(project: &Project, bars: &Bars, i: usize, tick: Tick) -> Option<Tick> {
    let marker = project.markers.get(i).filter(|m| m.kind == MarkerKind::Signature)?;
    let before = bars.at(marker.tick.saturating_sub(1));
    let next = project.markers.iter().skip(i + 1).find(|m| m.kind == MarkerKind::Signature).map_or(Tick::MAX, |m| m.tick);
    let (first, last) = (before.tick.saturating_add(before.len), before.floor(next.saturating_sub(1)));
    let to = before.floor(tick.saturating_add(before.len / 2)).clamp(first, last.max(first));
    (to != marker.tick && to < next).then_some(to)
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;
    use loopcraft_project::MarkerKind;
    use serde_json::json;

    use crate::rig::Rig;
    use crate::tests_journeys::listen;
    use crate::tests_journeys2::{click, position};

    #[test]
    fn the_lane_shows_adds_moves_and_changes_signatures_and_adds_tempo_changes() {
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.view.browser = false;
        session.execute("playlist.addClip", &json!({"start": 0, "len": 3072})).unwrap();
        session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        let mut rig = Rig::with(session, 0.25);
        let signatures = |rig: &Rig| {
            let markers = &rig.app().session.project.markers;
            markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| (m.tick, m.name.clone())).collect::<Vec<_>>()
        };
        // The key in the tool strip switches the lane on: it lies between the ruler and the first track.
        assert!(!rig.has("playlist.tempo"));
        rig.click("playlist.tempoLane");
        let (lane, ruler, ppt) = (rig.rect("playlist.tempo"), rig.rect("playlist.ruler"), rig.app().playlist.px_per_tick());
        assert!(rig.app().session.view.arrange.tempo_lane);
        assert!(lane.top() >= ruler.bottom() - 0.5 && lane.bottom() <= rig.rect("playlist.track0.name").top() + 0.5, "{lane:?} {ruler:?}");
        // A right-click in the fourth bar asks for a signature, which goes to the nearest bar line.
        let at = egui::pos2(lane.left() + 1200.0 * ppt, lane.center().y);
        rig.pick(at, "playlist.tempo.menu", "signature");
        let base = rig.app().session.project.bars().base;
        assert_eq!(rig.value("prompt.text"), Some(format!("{}/{}", base.beats, base.unit)), "the signature prompt opens on the one in force there");
        rig.text("3/4");
        rig.key("Enter");
        assert_eq!(signatures(&rig), [(1152, "3/4".to_string())]);
        // Its flag is dragged by bars: two bars of 4/4 on. It is one step to undo.
        assert!(!rig.has("playlist.marker.0"), "the lane shows it, not the marker lane");
        let flag = rig.rect("playlist.tempo.signature.marker.0").center();
        rig.drag(flag, flag + egui::vec2(2.0 * 384.0 * ppt, 0.0));
        assert_eq!(signatures(&rig), [(1920, "3/4".to_string())]);
        rig.run("edit.undo", json!({}));
        assert_eq!(signatures(&rig), [(1152, "3/4".to_string())]);
        // A drag back past the song's start stops after the first bar of the signature before it.
        let flag = rig.rect("playlist.tempo.signature.marker.0").center();
        rig.drag(flag, flag - egui::vec2(1152.0 * ppt, 0.0));
        assert_eq!(signatures(&rig), [(384, "3/4".to_string())]);
        rig.run("edit.undo", json!({}));
        // A double-click types another signature; the flag at the start is the project's own.
        // (The pointer's double click: a node's one is two key activations, each of which asks.)
        let flag = rig.rect("playlist.tempo.signature.marker.0").center();
        rig.click_at(flag, json!({"double": true}));
        rig.text("7/8");
        rig.key("Enter");
        let own = rig.rect(&format!("playlist.tempo.signature.marker.{}", super::OWN.0)).center();
        rig.click_at(own, json!({"double": true}));
        rig.text("2/4");
        rig.key("Enter");
        let project = rig.app().session.project.clone();
        assert_eq!(((project.beats_per_bar, project.beat_unit), signatures(&rig)), ((2, 4), vec![(1152, "7/8".to_string())]));
        // A tempo change lands on the beat that was clicked, on a tempo clip made for it over the song's bars; the editor opens on that clip.
        let at = egui::pos2(lane.left() + 1400.0 * ppt, lane.center().y);
        rig.pick(at, "playlist.tempo.menu", "tempo");
        let project = rig.app().session.project.clone();
        assert_eq!((project.automation.len(), project.automation[0].points.iter().map(|p| p.tick).collect::<Vec<_>>()), (1, vec![0, 1392, 3168]));
        rig.pick(at, "playlist.tempo.menu", "edit");
        assert_eq!(rig.app().session.view.automation.clip, Some(0));
        rig.run("automation.edit", json!({"open": false}));
        // The flag's own menu deletes the change; switched off, the lane is gone and a change is a marker of the ruler.
        let flag = rig.rect("playlist.tempo.signature.marker.0").center();
        rig.pick(flag, "playlist.tempo.signature.menu", "delete");
        assert_eq!(signatures(&rig), []);
        rig.run("marker.signature", json!({"bar": 3, "name": "5/4"}));
        rig.click("playlist.tempoLane");
        assert!(!rig.has("playlist.tempo") && rig.has("playlist.marker.0"));
    }

    #[test]
    fn the_arrangement_opening_flag_replaces_the_project_flag_and_only_edits_its_own_signature() {
        let mut rig = Rig::with(Session::default(), 0.25);
        rig.run("playlist.tempoLane", json!({"open": true}));
        rig.run("playlist.timeSignature", json!({"start": 0, "end": 1152, "name": "3/4"}));
        let own = format!("playlist.tempo.signature.marker.{}", super::OWN.0);
        assert!(!rig.has(&own));
        let flag = rig.rect("playlist.tempo.signature.marker.0").center();
        rig.drag(flag, flag + egui::vec2(288.0 * rig.app().playlist.px_per_tick(), 0.0));
        assert_eq!(rig.app().session.project.markers[0].tick, 0);
        assert!(rig.app().status.is_empty(), "{}", rig.app().status);
        rig.click_at(flag, json!({"double": true}));
        assert_eq!(rig.value("prompt.text").as_deref(), Some("3/4"));
        rig.text("2/4");
        rig.key("Enter");
        let bars = rig.app().session.project.bars();
        assert_eq!((bars.at(0).beats, bars.base.beats), (2, 4));
        rig.pick(rig.rect("playlist.tempo.signature.marker.0").center(), "playlist.tempo.signature.menu", "delete");
        assert!(rig.has(&own), "removing the opening marker restores the project flag");
    }

    #[test]
    fn shift_alt_t_asks_for_a_signature_change_at_the_playhead() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.view.browser = false;
        session.view.arrange.tempo_lane = true;
        session.execute("playlist.addClip", &json!({"start": 0, "len": 3072})).unwrap();
        session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        let mut rig = Rig::with(session, 0.25);
        // The signature the open prompt shows (what it runs shows in the marker it adds).
        let prompt = |rig: &Rig| rig.value("prompt.text");
        let signatures = |rig: &Rig| {
            let markers = &rig.app().session.project.markers;
            markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| (m.tick, m.name.clone())).collect::<Vec<_>>()
        };
        let shift_alt_t = |rig: &mut Rig| drop(rig.send("ui.key", json!({"key": "T", "shift": true, "alt": true})));
        // At bar 3 the key asks, showing the signature in force there; Escape changes nothing.
        rig.run("transport.seek", json!({"tick": 768}));
        shift_alt_t(&mut rig);
        assert!(rig.h.query_all_by_label("Time signature").next().is_some());
        assert_eq!(prompt(&rig), Some("4/4".to_string()));
        rig.key("Escape");
        assert!(prompt(&rig).is_none() && signatures(&rig).is_empty() && rig.app().session.project.markers.is_empty());
        // Typed, the change goes to the playhead, its flag shows, and one undo takes it back.
        shift_alt_t(&mut rig);
        rig.text("7/8");
        rig.key("Enter");
        assert_eq!(signatures(&rig), [(768, "7/8".to_string())]);
        assert!(rig.has("playlist.tempo.signature.marker.0"));
        rig.run("edit.undo", json!({}));
        assert_eq!(signatures(&rig), []);
        // The command list keeps marker editing separate from running the signature action.
        rig.run("options.keyboard", json!({}));
        rig.click("settings.keyboard.search");
        rig.text("Change time marker");
        rig.click("settings.keyboard.row.marker.set");
        assert!(rig.has("settings.keyboard.cell.marker.set"));
        assert!(rig.keys("settings.keyboard.run.").is_empty());
        rig.click("settings.keyboard.search");
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        rig.text("Add time signature change");
        rig.click("settings.keyboard.row.marker.signature");
        rig.h.get_by_role_and_label(Role::Button, "Add time signature change").click_accesskit();
        rig.frames(3);
        assert_eq!(prompt(&rig), Some("4/4".to_string()));
        assert!(rig.app().status.is_empty(), "{}", rig.app().status);
        rig.key("Escape");
        rig.h.get_by_role_and_label(Role::Button, "Add time signature change").focus();
        rig.frames(2);
        rig.key("Enter");
        assert_eq!(prompt(&rig), Some("4/4".to_string()));
        rig.text("7/8");
        rig.key("Enter");
        assert_eq!(signatures(&rig), [(768, "7/8".to_string())]);
        rig.run("edit.undo", json!({}));
        rig.click("settings.close");
        // At bar 1 it is the project's own signature, and no marker.
        rig.run("transport.seek", json!({"tick": 0}));
        shift_alt_t(&mut rig);
        rig.text("3/4");
        rig.key("Enter");
        let project = &rig.app().session.project;
        assert_eq!(((project.beats_per_bar, project.beat_unit), project.markers.len()), ((3, 4), 0));
    }

    #[test]
    fn the_lane_puts_the_time_selection_in_a_signature() {
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.view.browser = false;
        session.view.arrange.tempo_lane = true;
        session.execute("playlist.addClip", &json!({"start": 0, "len": 3072})).unwrap();
        session.execute("marker.signature", &json!({"tick": 768, "numerator": 3})).unwrap();
        session.execute("transport.mode", &json!({"mode": "song"})).unwrap();
        let mut rig = Rig::with(session, 0.25);
        let at = rig.rect("playlist.tempo").center();
        rig.run("playlist.selectTime", json!({"start": 1056, "end": 2208}));
        rig.pick(at, "playlist.tempo.menu", "selection");
        assert_eq!(rig.value("prompt.text").as_deref(), Some("3/4"));
        rig.text("4/4");
        rig.key("Enter");
        let markers = &rig.app().session.project.markers;
        let signatures: Vec<_> = markers.iter().map(|m| (m.tick, m.name.as_str())).collect();
        assert_eq!(signatures, [(768, "3/4"), (1056, "4/4"), (2208, "3/4")]);

        // The ruler counts three bars of 4/4 from 1056, then bars of 3/4 again from 2208.
        let (lane, ruler, ppt) = (rig.rect("playlist.tempo"), rig.rect("playlist.ruler").center().y, rig.app().playlist.px_per_tick());
        let on = |tick: u32| egui::pos2(lane.left() + tick as f32 * ppt + 1.0, ruler);
        assert!(on(2496).x < lane.right(), "the ruler shows tick 2496: {ppt} points a tick in {lane:?}");
        for (tick, reads) in [(1056, "4:01:00"), (1440, "5:01:00"), (1824, "6:01:00"), (2208, "7:01:00"), (2496, "8:01:00")] {
            rig.click_at(on(tick), json!({}));
            assert_eq!((rig.app().transport.tick, position(&rig).as_str()), (f64::from(tick), reads));
        }
        rig.click_at(on(2400), json!({}));
        assert!(position(&rig).starts_with("7:") && position(&rig) != "7:01:00", "2400 is a beat of bar 7: {}", position(&rig));

        // The metronome is high on those bar lines and low on the beat at 2400.
        rig.click_at(on(0), json!({}));
        rig.run("options.set", json!({"metronome": true}));
        rig.click("transport.play");
        let song = rig.app().session.project.clone();
        let secs = |tick: u32| loopcraft_audio::song_secs(&song, f64::from(tick));
        let heard = listen(&mut rig, secs(2600));
        rig.click("transport.stop");
        for bar in [768, 1056, 1440, 1824, 2208, 2496] {
            assert!(click(&heard, secs(bar)).is_some_and(|hz| hz > 1400.0), "a high click on the bar line at {bar}: {:?}", click(&heard, secs(bar)));
        }
        for beat in [1344, 2400] {
            assert!(click(&heard, secs(beat)).is_some_and(|hz| (600.0..1100.0).contains(&hz)), "a low click at {beat}: {:?}", click(&heard, secs(beat)));
        }
    }
}
