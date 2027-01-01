//! The File settings tool window: search folders, backups and where files go.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use craft::behavior::{ColumnWidth, DisplayOrder, ItemSource};
use craft::host::PickRequest;
use craft::ui::buttons::Button;
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, LabelScheme, Pad, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing, clicked,
};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout::CellAlign;
use craft::ui::layout_components::{Grid, Row};
use craft::ui::list::{List, ListRow};
use craft::ui::patterns::form_dialogs::{PathAction, PathRow, PathRowLook};
use craft::ui::runtime::env::with_env;
use craft::ui::style::SurfaceKind;
use craft::ui::text::{NumberField, NumberLook};
use craft_mcp::roots::Roots;
use egui::Ui;
use loopcraft_engine::{self as engine, library, workspace::Backup};
use serde_json::{Value, json};

use crate::dialogs::{Then, Waiting};
use crate::{FileDialog, LoopcraftApp};

/// The recovery intervals on offer, in seconds.
const EVERY: [u32; 6] = [5, 15, 30, 60, 120, 300];

/// The backup list, read again when it is a second old by `app.now` while the window shows: disk
/// state polled at production's rate.
#[derive(Default)]
pub(crate) struct State {
    /// When the list was read; `None` before the first read.
    read: Option<(f64, Option<Roots>)>,
    list: Arc<Vec<Backup>>,
    /// Their folder is not for the viewer to see.
    refused: bool,
    /// The chooser for the backup folder that is up.
    choosing: Option<Waiting<()>>,
}

/// Rows keyed by position.
struct Rows(usize);

impl DisplayOrder<usize> for Rows {
    fn len(&self) -> usize {
        self.0
    }

    fn key(&self, at: usize) -> usize {
        at
    }
}

impl ItemSource<usize> for Rows {}

