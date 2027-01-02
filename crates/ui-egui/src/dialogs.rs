//! File dialogs, prompts, confirmation, recovery, exit and the update outcome.
//!
//! The dialogs live on the app's `DialogHost` (`app.dialogs`); what an answer goes on to run is held
//! in [`Pending`]. [`show`] runs once per root pass: the update flow, the dialogs, then the answers
//! they gave, the file pick to send and the pick answered. Each result is taken once from the host and
//! each pick answer once from the file service, so a second pass in the same frame applies nothing again.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft::host::{PickRequest, Picked};
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::dialog::{
    CloseAnswer, CloseScope, DialogId, DialogResult, DialogStack, HostedUnsavedChangesDialog, PromptChoice, RecoveredDocument, RecoveryAnswer, RecoveryDialog,
    StackDialog, StandardPrompt, UnsavedChangesDialog, dialog_id,
};
use craft::ui::patterns::form_dialogs::{AboutColumn, AboutInfo, AboutLayout, AboutLink, AboutPages, Credits, FormDialog, HostedAbout};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::open::{OpenRequest, request_open};
use craft::ui::runtime::windows::{WindowAction, WindowHost};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::shell::embed::CloseDecision;
use craft::ui::text::TextField;
use craft_mcp::roots::Roots;
use egui::{Context, Ui};
use loopcraft_engine::bounce::template_file_taken;
use loopcraft_engine::{CHANNEL_STATE_EXTENSION, LINKS, MIXER_STATE_EXTENSION, PROJECT_EXTENSION, PendingEdits};
use serde_json::{Value, json};

use crate::{LoopcraftApp, export};

/// The file dialogs the app opens, one per kind of file it reads or writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialog {
    /// A project to open.
    Open,
    /// The project's file to save to.
    Save,
    /// A WAV file to render to.
    ExportWav,
    /// An audio file or a SoundFont to bring in.
    ImportAudio,
    /// A MIDI file to import.
    ImportMidi,
    /// A SoundFont for an open MIDI import.
    OpenSoundFont,
    /// A MIDI file to write.
    ExportMidi,
    /// A folder to write several files into.
    ExportFolder,
    /// A FLAC file to render to.
    ExportFlac,
    /// An MP3 file to render to.
    ExportMp3,
    /// An Ogg Vorbis file to render to.
    ExportOgg,
    /// A folder to look for installed plugins in.
    PluginFolder,
    /// A zipped loop package to write.
    ExportZip,
    /// A zipped loop package to open.
    OpenZip,
    /// A mixer track state (`.loopmix`) to write, and one to read.
    SaveMixerState,
    /// A mixer track state to read.
    OpenMixerState,
    /// A channel state (`.loopchan`) to write, and one to read.
    SaveChannelState,
    /// A channel state to read.
    OpenChannelState,
}

impl FileDialog {
    /// The dialog for the state file `command` reads or writes, when a menu runs it: a
    /// programmatic call names its path.
    pub(crate) fn of_state(command: &str) -> Option<FileDialog> {
        Some(match command {
            "mixer.saveState" => FileDialog::SaveMixerState,
            "mixer.loadState" => FileDialog::OpenMixerState,
            "channel.saveState" => FileDialog::SaveChannelState,
            "channel.loadState" => FileDialog::OpenChannelState,
            _ => return None,
        })
    }

    /// The host pick request for this dialog: its filters and file names. Project files share the
    /// `document` folder memory and renders the `export` one; every other kind remembers its own.
    pub(crate) fn request(self) -> PickRequest {
        let save = |purpose: &str, kind: &str, extension: &str, name: String| PickRequest::save(purpose).filter(kind, &[extension]).file_name(name);
        let open = |purpose: &str, kind: &str, extensions: &[&str]| PickRequest::open(purpose).filter(kind, extensions);
        match self {
            FileDialog::Open => open("document", "LoopCraft project or package", &[PROJECT_EXTENSION, "zip"]),
            FileDialog::Save => save("document", "LoopCraft project", PROJECT_EXTENSION, format!("untitled.{PROJECT_EXTENSION}")),
            FileDialog::ExportWav => save("export", "WAV audio", "wav", "song.wav".into()),
            FileDialog::ImportAudio => open("audio", "Audio", loopcraft_audiofile::EXTENSIONS).filter("SoundFont", &["sf2"]),
            FileDialog::OpenSoundFont => open("soundfont", "SoundFont", &["sf2"]),
            FileDialog::ImportMidi => open("midi", "MIDI file", &["mid", "midi"]),
            // `.midi` is listed too, so the host keeps it on a name instead of adding `.mid`.
            FileDialog::ExportMidi => PickRequest::save("export").filter("MIDI file", &["mid", "midi"]).file_name("song.mid"),
            FileDialog::ExportFolder => PickRequest::folder("export"),
            FileDialog::ExportFlac => save("export", "FLAC audio", "flac", "song.flac".into()),
            FileDialog::ExportMp3 => save("export", "MP3 audio", "mp3", "song.mp3".into()),
            FileDialog::ExportOgg => save("export", "Ogg Vorbis audio", "ogg", "song.ogg".into()),
            FileDialog::PluginFolder => PickRequest::folder("plugins"),
            FileDialog::ExportZip => save("export", "Zipped loop package", "zip", "song.zip".into()),
            FileDialog::OpenZip => open("package", "Zipped loop package", &["zip"]),
            FileDialog::SaveMixerState => save("mixerState", "Mixer track state", MIXER_STATE_EXTENSION, format!("track.{MIXER_STATE_EXTENSION}")),
            FileDialog::OpenMixerState => open("mixerState", "Mixer track state", &[MIXER_STATE_EXTENSION]),
            FileDialog::SaveChannelState => save("channelState", "Channel state", CHANNEL_STATE_EXTENSION, format!("channel.{CHANNEL_STATE_EXTENSION}")),
            FileDialog::OpenChannelState => open("channelState", "Channel state", &[CHANNEL_STATE_EXTENSION]),
        }
    }
}

