//! The desktop app's host for installed plugins: it finds the CLAP and VST3 plugins on the computer
//! ([`scan`]), loads copies of them for the render ([`install`] sets the loader the audio engine
//! asks), and shows their editors ([`open_editor`]).
//!
//! This is the one crate that may use `unsafe`: a plugin is another maker's compiled code, and
//! the only way to it is its C interface. Every call into that code runs under a crash guard
//! ([`guard`]); a copy whose code crashes is stopped, and the app plays on without it.
//!
//! Threads: CLAP wants a plugin made, set up, saved and shown on the host's main thread. The
//! interface's thread names itself with [`claim_main_thread`] and calls [`idle`] every frame;
//! other threads hand their work to it ([`main_thread`]).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod clap;
mod editor;
pub mod guard;
pub mod main_thread;
pub mod open_files;
pub mod scan;
pub mod vst3;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use loopcraft_audio::hosted::{self, Loader, Plugin};
use loopcraft_project::{Format, Hosted};

pub use editor::set_owner;

/// Loads copies of installed plugins for the render.
struct Host;

impl Loader for Host {
    fn load(&self, entry: &Hosted, state: &[u8], rate: f32, max_block: usize) -> Result<Box<dyn Plugin>, String> {
        match entry.format {
            Format::Clap => clap::load(Path::new(&entry.path), &entry.id, state, rate, max_block),
            Format::Vst3 => vst3::load(Path::new(&entry.path), &entry.id, state, rate, max_block),
        }
    }

    fn file(&self, entry: &Hosted) -> PathBuf {
        let path = Path::new(&entry.path);
        match entry.format {
            Format::Clap => clap::module_file(path),
            Format::Vst3 => vst3::module_file(path),
        }
    }
}

/// Makes this crate what loads installed plugins for the render.
pub fn install() {
    hosted::set_loader(Box::new(Host));
}

/// Names the calling thread, the interface's, the one plugins are made and shown on.
pub fn claim_main_thread() {
    main_thread::claim();
}

static WAKER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Sets what wakes the interface when a plugin leaves it work (a repaint request).
pub fn set_waker(wake: impl Fn() + Send + Sync + 'static) {
    let _ = WAKER.set(Box::new(wake));
}

pub(crate) fn wake() {
    if let Some(wake) = WAKER.get() {
        wake();
    }
}

/// Does what plugins and other threads left for the main thread. The interface calls it every frame.
pub fn idle() {
    main_thread::pump();
    let mut next: Option<std::time::Instant> = None;
    for instance in clap::instances() {
        if let Some(due) = instance.idle() {
            next = Some(next.map_or(due, |n| n.min(due)));
        }
    }
    for instance in vst3::instances() {
        if let Some(due) = instance.idle() {
            next = Some(next.map_or(due, |n| n.min(due)));
        }
    }
    editor::idled(next);
}

/// Shows the editor of the copy named `handle` ([`Plugin::handle`]), titled `title`. Main thread.
pub fn open_editor(handle: u64, title: &str) -> Result<(), String> {
    if let Some(instance) = vst3::instance(handle) {
        if !instance.has_editor() {
            return Err(format!("{} has no editor that can be shown here", instance.name));
        }
        return instance.open_editor(title);
    }
    let instance = clap::instance(handle).ok_or_else(|| "the plugin is not loaded".to_string())?;
    if !instance.has_editor() {
        return Err(format!("{} has no editor that can be shown here", instance.name));
    }
    instance.open_editor(title)
}

/// Takes down the editor of the copy named `handle`. Main thread.
pub fn close_editor(handle: u64) {
    if let Some(instance) = vst3::instance(handle) {
        instance.close_editor();
    } else if let Some(instance) = clap::instance(handle) {
        instance.close_editor();
    }
}

/// Whether the editor of the copy named `handle` shows.
pub fn editor_open(handle: u64) -> bool {
    vst3::instance(handle).is_some_and(|instance| instance.editor_open()) || clap::instance(handle).is_some_and(|instance| instance.editor_open())
}

/// Why the copy named `handle` was stopped, when it crashed.
pub fn stopped(handle: u64) -> Option<String> {
    let code = vst3::instance(handle).and_then(|instance| instance.crash()).or_else(|| clap::instance(handle).and_then(|instance| instance.crash()));
    code.map(guard::describe)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_vst3;
