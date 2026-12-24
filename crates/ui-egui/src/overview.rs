//! The playlist's overview, over its ruler: the whole song in miniature (each clip a short row
//! block in its colour, on its track's row) with the stretch the grid shows as a lighter window.
//! Drag the window to scroll, either of its edges to zoom, press beside it to page toward the
//! press. It is the playlist's scroll bar across (`playlist.scroll.x`), bound to the same time
//! view as the grid.

use craft::time::{Tick, TimeRange};
use craft::timeline::ui::{OverviewClip, TimelineOverview, overview_runs};
use craft::ui::contract::{Bind, Props as _, Show as _};
use egui::{Color32, Ui};
use loopcraft_project::Project;

use crate::{LoopcraftApp, grid, playlist};

/// Bars the overview and the playlist's time area run on past the song's end, room to add to it.
const TAIL_BARS: u32 = 8;

/// The overview's hint.
const HINT: &str = "Song overview: drag the window to scroll, drag its edges to zoom, press beside it to page there";

/// The end of the song as the playlist's timeline and its overview span it: the song's length and
/// [`TAIL_BARS`] bars after it.
// PLAN: editors-w13 gives the playlist's `TimelineView` this same end (`overview::sequence_end`), as L-136 asks.
pub(crate) fn sequence_end(project: &Project) -> Tick {
    grid::tick(project.song_len().saturating_add(project.bar_ticks().saturating_mul(TAIL_BARS)) as f32)
}

/// The clips of each track in time order, as the overview shows them: frozen originals left out,
/// a clip on a track the project does not have in the last row.
fn rows(project: &Project) -> Vec<Vec<OverviewClip>> {
    let count = project.tracks.len().max(1);
    let mut rows: Vec<Vec<OverviewClip>> = vec![Vec::new(); count];
    let mut clips: Vec<_> = project.clips.iter().filter(|clip| !clip.frozen_original()).collect();
    clips.sort_by_key(|clip| clip.start);
    for clip in clips {
        let [r, g, b] = playlist::clip_name(project, &clip.source).1;
        let range = TimeRange::from_bounds(grid::tick(clip.start as f32), grid::tick(clip.end() as f32));
        if let Some(row) = rows.get_mut(clip.track.min(count - 1)) {
            row.push(OverviewClip::new(range, Color32::from_rgb(r, g, b)).muted(clip.muted));
        }
    }
    // Give the miniature to the tracks in use. Empty tracks between clips keep their place,
    // but the unused rows below the arrangement should not squeeze every colour to a hairline.
    while rows.len() > 1 && rows.last().is_some_and(Vec::is_empty) {
        rows.pop();
    }
    rows
}

/// The overview over the ruler: each row's clips as `TimelineOverview` runs, bound to the
/// playlist's view, `shown_width` the width of the grid's time area.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, project: &Project, shown_width: f32) {
    let end = sequence_end(project);
    // The runs are built again only when the project or the width changes: a long song holds many clips.
    let key = (app.session.revision, shown_width);
    let runs = craft::ui::runtime::derived::derived(ui.ctx(), egui::Id::unique("playlist.overview"), &key, || overview_runs(&rows(project), end, shown_width));
    let playhead = app.session.song_mode.then(|| grid::tick(app.transport.tick as f32));
    let mut overview = TimelineOverview::new("Song overview", &runs, Bind::bound(&mut app.playlist.view), end)
        .shown_width(shown_width)
        .automation_key("playlist.scroll.x")
        .tooltip(HINT);
    if let Some(at) = playhead {
        overview = overview.playhead(at);
    }
    overview.show(ui);
}