/// What an answered pick runs: a command with the path in its parameters, the same for a folder, or
/// the export that waits for its path.
pub(crate) enum Then {
    /// Sets `params["path"]` and runs the command again through `invoke_with`, so the dirty guard
    /// and the commands that ask more (`file.importMidi`) run as for a path given at once. The
    /// work is what the user let go or saved before the pick, if that was asked: it is not
    /// asked about twice, and any other is.
    Run(&'static str, Value, Option<Work>),
    /// Sets the named field of the parameters (a command that names its file otherwise than
    /// `path`: `mixer.effect`'s `sample`) to the picked file and runs the command.
    Set(&'static str, Value, &'static str),
    /// Sets `params["path"]` to the folder and runs the command.
    Folder(&'static str, Value),
    /// Finishes an export with the picked path.
    Export(export::Pending),
    /// The MIDI import options in effect when the chooser opened.
    SoundFont(Value),
}

/// What waits for an answer, a pick or renders, and the grants in force when it was asked for: it
/// can run long after the input that asked is done with.
pub(crate) struct Waiting<T = (String, Value)> {
    pub(crate) then: T,
    grants: Option<Roots>,
}

impl<T> Waiting<T> {
    pub(crate) fn new(app: &LoopcraftApp, then: T) -> Self {
        Waiting { then, grants: app.session.grants().cloned() }
    }

    /// What was asked for under `grants`, by a command that left it to the app.
    pub(crate) fn asked_under(grants: Option<Roots>, then: T) -> Self {
        Waiting { then, grants }
    }

    /// Runs it with `run`, held as it was asked for.
    pub(crate) fn run(self, app: &mut LoopcraftApp, run: impl FnOnce(&mut LoopcraftApp, T)) {
        let in_force = app.session.grants().cloned();
        app.session.hold_to(self.grants);
        run(app, self.then);
        app.session.hold_to(in_force);
    }

    /// It is answered now: where the user asked, it is held as that answer is. What an agent asked for
    /// is not for another one, with other grants, to answer: it is let go.
    fn answered(self, app: &mut LoopcraftApp) -> Option<Self> {
        let answering = app.session.grants().cloned();
        if self.grants.is_some() && answering.is_some() && self.grants != answering {
            app.status = "Another agent, with other file grants, asked for this: nothing was done".into();
            return None;
        }
        Some(Waiting { grants: self.grants.or(answering), ..self })
    }
}

/// The work there was at one moment ([`LoopcraftApp::work`]): equal as long as nothing was done since.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Work {
    pub(crate) revision: u64,
    pub(crate) edits: Option<PendingEdits>,
}

/// What the open dialogs go on to run, and the chosen exit. The dialogs themselves are on
/// `app.dialogs`; one of each kind is open at a time, so each holds one continuation.
#[derive(Default)]
pub(crate) struct Pending {
    /// The command (with its parameters) that unsaved work stands in the way of.
    unsaved: Option<Waiting>,
    /// The work that question is about.
    asked_at: Work,
    /// The last one plugins alone changed since the user let the rest go.
    pub(crate) plugins_asked_at: Option<Work>,
    /// The command that waits for Save to leave the project clean: a save that asks for its path
    /// finishes in a later pass.
    after_save: Option<Waiting>,
    /// The command that closes the project renders still run for.
    jobs: Option<Waiting>,
    /// The save (`preset.save`, `file.saveAsTemplate`, or one to a file named in a save dialog) and
    /// its parameters while the user is asked whether to replace their preset, template or file of
    /// that name, with the project open then and,
    /// for a template, the file asked about, extension and all.
    replace: Option<Waiting<(&'static str, Value, std::sync::Arc<loopcraft_project::Project>, Option<String>)>>,
    /// The channel and pattern selected, and the loop region, when that question was asked: what
    /// an export writes.
    replace_selection: (usize, usize, Option<(u32, u32)>),
    /// The command the open prompt runs with the typed `name`.
    prompt: Option<Waiting<(&'static str, Value)>>,
    /// The pick asked for since the last pass, sent through the frame's host by [`show`].
    ask: Option<(FileDialog, Waiting<Then>)>,
    /// The user already answered the unsaved-changes question for the next command.
    confirmed: bool,
    /// File ▸ Exit ran: the window closes at the end of this root pass.
    exit: bool,
    /// The close the app sent itself, which the close guard lets through.
    pub(crate) leaving: bool,
    /// The unsaved work the user let go by that exit (`work_let_go`).
    let_go: Option<Work>,
}

/// An import behind a question must still be the one shown in its dialog.
pub(crate) fn check_midi_import(app: &mut LoopcraftApp, shown: Option<&Value>) {
    let stale = |waiting: &Waiting| waiting.then.0 == "file.importMidi" && Some(&waiting.then.1) != shown;
    let mut close = false;
    for pending in [&mut app.pending.jobs, &mut app.pending.unsaved] {
        if pending.take_if(|p| stale(p)).is_some() {
            close = true;
        }
    }
    if close && let Some(question) = app.dialogs.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("confirm")) {
        app.dialogs.close_by_id(question.id);
    }
    app.pending.after_save.take_if(|p| stale(p));
    app.jobs.after.take_if(|p| stale(p));
}

impl Pending {
    /// Whether the user let unsaved work go for the command now running; read once.
    pub(crate) fn take_confirmed(&mut self) -> bool {
        std::mem::take(&mut self.confirmed)
    }

