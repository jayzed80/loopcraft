//! CLAP: plugin files, the copies made of their plugins, and how the render plays them.
//!
//! A [`Library`] is one loaded `.clap` file and lists the plugins it offers; it is shared by every
//! copy made of them and let go with the last. An [`Instance`] is one copy, made, set up, saved
//! and shown on the main thread ([`crate::main_thread`]); the render plays it through [`Clap`],
//! which the audio thread calls. Every call into the plugin's code runs under the crash guard.

use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE,
    CLAP_EVENT_TRANSPORT, CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO,
    CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_LOOP_ACTIVE, CLAP_TRANSPORT_IS_PLAYING, clap_event_header, clap_event_midi, clap_event_note,
    clap_event_note_expression, clap_event_param_value, clap_event_transport, clap_input_events, clap_output_events,
};
use clap_sys::ext::audio_ports::{CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_plugin_audio_ports};
use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_host_gui, clap_plugin_gui, clap_window, clap_window_handle};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency, clap_plugin_latency};
use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED, CLAP_PARAM_RESCAN_ALL, clap_host_params,
    clap_param_info, clap_plugin_params,
};
use clap_sys::ext::posix_fd_support::{
    CLAP_EXT_POSIX_FD_SUPPORT, CLAP_POSIX_FD_ERROR, CLAP_POSIX_FD_READ, clap_host_posix_fd_support, clap_plugin_posix_fd_support, clap_posix_fd_flags,
};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_plugin_state};
use clap_sys::ext::thread_check::{CLAP_EXT_THREAD_CHECK, clap_host_thread_check};
use clap_sys::ext::timer_support::{CLAP_EXT_TIMER_SUPPORT, clap_host_timer_support, clap_plugin_timer_support};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::host::clap_host;
use clap_sys::id::{CLAP_INVALID_ID, clap_id};
use clap_sys::plugin::clap_plugin;
use clap_sys::process::clap_process;
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::{CLAP_VERSION, clap_version_is_compatible};
use loopcraft_audio::hosted::{Change, Cycle, Note, Param, Plugin as Played, Saver, Touch, Transport};

use crate::{guard, main_thread};

/// A plugin a file offers.
#[derive(Clone, Debug)]
pub struct Descriptor {
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// It plays notes; else it is an effect.
    pub instrument: bool,
}

/// One loaded plugin file.
pub struct Library {
    entry: *const clap_plugin_entry,
    factory: *const clap_plugin_factory,
    pub path: PathBuf,
    pub plugins: Vec<Descriptor>,
    /// `None` for a plugin that is part of this program (a test's).
    _module: Option<libloading::Library>,
    crashed: AtomicU32,
}

// SAFETY: the entry and the factory are tables the plugin never changes, and CLAP lets a host call
// the factory from any thread.
unsafe impl Send for Library {}
// SAFETY: as above.
unsafe impl Sync for Library {}

/// The files loaded now, by path: a second copy of one of their plugins shares the file.
static LIBRARIES: Mutex<Vec<(PathBuf, Weak<Library>)>> = Mutex::new(Vec::new());

/// The text behind a C string the plugin gave; empty for none.
///
/// # Safety
/// `text` is null or a NUL-terminated string that outlives the call.
unsafe fn text(text: *const c_char) -> String {
    if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned() }
}

impl Library {
    /// The plugin file at `path`, loaded now or shared with the copies that loaded it before.
    pub fn open(path: &Path) -> Result<Arc<Library>, String> {
        let mut open = LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|(_, lib)| lib.strong_count() > 0);
        // Its last copy may be let go of on another thread meanwhile: any one still held will do.
        if let Some(lib) = open.iter().filter(|(at, _)| at == path).find_map(|(_, lib)| lib.upgrade()) {
            return Ok(lib);
        }
        // SAFETY: loading a plugin runs its initialisers: that is what loading it means. It runs
        // under the guard, and `clap_entry` is the table every CLAP file exports by that name.
        let lib = guard::call(|| unsafe {
            let module = libloading::Library::new(module_file(path)).map_err(|e| format!("{}: {e}", path.display()))?;
            let entry = *module.get::<*const clap_plugin_entry>(b"clap_entry\0").map_err(|_| format!("{} is no CLAP plugin", path.display()))?;
            Library::with_entry(entry, path, Some(module))
        })
        .map_err(|code| format!("{} crashed as it loaded: {}", path.display(), guard::describe(code)))??;
        open.push((path.to_path_buf(), Arc::downgrade(&lib)));
        Ok(lib)
    }

    /// The plugins `entry` offers, as the file at `path`.
    ///
    /// # Safety
    /// `entry` is null or a `clap_plugin_entry` that outlives `module` (for `None`, the program).
    pub unsafe fn with_entry(entry: *const clap_plugin_entry, path: &Path, module: Option<libloading::Library>) -> Result<Arc<Library>, String> {
        // SAFETY: the caller vouches for `entry`; what it points to is the plugin's to keep valid.
        unsafe {
            if entry.is_null() || !clap_version_is_compatible((*entry).clap_version) {
                return Err(format!("{} is for another version of CLAP", path.display()));
            }
            let at = CString::new(path.to_string_lossy().as_bytes()).unwrap_or_default();
            if !(*entry).init.is_some_and(|init| init(at.as_ptr())) {
                return Err(format!("{} would not start", path.display()));
            }
            let factory = (*entry).get_factory.map_or(ptr::null(), |get| get(CLAP_PLUGIN_FACTORY_ID.as_ptr())).cast::<clap_plugin_factory>();
            if factory.is_null() {
                (*entry).deinit.inspect(|deinit| deinit());
                return Err(format!("{} offers no plugins", path.display()));
            }
            let count = (*factory).get_plugin_count.map_or(0, |count| count(factory)).min(1024);
            let mut plugins = Vec::new();
            for i in 0..count {
                let Some(d) = (*factory).get_plugin_descriptor.map(|get| get(factory, i)).filter(|d| !d.is_null()) else { continue };
                let mut features = Vec::new();
                let mut at = (*d).features;
                while !at.is_null() && !(*at).is_null() && features.len() < 64 {
                    features.push(text(*at));
                    at = at.add(1);
                }
                let id = text((*d).id);
                if id.is_empty() {
                    continue;
                }
                plugins.push(Descriptor { id, name: text((*d).name), vendor: text((*d).vendor), instrument: features.iter().any(|f| f == "instrument") });
            }
            Ok(Arc::new(Library { entry, factory, path: path.to_path_buf(), plugins, _module: module, crashed: AtomicU32::new(0) }))
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let entry = self.entry;
        // SAFETY: the last copy of its plugins is gone; `deinit` is the entry's own.
        let ended = self.crashed.load(Ordering::Acquire) == 0 && guard::call(|| unsafe { (*entry).deinit.inspect(|deinit| deinit()) }).is_ok();
        // A file whose code crashed stays loaded, as the crash left it: unloading it could run more of it.
        if !ended {
            std::mem::forget(self._module.take());
        }
    }
}

/// The file the system loads for the plugin at `path`: on macOS a bundle's executable.
pub(crate) fn module_file(path: &Path) -> PathBuf {
    if cfg!(target_os = "macos") && path.is_dir() {
        let name = path.file_stem().unwrap_or_default();
        return path.join("Contents").join("MacOS").join(name);
    }
    path.to_path_buf()
}

/// The folders CLAP plugins are installed in, the user's first, and those `CLAP_PATH` names.
pub fn folders() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
    if cfg!(windows) {
        v.extend(env("LOCALAPPDATA").map(|dir| dir.join("Programs").join("Common").join("CLAP")));
        v.extend(env("COMMONPROGRAMFILES").map(|dir| dir.join("CLAP")));
    } else if cfg!(target_os = "macos") {
        v.extend(env("HOME").map(|home| home.join("Library/Audio/Plug-Ins/CLAP")));
        v.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
    } else {
        v.extend(env("HOME").map(|home| home.join(".clap")));
        v.extend(["/usr/lib/clap", "/usr/local/lib/clap"].map(PathBuf::from));
    }
    if let Some(more) = std::env::var_os("CLAP_PATH") {
        v.extend(std::env::split_paths(&more).filter(|dir| dir.is_absolute()));
    }
    v
}

/// The CLAP plugins in `folders` and the folders under them (a macOS bundle is not looked inside).
pub fn files(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut open: Vec<(PathBuf, usize)> = folders.iter().map(|dir| (dir.clone(), 0)).collect();
    while let Some((dir, depth)) = open.pop() {
        for item in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = item.path();
            let clap = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("clap"));
            if clap && (path.is_file() || (cfg!(target_os = "macos") && path.is_dir())) {
                out.push(path);
            } else if path.is_dir() && depth < 8 {
                open.push((path, depth + 1));
            }
        }
    }
    out.sort();
    out
}

