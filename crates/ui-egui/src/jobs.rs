//! The render strip: a small panel in the corner of the workspace, there while an export or a
//! bounce runs in the background and until what it came to has been read. A running job has a
//! bar, what it is at, how long it has been at it and Cancel (`jobs.<id>.cancel`); one that has
//! ended says so, with its folder (`jobs.done.<id>.reveal` shows the file there) or why it failed,
//! until it is dismissed (`jobs.done.<id>.dismiss`). The jobs themselves are the session's
//! (`jobs` in `inspect`, `job.list`): this carries them on once a frame and lists them.

use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, Sender, channel};

use craft::behavior::{Buttons, PointerButton};
use craft::timeline::ui::{RenderItemId, RenderQueueEvent, RenderQueueItem, RenderQueueList, RenderQueueStyle, RenderStatus};
use craft::ui::buttons::Button;
use craft::ui::choice::GroupStyle;
use craft::ui::contract::FieldLayout;
use craft::ui::contract::{
    Bind, BindMut, Common, Component, Container, ContainerProps, Cx, Gap, LeastWidth, Mount, Overlay, Pad, Props as _, Role, Scroll, Show as _,
    ShowContainer as _, Sizing, toast,
};
use craft::ui::display::{Elide, Text};
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::runtime::env::Env;
use craft::ui::style::{StyleCx, SurfaceKind};
use egui::Ui;
use loopcraft_engine::jobs::Finished;
use serde_json::Value;

use crate::LoopcraftApp;

/// Seconds a job that ended well stays up by itself; one that failed stays until dismissed.
const SHOWN_SECS: f64 = 20.0;

/// The errors of reveal jobs, which end on another thread: `show` takes them into the status line.
#[cfg(not(target_arch = "wasm32"))]
struct Reveals {
    sender: Sender<String>,
    receiver: Receiver<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for Reveals {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Reveals { sender, receiver }
    }
}

#[derive(Default)]
pub(crate) struct State {
    /// How many ended jobs have been taken up as notices.
    told: u64,
    /// Jobs that have ended and not been dismissed, each with when it ended.
    notices: Vec<(Finished, f64)>,
    /// When each running job was first seen.
    started: Vec<(u64, f64)>,
    /// What was asked for while jobs ran and waits for them (opening another project, leaving).
    pub after: Option<crate::dialogs::Waiting>,
    /// What the reveal jobs report.
    #[cfg(not(target_arch = "wasm32"))]
    reveals: Reveals,
    /// What a test's app would have shown in the file manager.
    #[cfg(test)]
    pub revealed: Vec<PathBuf>,
}

/// The file a finished job is shown by: the one it wrote, or the first of several.
fn file_of(result: &Value) -> Option<&str> {
    result["path"].as_str().or_else(|| result["files"][0].as_str())
}

/// The MIDI dialog can still change or cancel the queued import. Craft reports a press and
/// its release on separate passes, even when they arrive in one batch. Let the dialog apply
/// the release before running a command with its old settings.
fn ready_to_resume(ctx: &egui::Context, id: &str) -> bool {
    if id != "file.importMidi" {
        return true;
    }
    let input = craft::ui::runtime::pointer::press_state(ctx);
    if input.press.is_some_and(|press| press.button == PointerButton::Primary) {
        ctx.request_repaint();
        return false;
    }
    !input.buttons.contains(Buttons::PRIMARY)
}

