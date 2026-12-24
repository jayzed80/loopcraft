//! The plugin picker overlay.

use craft::theme::variant::Tone;
use craft::ui::contract::Bind;
use craft::ui::pickers::{IconPicker, IconPickerGroup, IconPickerItem, IconPickerSearch};
use craft::ui::tile_grid::GlyphLayout;
use egui::Ui;
use serde_json::{Value, json};

use crate::{LoopcraftApp, workspace};

/// What a cell of the picker adds: a built-in kind (its id and whether it is an instrument), or the installed plugin
/// at this place in the full `plugin.installed` list.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Pick {
    Kind(String, bool),
    Installed(usize),
}

/// The plugin picker's body: the `IconPicker` filters its own search field, and the command of
/// the plugin picked comes back.
// PLAN: contract row rm.A9 still names `query: &str`; L-66 drops it.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) -> Option<(&'static str, Value)> {
    let insert = app.session.insert;
    let groups = groups(&crate::mixer::insert_name(&app.session, insert));
    let mut chosen: Option<Pick> = None;
    let out = IconPicker::new("Plugins", Bind::bound(&mut chosen), &groups)
        .search(IconPickerSearch::KeepsQuery)
        .search_label("Search plugins")
        .query(Bind::bound(&mut app.session.view.tools.search))
        .empty("No instrument or effect has that in its name.")
        // Keep the five-column grid, but size a short search to its matches.
        .columns(5)
        .fit_columns()
        .automation_key("picker")
        .tooltip("Click a plugin to add it: an instrument as a channel, an effect to the selected mixer track")
        .show(ui);
    drop(out);
    Some(match chosen? {
        Pick::Kind(id, true) => ("channel.add", json!({"kind": id})),
        Pick::Kind(id, false) => ("mixer.addEffect", json!({"kind": id})),
        Pick::Installed(n) => ("plugin.addInstalled", json!({"plugin": n, "insert": insert})),
    })
}

/// The four groups: built-in instruments and effects, then the installed ones the host found, the favourites first.
/// Each cell's hint says where it goes: an instrument as a channel, an effect on `track`, the selected mixer track.
fn groups(track: &str) -> Vec<IconPickerGroup<Pick>> {
    let kinds = loopcraft_engine::workspace::visible_kinds();
    let installed = loopcraft_engine::hosting::offered();
    let mut groups = Vec::new();
    for (title, generators) in [("Instruments", true), ("Effects", false)] {
        let items = kinds
            .iter()
            .filter(|kind| kind.is_generator() == generators)
            .map(|kind| {
                let label = workspace::kind_label(*kind).into_owned();
                let hint = if generators {
                    format!("Add {} as a channel", kind.label())
                } else {
                    format!("Add {} to the selected mixer track ({track})", kind.label())
                };
                IconPickerItem::new(Pick::Kind(kind.id().to_string(), generators), label.clone())
                    .glyph(label)
                    .glyph_layout(GlyphLayout::Wide)
                    .lamp(Tone::Accent)
                    .automation_key(format!("picker.plugin.{}", kind.id()))
                    .tooltip(hint)
            })
            .collect();
        groups.push(IconPickerGroup::new(title, items));
    }
    for (title, instruments) in [("Installed instruments", true), ("Installed effects", false)] {
        // Keyed by the place in the full list, which `plugin.addInstalled` takes, whatever the filter shows.
        let items = installed
            .iter()
            .filter(|(_, f)| f.instrument == instruments)
            .map(|(n, f)| {
                let made = if f.vendor.is_empty() { String::new() } else { format!(" by {}", f.vendor) };
                let hint = if instruments {
                    format!("Add {}{made} ({}) as a channel", f.name, f.format.label())
                } else {
                    format!("Add {}{made} ({}) to the selected mixer track ({track})", f.name, f.format.label())
                };
                IconPickerItem::new(Pick::Installed(*n), f.name.clone())
                    .glyph(f.name.clone())
                    .glyph_layout(GlyphLayout::Wide)
                    .lamp(Tone::Accent)
                    .keywords(vec![f.vendor.clone()])
                    .automation_key(format!("picker.installed.{n}"))
                    .tooltip(hint)
            })
            .collect();
        groups.push(IconPickerGroup::new(title, items));
    }
    groups.retain(|group| !group.items.is_empty());
    groups
}
