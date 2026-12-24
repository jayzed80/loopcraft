//! The project picker body the picker host shows: the project's patterns, channels and mixer tracks,
//! a column each, narrowed by the host's search field. A click on a row selects what it names.

use craft::behavior::{Selection, keyed};
use craft::ui::contract::{ActivateOn, Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::{List, ListRow, StripeLook};
use craft::ui::primitives::StrokeWidth;
use craft::ui::runtime::env::Label;
use craft::ui::style::{DataColor, TypeRole};
use egui::Ui;
use loopcraft_project::Rgb;
use serde_json::{Value, json};

use crate::{LoopcraftApp, mixer};

/// One column: its heading, the command a pick runs and the parameter that names the item, the
/// session's current item, and every item by project index (its name and colour).
struct Column {
    title: &'static str,
    command: &'static str,
    key: &'static str,
    current: usize,
    rows: Vec<(usize, String, Rgb)>,
}

/// The project picker body the picker host shows; the command of the project picked, when one is.
pub(crate) fn body(app: &mut LoopcraftApp, ui: &mut Ui, query: &str) -> Option<(&'static str, Value)> {
    let session = &app.session;
    let project = &session.project;
    let columns = [
        Column {
            title: "Patterns",
            command: "pattern.select",
            key: "pattern",
            current: session.pattern,
            rows: project.patterns.iter().enumerate().map(|(i, pat)| (i, pat.name.clone(), pat.color)).collect(),
        },
        Column {
            title: "Channels",
            command: "channel.select",
            key: "channel",
            current: session.channel,
            rows: project.channels.iter().enumerate().map(|(i, ch)| (i, ch.name.clone(), ch.color)).collect(),
        },
        Column {
            title: "Mixer tracks",
            command: "mixer.select",
            key: "insert",
            current: session.insert,
            rows: project.mixer.iter().enumerate().map(|(i, track)| (i, mixer::insert_name(session, i), track.color)).collect(),
        },
    ];

    let shown = Row::new().fill().show(ui, |ui, _| {
        let mut picked = None;
        for column in &columns {
            if let Some(pick) = self::column(ui, column, query) {
                picked = Some(pick);
            }
        }
        picked
    });
    shown.inner.flatten()
}

/// One column: its heading over its list; the command of the row clicked, when one is.
fn column(ui: &mut Ui, column: &Column, query: &str) -> Option<(&'static str, Value)> {
    let shown = Stack::new().fill().show(ui, |ui, _| {
        Text::new(column.title.to_uppercase()).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        let source = keyed(&column.rows, |row: &(usize, String, Rgb)| row.0);
        let name = |index: &usize| column.rows.get(*index).map_or_else(String::new, |row| row.1.clone());
        let out = List::<usize>::new(column.title)
            .select(SelectMode::Single)
            .activate(ActivateOn::Click)
            .selection(Bind::given(Selection::single(column.current)))
            .filter(query, move |index| vec![Label::from(name(index))])
            .tooltip(format!("The project's {}s: click one to select it", column.key))
            .automation_key(format!("picker.{}s", column.key))
            .show_items(ui, &source, &mut |index, _| {
                let (name, color) = column.rows.get(*index).map_or_else(|| (String::new(), [0; 3]), |row| (row.1.clone(), row.2));
                picker_row(name, color).tooltip("Select it").automation_key(format!("picker.{}{index}", column.key))
            });
        // The selection shows the session's current item and moves only with it: a pick is a click, which activates.
        out.events.iter().find_map(|event| match event {
            CollectionEvent::Activate(index) => Some((column.command, json!({column.key: index}))),
            _ => None,
        })
    });
    shown.inner.flatten()
}

/// Project and pattern pickers use the same colour cue as the playlist. A short inset
/// keeps neighbouring rows distinct, even for tracks with the same colour.
pub(super) fn picker_row(name: String, [r, g, b]: Rgb) -> ListRow<'static> {
    ListRow::new(name).stripe(DataColor::new(egui::Color32::from_rgb(r, g, b)), StrokeWidth::Heavy).stripe_look(StripeLook::Bar)
}