    /// File ▸ Exit ran: the window closes at the end of the pass. `let_go`: the work the user
    /// answered Don't Save for, if that was asked.
    pub(crate) fn request_exit(&mut self, let_go: Option<Work>) {
        (self.exit, self.let_go) = (true, let_go);
    }

    /// Asks for a file for `dialog`; the next root pass sends the request, and a pick asked for
    /// before then replaces this one.
    pub(crate) fn ask_file(&mut self, dialog: FileDialog, then: Waiting<Then>) {
        self.ask = Some((dialog, then));
    }
}

/// Opens the question `dialog`. The one of its kind that it replaces is cancelled, which is no answer
/// to this one.
fn open_question<D: StackDialog>(app: &mut LoopcraftApp, dialog: D) {
    app.dialogs.open(dialog);
    let _replaced = app.dialogs.take::<D>();
}

/// Opens the one-line prompt; OK runs `command` with `params` plus the typed `name`.
pub(crate) fn ask(app: &mut LoopcraftApp, title: &str, text: &str, command: &'static str, params: Value) {
    // The same question twice (a node's double click is two activations, each of which asks) is one prompt: the
    // second would replace the first's typed text.
    let same = |asked: &Waiting<_>| asked.then == (command, params.clone()) && asked.grants.as_ref() == app.session.grants();
    if app.pending.prompt.as_ref().is_some_and(same) && app.dialogs.get_mut::<AskDialog>().is_some() {
        return;
    }
    open_question(app, AskDialog { title: title.to_owned(), text: text.to_owned(), select: true });
    app.pending.prompt = Some(Waiting::new(app, (command, params)));
}

/// Asks about the renders still running before `id` closes their project.
pub(crate) fn ask_jobs(app: &mut LoopcraftApp, id: &str, params: Value) {
    let prompt = StandardPrompt::custom("A render is still running in the background.")
        .title("Still rendering")
        .button(PromptChoice::Proceed, "Wait")
        .button(PromptChoice::Alternate, "Cancel job")
        .button(PromptChoice::Cancel, "Keep working")
        .automation_key("confirm")
        .answer_key(PromptChoice::Proceed, "wait")
        .answer_key(PromptChoice::Alternate, "canceljob")
        .answer_key(PromptChoice::Cancel, "keepworking");
    open_question(app, prompt);
    (app.pending.jobs, app.pending.replace) = (Some(Waiting::new(app, (id.to_owned(), params))), None);
}

/// Asks about unsaved work before `id` throws it away: Save, Don't Save or Cancel.
pub(crate) fn ask_unsaved(app: &mut LoopcraftApp, id: &str, params: Value) {
    let scope = if id == "file.exit" { CloseScope::Quit } else { CloseScope::Close };
    let name = project_name(app);
    let question = UnsavedChangesDialog::new(scope, name).message("This project has changes that are not saved.").automation_key("confirm");
    open_question(app, HostedUnsavedChangesDialog::new(question));
    (app.pending.unsaved, app.pending.asked_at) = (Some(Waiting::new(app, (id.to_owned(), params))), app.work());
}

/// Offers the work left behind by a session that crashed or was closed without asking.
pub(crate) fn offer_recovery(app: &mut LoopcraftApp) {
    let Some((project, age)) = app.session.offer_recovery() else { return };
    let name = if project.title.trim().is_empty() { "Untitled project".to_owned() } else { project.title.clone() };
    let document = RecoveredDocument::new("recovery", name, age).note("LoopCraft closed last time with work that was not saved. That work has been kept.");
    app.dialogs.open(RecoveryDialog::new(document));
}

/// Keeps the recovery copy fresh while there is unsaved work.
pub(crate) fn autosave(app: &mut LoopcraftApp, ctx: &Context) {
    let every = app.settings.autosave_secs;
    let now = ctx.input(|i| i.time);
    // Not in the frame between the answer and the close: `settle_recovery` sees to the copy then.
    if now - app.last_autosave >= every && !app.pending.leaving {
        app.last_autosave = now;
        if let Err(e) = app.session.autosave() {
            app.status = e.to_string();
        }
    }
    if app.session.dirty {
        ctx.request_repaint_after(Duration::from_secs_f64(every));
    }
}

/// Whether the user agreed to leave with the project as it is now. A quit by macOS (⌘Q, the Dock,
/// logging out) reaches `on_exit` without asking.
fn work_let_go(app: &LoopcraftApp) -> bool {
    app.pending.let_go == Some(app.work())
}

/// Ends a running take at exit, and says on the terminal what the hint bar can't any more: why it
/// could not be kept in full, and where it is.
pub(crate) fn end_last_take(app: &mut LoopcraftApp) {
    let taking = app.take.is_some();
    app.end_take();
    if taking && !app.status.is_empty() {
        tell_terminal(&app.status);
    }
}

/// The recovery copy at exit: kept for the next start, with the last changes to the project, while
/// there is unsaved work the user did not let go, else removed.
pub(crate) fn settle_recovery(app: &mut LoopcraftApp) {
    // First all that is not in the project yet, so that what came after the answer shows. After an
    // answer, what goes on by itself is no work to keep: the end of a take with nothing played that
    // waits for it, and a plugin that changes without the user.
    let asked = work_let_go(app);
    let plugins_move = app.transport.playing || app.pending.plugins_asked_at.is_some();
    app.finish_work_under_way();
    if !asked {
        app.end_note_take();
    }
    let unkept = if asked && plugins_move { Vec::new() } else { app.session.take_in_plugin_edits() };
    if work_let_go(app) || !app.has_unsaved_work() {
        app.session.clear_autosave();
    } else {
        keep_unsaved_work(app);
    }
    if !work_let_go(app) {
        unkept.iter().for_each(|warning| tell_terminal(warning));
    }
}

/// Writes the recovery copy, with the audio editor's edits applied: the editor goes with the window.
fn keep_unsaved_work(app: &mut LoopcraftApp) {
    let edits = if app.session.editor_pending() { app.session.keep_editor_edits() } else { Ok(()) };
    // Without a new copy, an earlier timed one stays.
    let copy = app.session.autosave().map(|_| ());
    for e in [edits, copy].into_iter().filter_map(Result::err) {
        tell_terminal(&format!("the unsaved work could not be kept in full: {e}"));
    }
}

/// Says `message` on the terminal, now that the window is gone. One that takes nothing (a closed
/// pipe) must not end the exit, as it would with `eprintln!`.
fn tell_terminal(message: &str) {
    let _ = writeln!(std::io::stderr().lock(), "loopcraft: {message}");
}

/// Runs once per root pass: the update flow, the dialogs, then their answers and the
/// continuations, the pick to send and the pick answered, and last the chosen exit.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.updates.tick(ui.ctx());
        let can_start = !app.has_unsaved_work() && !app.session.jobs.busy() && !app.transport.playing;
        match app.updates.run(&mut app.dialogs, can_start) {
            craft::update::updater::Action::Close => close_window(app, ui.ctx()),
            craft::update::updater::Action::OpenUrl(url) => request_open(ui.ctx(), OpenRequest::url(url, true)),
            _ => {}
        }
    }
    sync_about(app);
    app.dialogs.run(ui);
    answers(app, ui);
    send_pick(app, ui);
    answer_pick(app, ui);
    if std::mem::take(&mut app.pending.exit) {
        close_window(app, ui.ctx());
    }
}