/// What the plugin's calls into the host leave for the main thread.
#[derive(Default)]
struct HostData {
    /// It asked to be called on the main thread (`request_callback`).
    callback: AtomicBool,
    /// Its editor asked for this size.
    resize: Mutex<Option<(u32, u32)>>,
    /// Its editor was closed from its side (`gui.closed`), as the user closed a floating one.
    closed: AtomicBool,
    /// And the plugin destroyed it itself (`was_destroyed`): it is only acknowledged with
    /// `destroy`, never hidden.
    destroyed: AtomicBool,
    /// It rescanned all its parameters (`CLAP_PARAM_RESCAN_ALL`), which invalidates the cookies
    /// it gave them: changes go out with none from then on.
    rescanned: AtomicBool,
    /// Which host this is, for the tests to tell whether it was let go of.
    #[cfg(test)]
    serial: u64,
    /// The timers and files it asked the host to run (main thread).
    run_loop: Mutex<RunLoop>,
}

/// The hosts let go of, by serial.
#[cfg(test)]
pub(crate) static RELEASED_HOSTS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
#[cfg(test)]
static SERIALS: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
impl Drop for HostData {
    fn drop(&mut self) {
        RELEASED_HOSTS.lock().unwrap_or_else(PoisonError::into_inner).push(self.serial);
    }
}

/// The serial of the host a plugin was given. The plugin calls with it while it is alive.
#[cfg(test)]
pub(crate) fn host_serial(host: *const clap_host) -> u64 {
    // SAFETY: as the function says.
    unsafe { data(host) }.serial
}

/// Registrations a plugin may hold of each kind, and the longest timer period taken (an hour).
const MOST_REGISTRATIONS: usize = 256;
const LONGEST_PERIOD_MS: u32 = 3_600_000;

/// A timer a plugin set: its id, how often it fires and when next.
struct Timer {
    id: clap_id,
    every: Duration,
    next: Instant,
}

/// The timers and files a plugin asked the host to run (`clap.timer-support`,
/// `clap.posix-fd-support`). An editor in an X11 window has no event loop of its own: it hands
/// the host its display connection's file and its repaint timers, the editor windows' thread
/// ([`crate::editor`]) wakes the interface when one has something, and [`Instance::idle`] calls
/// the plugin back on the main thread, as CLAP asks. The plugin's callbacks run with no lock held,
/// so it may register and unregister from inside them.
#[derive(Default)]
struct RunLoop {
    timers: Vec<Timer>,
    files: Vec<Watched>,
    /// The id the next timer gets: ids are not used again in one copy.
    next_id: clap_id,
    /// The registration the next file gets, as the timers' ids.
    next_file: u64,
}

/// A file a plugin registered: which registration it is, the file, and what it is watched for.
/// The registration tells one apart from a later one for the same file, which the plugin may make
/// from inside a callback.
#[derive(Clone, Copy)]
struct Watched {
    registration: u64,
    fd: i32,
    flags: clap_posix_fd_flags,
}

impl RunLoop {
    /// A timer every `period_ms` from `now`: its id and when it first fires. `None` once there
    /// are too many, or no ids are left.
    fn add_timer(&mut self, period_ms: u32, now: Instant) -> Option<(clap_id, Instant)> {
        if self.timers.len() >= MOST_REGISTRATIONS {
            return None;
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).filter(|&next| next != CLAP_INVALID_ID)?;
        let every = Duration::from_millis(u64::from(period_ms.clamp(1, LONGEST_PERIOD_MS)));
        let next = now + every;
        self.timers.push(Timer { id, every, next });
        Some((id, next))
    }

    fn remove_timer(&mut self, id: clap_id) -> bool {
        let before = self.timers.len();
        self.timers.retain(|t| t.id != id);
        self.timers.len() != before
    }

    fn has_timer(&self, id: clap_id) -> bool {
        self.timers.iter().any(|t| t.id == id)
    }

    /// The timers due at `now`, each set for its next time from `now`: a late frame fires each
    /// once rather than every tick it missed.
    fn due(&mut self, now: Instant) -> Vec<clap_id> {
        self.timers
            .iter_mut()
            .filter(|t| t.next <= now)
            .map(|t| {
                t.next = now + t.every;
                t.id
            })
            .collect()
    }

    /// When the next timer is due.
    fn next(&self) -> Option<Instant> {
        self.timers.iter().map(|t| t.next).min()
    }

    /// Watches the file `fd` for what `flags` asks. Only reading is offered: the editor windows'
    /// thread waits for files to read, and a file open for writing would be ready at every look.
    fn add_file(&mut self, fd: i32, flags: clap_posix_fd_flags) -> bool {
        if fd < 0 || !watchable(flags) || self.files.len() >= MOST_REGISTRATIONS || self.files.iter().any(|f| f.fd == fd) {
            return false;
        }
        let registration = self.next_file;
        self.next_file += 1;
        self.files.push(Watched { registration, fd, flags });
        true
    }

    /// The flags `fd` was watched for before they became `flags`. It stays the same registration.
    fn modify_file(&mut self, fd: i32, flags: clap_posix_fd_flags) -> Option<clap_posix_fd_flags> {
        if !watchable(flags) {
            return None;
        }
        let entry = self.files.iter_mut().find(|f| f.fd == fd)?;
        Some(std::mem::replace(&mut entry.flags, flags))
    }

    /// The flags `fd` was watched for, no longer.
    fn remove_file(&mut self, fd: i32) -> Option<clap_posix_fd_flags> {
        let at = self.files.iter().position(|f| f.fd == fd)?;
        Some(self.files.swap_remove(at).flags)
    }

    /// The flags the registration `registration` is watched for, while it stands.
    fn watches(&self, registration: u64) -> Option<clap_posix_fd_flags> {
        self.files.iter().find(|f| f.registration == registration).map(|f| f.flags)
    }

    /// Ends the registration `registration`, not a later one for the same file: its file and the
    /// flags it was watched for.
    fn forget(&mut self, registration: u64) -> Option<(i32, clap_posix_fd_flags)> {
        let at = self.files.iter().position(|f| f.registration == registration)?;
        let file = self.files.swap_remove(at);
        Some((file.fd, file.flags))
    }
}

/// `flags` ask to read, and for nothing but reading and errors. Errors alone are refused: the
/// editor windows' thread waits for files to read, so nothing would wake the interface for them.
fn watchable(flags: clap_posix_fd_flags) -> bool {
    flags & CLAP_POSIX_FD_READ != 0 && flags & !(CLAP_POSIX_FD_READ | CLAP_POSIX_FD_ERROR) == 0
}

/// Tells the editor windows' thread to wait for `fd` when `flags` ask to read it, or no longer.
fn watch(fd: i32, flags: clap_posix_fd_flags, on: bool) {
    if flags & CLAP_POSIX_FD_READ != 0 {
        if on { crate::editor::watch(fd) } else { crate::editor::unwatch(fd) }
    }
}

static HOST_NAME: &CStr = c"LoopCraft";
static HOST_VENDOR: &CStr = c"Storyteller";
static HOST_URL: &CStr = c"https://getartcraft.com/apps/loopcraft";
static HOST_VERSION: &CStr = c"0.1";

/// What the host offers the plugin, by extension id.
///
/// # Safety
/// Called by the plugin with `id` null or a NUL-terminated string.
unsafe extern "C" fn host_extension(_host: *const clap_host, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return ptr::null();
    }
    // SAFETY: as the function says.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_THREAD_CHECK {
        return (&raw const THREAD_CHECK).cast();
    }
    if id == CLAP_EXT_GUI {
        return (&raw const GUI).cast();
    }
    if id == CLAP_EXT_LATENCY {
        return (&raw const LATENCY).cast();
    }
    if id == CLAP_EXT_PARAMS {
        return (&raw const PARAMS).cast();
    }
    // Where editors are X11 windows, which have no event loop of their own.
    if cfg!(all(unix, not(target_os = "macos"))) {
        if id == CLAP_EXT_TIMER_SUPPORT {
            return (&raw const TIMER_SUPPORT).cast();
        }
        if id == CLAP_EXT_POSIX_FD_SUPPORT {
            return (&raw const FD_SUPPORT).cast();
        }
    }
    ptr::null()
}

/// The host's own data behind `host`.
///
/// # Safety
/// `host` is one of ours: its `host_data` is the [`HostData`] of a live [`Instance`].
unsafe fn data<'a>(host: *const clap_host) -> &'a HostData {
    // SAFETY: as the function says.
    unsafe { &*(*host).host_data.cast::<HostData>() }
}