/// Carries the jobs on and shows the render-queue strip while there is a row, over the workspace
/// region `ui.max_rect()`.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut egui::Ui) {
    app.session.poll_jobs();
    #[cfg(not(target_arch = "wasm32"))]
    while let Ok(text) = app.jobs.reveals.receiver.try_recv() {
        app.status = text;
    }
    let now = app.now;
    let running = if app.session.jobs.busy() { app.session.jobs() } else { Vec::new() };
    let jobs = &app.session.jobs;
    let fresh = (jobs.ended - app.jobs.told).min(jobs.finished.len() as u64) as usize;
    app.jobs.told = jobs.ended;
    app.jobs.notices.extend(jobs.finished.iter().skip(jobs.finished.len() - fresh).map(|ended| (ended.clone(), now)));
    app.jobs.notices.retain(|(ended, at)| ended.result.is_err() || now - at < SHOWN_SECS);
    app.jobs.started.retain(|(id, _)| running.iter().any(|job| job.id == *id));
    if running.is_empty()
        && let Some(waiting) = app.jobs.after.take_if(|waiting| ready_to_resume(ui.ctx(), &waiting.then.0))
    {
        waiting.run(app, |app, (id, params)| app.invoke_with(&id, params));
    }
    if running.is_empty() && app.jobs.notices.is_empty() {
        return;
    }
    // A worker's progress shows as it goes, and where there are no threads a frame is what moves a job.
    if running.is_empty() {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    } else {
        ui.ctx().request_repaint();
    }

    let mut items = Vec::with_capacity(running.len() + app.jobs.notices.len());
    for job in &running {
        if !app.jobs.started.iter().any(|(id, _)| *id == job.id) {
            app.jobs.started.push((job.id, now));
        }
        let began = app.jobs.started.iter().find(|(id, _)| *id == job.id).map_or(now, |(_, began)| *began);
        let elapsed = (now - began).max(0.0) as u32;
        let percent = if job.stage == "Rendering" { format!(" {:.0}%", job.progress * 100.0) } else { String::new() };
        let detail = format!("{}{percent}  {}:{:02}", job.stage, elapsed / 60, elapsed % 60);
        items.push(
            RenderQueueItem::new(RenderItemId::new(job.id), job.label.clone(), "", "", RenderStatus::working(Some(job.progress.clamp(0.0, 1.0)), detail))
                .automation_key(format!("jobs.{}", job.id)),
        );
    }
    for (ended, _) in &app.jobs.notices {
        let id = RenderItemId::new(ended.id);
        let key = format!("jobs.done.{}", ended.id);
        items.push(match &ended.result {
            Ok(result) => {
                if warned(result).next().is_some() {
                    continue;
                }
                RenderQueueItem::new(id, ended.label.clone(), folder(result), "", RenderStatus::Done)
                    .revealable(cfg!(not(target_arch = "wasm32")) && file_of(result).is_some())
                    .automation_key(key)
            }
            Err(why) => RenderQueueItem::new(id, ended.label.clone(), "", "", RenderStatus::failed(why.clone(), None)).automation_key(key),
        });
    }

    for event in notices(ui, &items, &app.jobs.notices) {
        match event {
            RenderQueueEvent::Cancel(id) => {
                if let Some(job) = running.iter().find(|job| RenderItemId::new(job.id) == id) {
                    let _ = app.session.cancel_jobs(Some(job.id));
                }
            }
            RenderQueueEvent::Reveal(id) => {
                let file = app
                    .jobs
                    .notices
                    .iter()
                    .find(|(ended, _)| RenderItemId::new(ended.id) == id)
                    .and_then(|(ended, _)| ended.result.as_ref().ok())
                    .and_then(file_of)
                    .map(PathBuf::from);
                if let Some(file) = file {
                    reveal(app, ui, &file);
                }
            }
            RenderQueueEvent::Remove(id) => app.jobs.notices.retain(|(ended, _)| RenderItemId::new(ended.id) != id),
            _ => {}
        }
    }
}

