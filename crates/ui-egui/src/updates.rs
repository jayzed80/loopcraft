//! Release checks, the update prompt and the verified installation, through craft-update's
//! `Updater`: the app keeps only the wiring (when it may install, what a close means).
use craft::ui::dialog::DialogHost;
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog};
use craft::update::updater::{Action, Status, Updater, download_action};
use craft::update::{App, self_update};

/// The app as the updater and the launcher know it.
pub const APP: App = App::new("loopcraft", "LoopCraft", "Music production", "storytold/loopcraft");
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The app's update flow: the framework updater, and whether its check dialog is due.
pub struct Updates {
    updater: Updater,
    /// A requested check or the last update's outcome waits for the check dialog to open.
    show_check: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Updates { updater: Updater::new(&APP, VERSION), show_check: false }
    }
}

impl crate::LoopcraftApp {
    /// Attach a host's updater before the first check. A live check, prompt or installation
    /// keeps its own updater until the user is done with it.
    pub fn attach_updater(&mut self, updater: Updater) -> Result<(), String> {
        let active = &self.updates.updater;
        if active.is_installing() || active.prompt_open() || *active.status() != Status::Idle || self.dialogs.is_open::<UpdateCheckDialog>() {
            return Err("an update is already in progress".into());
        }
        self.updates.updater = updater;
        Ok(())
    }
}

impl Updates {
    /// Reads what the last update came to, once per launch; a result to report opens the check
    /// dialog on the next pass.
    pub fn startup(&mut self) {
        self.updater.read_last_update();
        self.show_check |= *self.updater.status() != Status::Idle;
    }

    /// Help ▸ Check for Updates: starts a requested check, sharing a check already running, and
    /// shows its outcome in the check dialog.
    pub fn check_now(&mut self) {
        self.updater.check_now();
        self.show_check = true;
    }

    /// Picks up a finished check or installation; once per frame, before [`Updates::run`].
    pub fn tick(&mut self, ctx: &egui::Context) {
        self.updater.tick(ctx);
    }

    /// Runs the update flow for one pass, before `dialogs.run`: the prompt and the check dialog go
    /// through `dialogs`, and what the app should do comes back. `can_start` is false while the app
    /// holds unsaved work, a render or playback, so nothing installs and the prompt asks to save first.
    /// The check dialog's answer is taken once, so a second pass in the frame applies nothing again.
    pub fn run(&mut self, dialogs: &mut DialogHost, can_start: bool) -> Action {
        let mut action = self.updater.run(dialogs, can_start);
        // A check can finish before this first pass. Its release prompt already owns the answer
        // and needs an empty modal slot, just as when the result arrives a pass later.
        if std::mem::take(&mut self.show_check) && !self.updater.prompt_open() && !dialogs.is_open::<UpdateCheckDialog>() {
            dialogs.open(UpdateCheckDialog::new(VERSION));
        }
        if let Some(check) = dialogs.get_mut::<UpdateCheckDialog>() {
            check.set_status(self.updater.status().clone());
            check.set_installing(self.updater.is_installing());
            check.set_message(self.updater.status_message());
        }
        if let Some(choice) = dialogs.take::<UpdateCheckDialog>() {
            match choice.ok().unwrap_or(CheckChoice::Close) {
                CheckChoice::CheckNow | CheckChoice::CheckAgain => self.check_now(),
                CheckChoice::RestartToUpdate => self.updater.restart_to_update(),
                CheckChoice::Update => {
                    self.updater.request_install(can_start);
                }
                CheckChoice::Download => {
                    if let Some(release) = self.updater.available() {
                        action = download_action(&APP, release);
                    }
                    self.updater.dismiss_status();
                }
                _ => self.updater.dismiss_status(),
            }
        }
        action
    }

    /// Whether files are being replaced: the window holds its close until it finishes.
    pub fn is_installing(&self) -> bool {
        self.updater.is_installing()
    }

