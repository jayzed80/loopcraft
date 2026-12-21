//! The desk behind the windows, and the windows of the workspace's own settings: the file
//! settings (folders, backups), the plugin manager and the background options.
//!
//! Which window is open is the engine's to say (`view.workspace` in `engine.inspect`), and what
//! they show are preferences (see `loopcraft_engine::workspace`); nothing here keeps state of its
//! own but the list of backup files, which is read from disk once a second while it shows.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use egui::{Align2, Color32, Rect, Sense, Ui, pos2, vec2};
use loopcraft_engine::workspace::{self as engine, Backdrop, Backup, Tone, Window};
use loopcraft_engine::{library, prefs};
use loopcraft_project::PluginKind;
use serde_json::json;

use crate::theme as t;
use crate::widgets::{self, LINE};
use crate::{FileDialog, LoopcraftApp, browser, pickers};

/// Height of a settings row, and the width its caption takes.
const ROW: f32 = 30.0;
const CAPTION: f32 = 112.0;
/// The desk's grid.
const CELL: f32 = 32.0;
/// The recovery intervals on offer, in seconds.
const EVERY: [u32; 6] = [5, 15, 30, 60, 120, 300];

/// A tone's colour in the active theme.
fn tone_color(tone: Tone) -> Color32 {
    match tone {
        Tone::Desk => t::WORKSPACE(),
        Tone::Panel => t::WINDOW(),
        Tone::Well => t::INSET(),
        Tone::Deep => t::INSET_DARK(),
        Tone::Accent => widgets::mix(t::WORKSPACE(), t::ACCENT(), 0.16),
        Tone::Mint => widgets::mix(t::WORKSPACE(), t::LED(), 0.14),
    }
}

/// Fills `rect` with `base` in a style; the grid's lines are `cell` apart.
fn paint(p: &egui::Painter, rect: Rect, style: Backdrop, base: Color32, cell: f32) {
    if style == Backdrop::Shade {
        return widgets::shade(p, rect, widgets::tint(base, 0.06), widgets::tint(base, -0.14));
    }
    p.rect_filled(rect, 0.0, base);
    if style == Backdrop::Grid {
        // Towards the text colour: lighter on a dark desk, darker on a light one.
        let (p, ink) = (p.with_clip_rect(rect), t::line(widgets::mix(base, t::TEXT(), 0.09)));
        for n in 1..=(rect.width() / cell) as usize {
            p.vline(rect.left() + n as f32 * cell, rect.y_range(), ink);
        }
        for n in 1..=(rect.height() / cell) as usize {
            p.hline(rect.x_range(), rect.top() + n as f32 * cell, ink);
        }
    }
}

/// The desk behind the docked and floating windows, as View ▸ Background has it.
pub fn desk(p: &egui::Painter, rect: Rect) {
    let (style, tone) = engine::backdrop();
    paint(p, rect, style, tone_color(tone), CELL);
}

/// A plugin's name as the pickers, the browser and the menus show it: a favourite carries a star.
pub fn kind_label(kind: PluginKind) -> Cow<'static, str> {
    if engine::is_favorite(kind) { format!("★ {}", kind.label()).into() } else { kind.label().into() }
}

/// The egui id of a window: each has its own, since egui remembers a window's size by it.
pub fn egui_id(window: Window) -> egui::Id {
    egui::Id::unique(("workspace", window as u8))
}

pub fn show(app: &mut LoopcraftApp, ctx: &egui::Context, workspace: Rect, frame: egui::Frame) {
    let Some(window) = app.session.view.workspace else { return };
    let (title, size) = match window {
        Window::Files => ("File settings", vec2(520.0, 424.0)),
        Window::Plugins => ("Manage plugins", vec2(700.0, 420.0)),
        Window::Background => ("Background", vec2(340.0, 126.0)),
    };
    let open = widgets::window(app, ctx, egui_id(window), title, workspace.center() - size / 2.0, workspace, frame, |app, ui| {
        let area = pickers::well(ui, size);
        match window {
            Window::Files => files(app, ui, area),
            Window::Plugins => plugins(app, ui, area),
            Window::Background => background(app, ui, area),
        }
    });
    if !open {
        app.session.view.workspace = None;
    }
}

