//! Pattern renders ask whether to include the master's effects. The choice lives in
//! `Session::view.composer` so inspecting the project and Quick render use the same setting.

use craft::ui::contract::ShowContainer as _;
use craft::ui::runtime::focus::Initial;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;
use loopcraft_engine::bounce::RenderDialog;
use serde_json::json;

use crate::export::{form, lamp};
use crate::{LoopcraftApp, widgets};

/// Open on the original pattern even if another is selected or the patterns move before Render.
pub(crate) fn open(app: &mut LoopcraftApp, id: &str) -> bool {
    let replace = match id {
        "pattern.render" => false,
        "pattern.renderAndReplace" => true,
        _ => return false,
    };
    app.session.view.composer.render = RenderDialog::selected(&mut app.session, replace);
    true
}

/// The modeless tool window shares the export controls. Enter starts the render and a refusal
/// leaves the dialog open, with the reason in the hint bar.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    let Some(dialog) = app.session.view.composer.render else { return };
    let Some((pattern, target)) = dialog.pattern(&app.session).and_then(|i| app.session.project.patterns.get(i).map(|target| (i, target))) else {
        app.session.view.composer.render = None;
        return;
    };
    let (title, command) = if dialog.replace { ("Render and replace", "pattern.renderAndReplace") } else { ("Render as audio clip", "pattern.render") };
    let title = format!("{title}: {}", target.name);
    let mut open = true;
    let previous = !app.session.view.composer.bypass_master;
    let mut master_fx = previous;
    let buttons = [
        FooterButton::new("Cancel", DialogRole::Cancel).key("cancel").tooltip("Close without rendering"),
        FooterButton::new("Render", DialogRole::Accept).key("go").stays_open(true).tooltip("Render the selected pattern in the background"),
    ];
    let shown = widgets::tool_window("patternRender", &title, &mut open).initial_focus(Initial::Default).buttons(buttons).show(ui, |ui, _| {
        form(ui, "Pattern render", |ui, _| {
            let hint = "Master effects: off renders without the effects on the master track, which the audio plays through again";
            lamp(ui, "patternRender", "masterFx", "Master effects", &mut master_fx, hint, true);
        });
    });
    if master_fx != previous {
        app.exec("pattern.setRenderMasterFx", json!({"master_fx": master_fx}));
    }
    if !open || (shown.picked == Some(1) && app.exec(command, json!({"pattern": pattern, "background": true})).is_some()) {
        app.session.view.composer.render = None;
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;

    use crate::rig::{Rig, sandbox};

    #[test]
    fn render_items_ask_about_the_master_effects_and_quick_render_keeps_the_choice() {
        let dir = sandbox("patternrender");
        let mut session = Session::default();
        session.path = Some(dir.join("song.loopproj").to_str().unwrap().to_string());
        session.execute("channel.step", &serde_json::json!({"channel": 0, "step": 0})).unwrap();
        session.jobs.sliced = true;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        let finish = |rig: &mut Rig| {
            while rig.app().session.jobs.busy() {
                rig.h.state_mut().session.poll_jobs();
            }
            rig.app().session.jobs.finished.last().map(|job| job.result.clone().unwrap())
        };

        // The item opens the dialog; nothing renders until Render.
        rig.h.state_mut().invoke("pattern.render");
        rig.frames(2);
        let idle = |rig: &Rig| !rig.app().session.jobs.busy() && rig.app().session.jobs.finished.is_empty();
        assert!(rig.app().session.view.composer.render.is_some_and(|dialog| !dialog.replace) && idle(&rig));
        rig.click("patternRender.masterFx");
        assert!(rig.app().session.view.composer.bypass_master);
        rig.click("patternRender.go");
        assert!(rig.app().session.view.composer.render.is_none() && !idle(&rig), "it renders in the background");
        assert!(finish(&mut rig).is_some_and(|out| out["path"].is_string()));

        // Cancel renders nothing; the choice stays, and Quick render goes ahead with it.
        rig.h.state_mut().invoke("pattern.renderAndReplace");
        rig.frames(2);
        assert!(rig.app().session.view.composer.render.is_some_and(|dialog| dialog.replace));
        let ended = rig.app().session.jobs.ended;
        rig.click("patternRender.cancel");
        assert!(rig.app().session.view.composer.render.is_none() && !rig.app().session.jobs.busy() && rig.app().session.jobs.ended == ended);
        let clips = rig.app().session.project.clips.len();
        rig.h.state_mut().invoke("pattern.quickRender");
        assert!(rig.app().session.view.composer.render.is_none() && rig.app().session.view.composer.bypass_master);
        finish(&mut rig);
        assert_eq!(rig.app().session.project.clips.len(), clips + 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn replacement_follows_the_dialogs_pattern_and_opening_a_project_dismisses_it() {
        use loopcraft_project::ClipSource;
        use serde_json::json;

        let dir = sandbox("pattern-render-target");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        let mut session = Session::default();
        session.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        session.execute("playlist.addClip", &json!({"pattern": 0, "start": 0})).unwrap();
        session.execute("pattern.clone", &json!({})).unwrap();
        session.execute("playlist.addClip", &json!({"pattern": 1, "start": 768})).unwrap();
        session.execute("pattern.select", &json!({"pattern": 0})).unwrap();
        session.execute("file.saveAs", &json!({"path": path})).unwrap();
        session.jobs.sliced = true;
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().invoke("pattern.renderAndReplace");
        rig.run("pattern.moveDown", json!({"pattern": 0}));
        rig.run("pattern.select", json!({"pattern": 0}));
        rig.click("patternRender.go");
        while rig.app().session.jobs.busy() {
            rig.h.state_mut().session.poll_jobs();
        }
        let clips = &rig.app().session.project.clips;
        assert_eq!(clips.len(), 2);
        assert!(matches!(clips[0].source, ClipSource::Audio { .. }));
        assert_eq!(clips[1].source, ClipSource::Pattern { index: 0 });

        rig.h.state_mut().invoke("pattern.renderAndReplace");
        rig.frames(2);
        assert!(rig.has("patternRender.go"));
        rig.run("file.open", json!({"path": path}));
        assert!(rig.app().session.view.composer.render.is_none() && !rig.has("patternRender.go"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_screen_reader_finds_master_effects_by_its_label_and_hears_it_turn() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.h.state_mut().invoke("pattern.render");
        rig.frames(2);
        let told = |rig: &Rig| rig.h.get_by_role_and_label(Role::Switch, "Master effects").accesskit_node().toggled();
        assert_eq!(told(&rig), Some(Toggled::True), "on until it is turned off");
        rig.h.get_by_role_and_label(Role::Switch, "Master effects").click_accesskit();
        rig.frames(4);
        assert!(rig.app().session.view.composer.bypass_master);
        assert_eq!(told(&rig), Some(Toggled::False));
    }
}