/// Shows `path` in the file manager as a job of the frame's host, where whoever asks may see it
/// ([`Session::to_reveal`](loopcraft_engine::Session::to_reveal)). An error goes to the status line
/// as `Show in file manager: {e}`, and under an isolated scope nothing opens.
pub(crate) fn reveal(app: &mut LoopcraftApp, ui: &egui::Ui, path: &Path) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = match app.session.to_reveal(path) {
            Ok(path) => path,
            Err(e) => return app.status = format!("Show in file manager: {e}"),
        };
        // A test's state does not include the desktop: nothing may open a real file manager.
        if loopcraft_engine::scope::isolated() {
            #[cfg(test)]
            app.jobs.revealed.push(path);
            return;
        }
        let sender = app.jobs.reveals.sender.clone();
        let ctx = ui.ctx().clone();
        let job: Box<dyn FnOnce() + Send> = Box::new(move || {
            if let Err(e) = craft::platform::open::reveal(&path) {
                let _ = sender.send(format!("Show in file manager: {e}"));
                ctx.request_repaint();
            }
        });
        match craft::ui::runtime::env::Env::of(ui).view().host() {
            Some(host) => host.jobs().spawn("reveal", job),
            None => craft::host::default_jobs().spawn("reveal", job),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (ui, path);
        app.status = "Opening the file manager requires the desktop app".into();
    }
}