/// The next row of a page: its caption on the left; returns the rect its control has.
fn row(p: &egui::Painter, area: Rect, y: &mut f32, caption: &str) -> Rect {
    let row = Rect::from_min_max(pos2(area.left(), *y), pos2(area.right(), *y + ROW - 6.0));
    *y += ROW;
    widgets::label(p, row, caption, 12.0, t::TEXT());
    row.with_min_x(row.left() + CAPTION)
}

/// Cuts a key `width` wide off the right end of `rect`.
fn cut(rect: &mut Rect, width: f32) -> Rect {
    let key = rect.with_min_x(rect.right() - width);
    *rect = rect.with_max_x(key.left() - 6.0);
    key
}

/// A folder: its path in a display (whole in the hint bar) and a key that shows it in the file manager.
fn folder(app: &mut LoopcraftApp, ui: &Ui, id: &str, mut rect: Rect, path: Option<&Path>) {
    let open = cut(&mut rect, 54.0);
    let shown = path.map_or(Cow::Borrowed("Not available"), Path::to_string_lossy);
    widgets::hit(app, ui, &format!("{id}.path"), rect, Sense::hover(), &shown);
    widgets::lcd(ui.painter(), rect, &shown, 11.0, t::TEXT(), Align2::LEFT_CENTER);
    if widgets::text_button(app, ui, &format!("{id}.open"), open, "Open", false, "Show this folder in the file manager")
        && path.is_some()
        && let Err(e) = browser::reveal(&shown)
    {
        app.status = format!("{shown}: {e}");
    }
}

/// A value in a display between a key that lowers it and one that raises it. Returns the step
/// (-1 or 1) a key asked for.
fn stepper(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, shown: &str, hint: &str) -> Option<i32> {
    const KEY: f32 = 24.0;
    let display = Rect::from_min_max(rect.min + vec2(KEY + 6.0, 0.0), pos2(rect.left() + KEY + 6.0 + 132.0, rect.bottom()));
    widgets::lcd(ui.painter(), display, shown, 12.0, t::TEXT(), Align2::CENTER_CENTER);
    let mut asked = None;
    for (name, caption, left, step) in [("less", "−", rect.left(), -1), ("more", "+", display.right() + 6.0, 1)] {
        let key = Rect::from_min_size(pos2(left, rect.top()), vec2(KEY, rect.height()));
        if widgets::text_button(app, ui, &format!("{id}.{name}"), key, caption, false, hint) {
            asked = Some(step);
        }
    }
    asked
}

/// A list set into the page; `empty` says what it would hold while it holds nothing.
fn listing(app: &mut LoopcraftApp, ui: &mut Ui, id: &str, rect: Rect, count: usize, empty: &str, line: impl FnMut(&mut LoopcraftApp, &Ui, usize, Rect)) {
    widgets::sunken(ui.painter(), rect, 3.0, t::INSET_DARK());
    if count == 0 {
        widgets::label(ui.painter(), Rect::from_min_size(rect.min + vec2(10.0, 2.0), vec2(rect.width() - 20.0, LINE)), empty, 12.0, t::TEXT_DIM());
    }
    widgets::list(app, ui, id, rect.shrink(2.0), count, line);
}

/// The backup files, read again when the list is a second old.
fn backups(ui: &Ui, now: f64) -> Arc<Vec<Backup>> {
    let id = egui::Id::unique("workspace.backups");
    if let Some((read, list)) = ui.data(|d| d.get_temp::<(f64, Arc<Vec<Backup>>)>(id))
        && (now - read).abs() < 1.0
    {
        return list;
    }
    let list = Arc::new(engine::backups());
    ui.data_mut(|d| d.insert_temp(id, (now, list.clone())));
    list
}

