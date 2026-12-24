//! Track header data for the playlist's track stack (the tracks and the header rows of their
//! groups), and the commands its events run.

use craft::behavior::EditEvents;
use craft::time::TimeRange;
use craft::timeline::ui::stack::{LOCK, MUTE, TrackEvent};
use craft::timeline::ui::{GroupAction, TrackGroup};
use craft::timeline::{ActionId, ActionKind, TrackAction, TrackId, TrackInfo, TrackKind};
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuItem};
use egui::Ui;
use loopcraft_project::{Project, TRACK_HEIGHTS};
use serde_json::{Value, json};

use super::strip::title;
use super::{GroupMenu, TrackMenu};
use crate::{LoopcraftApp, gesture, grid, widgets};

/// The first stack key of the groups' header rows: group `id`'s header row is `GROUP_KEYS + id`, a
/// key no track (keyed by its index) uses.
const GROUP_KEYS: u64 = 1 << 32;

/// The stack key of group `id`'s header row.
fn header_key(id: u32) -> TrackId {
    TrackId(GROUP_KEYS + u64::from(id))
}

/// The group whose header row is stack row `key`, when `key` is one of `groups`' header rows.
pub(super) fn group_at(groups: &[TrackGroup<'_>], key: TrackId) -> Option<u32> {
    TrackGroup::find(groups, key).and_then(|group| u32::try_from(group.key().0.saturating_sub(GROUP_KEYS)).ok())
}

/// What a header shows of a track.
struct Row {
    color: [u8; 3],
    muted: bool,
    locked: bool,
    height: f32,
}

/// What the header row of a group of tracks shows: its fold arrow, name and mute light in the
/// header column, and over the lanes, while it is folded, where its tracks' clips lie.
struct GroupRow {
    id: u32,
    name: String,
    color: [u8; 3],
    folded: bool,
    muted: bool,
    tracks: Vec<TrackId>,
    overview: Vec<TimeRange>,
}

/// Owns the track names and actions that each `craft::timeline::TrackInfo` borrows, and the
/// groups' header rows.
pub(super) struct TrackRows {
    names: Vec<String>,
    actions: Vec<[TrackAction<'static>; 2]>,
    rows: Vec<Row>,
    groups: Vec<GroupRow>,
}

impl TrackRows {
    /// One `TrackInfo` per track, in the project's track order: the order the stack's cell cursor walks.
    pub(super) fn infos(&self) -> Vec<TrackInfo<'_>> {
        self.rows
            .iter()
            .zip(&self.names)
            .zip(&self.actions)
            .enumerate()
            .map(|(i, ((row, name), actions))| TrackInfo {
                id: TrackId(i as u64),
                kind: TrackKind::Other,
                name,
                height: Some(row.height),
                depth: 0,
                label: None,
                // The padlock shows only while the track is locked, and a click on it unlocks.
                locked: row.locked.then_some(true),
                targeted: None,
                sync_lock: None,
                enabled: None,
                muted: Some(row.muted),
                // Solo is in the track menu, so the header has no Solo column.
                solo: None,
                source_patch: None,
                actions,
                detail: None,
                custom: Some(row.color),
            })
            .collect()
    }

    /// The header row of each group, above its first track (keyed `playlist.group<id>` by the row
    /// closure; its parts `.fold`, `.name` and `.mute`). The stack lays out no track of a folded
    /// group, and its cell cursor and drops step over them and over the header rows.
    pub(super) fn groups(&self) -> Vec<TrackGroup<'_>> {
        self.groups
            .iter()
            .map(|group| {
                TrackGroup::new(header_key(group.id), &group.name, &group.tracks)
                    .custom(group.color)
                    .folded(group.folded)
                    .muted(group.muted)
                    .overview(&group.overview)
            })
            .collect()
    }
}

/// Whether track `track` is in sight: not in a folded group.
pub(super) fn in_sight(project: &Project, track: usize) -> bool {
    !project.group_of(track).is_some_and(|group| group.folded)
}

/// The name a track's header shows: its own, or `Track <n>`.
fn shown_name(project: &Project, track: usize) -> String {
    match project.tracks.get(track) {
        Some(row) if !row.name.is_empty() => row.name.clone(),
        _ => format!("Track {}", track + 1),
    }
}