/// What a job that ended well warns of, each warning on its own: a bounce that left a file as it
/// was, the installed plugins an export could not play.
fn warned(result: &Value) -> impl Iterator<Item = &str> {
    let warnings = result["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str);
    result["warning"].as_str().into_iter().chain(warnings)
}

/// The folder of what a job that ended well wrote.
fn folder(result: &Value) -> String {
    let folder = file_of(result).and_then(|file| std::path::Path::new(file).parent());
    folder.map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A job can finish with several warnings. Keep them together with its output folder
/// and actions, in a scrollable notice when they outgrow the ordinary render row.
#[derive(craft::ui::contract::Component)]
#[component(container, unregistered)]
struct Notices {
    #[common]
    common: Common,
    #[container]
    props: ContainerProps,
    open: Bind<'static, bool>,
}

impl Component for Notices {
    const ROLE: Role = Role::None;
    type Style = GroupStyle;
    type Output = egui::Response;

    fn style(_: &StyleCx<'_>, _: NoticesStyleKey) -> GroupStyle {
        GroupStyle::default()
    }

    fn sense(&self) -> craft::behavior::Sense {
        craft::behavior::Sense::empty()
    }

    fn finish(self, cx: Cx<'_, Self>) -> egui::Response {
        cx.response.clone()
    }
}

impl Container for Notices {
    fn open(&mut self) -> Option<BindMut<'_, bool>> {
        Some(self.open.reborrow())
    }
}

const WIDTH: u16 = 400;

/// Divide the available height among pending notices. If even a few lines each would
/// overflow, scroll the whole tray and reveal a complete notice when focus changes.
fn notices(ui: &mut Ui, items: &[RenderQueueItem], finished: &[(Finished, f64)]) -> Vec<RenderQueueEvent> {
    let env = Env::of(ui);
    let body = ui.max_rect();
    let width = LeastWidth::Points(WIDTH);
    let line = env.tokens.size.control.sm;
    let available = (body.height() - line).max(line);
    let mut events = Vec::new();
    let mut warnings = Vec::new();
    for (job, _) in finished {
        if let Ok(result) = &job.result {
            let list: Vec<_> = warned(result).collect();
            if !list.is_empty() {
                warnings.push((job, result, list));
            }
        }
    }
    if warnings.is_empty() {
        return RenderQueueList::new("Background jobs", items, Bind::kept()).style(RenderQueueStyle::Strip).corner(body).show(ui).events;
    }
    let height = (available / (warnings.len() + items.len()) as f32 - line * 3.0).clamp(line * 3.0, line * 16.0);
    let props = ContainerProps::new()
        .mount(Mount::Layer(Overlay::toast(body, toast::corner(&env)).fit(craft::ui::contract::overlay::OverlayFit::Content).most_width(width)))
        .surface(SurfaceKind::Floating)
        .pad(Pad::Control)
        .sizing(Sizing::Content)
        .least_width(width);
    Notices { common: Common::new(), props, open: Bind::given(true) }.show(ui, |ui, _| {
        let room = ((line * 3.0 + height) * warnings.len() as f32 + items.len() as f32 * line * 3.0).min(available);
        // Each notice is a single scroll unit. Revealing only a focused button can
        // leave its heading above the viewport or the final warning below it.
        Stack::new().fill_width().room_height(room).scroll(Scroll::vertical().strips()).label("Background jobs").show(ui, |ui, _| {
            if !items.is_empty() {
                let out = RenderQueueList::new("Render queue", items, Bind::kept()).style(RenderQueueStyle::Strip).show(ui);
                events.extend(out.events);
            }
            for (job, result, list) in &warnings {
                Field::new(format!("{}: done", job.label)).layout(FieldLayout::Above).automation_key(format!("jobs.done.{}", job.id)).show(ui, |ui, _| {
                    Stack::new().fill_width().gap(Gap::Tight).show(ui, |ui, _| {
                        warning_notice(ui, job, result, list, height, line, &mut events);
                    })
                });
            }
        });
    });
    events
}

fn warning_notice(ui: &mut Ui, job: &Finished, result: &Value, warnings: &[&str], height: f32, line: f32, events: &mut Vec<RenderQueueEvent>) {
    let key = format!("jobs.done.{}", job.id);
    let id = RenderItemId::new(job.id);
    Stack::new().fill_width().room_height(height).scroll(Scroll::vertical()).show(ui, |ui, _| {
        crate::widgets::History::new(ui, warnings.join("\n"), line)
            .label("Export warnings")
            .automation_key(format!("{key}.warnings"))
            .tooltip("Export warnings: use arrows, Page Up, Page Down, Home and End to scroll")
            .read_only(true)
            .show(ui, |ui, _| {
                for (n, text) in warnings.iter().enumerate() {
                    Text::new((*text).to_owned()).sizing(Sizing::FillWidth).automation_key(format!("{key}.warning.{n}")).show(ui);
                }
            });
    });
    Row::new().fill_width().center_line().show(ui, |ui, _| {
        Text::new(folder(result)).sizing(Sizing::FillWidth).elide(Elide::Path).show(ui);
        if cfg!(not(target_arch = "wasm32"))
            && file_of(result).is_some()
            && Button::new("Show in folder").automation_key(format!("{key}.reveal")).show(ui).clicked()
        {
            events.push(RenderQueueEvent::Reveal(id));
        }
        if Button::new("Dismiss").automation_key(format!("{key}.dismiss")).show(ui).clicked() {
            events.push(RenderQueueEvent::Remove(id));
        }
    });
}

#[cfg(test)]
mod tests {
    use egui::{Rect, Vec2, vec2};
    use loopcraft_engine::Session;
    use loopcraft_engine::jobs::Finished;
    use serde_json::{Value, json};

    use super::WIDTH;
    use crate::rig::Rig;
    use crate::tests_journeys::on;
    fn toolbar_bottom(rig: &Rig) -> f32 {
        rig.rect("pattern.picker").bottom()
    }

    /// The app once exports have ended together with `results`, numbered from 1, their notices
    /// in the render strip.
    fn ended(results: Vec<Value>) -> Rig {
        ended_in(results, vec2(1400.0, 900.0), 1.0)
    }

    /// As [`ended`], in an app window `size` pixels big at an interface scale of `scale`.
    fn ended_in(results: Vec<Value>, size: Vec2, scale: f32) -> Rig {
        let mut session = Session::default();
        crate::rig::tiled(&mut session);
        let mut rig = Rig::sized(session, 1.0 / 60.0, size / scale, scale, |app| app);
        let jobs = &mut rig.h.state_mut().session.jobs;
        for (id, result) in (1..).zip(results) {
            jobs.finished.push(Finished { id, label: format!("Export song {id}.wav"), result: Ok(result) });
            jobs.ended += 1;
        }
        rig.frames(3);
        rig
    }

    /// Sixty warnings, more than a notice has room for.
    fn many() -> Vec<String> {
        (0..60).map(|n| format!("channel \"Lead {n}\": Surge XT (VST3) is not loaded, so the channel is silent in this render")).collect()
    }

    /// Each text the last frame drew: what it says, where it lies and what it was clipped to.
    fn drawn(rig: &Rig) -> Vec<(String, Rect, Rect)> {
        let shapes = rig.h.output().shapes.iter();
        let texts = shapes.filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.galley.rect.translate(text.pos.to_vec2()), shape.clip_rect)),
            _ => None,
        });
        texts.collect()
    }

    #[test]
    fn every_warning_of_an_export_is_drawn_whole_in_its_notice() {
        let why = "this build does not host installed plugins: render from the desktop app to hear them";
        let missed: Vec<String> = ["Lead", "Pad", "Bass", "Strings"]
            .iter()
            .map(|name| format!("channel \"{name}\": Surge XT (VST3) is not loaded, so the channel is silent in this render ({why})"))
            .collect();
        let rig = ended(vec![json!({"path": "/songs/song.wav", "warnings": missed})]);
        let drawn = drawn(&rig);
        // Each warning is drawn on its own, wrapped to the strip and nowhere cut off, so the first
        // reason and the last plugin are read as much as the rest.
        for (n, warning) in missed.iter().enumerate() {
            let (_, at, clip) = drawn.iter().find(|(text, ..)| text == warning).unwrap_or_else(|| panic!("warning {n} is not drawn whole: {drawn:?}"));
            assert!(clip.contains_rect(*at) && at.width() < f32::from(WIDTH) && at.top() > toolbar_bottom(&rig), "warning {n} is cut off: {at:?} in {clip:?}");
            assert!(rig.has(&format!("jobs.done.1.warning.{n}")));
        }
        // The folder keeps its place beside the buttons.
        assert!(drawn.iter().any(|(text, ..)| text == "/songs") && rig.has("jobs.done.1.dismiss"));

        // However many there are, the notice stays on screen: the warnings past its room scroll.
        let rig = ended(vec![json!({"path": "/songs/song.wav", "warnings": many()})]);
        assert!(rig.rect("jobs.done.1").top() > toolbar_bottom(&rig) && rig.has("jobs.done.1.warning.0") && rig.has("jobs.done.1.dismiss"));
    }

    #[test]
    fn the_keyboard_reaches_the_last_warning_of_a_long_list() {
        let mut rig = ended(vec![json!({"path": "/songs/song.wav", "warnings": many()})]);
        let (list, first, last) = ("jobs.done.1.warnings", "jobs.done.1.warning.0", "jobs.done.1.warning.59");
        let seen = |rig: &Rig, id: &str| rig.rect(list).contains(rig.rect(id).center());
        // From Dismiss, Shift+Tab goes back through the notice to its warnings.
        rig.send("ui.focus", json!({"id":"jobs.done.1.dismiss"}));
        rig.frames(2);
        let mut went = Vec::new();
        while on(&rig) != list {
            went.push(on(&rig));
            rig.send("ui.key", json!({"key": "Tab", "shift": true}));
            assert!(went.len() < 6, "Shift+Tab never reaches the warnings: {went:?}");
        }
        assert!(seen(&rig, first) && !seen(&rig, last));
        // End scrolls to the last warning, Home back to the first, the arrows and Page keys between.
        rig.key("End");
        assert!(seen(&rig, last) && !seen(&rig, first), "End does not bring the last warning into sight");
        rig.key("Home");
        assert!(seen(&rig, first) && !seen(&rig, last));
        rig.key("PageDown");
        rig.key("ArrowDown");
        assert!(!seen(&rig, first));
        rig.key("ArrowUp");
        rig.key("PageUp");
        assert!(seen(&rig, first));
        // Tab goes on to the notice's buttons.
        rig.key("Tab");
        assert_eq!(on(&rig), "jobs.done.1.reveal");
    }

    #[test]
    fn long_notices_that_end_together_share_the_workspace() {
        let notice = || json!({"path": "/songs/song.wav", "warnings": many()});
        let rig = ended(vec![notice(), notice()]);
        let bottom = rig.h.ctx.content_rect().bottom();
        // Every notice's heading and Dismiss are in the workspace, and each shows its warnings.
        for id in [1, 2] {
            let (heading, dismiss) = (rig.rect(&format!("jobs.done.{id}")), rig.rect(&format!("jobs.done.{id}.dismiss")));
            assert!(heading.top() >= toolbar_bottom(&rig) && dismiss.bottom() <= bottom, "notice {id}: heading {heading:?}, Dismiss {dismiss:?}");
            assert!(rig.rect(&format!("jobs.done.{id}.warning.0")).height() > 0.0);
        }
    }

    /// The sixty warnings of export `id`, told apart from another export's.
    fn long(id: usize) -> Value {
        let warnings: Vec<String> = many().into_iter().map(|warning| format!("{warning} (export {id})")).collect();
        json!({"path": "/songs/song.wav", "warnings": warnings})
    }

    /// The text `text` is drawn over the control `id` where it can be read: whole inside what it
    /// was clipped to, and that inside the workspace.
    fn legible(rig: &Rig, id: &str, text: &str) -> bool {
        let workspace = Rect::from_min_max(egui::pos2(0.0, toolbar_bottom(rig)), rig.h.ctx.content_rect().max);
        let over = rig.rect(id);
        drawn(rig).iter().any(|(said, at, clip)| said == text && over.contains(at.center()) && clip.contains_rect(*at) && workspace.contains_rect(*at))
    }

    /// The notice whose control the keyboard is on: its number, with the heading in sight.
    fn notice_on(rig: &Rig) -> usize {
        let at = on(rig);
        let id = at.strip_prefix("jobs.done.").and_then(|rest| rest.split('.').next()).and_then(|id| id.parse().ok());
        let id = id.unwrap_or_else(|| panic!("the keyboard has left the strip for '{at}'"));
        let heading = format!("jobs.done.{id}");
        assert!(legible(rig, &heading, &format!("Export song {id}.wav: done")), "notice {id}: its heading is out of sight at {:?} ({at})", rig.rect(&heading));
        id
    }

    /// From the first notice's warnings, Tab walks the strip of `count` long notices: each list
    /// it comes to scrolls to its last warning by End, and that warning, the notice's heading and
    /// its Dismiss are all in sight. Shift+Tab walks back, each notice's heading in sight again.
    fn every_notice_is_read_from_the_keyboard(mut rig: Rig, count: usize) {
        rig.send("ui.focus", json!({"id":"jobs.done.1.warnings"}));
        rig.frames(2);
        let mut read = Vec::new();
        while read.len() < count {
            let (id, at) = (notice_on(&rig), on(&rig));
            if at.ends_with(".warnings") {
                rig.key("End");
                let last = format!("{} (export {id})", many()[59]);
                assert!(legible(&rig, &at, &last), "notice {id}: its last warning is out of sight: {:?}", drawn(&rig).iter().find(|(said, ..)| *said == last));
            } else if at.ends_with(".dismiss") {
                assert!(legible(&rig, &at, "Dismiss"), "notice {id}: Dismiss is out of sight at {:?}", rig.rect(&at));
                read.push(id);
            }
            if read.len() < count {
                rig.key("Tab");
            }
        }
        assert_eq!(read, (1..=count).collect::<Vec<_>>());
        // (A notice that ended well goes by itself after twenty seconds: the walk back starts them afresh.)
        let now = rig.app().now;
        rig.h.state_mut().jobs.notices.iter_mut().for_each(|(_, at)| *at = now);
        for _ in 0..count * 3 - 1 {
            rig.send("ui.key", json!({"key": "Tab", "shift": true}));
            notice_on(&rig);
        }
        assert_eq!(on(&rig), "jobs.done.1.warnings");
    }

    #[test]
    fn four_long_notices_are_read_whole_at_twice_the_interface_scale_in_a_small_window() {
        every_notice_is_read_from_the_keyboard(ended_in((1..=4).map(long).collect(), vec2(1024.0, 600.0), 2.0), 4);
    }

    #[test]
    fn eight_long_notices_are_read_whole_in_a_small_window() {
        every_notice_is_read_from_the_keyboard(ended_in((1..=8).map(long).collect(), vec2(1024.0, 600.0), 1.0), 8);
    }
}