/// Options ▸ File settings: where LoopCraft keeps its files, the folders the browser searches,
/// how often unsaved work is copied, and the backups of saved projects.
fn files(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect) {
    let p = ui.painter().clone();
    let prefs = app.session.prefs();
    let mut y = area.top();
    folder(app, ui, "files.data", row(&p, area, &mut y, "User data"), engine::data_folder().as_deref());

    let mut backup = row(&p, area, &mut y, "Backup folder");
    if widgets::text_button(app, ui, "files.backup.choose", cut(&mut backup, 64.0), "Choose…", false, "Keep the backups in another folder")
        && let Some(path) = app.pick(FileDialog::ExportFolder)
    {
        app.exec("options.set", json!({"backup_folder": path}));
    }
    if !prefs.workspace.backup_folder.is_empty()
        && widgets::text_button(app, ui, "files.backup.default", cut(&mut backup, 58.0), "Default", false, "Keep the backups in the user data folder again")
    {
        app.exec("options.set", json!({"backup_folder": ""}));
    }
    folder(app, ui, "files.backup", backup, engine::backup_folder().as_deref());

    let keep = prefs.workspace.backups_keep;
    let kept = if keep == 0 { "None".to_string() } else { format!("{keep} of each project") };
    let hint = "How many earlier saves of each project stay in the backup folder";
    if let Some(step) = stepper(app, ui, "files.keep", row(&p, area, &mut y, "Backups kept"), &kept, hint) {
        app.exec("options.set", json!({"backups_keep": keep.saturating_add_signed(step).min(engine::MAX_BACKUPS)}));
    }
    let secs = prefs.autosave_secs;
    let every = if secs < 60 { format!("Every {secs} seconds") } else { format!("Every {} min", secs / 60) };
    if let Some(step) = stepper(app, ui, "files.autosave", row(&p, area, &mut y, "Recovery copy"), &every, "How often unsaved work is copied for recovery") {
        let at = EVERY.iter().position(|s| *s >= secs).unwrap_or(EVERY.len() - 1);
        let next = EVERY.get(at.saturating_add_signed(step as isize)).or(EVERY.get(at)).copied();
        app.exec("options.set", json!({"autosave_secs": next}));
    }

    let mut head = row(&p, area, &mut y, "Search folders");
    if widgets::text_button(app, ui, "files.folders.add", cut(&mut head, 92.0), "Add folder…", false, "Add a folder to the browser")
        && let Some(path) = app.pick(FileDialog::ExportFolder)
    {
        app.exec("browser.addFolder", json!({"path": path}));
    }
    widgets::label(&p, head, "What the browser lists and searches", 11.0, t::TEXT_DIM());
    let folders = library::folders();
    let list = Rect::from_min_max(pos2(area.left(), y), pos2(area.right(), y + 3.0 * LINE + 4.0));
    y = list.bottom() + 8.0;
    listing(app, ui, "files.folders", list, folders.len(), "No folders yet.", |app, ui, n, mut line| {
        let Some(path) = folders.get(n) else { return };
        let remove = cut(&mut line, 62.0).shrink2(vec2(0.0, 2.0));
        if widgets::text_button(app, ui, &format!("files.folder{n}.remove"), remove, "Remove", false, "Take this folder out of the browser") {
            app.exec("browser.removeFolder", json!({"path": path}));
        }
        widgets::label(ui.painter(), line.shrink2(vec2(8.0, 0.0)), path, 12.0, t::TEXT());
    });

    widgets::label(&p, Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), LINE)), "Backups, newest first", 12.0, t::TEXT());
    let saved = backups(ui, app.now);
    let list = Rect::from_min_max(pos2(area.left(), y + LINE), area.max);
    listing(app, ui, "files.backups", list, saved.len(), "None yet: each save keeps the version it replaces.", |app, ui, n, line| {
        let Some(backup) = saved.get(n) else { return };
        if pickers::row(app, ui, &format!("files.backup{n}"), line, false, "Open this backup as a new, unsaved project").clicked() {
            // Opening one throws the open project away: unsaved work is asked about first.
            app.invoke_with("file.restoreBackup", json!({"name": backup.name}));
        }
        let when = backup.saved.split_once(' ').map_or_else(|| backup.saved.clone(), |(date, time)| format!("{date}  {} UTC", time.replace('-', ":")));
        pickers::pair(ui.painter(), line, &backup.project, &when);
    });
}

/// Options ▸ Manage plugins: every instrument and effect with a star (listed first) and a light
/// (lit while it is on offer in the pickers, the browser and the menus).
fn plugins(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect) {
    let (built_in, installed) = area.split_left_right_at_x(area.left() + 300.0);
    built_ins(app, ui, built_in.with_max_x(built_in.right() - 12.0));
    installed_plugins(app, ui, installed);
}