unsafe extern "C" fn host_request_callback(host: *const clap_host) {
    // SAFETY: the plugin calls back with the host it was given.
    unsafe { data(host) }.callback.store(true, Ordering::Release);
    crate::wake();
}

unsafe extern "C" fn host_nothing(_host: *const clap_host) {}

thread_local! {
    /// The thread is rendering audio: what CLAP's thread check asks.
    pub(crate) static AUDIO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "C" fn is_main_thread(_host: *const clap_host) -> bool {
    main_thread::here() && !AUDIO.with(std::cell::Cell::get)
}

unsafe extern "C" fn is_audio_thread(_host: *const clap_host) -> bool {
    AUDIO.with(std::cell::Cell::get)
}

static THREAD_CHECK: clap_host_thread_check = clap_host_thread_check { is_main_thread: Some(is_main_thread), is_audio_thread: Some(is_audio_thread) };

unsafe extern "C" fn gui_request_resize(host: *const clap_host, width: u32, height: u32) -> bool {
    // SAFETY: the plugin calls back with the host it was given.
    *unsafe { data(host) }.resize.lock().unwrap_or_else(PoisonError::into_inner) = Some((width, height));
    crate::wake();
    true
}

unsafe extern "C" fn gui_yes(_host: *const clap_host) -> bool {
    true
}

/// The editor was closed from its side: it is taken down on the main thread's next idle. One the
/// plugin destroyed itself is only acknowledged there, with `destroy` (CLAP: `was_destroyed`).
unsafe extern "C" fn gui_closed(host: *const clap_host, destroyed: bool) {
    // SAFETY: the plugin calls back with the host it was given.
    let data = unsafe { data(host) };
    if destroyed {
        data.destroyed.store(true, Ordering::Release);
    }
    data.closed.store(true, Ordering::Release);
    crate::wake();
}

static GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(host_nothing),
    request_resize: Some(gui_request_resize),
    request_show: Some(gui_yes),
    request_hide: Some(gui_yes),
    closed: Some(gui_closed),
};

static LATENCY: clap_host_latency = clap_host_latency { changed: Some(host_nothing) };

unsafe extern "C" fn params_rescan(host: *const clap_host, flags: u32) {
    if flags & CLAP_PARAM_RESCAN_ALL != 0 {
        // SAFETY: the plugin calls back with the host it was given.
        unsafe { data(host) }.rescanned.store(true, Ordering::Release);
    }
}
unsafe extern "C" fn params_clear(_host: *const clap_host, _id: u32, _flags: u32) {}

static PARAMS: clap_host_params = clap_host_params { rescan: Some(params_rescan), clear: Some(params_clear), request_flush: Some(host_nothing) };

/// The run loop behind `host`.
///
/// # Safety
/// As [`data`].
unsafe fn run_loop<'a>(host: *const clap_host) -> std::sync::MutexGuard<'a, RunLoop> {
    // SAFETY: as the function says.
    unsafe { data(host) }.run_loop.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" fn register_timer(host: *const clap_host, period_ms: u32, timer_id: *mut clap_id) -> bool {
    // Nothing would wake the interface for it without the editor windows' thread.
    if timer_id.is_null() || !crate::editor::serve() {
        return false;
    }
    // SAFETY: the plugin calls back with the host it was given.
    let Some((id, next)) = unsafe { run_loop(host) }.add_timer(period_ms, Instant::now()) else { return false };
    // SAFETY: the plugin's own place for the id, checked above.
    unsafe { *timer_id = id };
    crate::editor::schedule(next);
    true
}

unsafe extern "C" fn unregister_timer(host: *const clap_host, timer_id: clap_id) -> bool {
    // SAFETY: the plugin calls back with the host it was given.
    unsafe { run_loop(host) }.remove_timer(timer_id)
}

static TIMER_SUPPORT: clap_host_timer_support = clap_host_timer_support { register_timer: Some(register_timer), unregister_timer: Some(unregister_timer) };

unsafe extern "C" fn register_fd(host: *const clap_host, fd: i32, flags: clap_posix_fd_flags) -> bool {
    // Nothing would wake the interface for it without the editor windows' thread.
    if !crate::editor::serve() {
        return false;
    }
    // SAFETY: the plugin calls back with the host it was given.
    let added = unsafe { run_loop(host) }.add_file(fd, flags);
    if added {
        watch(fd, flags, true);
    }
    added
}

unsafe extern "C" fn modify_fd(host: *const clap_host, fd: i32, flags: clap_posix_fd_flags) -> bool {
    // SAFETY: the plugin calls back with the host it was given.
    let Some(before) = unsafe { run_loop(host) }.modify_file(fd, flags) else { return false };
    watch(fd, before, false);
    watch(fd, flags, true);
    true
}

unsafe extern "C" fn unregister_fd(host: *const clap_host, fd: i32) -> bool {
    // SAFETY: the plugin calls back with the host it was given.
    let Some(before) = unsafe { run_loop(host) }.remove_file(fd) else { return false };
    watch(fd, before, false);
    true
}

static FD_SUPPORT: clap_host_posix_fd_support =
    clap_host_posix_fd_support { register_fd: Some(register_fd), modify_fd: Some(modify_fd), unregister_fd: Some(unregister_fd) };

/// One copy of a plugin, set up to play at one rate.
pub struct Instance {
    lib: Arc<Library>,
    plugin: *const clap_plugin,
    gui: *const clap_plugin_gui,
    state: *const clap_plugin_state,
    /// What it is called back with for its timers and files (null: it has none).
    timer: *const clap_plugin_timer_support,
    files: *const clap_plugin_posix_fd_support,
    /// Kept alive for the plugin, which holds pointers to them: let go of after it is destroyed,
    /// and never once it crashed (it is not destroyed then, and a thread of its own may still
    /// call the host).
    _host: ManuallyDrop<Box<clap_host>>,
    data: ManuallyDrop<Box<HostData>>,
    pub name: String,
    /// Channels of its main input and output, read as it was set up (0: none).
    ins: usize,
    outs: usize,
    /// The exception code of the crash that stopped it; 0 while it runs.
    crashed: AtomicU32,
    /// It was activated (and is deactivated before it goes).
    active: AtomicBool,
    /// The frames it said it delays its sound by, as it was activated.
    latency: AtomicU32,
    /// Its state was too large when last asked for ([`Instance::save`]).
    too_large: AtomicBool,
    /// Its state call failed when last asked ([`Instance::save`]).
    failed: AtomicBool,
    /// Its editor, while it shows (main thread).
    pub(crate) editor: Mutex<Option<crate::editor::Window>>,
    /// Its editor was made floating, in a window of its own, and not destroyed yet (main thread).
    floating: AtomicBool,
    /// Its parameters as it described them once set up, by id, with the cookie each is sent with.
    params: Vec<(Param, usize)>,
}

/// The most parameters read of one plugin.
const MOST_PARAMS: u32 = 1 << 16;

/// A CLAP parameter's value for `value` (0..1 across its range): a whole step for a stepped one.
/// Weighed between the two ends, so that no range of finite ends overflows.
fn plain(param: &Param, value: f32) -> f64 {
    let v = f64::from(value.clamp(0.0, 1.0));
    let x = (param.min * (1.0 - v) + param.max * v).clamp(param.min, param.max);
    if param.steps > 0 { x.round() } else { x }
}

// SAFETY: CLAP has a copy called from the main thread and the audio thread; which call is made on
// which is kept to here (main thread through `main_thread`, audio through `Clap`).
unsafe impl Send for Instance {}
// SAFETY: as above.
unsafe impl Sync for Instance {}

/// The copies alive now, by the handle the interface names them by ([`Played::handle`]).
static INSTANCES: Mutex<Vec<(u64, Weak<Instance>)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The copy named `handle`, while it is alive.
pub(crate) fn instance(handle: u64) -> Option<Arc<Instance>> {
    INSTANCES.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(h, _)| *h == handle).and_then(|(_, i)| i.upgrade())
}

/// The copies alive now.
pub(crate) fn instances() -> Vec<Arc<Instance>> {
    let mut all = INSTANCES.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|(_, i)| i.strong_count() > 0);
    all.iter().filter_map(|(_, i)| i.upgrade()).collect()
}