/// Whether the window may close now, or the exit waits on a question. While an update replaces
/// the app's files the window stays. A close the app sent itself goes through. Unsaved work, an audio
/// take in progress among it, or a render still running goes through File ▸ Exit, whose guard asks
/// about it and closes once answered.
pub(crate) fn close_requested(app: &mut LoopcraftApp) -> CloseDecision {
    #[cfg(not(target_arch = "wasm32"))]
    if app.updates.is_installing() {
        return CloseDecision::Hold;
    }
    if std::mem::take(&mut app.pending.leaving) {
        return CloseDecision::Close;
    }
    if !app.session.jobs.busy() {
        app.take_in_work();
    }
    if app.has_unsaved_work() || app.session.jobs.busy() {
        app.invoke("file.exit");
        return CloseDecision::Hold;
    }
    CloseDecision::Close
}

/// Opens the OS files the shell reports: a zip through `file.openZip`, any other through
/// `payload::open_file`, which does what the browser does with it (a project opens, a MIDI file is
/// imported, a SoundFont gets its player, audio a sampler). A file the OS gives no path for is skipped.
pub(crate) fn dropped_files(app: &mut LoopcraftApp, files: Vec<craft::ui::contract::OsFile>) {
    for path in files.into_iter().filter_map(|file| file.path) {
        let text = path.to_string_lossy().into_owned();
        if text.is_empty() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
            app.invoke_with("file.openZip", json!({"path": text}));
        } else {
            crate::payload::open_file(app, &text, loopcraft_engine::library::kind_of(&path));
        }
    }
}

/// Closes the root window through the window host; the close guard lets this one through.
fn close_window(app: &mut LoopcraftApp, ctx: &Context) {
    app.pending.leaving = true;
    let _ = WindowHost::of(ctx).act(egui::ViewportId::ROOT, WindowAction::Close);
}