/// LoopCraft's own instruments and effects: each offered or not, and a favourite or not.
fn built_ins(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect) {
    let options = prefs::stored().workspace;
    let (head, lines) = area.split_top_bottom_at_y(area.top() + LINE);
    widgets::label(ui.painter(), head, "Built-in (★ listed first)", 11.0, t::TEXT_DIM());
    ui.painter().text(head.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, "on offer", t::font(11.0), t::TEXT_DIM());
    widgets::list(app, ui, "plugins.list", lines, PluginKind::ALL.len(), |app, ui, n, mut line| {
        let Some(kind) = PluginKind::ALL.get(n) else { return };
        let (id, favorite, hidden) = (kind.id(), options.favorite_plugins.contains(kind.id()), options.hidden_plugins.contains(kind.id()));
        let lamp = cut(&mut line, LINE);
        if widgets::led(app, ui, &format!("plugins.{id}.shown"), lamp, !hidden, "Offer this plugin in the pickers, the browser and the menus").clicked() {
            app.exec("options.plugins", json!({"kind": id, "hidden": !hidden}));
        }
        let (star, name) = line.split_left_right_at_x(line.left() + LINE);
        let resp = widgets::hit(app, ui, &format!("plugins.{id}.favorite"), star, Sense::click(), "List this plugin first");
        let ink = if favorite { t::ACCENT() } else { t::TEXT_DIM().gamma_multiply(0.35 + 0.4 * widgets::hover(ui.painter(), &resp)) };
        ui.painter().text(star.center(), Align2::CENTER_CENTER, "★", t::font(14.0), ink);
        if resp.clicked() {
            app.exec("options.plugins", json!({"kind": id, "favorite": !favorite}));
        }
        pickers::pair(ui.painter(), name, kind.label(), if kind.is_generator() { "Instrument" } else { "Effect" });
    });
}

/// The plugins installed on the computer, each offered or not and a favourite or not; the folders
/// of one's own they are looked for in besides the standard ones; and a look for them again.
fn installed_plugins(app: &mut LoopcraftApp, ui: &mut Ui, area: Rect) {
    let list = loopcraft_engine::hosting::installed_plugins();
    let options = prefs::stored().workspace;
    let folders = options.plugin_folders.clone();
    let shown = folders.len().min(4);
    let foot = 3.0 * LINE + shown as f32 * LINE;
    let (head, rest) = area.split_top_bottom_at_y(area.top() + LINE);
    let (lines, below) = rest.split_top_bottom_at_y((rest.bottom() - foot).max(rest.top() + LINE));
    widgets::label(ui.painter(), head, "Installed (CLAP and VST3)", 11.0, t::TEXT_DIM());
    ui.painter().text(head.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, "on offer", t::font(11.0), t::TEXT_DIM());
    if list.is_empty() {
        widgets::label(ui.painter(), lines.with_max_y(lines.top() + LINE), "No installed plugins were found yet.", 12.0, t::TEXT_DIM());
    }
    widgets::list(app, ui, "plugins.installed", lines, list.len(), |app, ui, n, mut line| {
        let Some(found) = list.get(n) else { return };
        let key = found.key();
        let (favorite, hidden) = (options.favorite_installed.contains(&key), options.hidden_installed.contains(&key));
        let lamp = cut(&mut line, LINE);
        if widgets::led(app, ui, &format!("plugins.installed.{n}.shown"), lamp, !hidden, "Offer this plugin in the plugin picker").clicked() {
            app.exec("options.plugins", json!({"installed": n, "hidden": !hidden}));
        }
        let (star, name) = line.split_left_right_at_x(line.left() + LINE);
        let resp = widgets::hit(app, ui, &format!("plugins.installed.{n}.favorite"), star, Sense::click(), "List this plugin first");
        let ink = if favorite { t::ACCENT() } else { t::TEXT_DIM().gamma_multiply(0.35 + 0.4 * widgets::hover(ui.painter(), &resp)) };
        ui.painter().text(star.center(), Align2::CENTER_CENTER, "★", t::font(14.0), ink);
        if resp.clicked() {
            app.exec("options.plugins", json!({"installed": n, "favorite": !favorite}));
        }
        let made = if found.vendor.is_empty() { found.format.label().to_string() } else { format!("{} · {}", found.vendor, found.format.label()) };
        pickers::pair(ui.painter(), name, &found.name, &made);
    });

    // The folders of one's own, each with its button to drop it: four rows show, the rest scroll.
    let y = below.top() + 6.0;
    let p = ui.painter().clone();
    widgets::label(&p, Rect::from_min_max(pos2(below.left(), y), pos2(below.right(), y + LINE)), "Also look in", 11.0, t::TEXT_DIM());
    let rows = Rect::from_min_size(pos2(below.left(), y + LINE), vec2(below.width(), shown as f32 * LINE));
    widgets::list(app, ui, "plugins.folders", rows, folders.len(), |app, ui, n, mut line| {
        let Some(folder) = folders.get(n) else { return };
        let drop = cut(&mut line, LINE).shrink2(vec2(0.0, 1.0));
        widgets::label(ui.painter(), line, folder, 12.0, t::TEXT());
        if widgets::text_button(app, ui, &format!("plugins.folder.{n}.remove"), drop, "×", false, "Stop looking in this folder") {
            app.exec("plugin.folders", json!({"remove": folder}));
        }
    });
    // Add a folder, look again, and what the last look found.
    let buttons = Rect::from_min_max(pos2(below.left(), below.bottom() - LINE), below.max);
    let (add, rest) = buttons.split_left_right_at_x(buttons.left() + 110.0);
    let (rescan, status) = rest.split_left_right_at_x(rest.left() + 90.0);
    if widgets::text_button(
        app,
        ui,
        "plugins.addFolder",
        add.shrink2(vec2(2.0, 1.0)),
        "Add folder…",
        false,
        "Look for installed plugins in a folder of your own too",
    ) && let Some(folder) = app.pick(crate::FileDialog::PluginFolder)
        && app.exec("plugin.folders", json!({"add": folder})).is_some()
    {
        app.exec("plugin.rescan", json!({}));
    }
    let scan = loopcraft_engine::hosting::scan_status();
    if widgets::text_button(
        app,
        ui,
        "plugins.rescan",
        rescan.shrink2(vec2(2.0, 1.0)),
        "Rescan",
        scan.busy,
        "Look for installed plugins again: each file is opened by a process of its own, so a plugin that crashes is only left out",
    ) {
        app.exec("plugin.rescan", json!({}));
    }
    let said = match (scan.busy, scan.looked, scan.skipped.len()) {
        (true, ..) => "Looking for plugins…".to_string(),
        (false, false, _) => String::new(),
        (false, true, 0) => format!("{} found", list.len()),
        (false, true, left) => format!("{} found, {left} left out", list.len()),
    };
    let hint = match scan.skipped.is_empty() {
        true => "What the last look for installed plugins found".to_string(),
        false => format!("Left out:\n{}", scan.skipped.join("\n")),
    };
    widgets::hit(app, ui, "plugins.scanStatus", status, Sense::hover(), &hint);
    widgets::label(&p, status.shrink2(vec2(8.0, 0.0)), &said, 11.5, t::TEXT_DIM());
}