impl Instance {
    /// Makes a copy of plugin `id` of `lib`, in `state` (its defaults for none), set up to play at
    /// `rate` in blocks of at most `max_block`. Main thread.
    pub fn new(lib: &Arc<Library>, id: &str, state: &[u8], rate: f32, max_block: usize) -> Result<Instance, String> {
        let name = lib.plugins.iter().find(|d| d.id == id).map_or_else(|| id.to_string(), |d| d.name.clone());
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut data = Box::new(HostData::default());
        #[cfg(test)]
        {
            data.serial = SERIALS.fetch_add(1, Ordering::Relaxed);
        }
        let host = Box::new(clap_host {
            clap_version: CLAP_VERSION,
            host_data: (&raw const *data).cast_mut().cast(),
            name: HOST_NAME.as_ptr(),
            vendor: HOST_VENDOR.as_ptr(),
            url: HOST_URL.as_ptr(),
            version: HOST_VERSION.as_ptr(),
            get_extension: Some(host_extension),
            request_restart: Some(host_nothing),
            request_process: Some(host_nothing),
            request_callback: Some(host_request_callback),
        });
        let cid = CString::new(id).map_err(|_| format!("{id} is no plugin id"))?;
        let factory = lib.factory;
        let stopped = |code| {
            lib.crashed.store(code, Ordering::Release);
            format!("{name} crashed as it started: {}", guard::describe(code))
        };
        // A plugin that crashed may still call the host from a thread of its own: what the host
        // is made of is left for it, never let go of.
        let leave = |host: Box<clap_host>, data: Box<HostData>, code| {
            let _left = ManuallyDrop::new((host, data));
            stopped(code)
        };
        // SAFETY: the factory is the file's; `host` and `cid` outlive the call, and the host
        // outlives the plugin (it is kept in the instance, which destroys the plugin first).
        let plugin = match guard::call(|| unsafe { (*factory).create_plugin.map_or(ptr::null(), |create| create(factory, &*host, cid.as_ptr())) }) {
            Ok(plugin) => plugin,
            Err(code) => return Err(leave(host, data, code)),
        };
        if plugin.is_null() {
            return Err(format!("{} has no plugin {id}", lib.path.display()));
        }
        // SAFETY: a plugin the factory made, used as CLAP says: init first, then its extensions.
        let started = guard::call(|| unsafe {
            let ok = (*plugin).init.is_some_and(|init| init(plugin));
            let ext = |id: &CStr| (*plugin).get_extension.map_or(ptr::null(), |get| get(plugin, id.as_ptr()));
            (
                ok,
                ext(CLAP_EXT_GUI).cast::<clap_plugin_gui>(),
                ext(CLAP_EXT_STATE).cast::<clap_plugin_state>(),
                ext(CLAP_EXT_AUDIO_PORTS).cast::<clap_plugin_audio_ports>(),
                ext(CLAP_EXT_PARAMS).cast::<clap_plugin_params>(),
                ext(CLAP_EXT_TIMER_SUPPORT).cast::<clap_plugin_timer_support>(),
                ext(CLAP_EXT_POSIX_FD_SUPPORT).cast::<clap_plugin_posix_fd_support>(),
            )
        });
        let (ok, gui, state_ext, ports, params, timer, files) = match started {
            Ok(started) => started,
            Err(code) => return Err(leave(host, data, code)),
        };
        let mut made = Instance {
            lib: lib.clone(),
            plugin,
            gui,
            state: state_ext,
            timer,
            files,
            _host: ManuallyDrop::new(host),
            data: ManuallyDrop::new(data),
            name,
            ins: 2,
            outs: 2,
            crashed: AtomicU32::new(0),
            active: AtomicBool::new(false),
            latency: AtomicU32::new(0),
            too_large: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            editor: Mutex::new(None),
            floating: AtomicBool::new(false),
            params: Vec::new(),
        };
        if !ok {
            return Err(format!("{} would not start", made.name));
        }
        if !state.is_empty() && !made.load(state) {
            log::warn!("{} did not take its saved state: it starts from its defaults", made.name);
        }
        (made.ins, made.outs) = made.channels(ports);
        made.params = made.read_params(params)?;
        let max = u32::try_from(max_block).unwrap_or(u32::MAX);
        // SAFETY: an initialised plugin, not active yet.
        let active = made.call(|plugin| unsafe { (*plugin).activate.is_some_and(|activate| activate(plugin, f64::from(rate), 1, max)) })?;
        if !active {
            return Err(format!("{} would not play at {rate} Hz", made.name));
        }
        made.active.store(true, Ordering::Release);
        // What it delays its sound by is asked once it is active, on the main thread (CLAP's rule).
        // SAFETY: the plugin's own extension, as CLAP says.
        let frames = made
            .call(|plugin| unsafe {
                let latency = (*plugin).get_extension.map_or(ptr::null(), |get| get(plugin, CLAP_EXT_LATENCY.as_ptr())).cast::<clap_plugin_latency>();
                latency.as_ref().and_then(|latency| latency.get).map_or(0, |get| get(plugin))
            })
            .unwrap_or(0);
        made.latency.store(frames, Ordering::Release);
        Ok(made)
    }

    /// Calls into the plugin under the guard; once it crashed, never again.
    fn call<R>(&self, f: impl FnOnce(*const clap_plugin) -> R) -> Result<R, String> {
        if let Some(code) = self.crash() {
            return Err(format!("{} was stopped after {}", self.name, guard::describe(code)));
        }
        let plugin = self.plugin;
        guard::call(|| f(plugin)).map_err(|code| {
            self.crashed.store(code, Ordering::Release);
            self.lib.crashed.store(code, Ordering::Release);
            log::error!("{} was stopped after {}", self.name, guard::describe(code));
            format!("{} was stopped after {}", self.name, guard::describe(code))
        })
    }

    /// The exception code of the crash that stopped it.
    pub fn crash(&self) -> Option<u32> {
        Some(self.crashed.load(Ordering::Acquire)).filter(|code| *code != 0)
    }

    /// Its parameters, those it hides left out, in order of id; an error if it crashed telling them. Main thread.
    fn read_params(&self, ext: *const clap_plugin_params) -> Result<Vec<(Param, usize)>, String> {
        // SAFETY: the plugin's own extension, asked as CLAP says; `info` is plain data it fills.
        let mut params = self.call(|plugin| unsafe {
            let Some((count, get)) = ext.as_ref().and_then(|ext| ext.count.zip(ext.get_info)) else { return Vec::new() };
            (0..count(plugin).min(MOST_PARAMS))
                .filter_map(|i| {
                    let mut info: clap_param_info = std::mem::zeroed();
                    if !get(plugin, i, &mut info) || info.flags & CLAP_PARAM_IS_HIDDEN != 0 {
                        return None;
                    }
                    let name: Vec<u8> = info.name.iter().take_while(|c| **c != 0).map(|c| u8::from_ne_bytes(c.to_ne_bytes())).collect();
                    let (min, max) = (info.min_value, info.max_value);
                    if !(min.is_finite() && max.is_finite() && min <= max) {
                        return None;
                    }
                    let default = if info.default_value.is_finite() { info.default_value.clamp(min, max) } else { min };
                    let param = Param {
                        id: info.id,
                        name: String::from_utf8_lossy(&name).into_owned(),
                        min,
                        max,
                        default,
                        // CLAP's values are its units: a change's 0..1 is laid evenly across them ([`plain`]).
                        normal_default: if max > min { (default - min) / (max - min) } else { 0.0 },
                        // A stepped parameter takes whole values (CLAP), one a step.
                        steps: if info.flags & CLAP_PARAM_IS_STEPPED != 0 { (max - min).round().clamp(1.0, f64::from(u32::MAX)) as u32 } else { 0 },
                        automatable: info.flags & CLAP_PARAM_IS_AUTOMATABLE != 0 && info.flags & CLAP_PARAM_IS_READONLY == 0,
                    };
                    Some((param, info.cookie as usize))
                })
                .collect::<Vec<_>>()
        })?;
        params.sort_by_key(|(p, _)| p.id);
        params.dedup_by_key(|(p, _)| p.id);
        Ok(params)
    }

    /// Channels of its main input and output (stereo for a plugin that does not say). Main thread, inactive.
    fn channels(&self, ports: *const clap_plugin_audio_ports) -> (usize, usize) {
        let count = |input: bool| {
            // SAFETY: the plugin's own extension, asked as CLAP says; `info` is plain data it fills.
            self.call(|plugin| unsafe {
                let Some(ports) = ports.as_ref() else { return 2 };
                if ports.count.map_or(0, |count| count(plugin, input)) == 0 {
                    return 0;
                }
                let mut info: clap_audio_port_info = std::mem::zeroed();
                if ports.get.is_some_and(|get| get(plugin, 0, input, &mut info)) { (info.channel_count as usize).min(64) } else { 2 }
            })
            .unwrap_or(0)
        };
        (count(true), count(false))
    }