/// The project's name for a question about it: its title, else its file's name.
fn project_name(app: &LoopcraftApp) -> String {
    let session = &app.session;
    if !session.project.title.trim().is_empty() {
        return session.project.title.clone();
    }
    session
        .path
        .as_ref()
        .and_then(|path| std::path::Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Untitled project".to_owned())
}

/// Opens or closes the About dialog as `session.view.about` says, so the command and the dialog
/// agree.
fn sync_about(app: &mut LoopcraftApp) {
    let open = app.dialogs.is_open::<HostedAbout>();
    if app.session.view.about && !open {
        let links = LINKS.iter().map(|(_, label, url)| AboutLink::new(*label, *url));
        let info = AboutInfo::new(
            "LoopCraft",
            "Beats, patterns and songs. Free and open source, written from scratch in Rust by the ArtCraft team and community.",
            // The dialog words the line ("Version {version}"): the number alone.
            env!("CARGO_PKG_VERSION"),
        )
        .links(links)
        .built_with("MIT OR Apache-2.0. The lettering is Roboto Condensed (SIL OFL 1.1).");
        // PLAN: the About dialog sets no automation key of its own (ui-patterns about.rs), so the button is keyed by its part `diagnostics` under the dialog's key, not necessarily `about.diagnostics` (tests_agent.rs:822 reads it).
        let diagnostics = FooterButton::new("Copy diagnostics", DialogRole::Other)
            .key("diagnostics")
            .tooltip("Copies the version, the system and the state of the audio engine, for a bug report");
        // Production's About is one page, one centred column: the name, the version, the blurb, the links one to a
        // line, the licence. It has no credits page (L-219).
        let about = HostedAbout::new(info, Credits::default()).layout(AboutLayout::Column).column(AboutColumn::Centred).pages(AboutPages::Single);
        app.dialogs.open(about.modeless().action(diagnostics));
    } else if !app.session.view.about
        && open
        && let Some(id) = app.dialogs.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some("help.about")).map(|d| d.id)
    {
        app.dialogs.close_by_id(id);
    }
}

/// Takes the results the dialogs gave this pass and runs what each goes on to.
fn answers(app: &mut LoopcraftApp, ui: &Ui) {
    if let Some(about) = app.dialogs.get_mut::<HostedAbout>() {
        let (acted, link) = (about.take_action(), about.take_link());
        if let Some(url) = link {
            request_open(ui.ctx(), OpenRequest::url(url, true));
        }
        // What a bug report needs: the version, the system, the audio engine and the size of the project.
        if acted && let Some(report) = app.exec("help.diagnostics", json!({})) {
            ui.ctx().copy_text(serde_json::to_string_pretty(&report).unwrap_or_default());
            app.notice = "Diagnostics copied".into();
        }
    }
    if app.dialogs.take::<HostedAbout>().is_some() {
        app.session.view.about = false;
    }
    if let Some(result) = app.dialogs.take::<AskDialog>() {
        let prompt = app.pending.prompt.take();
        if let (Some(text), Some(waiting)) = (result.ok(), prompt.and_then(|waiting| waiting.answered(app))) {
            waiting.run(app, |app, (command, params)| name_given(app, command, params, &text));
        }
    }
    if let Some(result) = app.dialogs.take::<HostedUnsavedChangesDialog>() {
        let then = app.pending.unsaved.take();
        match (result.ok().map(|answer| answer.answer), then) {
            (Some(CloseAnswer::Save), Some(waiting)) => {
                if let Some(waiting) = waiting.answered(app) {
                    save_first(app, waiting);
                }
            }
            (Some(CloseAnswer::DontSave), Some(waiting)) => {
                let asked_at = std::mem::take(&mut app.pending.asked_at);
                if let Some(waiting) = waiting.answered(app) {
                    waiting.run(app, |app, (id, params)| go_on(app, &id, params, &asked_at));
                }
            }
            _ => {}
        }
    }
    if let Some(result) = app.dialogs.take::<StandardPrompt>() {
        let choice = result.ok().map(|answer| answer.choice);
        let (jobs, replace) = (app.pending.jobs.take(), app.pending.replace.take());
        // A file save asked about ([`save_to`]) that is not made takes what waited for it along.
        let file_save = replace.as_ref().is_some_and(|Waiting { then: (command, ..), .. }| !matches!(*command, "preset.save" | "file.saveAsTemplate"));
        if file_save && !matches!(choice, Some(PromptChoice::Proceed)) {
            app.pending.after_save = None;
        }
        match (choice, jobs, replace) {
            // The command runs once the renders have ended (`jobs::show` sees to it), or now without them.
            (Some(PromptChoice::Proceed), Some(waiting), _) => {
                if let Some(waiting) = waiting.answered(app) {
                    app.jobs.after = Some(waiting);
                }
            }
            (Some(PromptChoice::Alternate), Some(waiting), _) => {
                if let Some(waiting) = waiting.answered(app) {
                    let _ = app.session.cancel_jobs(None);
                    waiting.run(app, |app, (id, params)| app.invoke_with(&id, params));
                }
            }
            // A template is replaced only when the command is told to, and only with the project
            // that was open when the user was asked; a preset's save replaces as it is.
            (Some(PromptChoice::Proceed), None, Some(Waiting { then: (command, _, asked, _), .. }))
                if command == "file.saveAsTemplate" && !std::sync::Arc::ptr_eq(&asked, &app.session.project) =>
            {
                app.status = "The project changed while you were asked: the template was not saved".into();
            }
            // A file is replaced only with the project that was open when the user was asked, too,
            // and an export only with the channel and pattern (the score) selected then, and the
            // loop region then for an export of the loop.
            (Some(PromptChoice::Proceed), None, Some(Waiting { then: (command, ref params, ref asked, _), .. }))
                if command != "preset.save"
                    && (!std::sync::Arc::ptr_eq(asked, &app.session.project)
                        || (matches!(command, "file.export" | "file.exportMidi") && {
                            let (channel, pattern, looped) = app.pending.replace_selection;
                            (channel, pattern) != (app.session.channel, app.session.pattern) || (params["mode"] == "loop" && looped != app.session.loop_range)
                        })) =>
            {
                app.pending.after_save = None;
                app.status = "The project or its selection changed while you were asked: the file was not replaced".into();
            }
            // The file it named went while it asked: it is not made anew, and one spelled otherwise
            // (`Mixing.loopproj` for `Mixing.LOOPPROJ`) is not replaced.
            (Some(PromptChoice::Proceed), None, Some(Waiting { then: (command, ref params, _, ref file), .. }))
                if command == "file.saveAsTemplate"
                    && params["name"].as_str().is_some_and(|name| template_file_taken(name, app.session.grants()).is_ok_and(|now| now != *file)) =>
            {
                app.status = "The template you were asked about is gone: the template was not saved".into();
            }
            (Some(PromptChoice::Proceed), None, Some(waiting)) => {
                if let Some(waiting) = waiting.answered(app) {
                    waiting.run(app, |app, (command, mut params, _, _)| {
                        if command == "file.saveAsTemplate" {
                            set_param(&mut params, "replace", json!(true));
                        }
                        run_save(app, command, params);
                    });
                }
            }
            _ => {}
        }
    }
    if let Some(result) = app.dialogs.take::<RecoveryDialog>() {
        let command = match result.ok().map(|choice| choice.answer) {
            Some(RecoveryAnswer::Recover) => "file.recover",
            Some(RecoveryAnswer::Discard) => "file.discardRecovery",
            // Dismissed: the copy stays, and is offered again at the next start.
            _ => return,
        };
        // An answer that is not the agent's to give leaves the question to the user.
        if app.exec(command, json!({})).is_none() {
            offer_recovery(app);
        }
    }
}