/// A swatch that can be picked: `fill` paints it, and the one in use wears the accent.
fn swatch(app: &mut LoopcraftApp, ui: &Ui, id: &str, rect: Rect, current: bool, hint: &str, fill: impl FnOnce(&egui::Painter, Rect)) -> bool {
    let resp = widgets::hit(app, ui, id, rect, Sense::click(), hint);
    let p = ui.painter();
    fill(p, rect.shrink(1.0));
    let lit = widgets::hover(p, &resp);
    let edge = if current { egui::Stroke::new(2.0, t::ACCENT()) } else { t::line(widgets::mix(t::BORDER(), t::TEXT(), 0.5 * lit)) };
    p.rect_stroke(rect, 3.0, edge, egui::StrokeKind::Inside);
    resp.clicked()
}

/// View ▸ Background: how the desk is painted, and in which of the theme's tones.
fn background(app: &mut LoopcraftApp, ui: &Ui, area: Rect) {
    let p = ui.painter().clone();
    let (style, tone) = engine::backdrop();
    let mut y = area.top();
    let cells = |rect: Rect, count: usize, n: usize| {
        let width = (rect.width() + 6.0) / count as f32;
        Rect::from_min_size(pos2(rect.left() + width * n as f32, rect.top()), vec2(width - 6.0, rect.height()))
    };
    let styles = row(&p, area, &mut y, "Style").with_max_y(y + 18.0);
    y = styles.bottom() + 10.0;
    for (n, option) in Backdrop::ALL.into_iter().enumerate() {
        let (id, cell) = (option.id(), cells(styles, Backdrop::ALL.len(), n));
        if swatch(app, ui, &format!("background.style.{id}"), cell, option == style, "How the desk behind the windows is painted", |p, rect| {
            paint(p, rect, option, tone_color(tone), 8.0);
            p.text(rect.center(), Align2::CENTER_CENTER, id.to_uppercase(), t::font(11.0), t::TEXT());
        }) {
            app.exec("view.background", json!({"style": id}));
        }
    }
    let tones = row(&p, area, &mut y, "Tone");
    for (n, option) in Tone::ALL.into_iter().enumerate() {
        let (id, cell) = (option.id(), cells(tones, Tone::ALL.len(), n));
        if swatch(app, ui, &format!("background.tone.{id}"), cell, option == tone, &format!("The desk's colour: {id}, as the theme has it"), |p, rect| {
            p.rect_filled(rect, 2.0, tone_color(option));
        }) {
            app.exec("view.background", json!({"tone": id}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopcraft_engine::Session;

    /// Only looks: the preferences are one per process, and the settings tests change them.
    #[test]
    fn the_windows_show_their_controls_and_grouped_clips_follow_one_another() {
        let mut session = Session::default();
        session.view.browser = false;
        for start in [0, 384, 768] {
            session.execute("playlist.addClip", &json!({"start": start})).unwrap();
        }
        session.execute("playlist.group", &json!({"clips": [0, 2]})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_eframe(|_| LoopcraftApp::new(session));
        let shown = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>, command: &str, ids: &[&str]| {
            h.state_mut().session.execute(command, &json!({"open": true})).unwrap();
            h.run_steps(3);
            let on_screen: Vec<&str> = h.state().last_widgets.iter().map(|(id, _)| id.as_str()).collect();
            assert!(ids.iter().all(|id| on_screen.contains(id)), "{command}: {ids:?} in {on_screen:?}");
        };
        shown(&mut h, "options.files", &["files.data.open", "files.backup.choose", "files.keep.less", "files.autosave.more", "files.folders.add"]);
        shown(&mut h, "options.plugins", &["plugins.sampler.favorite", "plugins.sampler.shown"]);
        shown(&mut h, "view.background", &["background.style.grid", "background.tone.mint", "background.tone.desk"]);

        // A click on one clip of a group selects the group.
        h.state_mut().session.view.workspace = None;
        h.state_mut().session.view.arrange.tool = crate::playlist::Tool::Select;
        h.run_steps(2);
        let at = h.state().last_widgets.iter().rev().find(|(id, _)| id == "playlist.clip0").unwrap().1.center() + vec2(0.0, 6.0);
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        }
        h.run_steps(3);
        assert_eq!(h.state().playlist.selected, [0, 2]);
    }

    #[test]
    fn every_plugin_folder_is_listed_with_its_remove_button() {
        crate::rig::scratch_data();
        let mut rig = crate::rig::Rig::with(Session::default(), 1.0 / 60.0);
        let dir = std::env::temp_dir().join(format!("loopcraft-plugin-folders-{}", std::process::id()));
        for n in 0..6 {
            let folder = dir.join(format!("f{n}"));
            std::fs::create_dir_all(&folder).unwrap();
            rig.run("plugin.folders", json!({"add": folder.to_string_lossy()}));
        }
        rig.run("options.plugins", json!({"open": true}));
        rig.frames(4);
        let shown = |rig: &crate::rig::Rig, n: usize| {
            let app = rig.app();
            app.last_widgets.iter().rposition(|(id, _)| *id == format!("plugins.folder.{n}.remove")).is_some_and(|at| !app.last_clipped.contains(&at))
        };
        assert!((0..4).all(|n| shown(&rig, n)) && !shown(&rig, 5), "four rows show, the rest scroll");

        // The wheel over the list brings the last ones into sight, and their button drops them.
        let over = rig.rect("plugins.folder.0.remove").center();
        for _ in 0..10 {
            if shown(&rig, 5) {
                break;
            }
            rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": -60.0}));
            rig.frames(4);
        }
        assert!(shown(&rig, 4) && shown(&rig, 5), "the wheel scrolls to the sixth folder");
        rig.click("plugins.folder.5.remove");
        let left = prefs::stored().workspace.plugin_folders;
        assert_eq!(left.len(), 5);
        assert!(!left.iter().any(|f| f.ends_with("f5")), "{left:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