    /// Its state as it saves it. Main thread. None, with `too_large` set, where it is more than a
    /// state may be; None too, with `failed` set, where its state call fails or crashes.
    pub fn save(&self) -> Option<Vec<u8>> {
        unsafe extern "C" fn write(stream: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
            // SAFETY: `ctx` is the pair below; the plugin hands `size` bytes at `buffer`.
            unsafe {
                let (out, full) = &mut *(*stream).ctx.cast::<(Vec<u8>, bool)>();
                let room = loopcraft_project::hosted::MAX_STATE.saturating_sub(out.len());
                *full |= size > room as u64;
                let size = usize::try_from(size).unwrap_or(0).min(room);
                if buffer.is_null() || size == 0 {
                    return if size == 0 { 0 } else { -1 };
                }
                out.extend_from_slice(std::slice::from_raw_parts(buffer.cast::<u8>(), size));
                size as i64
            }
        }
        self.too_large.store(false, Ordering::Release);
        self.failed.store(false, Ordering::Release);
        let state = self.state;
        if state.is_null() {
            return None;
        }
        // What it saved, and whether it had more to save than a state may be.
        let mut out: (Vec<u8>, bool) = (Vec::new(), false);
        let stream = clap_ostream { ctx: (&raw mut out).cast(), write: Some(write) };
        // SAFETY: the plugin's own extension, on the main thread; `stream` outlives the call.
        let saved = self.call(|plugin| unsafe { (*state).save.map(|save| save(plugin, &stream)) });
        self.too_large.store(out.1, Ordering::Release);
        // A plugin without a save call has no state to give; one whose call fails or crashes does.
        self.failed.store(!out.1 && matches!(saved, Ok(Some(false)) | Err(_)), Ordering::Release);
        let saved = matches!(saved, Ok(Some(true)));
        (saved && !out.1).then_some(out.0)
    }

    /// Sets its state to `bytes`, as it once saved it. Main thread.
    fn load(&self, bytes: &[u8]) -> bool {
        struct Reader<'a>(&'a [u8]);
        unsafe extern "C" fn read(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
            // SAFETY: `ctx` is the `Reader` below; the plugin has room for `size` bytes at `buffer`.
            unsafe {
                let reader = &mut *(*stream).ctx.cast::<Reader>();
                let n = usize::try_from(size).unwrap_or(usize::MAX).min(reader.0.len());
                if buffer.is_null() {
                    return -1;
                }
                let (now, rest) = reader.0.split_at(n);
                ptr::copy_nonoverlapping(now.as_ptr(), buffer.cast::<u8>(), n);
                reader.0 = rest;
                n as i64
            }
        }
        let state = self.state;
        if state.is_null() {
            return false;
        }
        let mut reader = Reader(bytes);
        let stream = clap_istream { ctx: (&raw mut reader).cast(), read: Some(read) };
        // SAFETY: the plugin's own extension, on the main thread; `stream` outlives the call.
        self.call(|plugin| unsafe { (*state).load.is_some_and(|load| load(plugin, &stream)) }).unwrap_or(false)
    }

    /// What it asked the main thread for since the last time: its callback, its timers and files,
    /// a new editor size; when its next timer is due. Main thread.
    pub(crate) fn idle(&self) -> Option<Instant> {
        if self.data.callback.swap(false, Ordering::AcqRel) {
            // SAFETY: what it asked for, on the main thread.
            let _ = self.call(|plugin| unsafe { (*plugin).on_main_thread.inspect(|f| f(plugin)) });
        }
        // Closed from its side, or a floating one stopped by a crash: the editor goes.
        if self.data.closed.swap(false, Ordering::AcqRel) || (self.floating.load(Ordering::Acquire) && self.crash().is_some()) {
            self.close_editor();
        }
        self.run_loop();
        let resize = self.data.resize.lock().unwrap_or_else(PoisonError::into_inner).take();
        let mut editor = self.editor.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(window) = editor.as_mut() {
            let gui = self.gui;
            if let Some((width, height)) = resize {
                // The plugin has resized itself: CLAP has the host resize the window around it,
                // without telling the plugin back through `set_size`.
                window.resize(width, height);
            } else if let Some((mut width, mut height)) = window.user_size() {
                // The user dragged the window's edges: the plugin is offered that size, rounded
                // to one it can take, and the window is fitted to what it settled on.
                // SAFETY: its own editor extension, on the main thread, while the editor shows.
                // A size it will not adjust to, or will not take, leaves it at the size it has,
                // which the window goes back to.
                let taken = self
                    .call(|plugin| unsafe {
                        let adjusted = (*gui).adjust_size.is_some_and(|f| f(plugin, &mut width, &mut height));
                        if adjusted && (*gui).set_size.is_some_and(|set| set(plugin, width, height)) {
                            return true;
                        }
                        (*gui).get_size.is_some_and(|f| f(plugin, &mut width, &mut height))
                    })
                    .unwrap_or(false);
                if taken {
                    window.resize(width, height);
                } else {
                    window.revert();
                }
            }
        }
        // Closed by the user, or stopped by a crash: the editor goes.
        if editor.as_ref().is_some_and(|window| window.closed() || self.crash().is_some()) {
            drop(editor);
            self.close_editor();
        }
        self.data.run_loop.lock().unwrap_or_else(PoisonError::into_inner).next()
    }

    /// Calls it back for the files it watches that have something, and the timers that are due.
    /// No lock is held while it runs: it may register and unregister from inside a callback, and
    /// one it let go of before its turn is not called. Main thread.
    fn run_loop(&self) {
        let (due, files) = {
            let mut run_loop = self.data.run_loop.lock().unwrap_or_else(PoisonError::into_inner);
            (run_loop.due(Instant::now()), run_loop.files.clone())
        };
        let still = |registration| self.data.run_loop.lock().unwrap_or_else(PoisonError::into_inner).watches(registration);
        if !files.is_empty() {
            let fds: Vec<std::ffi::c_int> = files.iter().map(|f| f.fd).collect();
            for (Watched { registration, fd, .. }, ready) in files.into_iter().zip(crate::editor::readable(&fds)) {
                let told = match ready {
                    crate::editor::Ready::Nothing => continue,
                    crate::editor::Ready::Data => CLAP_POSIX_FD_READ,
                    // Its end: it is told once, then no longer watched (it would stay "readable").
                    crate::editor::Ready::Ended => CLAP_POSIX_FD_READ | CLAP_POSIX_FD_ERROR,
                };
                // One a callback before it let go of, or replaced, is not told what was polled for it.
                let Some(flags) = still(registration) else { continue };
                let files_ext = self.files;
                // SAFETY: its own extension, on the main thread, for a file it registered.
                let _ = self.call(|plugin| unsafe {
                    files_ext.as_ref().and_then(|f| f.on_fd).inspect(|on_fd| on_fd(plugin, fd, told & (flags | CLAP_POSIX_FD_ERROR)))
                });
                // Only the registration that ended: one the plugin made again as it was told stays.
                if ready == crate::editor::Ready::Ended
                    && let Some((fd, before)) = self.data.run_loop.lock().unwrap_or_else(PoisonError::into_inner).forget(registration)
                {
                    watch(fd, before, false);
                }
            }
        }
        for id in due {
            if !self.data.run_loop.lock().unwrap_or_else(PoisonError::into_inner).has_timer(id) {
                continue;
            }
            let timer = self.timer;
            // SAFETY: its own extension, on the main thread, for a timer it registered.
            let _ = self.call(|plugin| unsafe { timer.as_ref().and_then(|t| t.on_timer).inspect(|on_timer| on_timer(plugin, id)) });
        }
    }

    /// Whether it has an editor the host can show here.
    pub fn has_editor(&self) -> bool {
        let gui = self.gui;
        // SAFETY: its own editor extension, on the main thread.
        !gui.is_null()
            && self
                .call(|plugin| unsafe {
                    let supported = |floating| (*gui).is_api_supported.is_some_and(|f| f(plugin, crate::editor::API.as_ptr(), floating));
                    (crate::editor::EMBEDS && supported(false)) || supported(true)
                })
                .unwrap_or(false)
    }

    /// Shows its editor, in a window of the host's where it can be embedded, else in its own. Main thread.
    pub fn open_editor(&self, title: &str) -> Result<(), String> {
        if self.editor.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|window| !window.closed()) {
            self.editor.lock().unwrap_or_else(PoisonError::into_inner).as_ref().inspect(|window| window.raise());
            return Ok(());
        }
        let gui = self.gui;
        // A floating editor that shows is asked to the front, not made again: CLAP makes one
        // editor until it is destroyed.
        if self.floating.load(Ordering::Acquire) && !self.data.closed.load(Ordering::Acquire) {
            // SAFETY: its own editor extension, on the main thread, while the editor exists.
            let shown = self.call(|plugin| unsafe { (*gui).show.is_some_and(|f| f(plugin)) })?;
            return if shown { Ok(()) } else { Err(format!("{} would not show its editor", self.name)) };
        }
        self.close_editor();
        self.data.closed.store(false, Ordering::Release);
        if gui.is_null() {
            return Err(format!("{} has no editor", self.name));
        }
        let api = crate::editor::API.as_ptr();
        // SAFETY: its own editor extension, on the main thread.
        let (embeds, floats) = self.call(|plugin| unsafe {
            let supported = |floating| (*gui).is_api_supported.is_some_and(|f| f(plugin, api, floating));
            (crate::editor::EMBEDS && supported(false), supported(true))
        })?;
        if embeds {
            match self.open_embedded(title) {
                Ok(()) => return Ok(()),
                // Its own window may still show where ours did not (no X11 display, say).
                Err(e) if floats && self.crash().is_none() => log::warn!("{e}; {} shows its editor in a window of its own", self.name),
                Err(e) => return Err(e),
            }
        }
        self.open_floating(title)
    }

    /// Makes its editor in a window of its own, as CLAP orders the calls: create, title, show.
    /// Main thread.
    fn open_floating(&self, title: &str) -> Result<(), String> {
        let (gui, api) = (self.gui, crate::editor::API.as_ptr());
        // SAFETY: its own editor extension, on the main thread.
        let made = self.call(|plugin| unsafe { (*gui).create.is_some_and(|create| create(plugin, api, true)) })?;
        if !made {
            return Err(format!("{} could not make its editor", self.name));
        }
        let title = CString::new(title).unwrap_or_default();
        // SAFETY: as above, after a successful `create`; `title` outlives the calls.
        let shown = self.call(|plugin| unsafe {
            (*gui).suggest_title.inspect(|f| f(plugin, title.as_ptr()));
            (*gui).show.is_some_and(|f| f(plugin))
        });
        if !shown.unwrap_or(false) {
            // SAFETY: as above: CLAP has a failed editor destroyed.
            let _ = self.call(|plugin| unsafe { (*gui).destroy.inspect(|f| f(plugin)) });
            return Err(format!("{} would not show its editor", self.name));
        }
        self.floating.store(true, Ordering::Release);
        Ok(())
    }

    /// Makes its editor in a window of ours, as CLAP orders the calls: create, scale, size,
    /// parent, show. A failure takes the editor down again. Main thread.
    fn open_embedded(&self, title: &str) -> Result<(), String> {
        let (gui, api) = (self.gui, crate::editor::API.as_ptr());
        // SAFETY: its own editor extension, on the main thread.
        let made = self.call(|plugin| unsafe { (*gui).create.is_some_and(|create| create(plugin, api, false)) })?;
        if !made {
            return Err(format!("{} could not make its editor", self.name));
        }
        // From here on a failure takes the editor down again, as CLAP has it destroyed.
        let destroy = || {
            // SAFETY: its own editor extension, on the main thread, after a successful `create`.
            let _ = self.call(|plugin| unsafe { (*gui).destroy.inspect(|f| f(plugin)) });
        };
        let (mut width, mut height) = (640u32, 480u32);
        let scale = crate::editor::scale();
        // SAFETY: as above. Cocoa sizes are logical and the plugin reads its scale from AppKit:
        // CLAP has the host leave `set_scale` out there.
        let resizable = self.call(|plugin| unsafe {
            if !cfg!(target_os = "macos") {
                (*gui).set_scale.map(|f| f(plugin, scale));
            }
            (*gui).get_size.map(|f| f(plugin, &mut width, &mut height));
            (*gui).can_resize.is_some_and(|f| f(plugin))
        });
        let resizable = resizable.inspect_err(|_| destroy())?;
        let window = crate::editor::Window::open(title, width.clamp(16, 8192), height.clamp(16, 8192), resizable).inspect_err(|_| destroy())?;
        let parent = clap_window { api, specific: window_handle(&window) };
        // SAFETY: as above; `parent` names a window that outlives the editor in it.
        let parented = self.call(|plugin| unsafe { (*gui).set_parent.is_some_and(|f| f(plugin, &parent)) });
        if !parented.unwrap_or(false) {
            destroy();
            return Err(format!("{} would not show its editor in a window of ours", self.name));
        }
        // SAFETY: as above.
        let shown = self.call(|plugin| unsafe { (*gui).show.is_some_and(|f| f(plugin)) });
        if !shown.unwrap_or(false) {
            destroy();
            return Err(format!("{} would not show its editor", self.name));
        }
        window.show();
        *self.editor.lock().unwrap_or_else(PoisonError::into_inner) = Some(window);
        Ok(())
    }

    pub fn editor_open(&self) -> bool {
        self.floating.load(Ordering::Acquire) || self.editor.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|window| !window.closed())
    }

    /// Takes its editor down, and the window of ours it was in if it was embedded. Main thread.
    pub fn close_editor(&self) {
        let window = self.editor.lock().unwrap_or_else(PoisonError::into_inner).take();
        let floating = self.floating.swap(false, Ordering::AcqRel);
        if window.is_none() && !floating {
            return;
        }
        // One the plugin destroyed itself is not hidden: its resources are gone.
        let destroyed = self.data.destroyed.swap(false, Ordering::AcqRel);
        let gui = self.gui;
        // SAFETY: its own editor extension, on the main thread, while the editor exists (or to
        // acknowledge one the plugin destroyed).
        let _ = self.call(|plugin| unsafe {
            if !destroyed {
                (*gui).hide.map(|f| f(plugin));
            }
            (*gui).destroy.inspect(|f| f(plugin));
        });
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.close_editor();
        // SAFETY: the last use of the plugin, on the main thread ([`Clap`] posts it there): it is
        // deactivated and destroyed as CLAP orders. One that crashed is left as it is.
        let active = self.active.load(Ordering::Acquire);
        let _ = self.call(|plugin| unsafe {
            if active {
                (*plugin).deactivate.inspect(|f| f(plugin));
            }
            (*plugin).destroy.inspect(|f| f(plugin));
        });
        // What it left registered (one that crashed could not let go) is watched no longer.
        let run_loop = std::mem::take(&mut *self.data.run_loop.lock().unwrap_or_else(PoisonError::into_inner));
        for file in run_loop.files {
            watch(file.fd, file.flags, false);
        }
        if self.crash().is_none() {
            // SAFETY: the plugin is destroyed and holds them no more; never used again.
            unsafe {
                ManuallyDrop::drop(&mut self._host);
                ManuallyDrop::drop(&mut self.data);
            }
        }
    }
}

