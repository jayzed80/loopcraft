//! The host against stand-in CLAP plugins compiled into the tests: an instrument that holds each
//! note's velocity as a level and keeps a gain as its state, an effect that halves its input, and
//! an effect that crashes the first time it is played. Each has an editor that only floats and,
//! as strict plugins do, is made once until it is destroyed.

use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    CLAP_EVENT_NOTE_ON, CLAP_EVENT_PARAM_VALUE, CLAP_EVENT_TRANSPORT, CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_SECONDS_TIMELINE,
    CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_LOOP_ACTIVE, CLAP_TRANSPORT_IS_PLAYING, clap_event_note,
    clap_event_param_value, clap_event_transport,
};
use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_gui_resize_hints, clap_host_gui, clap_plugin_gui, clap_window};
use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED, CLAP_PARAM_RESCAN_ALL, clap_host_params,
    clap_param_info, clap_plugin_params,
};
use clap_sys::ext::posix_fd_support::{CLAP_EXT_POSIX_FD_SUPPORT, clap_plugin_posix_fd_support, clap_posix_fd_flags};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_plugin_state};
use clap_sys::ext::thread_check::{CLAP_EXT_THREAD_CHECK, clap_host_thread_check};
use clap_sys::ext::timer_support::{CLAP_EXT_TIMER_SUPPORT, clap_plugin_timer_support};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::{CLAP_PROCESS_CONTINUE, clap_process, clap_process_status};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;
use loopcraft_audio::hosted::{Change, Cycle, Note, Param, Plugin as Played, Touch, Transport};

use crate::clap;

struct Sync<T>(T);
// SAFETY: the stand-ins' tables are never changed after they are made.
unsafe impl<T> std::marker::Sync for Sync<T> {}

const INSTRUMENT: &[*const c_char; 2] = &[c"instrument".as_ptr(), ptr::null()];
const EFFECT: &[*const c_char; 2] = &[c"audio-effect".as_ptr(), ptr::null()];

const fn descriptor(id: &'static CStr, name: &'static CStr, features: &'static [*const c_char; 2]) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: CLAP_VERSION,
        id: id.as_ptr(),
        name: name.as_ptr(),
        vendor: c"Stand-ins".as_ptr(),
        url: c"".as_ptr(),
        manual_url: c"".as_ptr(),
        support_url: c"".as_ptr(),
        version: c"1".as_ptr(),
        description: c"".as_ptr(),
        features: features.as_ptr(),
    }
}

static DESCRIPTORS: Sync<[clap_plugin_descriptor; 5]> = Sync([
    descriptor(c"test.synth", c"Synth", INSTRUMENT),
    descriptor(c"test.half", c"Half", EFFECT),
    descriptor(c"test.crash", c"Crash", EFFECT),
    descriptor(c"test.params-crash", c"Params crash", EFFECT),
    descriptor(c"test.extension-crash", c"Extension crash", EFFECT),
]);

/// A stand-in's own memory: which it is, the keys it holds and its gain, and its host.
struct Stand {
    plugin: clap_plugin,
    host: *const clap_host,
    which: usize,
    held: Vec<(i16, i32, f32)>,
    gain: f32,
    /// Its editor was made and not destroyed yet.
    editor: bool,
    /// It let go of its editor's resources itself, as `closed(true)` tells the host.
    released: bool,
    /// The times its editor was hidden after it let go of it.
    hidden_released: u32,
    /// It refuses to show its editor.
    refuses_show: bool,
    /// The times its timers fired, and what it was told of its files.
    timers: u32,
    told: Vec<(i32, u32)>,
    /// It also takes a window of the host's for its editor (it never parents itself in one).
    embeds: bool,
    /// Whether each editor it made floats.
    made: Vec<bool>,
}

static DESTROYED: AtomicU32 = AtomicU32::new(0);
/// The serial of the host each stand-in that crashes as it starts was given, noted as it
/// crashed: the params-crash one (3) in `get_info`, the extension-crash one (4) asked for
/// its parameters' extension.
static CRASHED_HOSTS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
/// The times a stand-in was destroyed while its editor still existed.
static DESTROYED_WITH_EDITOR: AtomicU32 = AtomicU32::new(0);
/// The times a stand-in was told to stop processing on a thread its host says is not the audio thread.
static STOPPED_OFF_THREAD: AtomicU32 = AtomicU32::new(0);

unsafe fn stand<'a>(plugin: *const clap_plugin) -> &'a mut Stand {
    unsafe { &mut *(*plugin).plugin_data.cast::<Stand>() }
}

