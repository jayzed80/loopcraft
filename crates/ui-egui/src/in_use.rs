//! The plugins in use, as a tool window body.

use craft::behavior::{ColumnKey, ColumnWidth};
use craft::ui::contract::{ActivateOn, CollectionEvent, ColumnSpec, Pad, Props as _, ShowCollection as _};
use craft::ui::list::{List, ListRow};
use craft::ui::runtime::env::Label;
use craft::ui::style::SurfaceKind;
use egui::Ui;

use crate::plugin_manage::{Line, Lines};
use crate::{LoopcraftApp, PluginTarget, mixer, pickers};

const NAME: ColumnKey = ColumnKey::new("name");

/// The in-use tool body: the instruments (a row per channel) or the effects (a row per mixer slot) of the project.
/// A click opens that plugin's editor.
pub(crate) fn body(app: &mut LoopcraftApp, ui: &mut Ui, tool: pickers::Tool) {
    let prefix = tool.id();
    let generators = tool == pickers::Tool::Generators;
    let project = app.session.project.clone();
    let mut targets: Vec<PluginTarget> = Vec::new();
    let mut lines: Vec<Line> = Vec::new();
    let mut add = |target: PluginTarget, name: String, detail: &str| {
        lines.push(Line { key: format!("{prefix}.{}", targets.len()), name, detail: detail.to_string(), favorite: false, shown: false });
        targets.push(target);
    };
    if generators {
        for ch in &project.channels {
            add(PluginTarget::Channel(ch.id), ch.name.clone(), ch.plugin.kind.label());
        }
    } else {
        for (i, insert) in project.mixer.iter().enumerate() {
            let name = mixer::insert_name(&app.session, i);
            for (slot, fx) in insert.effects.iter().enumerate() {
                add(PluginTarget::Effect(i, slot), format!("{name}, slot {}", slot + 1), fx.plugin.kind.label());
            }
        }
    }
    let open: Vec<bool> = targets.iter().map(|target| app.plugin_windows.contains(target)).collect();
    let empty = if generators { "This project has no channels." } else { "No mixer track of this project has an effect." };
    let source = Lines(lines);
    let out = List::<usize>::new(pickers_title(generators))
        .header(false)
        .natural_height(true)
        // The rows in an inset well, as production's list stood.
        .surface(SurfaceKind::Well)
        .pad(Pad::Control)
        .activate(ActivateOn::Click)
        .empty(empty)
        .columns(vec![ColumnSpec::new(NAME, Label::Empty, ColumnWidth::fill(1.0))])
        .tooltip(if generators { "The project's instruments: click one to open its editor" } else { "The project's effects: click one to open its editor" })
        .automation_key(format!("{prefix}.list"))
        .show_items(ui, &source, &mut |key, icx| {
            let line = &source.0[*key];
            ListRow::new(line.name.clone())
                .cells(icx.cells())
                .state(icx.row.clone())
                // Reserve the trailing edge for the plugin, even with a long channel or insert name.
                .trailing_named(line.detail.clone(), line.detail.clone())
                .selected(open.get(*key).copied().unwrap_or(false))
                .tooltip("Open this plugin's editor")
                .automation_key(line.key.clone())
        });
    for event in out.events {
        if let CollectionEvent::Activate(n) = event
            && let Some(target) = targets.get(n)
        {
            app.open_plugin(*target);
        }
    }
}

/// The list's accessible name.
fn pickers_title(generators: bool) -> &'static str {
    if generators { "Generators in use" } else { "Effects in use" }
}