/// The window `window` as CLAP names it here: an X11 window id, an `NSView` on macOS, else a
/// Win32 `HWND`.
fn window_handle(window: &crate::editor::Window) -> clap_window_handle {
    if cfg!(all(unix, not(target_os = "macos"))) {
        clap_window_handle { x11: window.handle() as usize as std::ffi::c_ulong }
    } else if cfg!(target_os = "macos") {
        clap_window_handle { cocoa: window.handle() }
    } else {
        clap_window_handle { win32: window.handle() }
    }
}

/// A copy of a CLAP plugin as the render plays it.
pub struct Clap {
    instance: Option<Arc<Instance>>,
    handle: u64,
    instrument: bool,
    processing: bool,
    steady: i64,
    notes: Vec<clap_event_note>,
    /// Poly pressure, as note expressions; channel pressure and the pitch wheel, as MIDI.
    pressures: Vec<clap_event_note_expression>,
    midi: Vec<clap_event_midi>,
    order: Vec<*const clap_event_header>,
    /// The parameter changes of the next block, and the same as CLAP events.
    pending: Vec<Change>,
    values: Vec<clap_event_param_value>,
    /// The sound handed to an effect, and room for channels past the two the render has.
    input: Vec<Vec<f32>>,
    extra: Vec<Vec<f32>>,
    in_ptrs: Vec<*mut f32>,
    out_ptrs: Vec<*mut f32>,
}

// SAFETY: the pointers it holds point into its own buffers and its instance, used only by the one
// thread that holds it.
unsafe impl Send for Clap {}

/// Makes a copy of plugin `id` of the file at `path` for the render. Any thread: the making itself
/// is done on the main thread.
pub fn load(path: &Path, id: &str, state: &[u8], rate: f32, max_block: usize) -> Result<Box<dyn Played>, String> {
    let (path, id, state) = (path.to_path_buf(), id.to_string(), state.to_vec());
    main_thread::run(move || {
        let lib = Library::open(&path)?;
        let instrument = lib.plugins.iter().find(|d| d.id == id).is_some_and(|d| d.instrument);
        let instance = Instance::new(&lib, &id, &state, rate, max_block)?;
        Ok(Box::new(Clap::new(instance, instrument, max_block)) as Box<dyn Played>)
    })?
}