unsafe extern "C" fn yes(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn nothing(_: *const clap_plugin) {}
/// Asks the host, as strict plugins do, whether this is the audio thread (CLAP: [audio-thread]).
unsafe extern "C" fn stop_processing(plugin: *const clap_plugin) {
    // SAFETY: the host calls with the plugin it made, whose data is a live `Stand`.
    let host = unsafe { stand(plugin) }.host;
    // SAFETY: `host` is the host the plugin was made with, alive while the plugin is; CLAP's
    // extension names are C strings.
    let check = unsafe { (*host).get_extension.map(|get| get(host, CLAP_EXT_THREAD_CHECK.as_ptr())) }.unwrap_or(ptr::null()).cast::<clap_host_thread_check>();
    // SAFETY: a thread check the host handed out, as long-lived as the host.
    if !check.is_null() && !unsafe { (*check).is_audio_thread.is_some_and(|audio| audio(host)) } {
        STOPPED_OFF_THREAD.fetch_add(1, Ordering::SeqCst);
    }
}
unsafe extern "C" fn activate(_: *const clap_plugin, _: f64, _: u32, _: u32) -> bool {
    true
}
unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    DESTROYED.fetch_add(1, Ordering::SeqCst);
    if unsafe { stand(plugin) }.editor {
        DESTROYED_WITH_EDITOR.fetch_add(1, Ordering::SeqCst);
    }
    drop(unsafe { Box::from_raw((*plugin).plugin_data.cast::<Stand>()) });
}

