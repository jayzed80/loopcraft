//! The welcome window (Help ▸ Welcome, and on a start that opens no project): where to start,
//! what was open before and where to learn. Three columns of lines, `welcome.<column>.<n>`, each
//! of which runs a command that is in the menus too, through the same question about unsaved
//! work, or opens a link. The lists' own keys move the highlight and Enter opens what it is on;
//! Escape closes.
//!
//! Whether it is open is the engine's to say (`view.welcome` in `engine.inspect`), and whether it
//! shows on start is a preference (`show_welcome`).

use std::borrow::Cow;
use std::cell::Cell;
use std::sync::Arc;

use craft::behavior::{ColumnWidth, Selection, keyed};
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{ActivateOn, Bind, CollectionEvent, Gap, LeastWidth, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::dialog::Dialog;
use craft::ui::display::{Shade, Text};
use craft::ui::layout::CellAlign;
use craft::ui::layout_components::{Grid, Stack};
use craft::ui::list::{List, ListRow, RowInk};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::open::{OpenRequest, request_open};
use craft::ui::style::TypeRole;
use egui::Ui;
use loopcraft_engine::{LINKS, Session, prefs, songs, templates};
use serde_json::{Value, json};

use crate::{LoopcraftApp, widgets};

/// The columns: the id their lines go under, their title and their share of the width.
const COLUMNS: [(&str, &str, f32); 3] = [("start", "START", 0.26), ("recent", "RECENT", 0.36), ("learn", "LEARN", 0.38)];
/// The columns' widths, from their shares in [`COLUMNS`].
static GRID: [ColumnWidth; 3] = [ColumnWidth::fill(COLUMNS[0].2), ColumnWidth::fill(COLUMNS[1].2), ColumnWidth::fill(COLUMNS[2].2)];
/// The heading row: the name at the start of the window, the version at its end.
static HEAD: [ColumnWidth; 2] = [ColumnWidth::fill(1.0), ColumnWidth::Content];
/// The links of the Learn column, by their id in [`LINKS`]: the manual, the community, the website.
const LEARN: [&str; 3] = ["help.tutorials", "help.discord", "help.website"];

/// What a line does.
enum Go {
    /// A menu command, asked about unsaved work as the menu asks.
    Run(&'static str, Value),
    /// A recent project by its place in the list, and whether its file is still there.
    Recent(usize, bool),
    Link(&'static str),
}

struct Entry {
    name: Cow<'static, str>,
    /// Beside the name, or under it on a tall line.
    detail: Cow<'static, str>,
    tall: bool,
    dim: bool,
    go: Go,
}

fn entry(name: impl Into<Cow<'static, str>>, detail: impl Into<Cow<'static, str>>, go: Go) -> Entry {
    Entry { name: name.into(), detail: detail.into(), tall: false, dim: false, go }
}

fn columns(session: &Session) -> [Vec<Entry>; 3] {
    let mut start = vec![entry("New empty project", "", Go::Run("file.new", json!({})))];
    start.extend(templates::TEMPLATES.iter().map(|template| entry(template.title, "", Go::Run("file.newFromTemplate", json!({"template": template.id})))));
    start.push(entry("Open…", "", Go::Run("file.open", json!({}))));

    let recent = prefs::recent_projects().into_iter().enumerate().map(|(n, path)| {
        let (file, there) = (std::path::Path::new(&path), !session.is_gone(&path));
        let name = file.file_stem().map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
        let folder = file.parent().map_or_else(String::new, |folder| folder.to_string_lossy().into_owned());
        Entry { dim: !there, ..entry(name, if there { folder } else { "no longer there".into() }, Go::Recent(n, there)) }
    });

    let demos = songs::DEMOS.iter().map(|demo| Entry { tall: true, ..entry(demo.title, demo.about, Go::Run("file.openDemo", json!({"name": demo.id}))) });
    let links = LEARN.iter().filter_map(|id| LINKS.iter().find(|link| link.0 == *id)).map(|(_, label, url)| entry(*label, "", Go::Link(url)));
    [start, recent.collect(), demos.chain(links).collect()]
}

/// The line's tooltip: what clicking it does.
fn hint(entry: &Entry) -> Cow<'static, str> {
    match &entry.go {
        Go::Run("file.new", _) => "Start a new project".into(),
        Go::Run("file.open", _) => "Open a project from disk".into(),
        Go::Run("file.newFromTemplate", _) => format!("Start a new project from the template {}", entry.name).into(),
        Go::Run(..) => format!("Open the demo song {}: {}", entry.name, entry.detail).into(),
        Go::Recent(_, true) => format!("Open {}", entry.name).into(),
        Go::Recent(_, false) => "The file is no longer there: click to take it off the list".into(),
        Go::Link(url) => format!("Opens {url} in the browser").into(),
    }
}

/// Does what the line stands for. The window has done its part once a project opens, or the
/// question about unsaved work is up.
fn go(app: &mut LoopcraftApp, ctx: &egui::Context, entry: &Entry) {
    let before = app.session.project.clone();
    match &entry.go {
        Go::Run(command, params) => app.invoke_with(command, params.clone()),
        Go::Recent(n, true) => app.invoke_with("file.recent", json!({"index": n})),
        // One that is gone is taken off the list, and the hint bar says so.
        Go::Recent(n, false) => drop(app.exec("file.recent", json!({"index": n}))),
        Go::Link(url) => request_open(ctx, OpenRequest::url(*url, true)),
    }
    // A new project over one that is as new changes nothing, and is still what was asked for:
    // these always run their command, which leaves the hint bar clear when it went well.
    let ran = !matches!(&entry.go, Go::Run("file.open", _) | Go::Recent(_, false) | Go::Link(_)) && app.status.is_empty();
    let asking = app.dialogs.is_open::<craft::ui::dialog::HostedUnsavedChangesDialog>();
    if asking || ran || !Arc::ptr_eq(&before, &app.session.project) {
        app.session.view.welcome = false;
    }
}

/// The keyboard's lines as the window opens: on New empty project, so Enter starts one.
pub(crate) const LEADS_ON_OPEN: [Option<usize>; 3] = [Some(0), None, None];

/// Shows the welcome window while `session.view.welcome` is set: a wide dialog of three lists
/// and the "show on start" switch. A click or Enter on a line runs it once the dialog has shown,
/// so each pass runs only the lines its own input chose.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    if !app.session.view.welcome {
        app.welcome_leads = LEADS_ON_OPEN;
        return;
    }
    let mut leads = app.welcome_leads;
    let columns = columns(&app.session);
    let chosen: Cell<Option<(usize, usize)>> = Cell::new(None);
    let shows_on_start = prefs::welcome(false);
    let switched: Cell<Option<bool>> = Cell::new(None);
    let mut open = true;
    // A control request for a line out of view is held until its list has scrolled it in.
    let revealing = app.control.as_ref().and_then(|c| c.revealing()).map(str::to_owned);
    // A window among the others, as production's was (not a modal): Settings opened beside it is
    // reached while it stays open.
    Dialog::new("Welcome")
        .modeless()
        .opened(Bind::bound(&mut open))
        .closable(true)
        .automation_key("welcome")
        .footer(|ui, _| {
            let mut on = shows_on_start;
            // Production's box at the footer's start, not a switch.
            widgets::fine().show(ui, |ui, _| {
                Checkbox::new(Bind::bound(&mut on))
                    .label("Show welcome on start")
                    .tooltip("Show this window when LoopCraft starts without a project")
                    .automation_key("welcome.onStart")
                    .show(ui);
            });
            if on != shows_on_start {
                switched.set(Some(on));
            }
        })
        .show(ui, |ui, _| {
            // Both grids fill their parent. Give them a shared column so they leave the rack
            // reachable on a wide desk and fit the room offered on a narrow one.
            let column = widgets::picker_inset(ui);
            let column = if ui.available_width() > LeastWidth::WideDialog.points(&Env::of(ui).tokens) {
                column.width(LeastWidth::WideDialog)
            } else {
                column.fill_width()
            };
            column.show(ui, |ui, _| {
                // The name in the accent display face, the version muted at the end.
                Grid::new(&HEAD).fill_width().cells(CellAlign::Center).show(ui, |ui, _| {
                    Text::new("LoopCraft").role(TypeRole::PageTitle).tone(Tone::Accent).show(ui);
                    Text::new(concat!("Version ", env!("CARGO_PKG_VERSION"))).shade(Shade::Muted).show(ui);
                });
                Grid::new(&GRID).fill_width().gap(Gap::Section).cells(CellAlign::Top).show(ui, |ui, _| {
                    for (column, (((id, title, _), entries), lead)) in COLUMNS.into_iter().zip(&columns).zip(leads.iter_mut()).enumerate() {
                        Stack::new().fill_width().id_salt(id).show(ui, |ui, _| {
                            Text::new(title).role(TypeRole::SectionCaption).shade(Shade::Muted).show(ui);
                            // Rows are keyed by their place in the column, so `welcome.<id>.<n>` names the n-th line.
                            let lines: Vec<usize> = (0..entries.len()).collect();
                            let source = keyed(&lines, |n| *n);
                            // The line the keys are on shows selected, as production's highlight did.
                            let selected = lead.map_or_else(Selection::default, Selection::single);
                            let list = List::<usize>::new(title)
                                .id_salt(id)
                                .select(SelectMode::Single)
                                .selection(Bind::given(selected))
                                .activate(ActivateOn::Click)
                                .empty("Nothing opened or saved yet")
                                .keyboard_lead(Bind::bound(lead));
                            let reveal =
                                revealing.as_deref().and_then(|key| key.strip_prefix("welcome.")?.strip_prefix(id)?.strip_prefix('.')?.parse::<usize>().ok());
                            let list = match reveal {
                                Some(n) => list.reveal(n),
                                None => list,
                            };
                            let shown = list.show_items(ui, &source, &mut |n, _| {
                                let Some(entry) = entries.get(*n) else { return ListRow::spacer() };
                                let row = ListRow::new(entry.name.to_string()).automation_key(format!("welcome.{id}.{n}")).tooltip(hint(entry).into_owned());
                                let row = match (entry.detail.is_empty(), entry.tall) {
                                    (true, _) => row,
                                    (false, true) => row.detail(entry.detail.to_string()),
                                    (false, false) => row.detail(entry.detail.to_string()).detail_after(),
                                };
                                if entry.dim { row.ink(RowInk::Dimmed) } else { row }
                            });
                            for event in shown.events {
                                if let CollectionEvent::Activate(n) = event {
                                    chosen.set(Some((column, n)));
                                }
                            }
                        });
                    }
                });
            });
        });
    app.welcome_leads = leads;
    app.session.view.welcome = open;
    if let Some(on) = switched.get() {
        app.exec("options.set", json!({"show_welcome": on}));
    }
    if let Some(entry) = chosen.get().and_then(|(column, line)| columns.get(column)?.get(line)) {
        go(app, ui.ctx(), entry);
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;
    use serde_json::json;

    use crate::rig::Rig;

    #[test]
    fn welcome_leaves_the_rack_steps_reachable_on_a_wide_desk() {
        let mut session = Session::default();
        crate::rig::tiled(&mut session);
        session.view.welcome = true;
        let mut rig = Rig::sized(session, 0.01, egui::vec2(1600.0, 600.0), 1.0, |app| app);
        let welcome = rig.rect("welcome");
        let step = rig.rect("rack.1.step0");
        assert!(rig.rect("panel.channelRack").contains_rect(step) && step.left() > welcome.right(), "step {step:?} beside {welcome:?}");
        let notes = |rig: &Rig| {
            let project = &rig.app().session.project;
            project.patterns[0].notes.get(&project.channels[1].id).map_or(0, Vec::len)
        };
        let before = notes(&rig);
        rig.click_at(step.center(), json!({}));
        assert_ne!(notes(&rig), before, "the exposed step takes the click");
        assert!(rig.app().session.view.welcome, "editing a step keeps the modeless window open");
    }

    /// Nor does the window look for a project where the agent whose click it answers may not read.
    #[test]
    fn a_recent_project_is_looked_for_only_where_it_may_be_read() {
        let dir = crate::rig::sandbox("welcome");
        std::fs::create_dir_all(dir.join("inside")).unwrap();
        let mut session = Session::default();
        session.keep_recent = true;
        for name in ["inside/near", "far"] {
            session.execute("file.save", &json!({"path": dir.join(name)})).unwrap();
            std::fs::remove_file(dir.join(format!("{name}.loopproj"))).unwrap();
        }
        let there = |session: &Session| super::columns(session)[1].iter().map(|entry| !entry.dim).collect::<Vec<_>>();
        assert_eq!(there(&session), [false, false]);
        session.show_to(Some(craft_mcp::roots::Roots::new(&[dir.join("inside")], &[]).unwrap()));
        assert_eq!(there(&session), [true, false]);
        session.show_to(None);
        session.execute("file.recent", &json!({"clear": true})).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn welcome_fits_a_narrower_window_and_keeps_the_keyboard_selection() {
        let mut rig = Rig::with(Session::default(), 0.01);
        rig.run("help.welcome", json!({"open": true}));
        let wide = rig.rect("welcome");
        rig.key("ArrowDown");
        rig.set_size(egui::vec2(800.0, 600.0));
        rig.frames(4);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, rig.size());
        let narrow = rig.rect("welcome");
        assert!(narrow.width() < wide.width() && screen.contains_rect(narrow), "{narrow:?} in {screen:?}");
        for key in ["welcome.start.1", "welcome.learn.0", "welcome.onStart"] {
            let target = rig.rect(key);
            assert!(target.is_positive() && narrow.contains_rect(target), "{key} at {target:?} in {narrow:?}");
        }
        rig.key("Enter");
        assert!(!rig.app().session.view.welcome);
        assert!(*rig.app().session.project == (loopcraft_engine::templates::TEMPLATES[0].build)(), "Enter opens the highlighted template");
    }

    #[test]
    fn the_welcome_window_opened_from_help_takes_the_arrows_and_enter() {
        let names = |rig: &Rig| rig.app().session.project.channels.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        let mut wanted = Rig::with(Session::default(), 0.01);
        wanted.run("file.newFromTemplate", json!({"template": "drum-machine-bass"}));
        // Opened by Help ▸ Welcome over a project: the keys reach its Start column at once.
        let mut rig = Rig::with(Session::default(), 0.01);
        rig.run("help.welcome", json!({"open": true}));
        rig.frames(2);
        rig.key("ArrowDown");
        rig.key("Enter");
        assert!(!rig.app().session.view.welcome, "Enter opens the line the arrow moved to");
        assert_eq!(names(&rig), names(&wanted), "the second line is the Drum machine + bass template");
    }
}