/// Runs `command` with `params` and the name the prompt was answered with.
fn name_given(app: &mut LoopcraftApp, command: &'static str, mut params: Value, text: &str) {
    set_param(&mut params, "name", json!(text.trim()));
    // Saving over a preset or a template of one's own is asked about first.
    let replaces = match command {
        "preset.save" => replaces_preset(app, &params).then(|| (params["name"].as_str().unwrap_or_default().to_owned(), None)),
        "file.saveAsTemplate" => params["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .and_then(|name| template_file_taken(name, app.session.grants()).ok().flatten())
            .map(|file| (file.rsplit_once('.').map_or(file.as_str(), |(stem, _)| stem).to_owned(), Some(file))),
        _ => None,
    };
    match replaces {
        Some((shown, file)) => ask_replace(app, command, params, shown, file),
        None => drop(app.exec(command, params)),
    }
}

/// Asks before `command` with `params` replaces a preset or a template the user has (`preset.save`,
/// `file.saveAsTemplate`), named `name` as it is spelled (and kept in `file`, for a template), or
/// the file called `name` that a save to a name picked in a save dialog writes ([`save_to`]).
fn ask_replace(app: &mut LoopcraftApp, command: &'static str, mut params: Value, name: String, file: Option<String>) {
    let (text, title) = match command {
        "file.saveAsTemplate" => {
            // Replace replaces the template named here, as it is spelled, and no other.
            set_param(&mut params, "name", json!(name));
            (format!("You already have a template called \"{name}\"."), "Replace template?")
        }
        "preset.save" => (format!("You already have a preset called \"{name}\"."), "Replace preset?"),
        _ => (format!("There is already a file called \"{name}\" there."), "Replace file?"),
    };
    let prompt = StandardPrompt::custom(text)
        .title(title)
        .button(PromptChoice::Proceed, "Replace")
        .button(PromptChoice::Cancel, "Cancel")
        .automation_key("confirm")
        .answer_key(PromptChoice::Proceed, "replace")
        .answer_key(PromptChoice::Cancel, "cancel");
    open_question(app, prompt);
    app.pending.replace_selection = (app.session.channel, app.session.pattern, app.session.loop_range);
    (app.pending.replace, app.pending.jobs) = (Some(Waiting::new(app, (command, params, app.session.project.clone(), file))), None);
}

/// Whether `preset.save` with these parameters would replace a preset the user has.
fn replaces_preset(app: &LoopcraftApp, p: &Value) -> bool {
    let (project, session) = (&app.session.project, &app.session);
    let at = |key: &str, selected: usize| p[key].as_u64().map_or(selected, |i| i as usize);
    let plugin = if p.get("slot").is_some() {
        project.mixer.get(at("insert", session.insert)).and_then(|track| track.effects.get(at("slot", 0))).map(|fx| &fx.plugin)
    } else {
        project.channels.get(at("channel", session.channel)).map(|channel| &channel.plugin)
    };
    plugin.zip(p["name"].as_str()).is_some_and(|(plugin, name)| loopcraft_engine::userpresets::find(plugin.kind, name, session.grants()).is_some())
}

/// Sets `params[key]`, making `params` an object first when it is none.
fn set_param(params: &mut Value, key: &str, value: Value) {
    if !params.is_object() {
        *params = json!({});
    }
    params[key] = value;
}

/// Sends the pick asked for since the last pass through the frame's host; it replaces one still
/// outstanding, which the service forgets.
fn send_pick(app: &mut LoopcraftApp, ui: &Ui) {
    let Some((dialog, then)) = app.pending.ask.take() else { return };
    let Some(host) = Env::of(ui).view().host().cloned() else {
        app.status = "No file chooser is available here".into();
        return;
    };
    let files = host.files();
    if let Some((old, _)) = app.pick.take() {
        files.forget(old);
    }
    app.pick = Some((files.pick(dialog.request()), then));
}

/// Answers the outstanding pick once its answer has come: a chosen path runs what waited for it,
/// a cancel drops it, and a chooser that could not show or a save that failed says so. A Save the
/// Unsaved question asked for goes on once its pick has left the project clean, and is dropped when
/// the pick ended without that.
fn answer_pick(app: &mut LoopcraftApp, ui: &Ui) {
    let host = Env::of(ui).view().host().cloned();
    let answered = match (&host, app.pick.as_ref()) {
        (Some(host), Some((id, _))) => host.files().take_answer(*id),
        _ => None,
    };
    if let Some(picked) = answered
        && let Some((_, waiting)) = app.pick.take()
    {
        let path = match picked {
            Picked::Paths(paths) => paths.into_iter().next(),
            Picked::Saved { path, .. } => Some(path),
            Picked::Unavailable(why) => {
                app.status = format!("No file chooser could be shown ({why})");
                None
            }
            Picked::Failed(why) => {
                app.status = why;
                None
            }
            _ => None,
        };
        match path {
            Some(path) => waiting.run(app, |app, then| run_then(app, then, path)),
            // A save pick that ended without a path saved nothing, whatever left the project clean.
            None => app.pending.after_save = None,
        }
    }
    // What waited for the save stays put while its pick or replace question is open, goes on once
    // it has left the project clean, and is dropped when it did not.
    let waiting = app.pick.is_some() || app.pending.ask.is_some() || app.pending.replace.is_some();
    if !waiting
        && let Some(waiting) = app.pending.after_save.take()
        && !app.session.dirty
    {
        waiting.run(app, after_saved);
    }
}

/// Applies the audio editor's edits and saves, then goes on to `waiting`. Where either fails, the project stays
/// open with the reason in the hint bar.
fn save_first(app: &mut LoopcraftApp, waiting: Waiting) {
    // What the save says, and only that, is in the hint bar once it has run.
    app.status.clear();
    app.pending.plugins_asked_at = None;
    if app.exec("audio.commit", json!({})).is_none() {
        return;
    }
    app.invoke("file.save");
    // A save that asks for its path goes on once the pick has saved.
    if app.session.dirty {
        app.pending.after_save = Some(waiting);
    } else {
        waiting.run(app, after_saved);
    }
}

/// Runs `id`, which waited for a Save the Unsaved question asked for, now that the save has left
/// the project clean; but not where the save warned (a plugin whose current settings it could not
/// keep): the warning stays in the hint bar and the project stays open, so that it is read before
/// what it warns about is gone. The command run again goes on, with nothing unsaved to ask about.
/// A plugin's state that moves on right after the save is no reason to ask again; a take that began
/// while the question or the pick was up is.
fn after_saved(app: &mut LoopcraftApp, (id, params): (String, Value)) {
    if app.status.is_empty() {
        app.finish_work_under_way();
        app.pending.confirmed = !app.has_unsaved_work();
        app.invoke_with(&id, params);
    } else {
        app.status = format!("{} (saved; the project stays open so this can be read: choose the command again to go on)", app.status);
    }
}

/// How the native file panels settle a name typed in a save dialog before the app sees it: one with
/// no extension of the picked type gets it, and an extension is kept as it was typed
/// (`Mix.LOOPPROJ`), as [`with_extension`] keeps it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const SAVED_NAMES: craft::dialogs::service::ExtensionPolicy =
    craft::dialogs::service::ExtensionPolicy { lowercase: false, add_suggested: true, picked_type: true };

/// The extension of the file that command `id` writes to a path picked in a save dialog.
fn saved_extension(id: &str) -> Option<&'static str> {
    match id {
        "file.save" | "file.saveAs" => Some(PROJECT_EXTENSION),
        "file.exportZip" => Some("zip"),
        "mixer.saveState" => Some(MIXER_STATE_EXTENSION),
        "channel.saveState" => Some(CHANNEL_STATE_EXTENSION),
        _ => None,
    }
}

