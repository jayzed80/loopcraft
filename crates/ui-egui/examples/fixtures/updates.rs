//! Offline checks for the snapshot driver. The synthetic release uses LoopCraft's own
//! release page and a made-up future version. The app still runs the menu and both dialogs.
use craft::update::Release;
use craft::update::updater::{ScreenCheck, Updater};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use loopcraft_ui_egui::LoopcraftApp;
use loopcraft_ui_egui::updates::APP;
use serde_json::Value;

use super::{data_root, fail, settle};

fn updater(check: ScreenCheck) -> Updater {
    Updater::scripted_for_tests(&APP, env!("CARGO_PKG_VERSION"), check)
}

/// Unscripted checks may still exercise the launcher's version choice. Even without a
/// launcher pin, the snapshot process never asks the network.
pub fn install(app: &mut LoopcraftApp) {
    let check = ScreenCheck::Failed("No update check was scripted".into());
    if let Err(error) = app.attach_updater(updater(check)) {
        fail(&error);
    }
}

pub fn handle(harness: &mut Harness<'_, LoopcraftApp>, method: &str, params: &Value) -> Option<Result<Value, String>> {
    let result = match method {
        "harness.nextUpdateCheck" => {
            let check = match params["result"].as_str() {
                Some("pending") => ScreenCheck::Pending,
                Some("current") => ScreenCheck::Current,
                Some("offer" | "package") => {
                    let release = Release { tag: "v99.0.0".into(), html_url: APP.releases_url(), ..Release::default() };
                    ScreenCheck::available(release, params["result"] == "offer")
                }
                _ => return Some(Err("expected pending, current, offer or package".into())),
            };
            // These checks run with a fresh launcher's choices in the snapshot data root.
            harness.state_mut().attach_updater(updater(check).with_pins_path(data_root().join("versions.json")))
        }
        "harness.declineUpdateOffer" => answer_offer(harness, false),
        "harness.holdUpdateInstall" => answer_offer(harness, true),
        _ => return None,
    };
    Some(result.map(|()| Value::Bool(true)))
}

fn answer_offer(harness: &mut Harness<'_, LoopcraftApp>, install: bool) -> Result<(), String> {
    let update = "Update and Restart";
    let offer = harness.query_by_role_and_label(Role::Button, update).ok_or("missing update offer")?;
    if install {
        offer.click();
    } else {
        harness.query_by_role_and_label(Role::Button, "Later").ok_or("missing Later action")?.click();
    }
    settle(harness);
    if !install {
        if harness.query_by_role_and_label(Role::Button, update).is_some() || harness.query_by_label("Installing…").is_some() {
            return Err("declining the update did not return to the desk".into());
        }
        return Ok(());
    }
    harness.query_by_label("Installing…").ok_or("update did not start")?;
    // The Craft prompt may be dismissed while the update continues. The application window
    // itself must refuse the OS close request until the worker finishes.
    harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    harness.step();
    let root = harness.output().viewport_output.get(&egui::ViewportId::ROOT).ok_or("missing root window")?;
    if !root.commands.contains(&egui::ViewportCommand::CancelClose) {
        return Err("installation allowed the application to close".into());
    }
    settle(harness);
    harness.query_by_label("Installing…").ok_or("installation did not remain pending")?;
    Ok(())
}