thread_local! {
    /// The transport the last block played on this thread was handed, `None` for none.
    static TOLD: Cell<Option<clap_event_transport>> = const { Cell::new(None) };
    /// The parameter changes the last block played on this thread was handed: frame, id, cookie, value.
    static CHANGED: std::cell::RefCell<Vec<(u32, u32, usize, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The synth's parameters: its gain (0..2), a stepped mode (0..4), a level it only reports and
/// one it hides.
const GAIN: u32 = 7;
const MODE: u32 = 3;
const LEVEL: u32 = 5;
const HIDDEN: u32 = 9;

unsafe extern "C" fn process(plugin: *const clap_plugin, p: *const clap_process) -> clap_process_status {
    unsafe {
        let s = stand(plugin);
        let p = &*p;
        TOLD.with(|told| told.set(p.transport.as_ref().copied()));
        let frames = p.frames_count as usize;
        let out = &*p.audio_outputs;
        let (l, r) = (*out.data32, *out.data32.add(1));
        if s.which == 2 {
            // An access violation, as a plugin with a bug makes one.
            (16 as *mut u8).write_volatile(1);
        }
        if s.which == 1 {
            let input = &*p.audio_inputs;
            let (a, b) = (*input.data32, *input.data32.add(1));
            for i in 0..frames {
                *l.add(i) = *a.add(i) * 0.5;
                *r.add(i) = *b.add(i) * 0.5;
            }
            return CLAP_PROCESS_CONTINUE;
        }
        let events = &*p.in_events;
        let count = events.size.map_or(0, |size| size(events));
        let mut next = 0;
        CHANGED.with_borrow_mut(Vec::clear);
        for i in 0..frames {
            while next < count {
                let e = events.get.map_or(ptr::null(), |get| get(events, next));
                if e.is_null() || (*e).time as usize > i {
                    break;
                }
                if (*e).type_ == CLAP_EVENT_PARAM_VALUE {
                    let change = &*e.cast::<clap_event_param_value>();
                    CHANGED.with_borrow_mut(|changed| changed.push(((*e).time, change.param_id, change.cookie as usize, change.value)));
                    if change.param_id == GAIN {
                        s.gain = change.value as f32;
                    }
                    next += 1;
                    continue;
                }
                let note = &*e.cast::<clap_event_note>();
                if (*e).type_ == CLAP_EVENT_NOTE_ON {
                    s.held.push((note.key, note.note_id, note.velocity as f32));
                } else {
                    s.held.retain(|(key, id, _)| *key != note.key || (note.note_id >= 0 && *id != note.note_id));
                }
                next += 1;
            }
            let level: f32 = s.held.iter().map(|(_, _, v)| v * s.gain).sum();
            *l.add(i) = level;
            *r.add(i) = level;
        }
        CLAP_PROCESS_CONTINUE
    }
}

unsafe extern "C" fn save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    unsafe {
        if stand(plugin).gain > 100.0 {
            // A byte more than a state may be, and it does not look at what was taken.
            let bytes = vec![0u8; loopcraft_project::hosted::MAX_STATE + 1];
            let _ = (*stream).write.map(|write| write(stream, bytes.as_ptr().cast(), bytes.len() as u64));
            return true;
        }
        let bytes = stand(plugin).gain.to_le_bytes();
        (*stream).write.is_some_and(|write| write(stream, bytes.as_ptr().cast(), 4) == 4)
    }
}

unsafe extern "C" fn restore(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    unsafe {
        let mut bytes = [0u8; 4];
        let read = (*stream).read.map_or(0, |read| read(stream, bytes.as_mut_ptr().cast(), 4));
        stand(plugin).gain = f32::from_le_bytes(bytes);
        read == 4
    }
}

static STATE: clap_plugin_state = clap_plugin_state { save: Some(save), load: Some(restore) };

thread_local! {
    /// The plugin whose editor was last shown on this thread, and its host.
    static SHOWN: Cell<(*const clap_plugin, *const clap_host)> = const { Cell::new((ptr::null(), ptr::null())) };
}

/// Floating only, unless the stand-in is set to take a window of the host's too.
unsafe extern "C" fn api_supported(plugin: *const clap_plugin, _: *const c_char, floating: bool) -> bool {
    floating || unsafe { stand(plugin) }.embeds
}
unsafe extern "C" fn no_preferred_api(_: *const clap_plugin, _: *mut *const c_char, _: *mut bool) -> bool {
    false
}
/// Refuses a second editor while the first is not destroyed.
unsafe extern "C" fn create_editor(plugin: *const clap_plugin, _: *const c_char, floating: bool) -> bool {
    let s = unsafe { stand(plugin) };
    if s.editor || !(floating || s.embeds) {
        return false;
    }
    s.made.push(floating);
    s.editor = true;
    true
}
unsafe extern "C" fn destroy_editor(plugin: *const clap_plugin) {
    let s = unsafe { stand(plugin) };
    s.editor = false;
    s.released = false;
}
unsafe extern "C" fn hide_editor(plugin: *const clap_plugin) -> bool {
    let s = unsafe { stand(plugin) };
    if s.released {
        s.hidden_released += 1;
    }
    true
}
unsafe extern "C" fn no_scale(_: *const clap_plugin, _: f64) -> bool {
    false
}
unsafe extern "C" fn no_size(_: *const clap_plugin, _: *mut u32, _: *mut u32) -> bool {
    false
}
unsafe extern "C" fn no_resize(_: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn no_hints(_: *const clap_plugin, _: *mut clap_gui_resize_hints) -> bool {
    false
}
unsafe extern "C" fn no_set_size(_: *const clap_plugin, _: u32, _: u32) -> bool {
    false
}
unsafe extern "C" fn no_window(_: *const clap_plugin, _: *const clap_window) -> bool {
    false
}
unsafe extern "C" fn no_title(_: *const clap_plugin, _: *const c_char) {}
unsafe extern "C" fn show_editor(plugin: *const clap_plugin) -> bool {
    let s = unsafe { stand(plugin) };
    SHOWN.set((plugin, s.host));
    s.editor && !s.refuses_show
}

static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(api_supported),
    get_preferred_api: Some(no_preferred_api),
    create: Some(create_editor),
    destroy: Some(destroy_editor),
    set_scale: Some(no_scale),
    get_size: Some(no_size),
    can_resize: Some(no_resize),
    get_resize_hints: Some(no_hints),
    adjust_size: Some(no_size),
    set_size: Some(no_set_size),
    set_parent: Some(no_window),
    set_transient: Some(no_window),
    suggest_title: Some(no_title),
    show: Some(show_editor),
    hide: Some(hide_editor),
};

unsafe extern "C" fn param_count(_: *const clap_plugin) -> u32 {
    4
}
/// Each sent back with a cookie of its own id. The params-crash stand-in crashes telling them.
unsafe extern "C" fn param_info(plugin: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    let s = unsafe { stand(plugin) };
    if s.which == 3 {
        CRASHED_HOSTS[3].store(clap::host_serial(s.host), Ordering::SeqCst);
        unsafe { (16 as *mut u8).write_volatile(1) };
    }
    let (id, name, flags, max, default) = match index {
        0 => (GAIN, c"Gain", CLAP_PARAM_IS_AUTOMATABLE, 2.0, 0.5),
        1 => (MODE, c"Mode", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 4.0, 1.0),
        2 => (HIDDEN, c"Hidden", CLAP_PARAM_IS_HIDDEN, 1.0, 0.0),
        3 => (LEVEL, c"Level", CLAP_PARAM_IS_READONLY, 1.0, 0.0),
        _ => return false,
    };
    let info = unsafe { &mut *info };
    (info.id, info.flags, info.cookie, info.min_value, info.max_value, info.default_value) = (id, flags, id as usize as *mut c_void, 0.0, max, default);
    for (to, from) in info.name.iter_mut().zip(name.to_bytes_with_nul()) {
        *to = *from as c_char;
    }
    true
}

static PARAMS: clap_plugin_params =
    clap_plugin_params { count: Some(param_count), get_info: Some(param_info), get_value: None, value_to_text: None, text_to_value: None, flush: None };

unsafe extern "C" fn extension(plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    let s = unsafe { stand(plugin) };
    if s.which == 4 && id == CLAP_EXT_PARAMS {
        CRASHED_HOSTS[4].store(clap::host_serial(s.host), Ordering::SeqCst);
        unsafe { (16 as *mut u8).write_volatile(1) };
    }
    if id == CLAP_EXT_PARAMS {
        (&raw const PARAMS).cast()
    } else if id == CLAP_EXT_STATE {
        (&raw const STATE).cast()
    } else if id == CLAP_EXT_GUI {
        (&raw const GUI).cast()
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        (&raw const TIMER).cast()
    } else if id == CLAP_EXT_POSIX_FD_SUPPORT {
        (&raw const FILES).cast()
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn count(_: *const clap_plugin_factory) -> u32 {
    5
}
unsafe extern "C" fn get(_: *const clap_plugin_factory, i: u32) -> *const clap_plugin_descriptor {
    DESCRIPTORS.0.get(i as usize).map_or(ptr::null(), |d| d as *const _)
}
unsafe extern "C" fn create(_: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    let id = unsafe { CStr::from_ptr(id) };
    let Some(which) = DESCRIPTORS.0.iter().position(|d| unsafe { CStr::from_ptr(d.id) } == id) else { return ptr::null() };
    let stand = Box::into_raw(Box::new(Stand {
        plugin: clap_plugin {
            desc: &DESCRIPTORS.0[which],
            plugin_data: ptr::null_mut(),
            init: Some(yes),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(nothing),
            start_processing: Some(yes),
            stop_processing: Some(stop_processing),
            reset: Some(nothing),
            process: Some(process),
            get_extension: Some(extension),
            on_main_thread: Some(nothing),
        },
        host,
        which,
        held: Vec::new(),
        gain: 0.5,
        editor: false,
        released: false,
        hidden_released: 0,
        refuses_show: false,
        timers: 0,
        told: Vec::new(),
        embeds: false,
        made: Vec::new(),
    }));
    unsafe {
        (*stand).plugin.plugin_data = stand.cast();
        MADE.set(&(*stand).plugin);
        &(*stand).plugin
    }
}

thread_local! {
    /// The stand-in last made on this thread.
    static MADE: Cell<*const clap_plugin> = const { Cell::new(ptr::null()) };
}

unsafe extern "C" fn on_timer(plugin: *const clap_plugin, _: clap_id) {
    unsafe { stand(plugin) }.timers += 1;
}
unsafe extern "C" fn on_fd(plugin: *const clap_plugin, fd: i32, flags: clap_posix_fd_flags) {
    unsafe { stand(plugin) }.told.push((fd, flags));
}
static TIMER: clap_plugin_timer_support = clap_plugin_timer_support { on_timer: Some(on_timer) };
static FILES: clap_plugin_posix_fd_support = clap_plugin_posix_fd_support { on_fd: Some(on_fd) };

static FACTORY: clap_plugin_factory = clap_plugin_factory { get_plugin_count: Some(count), get_plugin_descriptor: Some(get), create_plugin: Some(create) };

unsafe extern "C" fn init(_: *const c_char) -> bool {
    true
}
unsafe extern "C" fn deinit() {}
unsafe extern "C" fn factory(id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID { (&raw const FACTORY).cast() } else { ptr::null() }
}

static ENTRY: clap_plugin_entry = clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(init), deinit: Some(deinit), get_factory: Some(factory) };

/// The stand-ins as the file `stand.clap`, kept loaded by the returned handle.
fn library() -> Arc<clap::Library> {
    let lib = unsafe { clap::Library::with_entry(&ENTRY, Path::new("stand.clap"), None) }.unwrap();
    clap::remember(&lib);
    lib
}

fn load(id: &str, state: &[u8]) -> Box<dyn Played> {
    clap::load(Path::new("stand.clap"), id, state, 48000.0, 512).unwrap()
}

#[test]
fn the_stand_ins_are_listed_with_what_they_are() {
    let lib = library();
    let listed: Vec<(&str, bool)> = lib.plugins.iter().map(|d| (d.id.as_str(), d.instrument)).collect();
    assert_eq!(listed, vec![("test.synth", true), ("test.half", false), ("test.crash", false), ("test.params-crash", false), ("test.extension-crash", false)]);
}

pub(super) fn check_staggered_releases(synth: &mut dyn Played) {
    let (mut l, mut r) = (vec![1.0; 64], vec![1.0; 64]);
    let first = Note { at: 10, key: 60, vel: 1.0, note_id: 7, touch: Touch::Key };
    let second = Note { at: 20, vel: 0.5, note_id: 8, ..first };
    let notes = [first, second, Note { at: 30, vel: 0.0, ..first }, Note { at: 40, vel: 0.0, ..second }];
    synth.process(&notes, &Transport::default(), &mut l, &mut r);
    assert_eq!((l[9], l[10], l[20], l[29], l[30], l[39], l[40]), (0.0, 0.25, 0.375, 0.375, 0.125, 0.125, 0.0), "each release ends only its own voice");
    assert_eq!(l, r);
}

#[test]
fn an_instrument_plays_its_notes_at_their_frames_and_keeps_its_state() {
    let _lib = library();
    let mut synth = load("test.synth", &0.25f32.to_le_bytes());
    check_staggered_releases(&mut *synth);
    assert_eq!(synth.save(), Some(0.25f32.to_le_bytes().to_vec()));
    assert!(synth.handle() > 0);
}

#[test]
fn a_state_too_large_is_not_saved_in_part_and_says_so() {
    let _lib = library();
    for (gain, fits) in [(0.25f32, true), (1000.0, false)] {
        let state = gain.to_le_bytes().to_vec();
        let mut synth = load("test.synth", &state);
        assert_eq!((synth.save(), synth.too_large()), (fits.then_some(state), !fits), "gain {gain}");
    }
}

#[test]
fn an_effect_works_on_what_it_is_handed() {
    let _lib = library();
    let mut half = load("test.half", &[]);
    let (mut l, mut r) = (vec![0.8f32; 32], vec![-0.4f32; 32]);
    half.process(&[], &Transport::default(), &mut l, &mut r);
    assert!(l.iter().all(|x| (*x - 0.4).abs() < 1e-6) && r.iter().all(|x| (*x + 0.2).abs() < 1e-6));
}

#[test]
fn a_plugin_is_told_where_the_song_is() {
    let _lib = library();
    let mut half = load("test.half", &[]);
    let (mut l, mut r) = (vec![0.0f32; 32], vec![0.0f32; 32]);
    // Playing at 90 BPM in 3/4, a quarter note into the fourth bar (its first beat at 9 quarters).
    let at = Transport {
        playing: true,
        tempo: 90.0,
        beats: 3,
        unit: 4,
        quarters: 10.0,
        bar_start: 9.0,
        bar: 3,
        seconds: 10.0 * 60.0 / 90.0,
        samples: 320_000,
        cycle: None,
    };
    half.process(&[], &at, &mut l, &mut r);
    let Some(told) = TOLD.with(Cell::get) else { panic!("a transport is handed over") };
    assert_eq!((told.header.type_, told.header.size as usize), (CLAP_EVENT_TRANSPORT, size_of::<clap_event_transport>()));
    let all = CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
    assert_eq!(told.flags, all | CLAP_TRANSPORT_IS_PLAYING);
    assert_eq!((told.tempo, told.tsig_num, told.tsig_denom, told.bar_number), (90.0, 3, 4, 3));
    assert_eq!((told.song_pos_beats, told.bar_start), (10 * CLAP_BEATTIME_FACTOR, 9 * CLAP_BEATTIME_FACTOR));
    assert_eq!(told.song_pos_seconds, (10.0 * 60.0 / 90.0 * CLAP_SECTIME_FACTOR as f64).round() as i64);
    assert_eq!((told.loop_start_beats, told.loop_end_beats, told.loop_start_seconds, told.loop_end_seconds), (0, 0, 0, 0), "no loop");

    // Going round a loop over the third and fourth bars: told, in quarter notes and in seconds.
    let cycle = Cycle { start: 6.0, end: 12.0, start_seconds: 4.0, end_seconds: 8.0 };
    half.process(&[], &Transport { cycle: Some(cycle), ..at }, &mut l, &mut r);
    let Some(told) = TOLD.with(Cell::get) else { panic!("a transport is handed over") };
    assert_eq!(told.flags, all | CLAP_TRANSPORT_IS_PLAYING | CLAP_TRANSPORT_IS_LOOP_ACTIVE);
    assert_eq!((told.loop_start_beats, told.loop_end_beats), (6 * CLAP_BEATTIME_FACTOR, 12 * CLAP_BEATTIME_FACTOR));
    assert_eq!((told.loop_start_seconds, told.loop_end_seconds), (4 * CLAP_SECTIME_FACTOR, 8 * CLAP_SECTIME_FACTOR));

    // Stopped, and with what makes no sense in it: told as standing still, never as a nonsense time.
    let broken = Transport { tempo: f64::NAN, quarters: f64::INFINITY, seconds: f64::NAN, beats: 0, unit: 0, ..Transport::default() };
    half.process(&[], &broken, &mut l, &mut r);
    let Some(told) = TOLD.with(Cell::get) else { panic!("a transport is handed over") };
    assert_eq!(told.flags, all, "not playing");
    assert_eq!((told.tempo, told.song_pos_beats, told.song_pos_seconds, told.tsig_num, told.tsig_denom), (120.0, 0, 0, 1, 1));
}

#[test]
#[cfg(guarded)]
fn a_plugin_that_crashes_is_stopped_and_passes_its_sound_on() {
    let _lib = library();
    let mut crash = load("test.crash", &[]);
    let handle = crash.handle();
    let (mut l, mut r) = (vec![0.3; 32], vec![0.3; 32]);
    crash.process(&[], &Transport::default(), &mut l, &mut r);
    assert!(crate::stopped(handle).is_some_and(|why| why.contains("access violation")));
    assert!(l.iter().chain(&r).all(|x| *x == 0.3), "what it was handed passes through");
    crash.process(&[], &Transport::default(), &mut l, &mut r);
    assert_eq!(l[0], 0.3, "and it is never called again");
}

#[test]
fn a_copy_that_goes_is_destroyed() {
    let _lib = library();
    let before = DESTROYED.load(Ordering::SeqCst);
    drop(load("test.half", &[]));
    assert!(DESTROYED.load(Ordering::SeqCst) > before);
}

#[test]
fn a_copy_let_go_off_the_audio_thread_is_not_told_to_stop_processing_there() {
    let _lib = library();
    let before = STOPPED_OFF_THREAD.load(Ordering::SeqCst);
    // Made and let go on this thread, played on one of its own, as an export's copy is.
    let mut synth = load("test.synth", &[]);
    let synth = std::thread::spawn(move || {
        let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
        synth.process(&[], &Transport::default(), &mut l, &mut r);
        synth
    })
    .join()
    .unwrap();
    drop(synth);
    assert_eq!(STOPPED_OFF_THREAD.load(Ordering::SeqCst), before, "stop_processing came from a thread that is not the audio thread");
}

#[test]
fn the_render_plays_an_installed_instrument_through_the_host() {
    use loopcraft_audio::{PlayMode, SampleBank, render_offline};
    use loopcraft_project::{Hosted, Note as Placed, Plugin, Project, STEP};
    let _lib = library();
    crate::install();
    let mut p = Project::default();
    let entry = Hosted { path: "stand.clap".into(), id: "test.synth".into(), name: "Synth".into(), uid: 1, ..Hosted::default() };
    p.channels[0].plugin = Plugin::of_hosted(entry, true);
    p.channels[0].volume = 1.0;
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: STEP, vel: 1.0, ..Placed::default() }]);
    let out = render_offline(Arc::new(p), Arc::new(SampleBank::new()), 8000, PlayMode::Pattern(0), 0.0);
    assert!((out.channels[0][10] - 0.5).abs() < 1e-6, "{}", out.channels[0][10]);
}