impl Clap {
    fn new(instance: Instance, instrument: bool, max_block: usize) -> Clap {
        let (ins, outs) = (instance.ins, instance.outs);
        let handle = NEXT.fetch_add(1, Ordering::Relaxed);
        let instance = Arc::new(instance);
        INSTANCES.lock().unwrap_or_else(PoisonError::into_inner).push((handle, Arc::downgrade(&instance)));
        let room = |n: usize| (0..n).map(|_| vec![0.0; max_block]).collect::<Vec<_>>();
        Clap {
            instance: Some(instance),
            handle,
            instrument,
            processing: false,
            steady: 0,
            notes: Vec::with_capacity(512),
            pressures: Vec::with_capacity(512),
            midi: Vec::with_capacity(512),
            order: Vec::with_capacity(1024),
            pending: Vec::with_capacity(512),
            values: Vec::with_capacity(512),
            input: room(ins),
            extra: room(outs.saturating_sub(2)),
            in_ptrs: Vec::with_capacity(ins),
            out_ptrs: Vec::with_capacity(outs),
        }
    }
}

/// Channel pressure or the pitch wheel as a MIDI 1.0 message on the first MIDI channel.
fn midi(n: &Note) -> [u8; 3] {
    match n.touch {
        Touch::Bend => {
            let wheel = ((n.vel.clamp(-1.0, 1.0) + 1.0) * 8192.0).round().min(16383.0) as u16;
            [0xE0, (wheel & 0x7F) as u8, (wheel >> 7) as u8]
        }
        _ => [0xD0, (n.vel.clamp(0.0, 1.0) * 127.0).round() as u8, 0],
    }
}

/// `x` in CLAP's fixed point, `factor` to the unit; 0 for what is not a number.
fn fixed(x: f64, factor: i64) -> i64 {
    // (A float cast to an integer saturates.)
    if x.is_finite() { (x * factor as f64).round() as i64 } else { 0 }
}

/// Where the song is, as CLAP tells a plugin: its tempo, signature, play state and position in
/// quarter notes and in seconds, and the loop region playback goes round, when it does.
fn transport_of(t: &Transport) -> clap_event_transport {
    let playing = if t.playing { CLAP_TRANSPORT_IS_PLAYING } else { 0 };
    let looped = if t.cycle.is_some() { CLAP_TRANSPORT_IS_LOOP_ACTIVE } else { 0 };
    let cycle = t.cycle.unwrap_or(Cycle { start: 0.0, end: 0.0, start_seconds: 0.0, end_seconds: 0.0 });
    clap_event_transport {
        header: clap_event_header {
            size: size_of::<clap_event_transport>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_TRANSPORT,
            flags: 0,
        },
        flags: CLAP_TRANSPORT_HAS_TEMPO
            | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
            | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
            | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
            | playing
            | looped,
        song_pos_beats: fixed(t.quarters, CLAP_BEATTIME_FACTOR),
        song_pos_seconds: fixed(t.seconds, CLAP_SECTIME_FACTOR),
        tempo: if t.tempo.is_finite() && t.tempo > 0.0 { t.tempo } else { 120.0 },
        tempo_inc: 0.0,
        loop_start_beats: fixed(cycle.start, CLAP_BEATTIME_FACTOR),
        loop_end_beats: fixed(cycle.end, CLAP_BEATTIME_FACTOR),
        loop_start_seconds: fixed(cycle.start_seconds, CLAP_SECTIME_FACTOR),
        loop_end_seconds: fixed(cycle.end_seconds, CLAP_SECTIME_FACTOR),
        bar_start: fixed(t.bar_start, CLAP_BEATTIME_FACTOR),
        bar_number: i32::try_from(t.bar).unwrap_or(i32::MAX),
        tsig_num: u16::try_from(t.beats.max(1)).unwrap_or(u16::MAX),
        tsig_denom: u16::try_from(t.unit.max(1)).unwrap_or(u16::MAX),
    }
}

unsafe extern "C" fn events_size(list: *const clap_input_events) -> u32 {
    // SAFETY: `ctx` is the `Clap::order` of the process call that handed the list over.
    unsafe { (*(*list).ctx.cast::<Vec<*const clap_event_header>>()).len() as u32 }
}

unsafe extern "C" fn events_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    // SAFETY: as above.
    let order = unsafe { &*(*list).ctx.cast::<Vec<*const clap_event_header>>() };
    order.get(index as usize).copied().unwrap_or(ptr::null())
}

unsafe extern "C" fn events_out(_list: *const clap_output_events, _event: *const clap_event_header) -> bool {
    true
}

static NO_EVENTS_OUT: clap_output_events = clap_output_events { ctx: ptr::null_mut(), try_push: Some(events_out) };

impl Played for Clap {
    fn process(&mut self, notes: &[Note], transport: &Transport, l: &mut [f32], r: &mut [f32]) {
        let Some(instance) = self.instance.as_ref().filter(|i| i.crash().is_none()) else {
            if self.instrument {
                l.fill(0.0);
                r.fill(0.0);
            }
            self.pending.clear();
            return;
        };
        let frames = l.len().min(r.len()).min(self.input.first().map_or(usize::MAX, Vec::len)).min(self.extra.first().map_or(usize::MAX, Vec::len));
        if frames == 0 {
            self.pending.clear();
            return;
        }
        AUDIO.with(|audio| audio.set(true));
        if !self.processing {
            // SAFETY: an active plugin, on the thread that renders it.
            self.processing = instance.call(|plugin| unsafe { (*plugin).start_processing.is_none_or(|start| start(plugin)) }).unwrap_or(false);
        }
        self.notes.clear();
        self.pressures.clear();
        self.midi.clear();
        let header = |n: &Note, size: usize, type_| clap_event_header { size: size as u32, time: n.at, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 };
        let key = |n: &Note| i16::from(n.key.min(127));
        let notes = notes.iter().filter(|n| (n.at as usize) < frames);
        for n in notes.clone() {
            match n.touch {
                Touch::Key => self.notes.push(clap_event_note {
                    header: header(n, size_of::<clap_event_note>(), if n.vel > 0.0 { CLAP_EVENT_NOTE_ON } else { CLAP_EVENT_NOTE_OFF }),
                    note_id: n.note_id,
                    port_index: 0,
                    channel: 0,
                    key: key(n),
                    velocity: f64::from(n.vel.clamp(0.0, 1.0)),
                }),
                Touch::Pressure => self.pressures.push(clap_event_note_expression {
                    header: header(n, size_of::<clap_event_note_expression>(), CLAP_EVENT_NOTE_EXPRESSION),
                    expression_id: CLAP_NOTE_EXPRESSION_PRESSURE,
                    note_id: -1,
                    port_index: 0,
                    channel: 0,
                    key: key(n),
                    value: f64::from(n.vel.clamp(0.0, 1.0)),
                }),
                Touch::ChannelPressure | Touch::Bend => {
                    self.midi.push(clap_event_midi { header: header(n, size_of::<clap_event_midi>(), CLAP_EVENT_MIDI), port_index: 0, data: midi(n) })
                }
            }
        }
        // The parameter changes, on the block's frames, each sent with its cookie.
        self.values.clear();
        let last = frames as u32 - 1;
        let cookies = !instance.data.rescanned.load(Ordering::Acquire);
        for c in self.pending.drain(..) {
            let Ok(at) = instance.params.binary_search_by_key(&c.id, |(p, _)| p.id) else { continue };
            let (param, cookie) = &instance.params[at];
            if !c.value.is_finite() || !param.automatable {
                continue;
            }
            self.values.push(clap_event_param_value {
                header: clap_event_header {
                    size: size_of::<clap_event_param_value>() as u32,
                    time: c.at.min(last),
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_PARAM_VALUE,
                    flags: 0,
                },
                param_id: c.id,
                cookie: if cookies { *cookie as *mut c_void } else { ptr::null_mut() },
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: plain(param, c.value),
            });
        }
        // In the order they were handed over, which is the order they sound in, a parameter
        // change before the notes of its frame.
        let (mut kept, mut pressed, mut sent) = (self.notes.iter(), self.pressures.iter(), self.midi.iter());
        let mut values = self.values.iter().peekable();
        self.order.clear();
        for n in notes {
            while let Some(v) = values.next_if(|v| v.header.time <= n.at) {
                self.order.push(&raw const v.header);
            }
            let next = match n.touch {
                Touch::Key => kept.next().map(|e| &raw const e.header),
                Touch::Pressure => pressed.next().map(|e| &raw const e.header),
                Touch::ChannelPressure | Touch::Bend => sent.next().map(|e| &raw const e.header),
            };
            self.order.extend(next);
        }
        self.order.extend(values.map(|v| &raw const v.header));
        let events_in = clap_input_events { ctx: (&raw mut self.order).cast(), size: Some(events_size), get: Some(events_get) };

        // The sound in: the render's two sides, a mono input their mix.
        let ins = self.input.len();
        for (i, side) in self.input.iter_mut().enumerate() {
            match (ins, i) {
                (1, _) => side.iter_mut().zip(l.iter().zip(r.iter())).for_each(|(x, (a, b))| *x = (a + b) * 0.5),
                (_, 0) => side.get_mut(..frames).into_iter().for_each(|x| x.copy_from_slice(&l[..frames])),
                (_, 1) => side.get_mut(..frames).into_iter().for_each(|x| x.copy_from_slice(&r[..frames])),
                _ => side.fill(0.0),
            }
        }
        self.in_ptrs.clear();
        self.in_ptrs.extend(self.input.iter_mut().map(|side| side.as_mut_ptr()));
        let outs = 2 + self.extra.len();
        self.out_ptrs.clear();
        self.out_ptrs.push(l.as_mut_ptr());
        if outs > 1 {
            self.out_ptrs.push(r.as_mut_ptr());
        }
        self.out_ptrs.extend(self.extra.iter_mut().map(|side| side.as_mut_ptr()));
        let declared = instance.outs;
        let buffer = |ptrs: &mut Vec<*mut f32>, channels: usize| clap_audio_buffer {
            data32: ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: channels as u32,
            latency: 0,
            constant_mask: 0,
        };
        let audio_in = buffer(&mut self.in_ptrs, ins);
        let mut audio_out = buffer(&mut self.out_ptrs, declared.min(outs));
        let transport = transport_of(transport);
        let process = clap_process {
            steady_time: self.steady,
            frames_count: frames as u32,
            transport: &transport,
            audio_inputs: &audio_in,
            audio_outputs: &mut audio_out,
            audio_inputs_count: u32::from(ins > 0),
            audio_outputs_count: u32::from(declared > 0),
            in_events: &events_in,
            out_events: &NO_EVENTS_OUT,
        };
        if self.instrument || declared == 0 {
            l[..frames].fill(0.0);
            r[..frames].fill(0.0);
        }
        // SAFETY: an active, processing plugin on the render's thread; every buffer and list named
        // in `process` lives until the call returns.
        let done = instance.call(|plugin| unsafe { (*plugin).process.map(|process_block| process_block(plugin, &process)) });
        AUDIO.with(|audio| audio.set(false));
        self.steady = self.steady.saturating_add(frames as i64);
        match done {
            // A mono plugin: both sides hear it.
            Ok(_) if declared == 1 => r[..frames].copy_from_slice(&l[..frames]),
            Ok(_) => {}
            // Stopped: an instrument falls silent, an effect passes what it was handed.
            Err(_) => {
                l[..frames].fill(0.0);
                r[..frames].fill(0.0);
                if !self.instrument && ins > 0 {
                    for (out, side) in [&mut *l, &mut *r].into_iter().zip(self.input.iter().cycle()) {
                        out[..frames].copy_from_slice(&side[..frames]);
                    }
                }
            }
        }
    }