/// The rows of the project's tracks; `armed` is the track armed for recording.
pub(super) fn rows(project: &Project, armed: Option<usize>) -> TrackRows {
    let names = (0..project.tracks.len()).map(|i| shown_name(project, i)).collect();
    let actions = (0..project.tracks.len())
        .map(|i| {
            [
                TrackAction::new(
                    ActionId::new("more"),
                    "more",
                    "Track menu: rename, colour, mute, mute clips, solo, lock, freeze, height, mixer track, insert, delete, move, group",
                ),
                TrackAction::new(
                    ActionId::new("arm"),
                    if armed == Some(i) { "circle_filled" } else { "circle" },
                    "Arm this track for recording: audio takes land on it, named after it. One track at a time",
                )
                .on(armed == Some(i))
                .kind(ActionKind::Record),
            ]
        })
        .collect();
    let rows = project.tracks.iter().map(|track| Row { color: track.color, muted: track.muted, locked: track.locked, height: track.height }).collect();
    let groups = project
        .track_groups
        .iter()
        .filter_map(|group| {
            let tracks: Vec<TrackId> = project.tracks.iter().enumerate().filter(|(_, track)| track.group == group.id).map(|(i, _)| TrackId(i as u64)).collect();
            if tracks.is_empty() {
                return None;
            }
            // Where the group's clips lie, which its header row shows while the group is folded.
            let overview = if group.folded {
                let on = |track: usize| project.tracks.get(track).is_some_and(|t| t.group == group.id);
                project
                    .clips
                    .iter()
                    .filter(|clip| on(clip.track) && !clip.frozen_original())
                    .map(|clip| TimeRange::from_bounds(grid::at(clip.start), grid::at(clip.end())))
                    .collect()
            } else {
                Vec::new()
            };
            Some(GroupRow { id: group.id, name: group.name.clone(), color: group.color, folded: group.folded, muted: group.muted, tracks, overview })
        })
        .collect();
    TrackRows { names, actions, rows, groups }
}

/// Runs what group `id`'s header row reported: its fold arrow folds or unfolds the group, and its
/// name opens its menu (rename, colour, ungroup), hung from the name. Its mute light is the
/// stack's `MUTE` toggle ([`toggled`]).
pub(super) fn group_event(app: &mut LoopcraftApp, project: &Project, id: u32, action: GroupAction) {
    let Some(group) = project.track_groups.iter().find(|group| group.id == id) else { return };
    match action {
        GroupAction::Fold => drop(app.exec("playlist.trackGroup", json!({"group": group.id, "folded": !group.folded}))),
        GroupAction::Menu(at) => app.playlist.group_menu = Some(GroupMenu { group: group.id, at }),
        _ => {}
    }
}