/// Closes the editor last shown on this thread from its side, as the user closing its window
/// does; `destroyed` when the plugin let go of the editor itself.
fn close_from_its_side(destroyed: bool) {
    let (plugin, host) = SHOWN.get();
    unsafe { stand(plugin) }.released = destroyed;
    let gui = unsafe { (*host).get_extension.map(|get| get(host, CLAP_EXT_GUI.as_ptr())) }.unwrap_or(ptr::null()).cast::<clap_host_gui>();
    unsafe { (*gui).closed.unwrap()(host, destroyed) };
}

#[test]
fn a_floating_editor_is_made_once_until_it_is_closed() {
    let _lib = library();
    let half = load("test.half", &[]);
    let instance = clap::instance(half.handle()).unwrap();
    instance.open_editor("Half").unwrap();
    assert!(instance.editor_open(), "a floating editor counts as shown");
    // A second click brings it forward: the stand-in would refuse to make a second one.
    instance.open_editor("Half").unwrap();
    assert!(instance.editor_open());
    // The plugin let go of its editor as the user closed its window: the host acknowledges that
    // with `destroy`, and does not hide what is gone.
    close_from_its_side(true);
    instance.idle();
    assert!(!instance.editor_open());
    let s = unsafe { stand(SHOWN.get().0) };
    assert!(!s.editor, "the host destroyed the editor it was told was closed");
    assert_eq!(s.hidden_released, 0, "an editor the plugin destroyed was hidden");
    // Shown again, then closed with the editor kept: it is hidden and destroyed.
    instance.open_editor("Half").unwrap();
    assert!(instance.editor_open());
    close_from_its_side(false);
    instance.idle();
    assert!(!instance.editor_open() && !unsafe { stand(SHOWN.get().0) }.editor);
    // A shown editor that will not come forward again says so.
    instance.open_editor("Half").unwrap();
    unsafe { stand(SHOWN.get().0) }.refuses_show = true;
    assert!(instance.open_editor("Half").is_err(), "a show the plugin refused was reported as done");
    unsafe { stand(SHOWN.get().0) }.refuses_show = false;
    instance.close_editor();
    assert!(!instance.editor_open());
    assert!(!unsafe { stand(SHOWN.get().0) }.editor);
}