/// What the body asks of the app once its controls are drawn.
#[derive(Default)]
struct Asks {
    commands: Vec<(&'static str, Value)>,
    reveal: Option<PathBuf>,
    add_folder: bool,
    /// The chooser for the backup folder came up, or was answered.
    choosing: bool,
    chosen: Option<String>,
    restore: Option<String>,
}

/// The backup files that the viewer may see, read again when the list is a second old.
fn backups(app: &mut LoopcraftApp) -> Arc<Vec<Backup>> {
    let viewer = app.session.viewer();
    if app.file_settings.read.as_ref().is_none_or(|(at, of)| app.now - at >= 1.0 || of.as_ref() != viewer) {
        let (list, viewer) = (engine::workspace::backups_for(viewer), viewer.cloned());
        app.file_settings.refused = list.is_err();
        app.file_settings.list = Arc::new(list.unwrap_or_default());
        app.file_settings.read = Some((app.now, viewer));
    }
    app.file_settings.list.clone()
}

/// The text of a folder, empty when there is none.
fn text(path: &Option<PathBuf>) -> String {
    path.as_ref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The hint of a folder's Open button.
const SHOW_FOLDER: &str = "Show this folder in the file manager";

/// The hint row over the search folders: the hint, then Add folder… at the end.
static HINT_ROW: [ColumnWidth; 2] = [ColumnWidth::fill(1.0), ColumnWidth::Content];

/// Production's stepper: `−`, the value in the interface face, `+`. The field still takes typing,
/// arrows and the wheel; `next` gives the value a step down (`-1.0`) or up (`1.0`) from a value.
/// The value to write, once it lands.
#[allow(clippy::too_many_arguments)]
fn stepper(
    ui: &mut Ui,
    key: &str,
    caption: &'static str,
    value: f64,
    (least, most): (f64, f64),
    next: &dyn Fn(f64, f64) -> f64,
    format: &dyn Fn(f64) -> String,
    hint: &'static str,
) -> Option<f64> {
    Row::new()
        .fill_width()
        .show(ui, |ui, _| {
            let down = Button::new("−").enabled(value > least).tooltip(hint).automation_key(format!("{key}.down")).show(ui);
            let typed = with_env(
                ui,
                |overrides| {
                    overrides.values.set(NumberLook::Inline);
                },
                |ui| {
                    NumberField::new(caption, Bind::given(Some(value)))
                        .look(craft::ui::text::FieldLook::Quiet)
                        .range(least..=most)
                        .stepper(|value, direction, _| next(value, f64::from(direction)))
                        .format(format)
                        .sizing(Sizing::FillWidth)
                        .tooltip(hint)
                        .automation_key(key.to_owned())
                        .show(ui)
                },
            );
            let up = Button::new("+").enabled(value < most).tooltip(hint).automation_key(format!("{key}.up")).show(ui);
            match (clicked(&down), clicked(&up)) {
                (true, _) => Some(next(value, -1.0)),
                (_, true) => Some(next(value, 1.0)),
                _ => typed.edit.events.committed().copied().flatten(),
            }
        })
        .inner
        .flatten()
}

/// The File settings tool-window body: `Location` rows, number fields with formatted text,
/// search folders and backups lists.
pub(crate) fn body(app: &mut LoopcraftApp, ui: &mut Ui) {
    let prefs = app.session.prefs();
    let keep = prefs.workspace.backups_keep;
    let secs = prefs.autosave_secs;
    let backup_set = !prefs.workspace.backup_folder.is_empty();
    let data = engine::workspace::data_folder();
    let backup = engine::workspace::backup_folder();
    let folders = library::folders();
    let saved = backups(app);
    let mut ask = Asks::default();
    let removed: RefCell<Vec<String>> = RefCell::new(Vec::new());

    // Production's form: labels in one column at the start, with no colon; each control fills the rest.
    FieldGroup::new("File settings").labels(LabelScheme::Inspector).show(ui, |ui, _| {
        Field::new("User data").show(ui, |ui, _| {
            let actions = if text(&data).is_empty() { Vec::new() } else { vec![PathAction::Open] };
            let row = PathRow::new("User data", Bind::given(text(&data)))
                .look(PathRowLook::Location)
                .placeholder("Not available")
                .actions(actions)
                .action_tooltip(PathAction::Open, SHOW_FOLDER)
                .automation_key("files.data")
                .show(ui);
            if row.action == Some(PathAction::Open) {
                ask.reveal = data.clone();
            }
        });

        Field::new("Backup folder").show(ui, |ui, _| {
            let mut actions = Vec::new();
            if !text(&backup).is_empty() {
                actions.push(PathAction::Open);
            }
            if backup_set {
                actions.push(PathAction::Reset);
            }
            let row = PathRow::new("Backup folder", Bind::given(text(&backup)))
                .look(PathRowLook::Location)
                .placeholder("Not available")
                .actions(actions)
                .action_tooltip(PathAction::Open, SHOW_FOLDER)
                .action_tooltip(PathAction::Reset, "Keep the backups in the user data folder again")
                .pick(PickRequest::folder("backups").title("Backup folder"))
                .button("Choose…")
                .browse_tooltip("Keep the backups in another folder")
                .automation_key("files.backup")
                .show(ui);
            (ask.choosing, ask.chosen) = (row.browsing.is_some(), row.picked);
            match row.action {
                Some(PathAction::Open) => ask.reveal = backup.clone(),
                Some(PathAction::Reset) => ask.commands.push(("options.set", json!({"backup_folder": ""}))),
                _ => {}
            }
        });

        Field::new("Backups kept").show(ui, |ui, _| {
            let most = f64::from(engine::workspace::MAX_BACKUPS);
            let next = |value: f64, direction: f64| (value + direction).clamp(0.0, most);
            let format = |n: f64| if n < 1.0 { "None".to_string() } else { format!("{} of each project", n.round() as u32) };
            let hint = "How many earlier saves of each project stay in the backup folder";
            if let Some(n) = stepper(ui, "files.keep", "Backups kept", f64::from(keep), (0.0, most), &next, &format, hint) {
                ask.commands.push(("options.set", json!({"backups_keep": n.round() as u32})));
            }
        });

        Field::new("Recovery copy").show(ui, |ui, _| {
            let last = EVERY.len() - 1;
            let next = |value: f64, direction: f64| {
                let at = EVERY.iter().position(|s| f64::from(*s) >= value).unwrap_or(last);
                f64::from(EVERY[at.saturating_add_signed(direction as isize).min(last)])
            };
            let format = |n: f64| {
                let n = n.round() as u32;
                if n < 60 { format!("Every {n} seconds") } else { format!("Every {} min", n / 60) }
            };
            let range = (f64::from(EVERY[0]), f64::from(EVERY[last]));
            if let Some(n) =
                stepper(ui, "files.autosave", "Recovery copy", f64::from(secs), range, &next, &format, "How often unsaved work is copied for recovery")
            {
                ask.commands.push(("options.set", json!({"autosave_secs": n.round() as u32})));
            }
        });

        // What the browser lists, with Add folder… at the row's end, over the folders' well.
        Field::new("Search folders").show(ui, |ui, _| {
            Grid::new(&HINT_ROW).fill_width().cells(CellAlign::Center).show(ui, |ui, _| {
                Text::new("What the browser lists and searches").shade(Shade::Muted).show(ui);
                let add = Button::new("Add folder…").tooltip("Add a folder to the browser").automation_key("files.folders.add").show(ui);
                if clicked(&add) {
                    ask.add_folder = true;
                }
            });
        });
        {
            let removed = &removed;
            let out = List::<usize>::new("Search folders")
                .empty("No folders yet.")
                .natural_height(true)
                .surface(SurfaceKind::Well)
                .pad(Pad::Control)
                .select(SelectMode::None)
                .show_items(ui, &Rows(folders.len()), &mut |key, _| {
                    let path = folders.get(*key).cloned().unwrap_or_default();
                    let target = path.clone();
                    ListRow::new(path)
                        .trailing_field(Button::new("Remove"), move |button| {
                            if clicked(&button) {
                                removed.borrow_mut().push(target);
                            }
                        })
                        .trailing_key(format!("files.folder{key}.remove"))
                });
            let _ = out;
        }

        // The backups under their caption, in a well of their own.
        Text::new("Backups, newest first").show(ui);
        {
            let none = if app.file_settings.refused {
                "Not listed: an agent that may not read them uses the app. Click to see them."
            } else {
                "None yet: each save keeps the version it replaces."
            };
            let out = List::<usize>::new("Backups")
                .empty(none)
                .natural_height(true)
                .surface(SurfaceKind::Well)
                .pad(Pad::Control)
                .select(SelectMode::Single)
                .selection(Bind::kept())
                .activate(ActivateOn::Click)
                .show_items(ui, &Rows(saved.len()), &mut |key, _| {
                    let Some(backup) = saved.get(*key) else { return ListRow::new("") };
                    let when =
                        backup.saved.split_once(' ').map_or_else(|| backup.saved.clone(), |(date, time)| format!("{date}  {} UTC", time.replace('-', ":")));
                    ListRow::new(backup.project.clone()).trailing(when).automation_key(format!("files.backup{key}"))
                });
            for event in out.events {
                // Opening one throws the open project away: unsaved work is asked about first.
                if let CollectionEvent::Activate(key) = event
                    && let Some(backup) = saved.get(key)
                {
                    ask.restore = Some(backup.name.clone());
                }
            }
        }
    });

    if ask.choosing {
        app.file_settings.choosing = Some(Waiting::new(app, ()));
    }
    if let Some(folder) = ask.chosen
        && let Some(waiting) = app.file_settings.choosing.take()
    {
        waiting.run(app, |app, ()| _ = app.exec("options.set", json!({"backup_folder": folder})));
    }
    for (id, params) in ask.commands {
        app.exec(id, params);
    }
    for path in removed.into_inner() {
        app.exec("browser.removeFolder", json!({"path": path}));
    }
    if ask.add_folder {
        app.pick(FileDialog::ExportFolder, Then::Run("browser.addFolder", json!({}), None));
    }
    if let Some(name) = ask.restore {
        app.invoke_with("file.restoreBackup", json!({"name": name}));
    }
    if let Some(path) = ask.reveal {
        crate::jobs::reveal(app, ui, &path);
    }
}