    /// Starts the helper of a ready update once the exit is certain (`on_exit`).
    pub fn start_pending_update(&mut self) {
        self.updater.start_pending_update();
    }
}

/// Runs the Windows installation helper before opening a normal application window.
pub fn finish_helper() -> Option<Result<(), String>> {
    self_update::finish(&APP, &std::env::args_os().skip(1).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_immediate_offer_is_not_blocked_by_the_check_dialog() {
        use craft::update::Release;
        use craft::update::updater::ScreenCheck;

        let check = ScreenCheck::available(Release { tag: "v99.0.0".into(), ..Release::default() }, true);
        let pins = std::env::temp_dir().join(format!("loopcraft-no-pins-{}", std::process::id())).join("versions.json");
        let mut updates = Updates { updater: Updater::scripted_for_tests(&APP, VERSION, check).with_pins_path(pins), show_check: false };
        let mut dialogs = DialogHost::new();
        updates.check_now();
        updates.tick(&egui::Context::default());
        updates.run(&mut dialogs, false);
        assert!(updates.updater.prompt_open());
        assert!(!dialogs.is_open::<UpdateCheckDialog>());
        assert!(updates.updater.request_install(false));
        assert!(!updates.is_installing(), "unsaved work prevents the install");
        assert!(updates.updater.status_message().is_some(), "the prompt explains why");
        assert!(updates.updater.request_install(true));
        updates.tick(&egui::Context::default());
        assert!(updates.is_installing(), "the test installer holds the approved operation open");
    }

    #[test]
    fn a_launcher_pin_stops_the_real_check_before_network_access() {
        const CHILD: &str = "CRAFT_UPDATE_PIN_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let mut updates = Updates::default();
            updates.check_now();
            // The pin is read before any thread asks the network: the managed answer is there at once.
            assert!(updates.updater.managed().is_some(), "the launcher's pin is read");
            assert_eq!(updates.updater.status(), &Status::Managed, "a pinned app reports the launcher's choice and starts no check");
            assert!(!updates.is_installing());
            assert!(updates.updater.available().is_none());
            assert!(finish_helper().is_none());
            #[cfg(target_os = "linux")]
            {
                // This child has an isolated XDG data folder; never consume a user's update record.
                let paths = craft::update::Paths::for_app(&APP).expect("isolated app folders");
                std::fs::create_dir_all(paths.logs()).expect("test logs");
                let failure = paths.logs().join("self-update-error.txt");
                std::fs::write(&failure, "test installer failure").expect("test failure record");
                let mut restarted = Updates::default();
                restarted.startup();
                assert!(
                    matches!(restarted.updater.status(), Status::InstallFailed(reason) if reason.contains("test installer failure")),
                    "{:?}",
                    restarted.updater.status()
                );
                assert!(restarted.show_check, "the failure opens the check dialog");
                assert!(!failure.exists(), "the helper result is consumed exactly once");
                let mut next = Updates::default();
                next.startup();
                assert_eq!(next.updater.status(), &Status::Idle, "the old failure must not reappear on the next start");
                assert!(!next.show_check);
            }

            return;
        }
        // Keep the process environment and the user's actual version choices untouched.
        let dir = std::env::temp_dir().join(format!("{}-updater-pin-test-{}", APP.id, std::process::id()));
        std::fs::create_dir_all(&dir).expect("test folder");
        let path = dir.join("versions.json");
        std::fs::write(&path, format!(r#"{{"apps":{{"{}":{{"Pinned":"0.1.0"}}}}}}"#, APP.id)).expect("test pin");
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "updates::tests::a_launcher_pin_stops_the_real_check_before_network_access"])
            .env(CHILD, "1")
            .env(craft::update::pins::PATH_ENV, &path)
            .env("XDG_DATA_HOME", dir.join("data"))
            .status()
            .expect("isolated pin test");
        std::fs::remove_dir_all(dir).expect("remove test folder");
        assert!(status.success());
    }
}