#[test]
fn a_copy_that_goes_with_its_floating_editor_shown_takes_the_editor_down_first() {
    let _lib = library();
    let before = DESTROYED_WITH_EDITOR.load(Ordering::SeqCst);
    let half = load("test.half", &[]);
    clap::instance(half.handle()).unwrap().open_editor("Half").unwrap();
    drop(half);
    assert_eq!(DESTROYED_WITH_EDITOR.load(Ordering::SeqCst), before, "the plugin was destroyed with its editor still made");
}

#[test]
fn a_plugin_lists_its_parameters_and_hides_what_it_hides() {
    let _lib = library();
    let synth = load("test.synth", &[]);
    let param = |id, name: &str, max: f64, default: f64, steps| Param {
        id,
        name: name.into(),
        min: 0.0,
        max,
        default,
        normal_default: default / max,
        steps,
        automatable: true,
    };
    let level = Param { automatable: false, ..param(LEVEL, "Level", 1.0, 0.0, 0) };
    assert_eq!(synth.params(), vec![param(MODE, "Mode", 4.0, 1.0, 4), level, param(GAIN, "Gain", 2.0, 0.5, 0)]);
}

#[test]
#[cfg(guarded)]
fn a_plugin_that_crashes_telling_its_parameters_does_not_load() {
    let _lib = library();
    let made = clap::load(Path::new("stand.clap"), "test.params-crash", &[], 48000.0, 512);
    assert!(made.is_err(), "a copy that crashed as it was set up was handed to the render");
    host_is_left_for(3);
}