/// The file a name picked in a save dialog is written to: the name with `.extension` added, unless
/// it ends in that or in another extension of the same type in `also`, in any case. A dot in the
/// name ("My Song v1.2") is part of the name, and so is another type's extension ("song.mp3" in a
/// WAV export, which is written as "song.mp3.wav"), so the file is what the dialog chose.
pub(crate) fn with_extension(path: &Path, extension: &str, also: &[&str]) -> PathBuf {
    let ours = |ext: &str| ext.eq_ignore_ascii_case(extension) || also.iter().any(|other| ext.eq_ignore_ascii_case(other));
    if path.extension().and_then(|ext| ext.to_str()).is_some_and(ours) {
        return path.to_path_buf();
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

/// Runs `command` with `params`, which writes to `file`: the name picked as `picked` with its
/// extension added. The host's dialog asked about replacing `picked` only, so when `file` is
/// another name, of a file there is already, and not the open project's own (for a project save),
/// the user is asked first; Cancel writes nothing.
pub(crate) fn save_to(app: &mut LoopcraftApp, command: &'static str, params: Value, picked: &Path, file: &Path) {
    // The command's `path` is UTF-8: a path that is not would be written elsewhere, with U+FFFD
    // for each byte that is not, so nothing is written to it.
    if file.to_str().is_none() {
        app.pending.after_save = None;
        app.status = "That folder or name is not in UTF-8, so the file cannot be written there: nothing was saved".into();
        return;
    }
    // The project's own file, however its path was spelled when it was opened ("song.loopproj"),
    // which only a project save writes anew.
    let same = |own: &Path| own == file || std::fs::canonicalize(own).ok().zip(std::fs::canonicalize(file).ok()).is_some_and(|(a, b)| a == b);
    let project_save = matches!(command, "file.save" | "file.saveAs");
    let own = project_save && app.session.path.as_deref().is_some_and(|own| same(Path::new(own)));
    if file != picked && file.symlink_metadata().is_ok() && !own {
        let name = file.file_name().unwrap_or(file.as_os_str()).to_string_lossy().into_owned();
        ask_replace(app, command, params, name, None);
    } else {
        run_save(app, command, params);
    }
}

/// Runs a save the user named the file of; an export that ran closes its dialog, and one refused
/// leaves it open.
fn run_save(app: &mut LoopcraftApp, command: &'static str, params: Value) {
    if app.exec(command, params).is_some() && command == "file.export" {
        app.session.view.export = None;
    }
}

/// Runs `id`, for which the user let the work up to `let_go` go: work done since is asked about in
/// its turn.
fn go_on(app: &mut LoopcraftApp, id: &str, params: Value, let_go: &Work) {
    let still = is_still_let_go(app, let_go);
    if !still && app.has_unsaved_work() {
        ask_unsaved(app, id, params);
    } else {
        // `invoke_with` takes this word once, for this call only.
        app.pending.confirmed = still;
        app.invoke_with(id, params);
    }
}

/// Whether the project is still at `let_go`, with the work done since taken in. What plugins
/// changed is asked about only once more: one that automation moves, or whose settings never read
/// the same, would bring the question up for ever.
fn is_still_let_go(app: &mut LoopcraftApp, let_go: &Work) -> bool {
    app.finish_work_under_way();
    let without_plugins = app.work();
    app.session.take_in_plugin_edits();
    let work = app.work();
    if work == without_plugins {
        return without_plugins == *let_go;
    }
    let asked_at = app.pending.plugins_asked_at.replace(work);
    without_plugins == *let_go && asked_at.as_ref() == Some(let_go)
}

/// Runs what waited for `path`.
fn run_then(app: &mut LoopcraftApp, then: Then, path: PathBuf) {
    let text = path.to_string_lossy().into_owned();
    match then {
        // A file named in a save dialog is written with its type's extension, asked about first
        // when that names another file there is already.
        Then::Run(id, mut params, _) if let Some(extension) = saved_extension(id) => {
            let file = with_extension(&path, extension, &[]);
            set_param(&mut params, "path", json!(file.to_string_lossy()));
            save_to(app, id, params, &path, &file);
        }
        Then::Run(id, mut params, let_go) => {
            set_param(&mut params, "path", json!(text));
            match let_go {
                Some(work) => go_on(app, id, params, &work),
                None => app.invoke_with(id, params),
            }
        }
        Then::Set(id, mut params, field) => {
            set_param(&mut params, field, json!(text));
            app.exec(id, params);
        }
        Then::Folder(id, mut params) => {
            set_param(&mut params, "path", json!(text));
            app.exec(id, params);
        }
        Then::SoundFont(expected) => {
            if let Some(dialog) = app.session.view.midi_import.as_mut()
                && crate::midiimport::params_of(dialog) == expected
            {
                dialog.options.soundfont = text;
            }
        }
        Then::Export(pending) => export::finish(app, pending, path),
    }
}

/// The one-line prompt (renaming, a title, a template's name): a form over the text, which comes
/// selected so that typing replaces it. Keys: `prompt.text`, `prompt.ok`, `prompt.cancel`.
struct AskDialog {
    title: String,
    text: String,
    /// The text is still to be selected: asked for on the first pass only.
    select: bool,
}

impl StackDialog for AskDialog {
    type Result = String;

    fn id(&self) -> DialogId {
        dialog_id("prompt")
    }

    fn key(&self) -> Option<&str> {
        Some("prompt")
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<String>> {
        let select = std::mem::take(&mut self.select);
        let label = self.title.clone();
        let mut open = true;
        let output = FormDialog::new(self.title.clone(), Bind::bound(&mut self.text))
            .opened(Bind::bound(&mut open))
            .alt_resets(false)
            .automation_key("prompt")
            .show(ui, |ui, _, text| {
                let _ = TextField::new(label.clone(), Bind::bound(text)).select_all(select).automation_key("prompt.text").show(ui);
                true
            });
        match (output.accepted, output.closed) {
            (Some(text), _) => Some(DialogResult::Ok(text)),
            (None, Some(_)) => Some(DialogResult::Cancel),
            (None, None) => None,
        }
    }

    fn confirm(&mut self, _: &Context) -> Option<String> {
        Some(self.text.clone())
    }

    fn json_fields(&self) -> Option<Value> {
        Some(json!({"text": self.text}))
    }

    fn set_json_field(&mut self, _: &Context, field: &str, value: Value) -> Result<(), String> {
        match (field, value.as_str()) {
            ("text", Some(text)) => {
                self.text = text.to_owned();
                Ok(())
            }
            ("text", None) => Err("`text` takes a string".to_owned()),
            _ => Err(format!("the prompt has no field `{field}`")),
        }
    }
}