    fn silence(&mut self) {
        let Some(instance) = self.instance.as_ref() else { return };
        if self.processing {
            // SAFETY: the render's thread; stopping lets the plugin drop what it holds.
            let _ = instance.call(|plugin| unsafe { (*plugin).stop_processing.inspect(|stop| stop(plugin)) });
            self.processing = false;
        }
    }

    fn save(&mut self) -> Option<Vec<u8>> {
        self.saver().and_then(|read| read())
    }

    fn too_large(&self) -> bool {
        self.instance.as_ref().is_some_and(|instance| instance.too_large.load(Ordering::Acquire))
    }

    fn failed(&self) -> bool {
        self.instance.as_ref().is_some_and(|instance| instance.failed.load(Ordering::Acquire))
    }

    fn saver(&self) -> Option<Saver> {
        let instance = self.instance.clone()?;
        Some(Box::new(move || main_thread::run(move || instance.save()).ok().flatten()))
    }

    fn handle(&self) -> u64 {
        self.handle
    }

    fn latency(&self) -> usize {
        self.instance.as_ref().map_or(0, |instance| instance.latency.load(Ordering::Acquire) as usize)
    }

    fn params(&self) -> Vec<Param> {
        self.instance.as_ref().map_or_else(Vec::new, |instance| instance.params.iter().map(|(p, _)| p.clone()).collect())
    }

    fn automate(&mut self, changes: &[Change]) {
        self.pending.clear();
        let room = self.pending.capacity();
        self.pending.extend(changes.iter().take(room).copied());
    }
}

impl Drop for Clap {
    fn drop(&mut self) {
        // Not told to stop processing first: that call is [audio-thread], and a thread is the audio
        // thread only during a block, which a copy is never let go in. CLAP lets deactivation come
        // whatever the processing state. Deactivated and destroyed on the main thread, where CLAP
        // wants it.
        if let Some(instance) = self.instance.take() {
            main_thread::post(move || drop(instance));
        }
    }
}

/// Keeps `lib` among the files loaded now, by its path: a test's plugins, part of this program.
#[cfg(test)]
pub(crate) fn remember(lib: &Arc<Library>) {
    LIBRARIES.lock().unwrap_or_else(PoisonError::into_inner).push((lib.path.clone(), Arc::downgrade(lib)));
}

#[cfg(test)]
mod run_loop_tests {
    use super::*;
    use clap_sys::ext::posix_fd_support::CLAP_POSIX_FD_WRITE;

    #[test]
    fn a_timer_fires_once_per_late_look_and_not_after_it_goes() {
        let mut run_loop = RunLoop::default();
        let now = Instant::now();
        let (a, first) = run_loop.add_timer(10, now).unwrap();
        let (b, _) = run_loop.add_timer(0, now).unwrap();
        assert_ne!(a, b, "each timer has its own id");
        assert!(first > now && run_loop.next().is_some_and(|next| next <= first));
        assert!(run_loop.due(now).is_empty(), "not due yet");
        let late = now + Duration::from_secs(1);
        let mut due = run_loop.due(late);
        due.sort_unstable();
        assert_eq!(due, vec![a, b], "a late look fires each once");
        assert!(run_loop.due(late).is_empty(), "and sets it for later");
        assert!(run_loop.remove_timer(a) && !run_loop.remove_timer(a));
        assert_eq!(run_loop.due(late + Duration::from_secs(1)), vec![b]);
        assert!(!run_loop.has_timer(a) && run_loop.has_timer(b));
    }

    #[test]
    fn a_file_is_watched_once_for_reading_and_ended_by_its_own_registration() {
        let mut run_loop = RunLoop::default();
        assert!(run_loop.add_file(7, CLAP_POSIX_FD_READ | CLAP_POSIX_FD_ERROR));
        assert!(!run_loop.add_file(7, CLAP_POSIX_FD_READ), "a file is registered once");
        assert!(!run_loop.add_file(-1, CLAP_POSIX_FD_READ), "no such file");
        assert!(!run_loop.add_file(8, CLAP_POSIX_FD_WRITE), "writing is not offered");
        assert!(!run_loop.add_file(8, CLAP_POSIX_FD_ERROR), "nor errors alone");
        assert_eq!(run_loop.modify_file(7, CLAP_POSIX_FD_WRITE), None);
        assert_eq!(run_loop.modify_file(7, CLAP_POSIX_FD_ERROR), None);
        assert_eq!(run_loop.modify_file(7, CLAP_POSIX_FD_READ), Some(CLAP_POSIX_FD_READ | CLAP_POSIX_FD_ERROR));
        assert_eq!(run_loop.modify_file(9, CLAP_POSIX_FD_READ), None, "not registered");
        let first = run_loop.files[0].registration;
        assert_eq!(run_loop.watches(first), Some(CLAP_POSIX_FD_READ), "a modified file stays the same registration");
        assert_eq!(run_loop.remove_file(7), Some(CLAP_POSIX_FD_READ));
        assert_eq!(run_loop.remove_file(7), None);
        // The same file registered again is another registration: ending the first leaves it.
        assert!(run_loop.add_file(7, CLAP_POSIX_FD_READ));
        let again = run_loop.files[0].registration;
        assert_ne!(again, first);
        assert_eq!(run_loop.watches(first), None);
        assert_eq!(run_loop.forget(first), None, "the first registration ended already");
        assert_eq!(run_loop.watches(again), Some(CLAP_POSIX_FD_READ));
        assert_eq!(run_loop.forget(again), Some((7, CLAP_POSIX_FD_READ)));
        assert!(run_loop.files.is_empty());
    }
}