#[test]
#[cfg(guarded)]
fn a_plugin_that_crashes_handing_out_its_parameters_extension_does_not_load() {
    let _lib = library();
    let made = clap::load(Path::new("stand.clap"), "test.extension-crash", &[], 48000.0, 512);
    assert!(made.is_err(), "a copy that crashed as it started was handed to the render");
    host_is_left_for(4);
}

/// The crashed stand-in `which` is not destroyed, so a thread of its own may still call its host:
/// the host it was given was never let go of.
#[cfg(guarded)]
fn host_is_left_for(which: usize) {
    let serial = CRASHED_HOSTS[which].load(Ordering::SeqCst);
    assert_ne!(serial, 0, "the stand-in did not crash where it should");
    assert!(!clap::RELEASED_HOSTS.lock().unwrap().contains(&serial), "the host of a plugin that crashed was let go of");
}

#[test]
fn a_parameter_change_reaches_the_plugin_at_its_frame_and_only_in_its_block() {
    let _lib = library();
    let mut synth = load("test.synth", &[]);
    let note = [Note { at: 0, key: 60, vel: 1.0, note_id: 0, touch: Touch::Key }];
    // The gain to its top at frame 10, the mode to 0.6 of its four steps, one past the block's end,
    // and the hidden, read-only and unknown parameters, which are not sent.
    synth.automate(&[
        Change { id: MODE, at: 0, value: 0.6 },
        Change { id: GAIN, at: 10, value: 1.0 },
        Change { id: HIDDEN, at: 12, value: 1.0 },
        Change { id: LEVEL, at: 13, value: 1.0 },
        Change { id: 99, at: 14, value: 1.0 },
        Change { id: MODE, at: 500, value: 0.0 },
    ]);
    let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
    synth.process(&note, &Transport::default(), &mut l, &mut r);
    assert_eq!((l[9], l[10]), (0.5, 2.0), "the gain changed at its frame, the note before it played at the old one");
    let changed = CHANGED.with_borrow(Clone::clone);
    let cookie = |id: u32| id as usize;
    assert_eq!(changed, vec![(0, MODE, cookie(MODE), 2.0), (10, GAIN, cookie(GAIN), 2.0), (31, MODE, cookie(MODE), 0.0)]);
    // The next block is handed none of them again.
    synth.process(&[], &Transport::default(), &mut l, &mut r);
    assert!(CHANGED.with_borrow(Vec::is_empty));
    assert!(l.iter().all(|x| *x == 2.0), "the gain stays where the change left it");
    // Nor is a block after an empty one handed the empty one's.
    synth.automate(&[Change { id: GAIN, at: 0, value: 0.0 }]);
    synth.process(&[], &Transport::default(), &mut [], &mut []);
    synth.process(&[], &Transport::default(), &mut l, &mut r);
    assert!(CHANGED.with_borrow(Vec::is_empty), "an empty block's changes reached the next one");
}