/// The menu of a group's header row (`playlist.group<id>.menu.<item>`): rename, its colour,
/// ungroup. The caller keys the menu `playlist.group<id>.menu`.
pub(super) fn group_menu(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, id: u32) {
    let Some(group) = project.track_groups.iter().find(|group| group.id == id) else { return };
    let menu = format!("playlist.group{id}.menu");
    let rename = MenuItem::new("Rename…").automation_key(format!("{menu}.rename")).show(ui).ran;
    let mut action: Option<(&'static str, Value)> = None;
    if let Some(color) = widgets::color_menu(ui, &menu, group.color) {
        action = Some(("playlist.trackGroup", json!({"group": id, "color": color})));
    }
    Divider::horizontal().show(ui);
    if MenuItem::new("Ungroup").automation_key(format!("{menu}.ungroup")).show(ui).ran {
        action = Some(("playlist.ungroupTracks", json!({"group": id})));
    }
    if rename {
        app.ask("Rename group", &group.name, "playlist.trackGroup", json!({"group": id}));
    }
    if let Some((command, params)) = action {
        app.exec(command, params);
    }
}

/// Runs the command of a track header event.
pub(super) fn events(app: &mut LoopcraftApp, project: &Project, event: &TrackEvent, track: usize) {
    if event.name_activated {
        app.ask("Rename track", &shown_name(project, track), "playlist.track", json!({"track": track}));
    }
    height_turn(app, &event.height_steps, track);
    match &event.action {
        Some((id, rect, _)) if id.0 == "more" => app.playlist.track_menu = Some(TrackMenu { track, at: *rect, colour: false }),
        Some((id, _, false)) if id.0 == "arm" => {
            app.exec("playlist.armTrack", json!({"track": track}));
        }
        _ => {}
    }
    if let Some(rect) = event.label_menu {
        app.playlist.track_menu = Some(TrackMenu { track, at: rect, colour: true });
    }
}

/// One turn of Alt+wheel over a row, for the row or, with Shift, for every track: the turn's whole notches so
/// far, which the engine counts from the heights the turn found under the turn's merge key, so a turn is one
/// undo step and a cancelled turn (its notches back to none) goes back to where it began.
fn height_turn(app: &mut LoopcraftApp, turn: &EditEvents<(f32, bool)>, track: usize) {
    for ((notches, every), drag) in gesture::steps(turn, "trackHeight") {
        // (A fraction of a notch, as a smooth wheel sends, turns nothing.)
        let mut params = json!({"notches": notches.trunc()});
        if !every {
            params["track"] = json!(track);
        }
        if let Some(key) = drag {
            // Every track goes to the pointed track's height as the turn found it, plus the notches.
            if app.playlist.turn.as_ref().is_none_or(|(held, _)| *held != key) {
                let found = app.session.project.tracks.get(track).map_or(0.0, |row| row.height);
                app.playlist.turn = Some((key.clone(), found));
            }
            if every && let Some((_, found)) = &app.playlist.turn {
                params["height"] = json!(found);
            }
            params["drag"] = json!(key);
        }
        app.exec("playlist.trackHeight", params);
    }
}

/// Runs the mute and lock switch edits that the stack reports as `CollectionEvent::Toggle`: a track's, or the
/// mute of a group's header row (one of `groups`), which mutes or unmutes the group. A sweep across several
/// rows is one undo step.
pub(super) fn toggled(
    app: &mut LoopcraftApp,
    project: &Project,
    groups: &[TrackGroup<'_>],
    edit: &craft::behavior::EditEvent<craft::ui::contract::ToggleEdit<craft::timeline::TrackId>>,
) {
    let mut events = EditEvents::new();
    events.push(edit.clone());
    for (switch, drag) in gesture::steps(&events, "trackSwitch") {
        let field = match &switch.column {
            column if *column == MUTE => "muted",
            column if *column == LOCK => "locked",
            _ => continue,
        };
        let track = switch.key.0 as usize;
        let (command, mut params) = match group_at(groups, switch.key) {
            Some(group) => ("playlist.trackGroup", json!({"group": group, field: switch.on})),
            None if track < project.tracks.len() => ("playlist.track", json!({"track": track, field: switch.on})),
            None => continue,
        };
        if let Some(key) = drag {
            params["drag"] = json!(key);
        }
        app.exec(command, params);
    }
}

/// The track's context menu (`playlist.track<i>.menu.<item>`), from a click on its menu key or a secondary
/// click on its header. Opened from the colour strip it holds only the colour rows. The menu is keyed
/// `playlist.track<i>.menu` by the caller that shows it, so a row's own key is its item name.
pub(super) fn menu(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, track: usize) {
    let Some(row) = project.tracks.get(track) else { return };
    let colour_only = app.playlist.track_menu.as_ref().is_some_and(|open| open.colour);
    let menu = format!("playlist.track{track}.menu");
    let on = |key: &str, value: Value| json!({"track": track, key: value});
    let mut rename = false;
    let mut action: Option<(&'static str, Value)> = None;
    if !colour_only {
        rename = MenuItem::new("Rename…").automation_key(format!("{menu}.rename")).show(ui).ran;
    }
    if let Some(color) = widgets::color_menu(ui, &menu, row.color) {
        action = Some(("playlist.track", on("color", json!(color))));
    }
    if !colour_only {
        let armed = app.session.view.arrange.armed == Some(track);
        // The Mute tool leaves frozen originals alone. Collect the indices only when a command runs.
        let clips = || project.clips.iter().enumerate().filter(|(_, c)| c.track == track && !c.frozen_original()).map(|(i, _)| i);
        let has_clips = clips().next().is_some();
        // A frozen track plays one audio clip in place of its clips, which wait behind it.
        let frozen = project.clips.iter().any(|c| c.track == track && c.audio.frozen != 0);
        let freeze = if frozen {
            ("unfreeze", "Unfreeze", "playlist.unfreezeTrack", json!({"track": track}))
        } else {
            ("freeze", "Freeze to audio", "playlist.freezeTrack", json!({"track": track, "background": true}))
        };
        let groups = [
            vec![
                ("mute", if row.muted { "Unmute" } else { "Mute" }, true, "playlist.track", on("muted", json!(!row.muted))),
                ("muteClips", "Mute all clips", has_clips, "playlist.muteClips", json!({"muted":true, "alone":true})),
                ("unmuteClips", "Unmute all clips", has_clips, "playlist.muteClips", json!({"muted":false, "alone":true})),
                ("solo", "Solo", true, "playlist.soloTrack", json!({"track": track})),
                ("arm", "Arm for recording", !armed, "playlist.armTrack", json!({"track": track})),
                ("lock", if row.locked { "Unlock from content" } else { "Lock to content" }, true, "playlist.track", on("locked", json!(!row.locked))),
                (freeze.0, freeze.1, true, freeze.2, freeze.3),
            ],
            vec![
                ("insert", "Insert track above", true, "playlist.insertTrack", json!({"track": track})),
                ("delete", "Delete track", project.tracks.len() > 1, "playlist.deleteTrack", json!({"track": track})),
                ("moveUp", "Move up", track > 0, "playlist.moveTrack", on("to", json!(track.saturating_sub(1)))),
                ("moveDown", "Move down", track + 1 < project.tracks.len(), "playlist.moveTrack", on("to", json!(track + 1))),
            ],
            // A track not in a group starts one with the track below; one in a group takes the track
            // below into it from the group's last track, or leaves the group with all the others.
            match project.group_of(track) {
                None => vec![
                    ("group", "Group with the track below", track + 1 < project.tracks.len(), "playlist.groupTracks", json!({"from": track, "to": track + 1})),
                    ("ungroup", "Ungroup", false, "playlist.ungroupTracks", Value::Null),
                ],
                Some(group) => {
                    let ends = project.tracks.get(track + 1).is_some_and(|below| below.group != group.id);
                    vec![
                        (
                            "groupBelow",
                            "Take the track below into the group",
                            ends,
                            "playlist.groupTracks",
                            json!({"from": track + 1, "to": track + 1, "group": group.id}),
                        ),
                        ("ungroup", "Ungroup", true, "playlist.ungroupTracks", json!({"group": group.id})),
                    ]
                }
            },
        ];
        for group in groups {
            Divider::horizontal().show(ui);
            for (item, label, enabled, command, mut params) in group {
                if MenuItem::new(label).enabled(enabled).automation_key(format!("{menu}.{item}")).show(ui).ran {
                    if command == "playlist.muteClips" {
                        params["clips"] = json!(clips().collect::<Vec<_>>());
                    }
                    action = Some((command, params));
                }
            }
        }
        Divider::horizontal().show(ui);
        // The heights by name; Alt+wheel over the track gives any other.
        Menu::submenu_row_keyed(ui, "Height", format!("{menu}.height"), true, None, |ui, _| {
            for (name, points) in TRACK_HEIGHTS {
                let item = MenuItem::new(title(name)).radio_mark(row.height == points).automation_key(format!("{menu}.{name}"));
                if item.show(ui).ran {
                    action = Some(("playlist.trackHeight", json!({"track": track, "height": points})));
                }
            }
        });
        // The mixer track audio dropped or recorded on the track plays into: None, then the master
        // and the inserts. (A long list scrolls in the submenu, and reopened it shows the focused row.)
        Menu::submenu_row_keyed(ui, "Mixer track", format!("{menu}.mixer"), true, None, |ui, _| {
            for at in std::iter::once(None).chain((0..project.mixer.len()).map(Some)) {
                let (item, label) = match at {
                    Some(at) => (at.to_string(), format!("{at} {}", crate::mixer::insert_name(&app.session, at))),
                    None => ("none".to_owned(), "None".to_owned()),
                };
                if MenuItem::new(label).radio_mark(row.insert == at).automation_key(format!("{menu}.mixer.{item}")).show(ui).ran {
                    action = Some(("playlist.track", on("insert", json!(at))));
                }
            }
        });
    }
    if rename {
        app.ask("Rename track", &shown_name(project, track), "playlist.track", json!({"track": track}));
    }
    if let Some((command, params)) = action {
        app.exec(command, params);
    }
}