#[test]
fn a_plugin_that_rescans_all_its_parameters_is_sent_no_cookie() {
    let _lib = library();
    let mut synth = load("test.synth", &[]);
    // Its host, as its editor is shown.
    let instance = clap::instance(synth.handle()).unwrap();
    instance.open_editor("Synth").unwrap();
    let (_, host) = SHOWN.get();
    instance.close_editor();
    let params = unsafe { (*host).get_extension.map(|get| get(host, CLAP_EXT_PARAMS.as_ptr())) }.unwrap_or(ptr::null()).cast::<clap_host_params>();
    // Its cookies are no longer valid once it rescans all its parameters (CLAP).
    unsafe { (*params).rescan.unwrap()(host, CLAP_PARAM_RESCAN_ALL) };
    synth.automate(&[Change { id: GAIN, at: 0, value: 1.0 }]);
    let (mut l, mut r) = (vec![0.0; 8], vec![0.0; 8]);
    synth.process(&[], &Transport::default(), &mut l, &mut r);
    assert_eq!(CHANGED.with_borrow(Clone::clone), vec![(0, GAIN, 0, 2.0)]);
}

/// An editor that would be embedded, and cannot be in a window of ours, shows in a window of its
/// own when the plugin can make one: the stand-in never takes our window as its parent (and with
/// no display there is no window of ours at all).
#[test]
fn an_editor_that_cannot_be_embedded_floats_when_it_can() {
    let _lib = library();
    let half = load("test.half", &[]);
    let instance = clap::instance(half.handle()).unwrap();
    let plugin = MADE.get();
    unsafe { stand(plugin) }.embeds = true;
    instance.open_editor("Half").unwrap();
    assert!(instance.editor_open());
    let made = unsafe { stand(plugin) }.made.clone();
    let expected: &[bool] = if crate::editor::EMBEDS { &[false, true] } else { &[true] };
    assert_eq!(made, expected, "embedded first where editors are, then floating");
    assert!(unsafe { stand(plugin) }.editor, "the floating editor is the one left made");
    instance.close_editor();
}

/// What the host behind `plugin` offers as `id`.
#[cfg(all(unix, not(target_os = "macos")))]
fn host_extension<T>(plugin: *const clap_plugin, id: &CStr) -> *const T {
    let host = unsafe { stand(plugin) }.host;
    unsafe { (*host).get_extension.map(|get| get(host, id.as_ptr())) }.unwrap_or(ptr::null()).cast()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn the_timers_and_files_a_plugin_registers_call_it_back_on_idle() {
    use clap_sys::ext::posix_fd_support::{CLAP_POSIX_FD_ERROR, CLAP_POSIX_FD_READ, clap_host_posix_fd_support};
    use clap_sys::ext::timer_support::clap_host_timer_support;
    let _lib = library();
    let half = load("test.half", &[]);
    let instance = clap::instance(half.handle()).unwrap();
    let plugin = MADE.get();
    let host = unsafe { stand(plugin) }.host;
    let timers = host_extension::<clap_host_timer_support>(plugin, CLAP_EXT_TIMER_SUPPORT);
    let files = host_extension::<clap_host_posix_fd_support>(plugin, CLAP_EXT_POSIX_FD_SUPPORT);
    assert!(!timers.is_null() && !files.is_null(), "an X11 editor's loop is offered");
    let mut id: clap_id = 0;
    assert!(unsafe { (*timers).register_timer.unwrap()(host, 1, &mut id) });
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let [read, write] = fds;
    assert!(unsafe { (*files).register_fd.unwrap()(host, read, CLAP_POSIX_FD_READ) });
    std::thread::sleep(std::time::Duration::from_millis(5));
    let next = instance.idle();
    assert!(unsafe { stand(plugin) }.timers > 0, "a due timer fires");
    assert!(next.is_some(), "and is set for its next time");
    assert!(unsafe { stand(plugin) }.told.is_empty(), "an empty pipe has nothing to tell");
    assert_eq!(unsafe { libc::write(write, [1u8].as_ptr().cast(), 1) }, 1);
    instance.idle();
    assert_eq!(unsafe { stand(plugin) }.told.last(), Some(&(read, CLAP_POSIX_FD_READ)));
    // The other end goes: it is told once, with the error, and the file is watched no longer.
    unsafe { libc::close(write) };
    instance.idle();
    assert_eq!(unsafe { stand(plugin) }.told.last(), Some(&(read, CLAP_POSIX_FD_READ | CLAP_POSIX_FD_ERROR)));
    let told = unsafe { stand(plugin) }.told.len();
    instance.idle();
    assert_eq!(unsafe { stand(plugin) }.told.len(), told, "an ended file is not told again");
    assert!(!unsafe { (*files).unregister_fd.unwrap()(host, read) }, "it was let go");
    // A timer it lets go of fires no more.
    assert!(unsafe { (*timers).unregister_timer.unwrap()(host, id) });
    let fired = unsafe { stand(plugin) }.timers;
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(instance.idle(), None, "no timer is left");
    assert_eq!(unsafe { stand(plugin) }.timers, fired);
    unsafe { libc::close(read) };
}

/// The times the interface was woken ([`crate::set_waker`]).
#[cfg(all(unix, not(target_os = "macos")))]
static WOKEN: AtomicU32 = AtomicU32::new(0);

/// A file and a timer a plugin registers wake the interface by themselves, with no editor window
/// of ours ever opened (a floating editor, or a plugin that registers before showing one): the
/// interface sleeps between frames, and nothing else would.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_registered_file_or_timer_wakes_the_interface_with_no_window_of_ours() {
    use clap_sys::ext::posix_fd_support::{CLAP_POSIX_FD_ERROR, CLAP_POSIX_FD_READ, clap_host_posix_fd_support};
    use clap_sys::ext::timer_support::clap_host_timer_support;
    crate::set_waker(|| {
        WOKEN.fetch_add(1, Ordering::SeqCst);
    });
    // Whether the interface is woken within a second of `before` wakes.
    let woken_after = |before| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while std::time::Instant::now() < until {
            if WOKEN.load(Ordering::SeqCst) > before {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    };
    let _lib = library();
    let half = load("test.half", &[]);
    let _instance = clap::instance(half.handle()).unwrap();
    let plugin = MADE.get();
    let host = unsafe { stand(plugin) }.host;
    let files = host_extension::<clap_host_posix_fd_support>(plugin, CLAP_EXT_POSIX_FD_SUPPORT);
    let timers = host_extension::<clap_host_timer_support>(plugin, CLAP_EXT_TIMER_SUPPORT);
    // Errors alone are refused: nothing would wake the interface for them.
    assert!(!unsafe { (*files).register_fd.unwrap()(host, 0, CLAP_POSIX_FD_ERROR) });
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let [read, write] = fds;
    assert!(unsafe { (*files).register_fd.unwrap()(host, read, CLAP_POSIX_FD_READ) });
    crate::editor::idled(None);
    let before = WOKEN.load(Ordering::SeqCst);
    assert_eq!(unsafe { libc::write(write, [1u8].as_ptr().cast(), 1) }, 1);
    assert!(woken_after(before), "a file with something to read did not wake the interface");
    assert!(unsafe { (*files).unregister_fd.unwrap()(host, read) });
    unsafe { libc::close(read) };
    unsafe { libc::close(write) };
    crate::editor::idled(None);
    let before = WOKEN.load(Ordering::SeqCst);
    let mut id: clap_id = 0;
    assert!(unsafe { (*timers).register_timer.unwrap()(host, 1, &mut id) });
    assert!(woken_after(before), "a due timer did not wake the interface");
    assert!(unsafe { (*timers).unregister_timer.unwrap()(host, id) });
    crate::editor::idled(None);
}
