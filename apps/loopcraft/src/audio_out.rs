//! Audio output through cpal: the device, buffer size and sample rate chosen in the settings
//! window, reopened whenever they change.
//!
//! cpal streams are not `Send` on every platform, so an open stream lives on a small thread that
//! owns it until it is let go of (the same arrangement as `audio_in`): one thread for each attempt
//! ([`attempt`]), watched by the output thread ([`run`]), which goes on without one whose stream
//! hangs as it closes. Opening falls back rather
//! than failing: the requested settings, then the device's own, then the system default device.
//! When nothing opens the app runs silent and says why. The renderer follows the rate that was
//! actually opened, never the one that was asked for.
//!
//! Latency (what `latency` reports, for recording): how long after the callback the first frame
//! it writes is played, from cpal's timestamps where the backend fills them (ALSA asks the
//! driver; WASAPI and CoreAudio count the buffer), else one buffer; and half a buffer more, as
//! the playhead a take starts from is read on average half a buffer after the block it ends.
//! Converters and USB transfer are in it only where the driver counts them.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use loopcraft_audio::{Callback, Renderer};
use loopcraft_engine::prefs::Prefs;
use loopcraft_ui_egui::{AudioSettingsHost, Latency};

use crate::song_clock::SongClock;

type Waker = Arc<dyn Fn() + Send + Sync>;

/// What to open: the device by name (empty: the system default), and the buffer in frames and
/// rate in Hz (0: the device's own).
#[derive(Clone, Default, PartialEq, Eq)]
struct Request {
    device: String,
    buffer: u32,
    rate: u32,
}

/// What one stream's callbacks tell the rest of the app. Atomics: the callback never waits.
#[derive(Default)]
struct Signals {
    /// Frames the device asked for in its latest callback, and how many frames after it the
    /// first of them is played (0: not said).
    block: AtomicU32,
    delay: AtomicU32,
    /// The device reported an error (unplugged, taken over): the stream is as good as closed.
    failed: AtomicBool,
    /// The renderer was retuned for the stream: until then its callbacks play silence.
    live: AtomicBool,
}

/// The device called `name` among `devices`, if it is connected. Shared with `audio_in`.
pub fn named(mut devices: impl Iterator<Item = cpal::Device>, name: &str) -> Option<cpal::Device> {
    if name.is_empty() {
        return None;
    }
    devices.find(|d| d.description().map(|desc| desc.name().to_owned()).is_ok_and(|n| n == name))
}

fn names(devices: Option<impl Iterator<Item = cpal::Device>>) -> Vec<String> {
    devices.into_iter().flatten().filter_map(|d| d.description().map(|desc| desc.name().to_owned()).ok()).collect()
}

/// Whether an error the stream reports means it no longer plays. An underrun, a refused real-time
/// priority and a move to another device do not: cpal carries on by itself, and opening the output
/// again would cut off the sounding notes.
fn ends_stream(kind: cpal::ErrorKind) -> bool {
    !matches!(kind, cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged)
}

fn stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    renderer: Arc<Mutex<Renderer>>,
    signals: Arc<Signals>,
    clock: Arc<SongClock>,
) -> Result<cpal::Stream, String> {
    let (channels, rate) = (usize::from(config.channels).max(1), f64::from(config.sample_rate));
    // Room for any usual buffer, so the callback does not have to make it.
    let mut stereo: Vec<f32> = Vec::with_capacity(2 * 8192);
    let mut callback = Callback::default();
    let mut first = true;
    let failed = signals.clone();
    device
        .build_output_stream(
            *config,
            move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
                signals.block.store(u32::try_from(out.len() / channels).unwrap_or(u32::MAX), Ordering::Relaxed);
                let stamp = info.timestamp();
                if let Some(late) = stamp.playback.checked_duration_since(stamp.callback) {
                    signals.delay.store((late.as_secs_f64() * rate) as u32, Ordering::Relaxed);
                }
                stereo.resize(out.len() / channels * 2, 0.0);
                if signals.live.load(Ordering::Acquire) {
                    clock.render(clock.now(), (out.len() / channels) as f64 / rate.max(1.0), std::mem::take(&mut first));
                    // Never waits: while the interface holds the renderer, the block is a fade to silence.
                    let started = std::time::Instant::now();
                    // What the MIDI output is sent goes out as the frame it falls on is heard.
                    let heard = started + stamp.playback.checked_duration_since(stamp.callback).unwrap_or(Duration::ZERO);
                    callback.fill_with_midi(&renderer, &mut stereo, || started.elapsed().as_secs_f64(), to_midi(heard, rate));
                } else {
                    stereo.fill(0.0);
                }
                for (frame, s) in out.chunks_mut(channels).zip(stereo.as_chunks::<2>().0) {
                    for (c, o) in frame.iter_mut().enumerate() {
                        let v = match (channels, c) {
                            (1, _) => (s[0] + s[1]) * 0.5,
                            (_, 0) => s[0],
                            (_, 1) => s[1],
                            _ => 0.0,
                        };
                        *o = T::from_sample(v);
                    }
                }
            },
            move |e| {
                if ends_stream(e.kind()) {
                    log::error!("audio output: {e}");
                    failed.failed.store(true, Ordering::Relaxed);
                } else {
                    log::warn!("audio output: {e}");
                }
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// Hands each message for the MIDI output to it, due `at` frames (at `rate`) after `heard`, and
/// answers whether it had room for it.
#[cfg(not(target_os = "freebsd"))]
fn to_midi(heard: Instant, rate: f64) -> impl FnMut(&loopcraft_audio::midiout::Outgoing) -> bool {
    move |o| crate::midi_out::timed(heard + Duration::from_secs_f64(f64::from(o.at) / rate.max(1.0)), o.message())
}

/// The FreeBSD build has no MIDI ports.
#[cfg(target_os = "freebsd")]
fn to_midi(_: Instant, _: f64) -> impl FnMut(&loopcraft_audio::midiout::Outgoing) -> bool {
    |_| true
}

/// The device's own format and channel count, at `rate` when it is asked for and offered.
fn config_for(device: &cpal::Device, rate: u32) -> Result<cpal::SupportedStreamConfig, String> {
    let default = device.default_output_config().map_err(|e| e.to_string())?;
    if rate == 0 || rate == default.sample_rate() {
        return Ok(default);
    }
    device
        .supported_output_configs()
        .ok()
        .into_iter()
        .flatten()
        .filter(|c| c.channels() == default.channels())
        .filter_map(|c| c.try_with_sample_rate(rate))
        .max_by_key(|c| c.sample_format() == default.sample_format())
        .ok_or_else(|| format!("{rate} Hz is not offered"))
}

const SUPERSEDED: &str = "audio output request superseded";

/// How long a stream has to ask for its first frames: a sleeping device (Bluetooth, a suspended
/// sink) takes a while to wake.
const FIRST: Duration = Duration::from_secs(2);

const STOPPED_EARLY: &str = "the device stopped as it started";

/// Waits for a stream's first callback. Until then it has not opened: some backends (WASAPI) say
/// only now that it would not start, and a device may accept a stream and never play it.
fn started(signals: &Signals, cancelled: &AtomicBool, limit: Duration) -> Result<(), String> {
    let since = Instant::now();
    loop {
        // Whether the time is up is read first, so what came during the last wait still counts.
        let late = since.elapsed() >= limit;
        if signals.failed.load(Ordering::Relaxed) {
            return Err(STOPPED_EARLY.into());
        }
        if cancelled.load(Ordering::Relaxed) {
            return Err(SUPERSEDED.into());
        }
        if signals.block.load(Ordering::Relaxed) != 0 {
            return Ok(());
        }
        if late {
            return Err("the device does not play".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The interface, as the output's threads see it.
#[derive(Clone, Default)]
struct Interface {
    waker: Option<Waker>,
    /// Counts the times it looked for news of the output: once a frame.
    looks: Arc<AtomicUsize>,
}

impl Interface {
    /// Waits for the interface to draw a frame, if the renderer's installed plugins must be loaded
    /// again to play at `rate`. They are loaded on the interface's thread, and one it does not get
    /// to in time counts as failed: an output that comes back at another rate while the window is
    /// minimised (Wayland sends it no frames) would lose them. It stays silent until then instead.
    fn awake_for(&self, renderer: &Mutex<Renderer>, rate: f32, signals: &Signals, cancelled: &AtomicBool) -> Result<(), String> {
        let (project, hosts) = {
            let held = renderer.lock().unwrap_or_else(PoisonError::into_inner);
            (held.project(), held.hosts())
        };
        if hosts.rate() == rate || project.hosted().next().is_none() {
            return Ok(());
        }
        let before = self.looks.load(Ordering::Relaxed);
        if let Some(wake) = &self.waker {
            wake();
        }
        while self.looks.load(Ordering::Relaxed) == before {
            if signals.failed.load(Ordering::Relaxed) {
                return Err(STOPPED_EARLY.into());
            }
            if cancelled.load(Ordering::Relaxed) {
                return Err(SUPERSEDED.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

/// Builds a stream, silent and not started, and says its configuration.
fn build(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    buffer: u32,
    renderer: &Arc<Mutex<Renderer>>,
    signals: &Arc<Signals>,
    clock: &Arc<SongClock>,
) -> Result<(cpal::Stream, cpal::StreamConfig), String> {
    let mut config = supported.config();
    if buffer != 0 {
        config.buffer_size = cpal::BufferSize::Fixed(match supported.buffer_size() {
            // Not `clamp`: a driver reporting min above max must not be able to panic us.
            cpal::SupportedBufferSize::Range { min, max } => buffer.max(*min).min(*max),
            cpal::SupportedBufferSize::Unknown => buffer,
        });
    }
    let (r, s, c) = (renderer.clone(), signals.clone(), clock.clone());
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => stream::<f32>(device, &config, r, s, c),
        cpal::SampleFormat::I16 => stream::<i16>(device, &config, r, s, c),
        cpal::SampleFormat::U16 => stream::<u16>(device, &config, r, s, c),
        cpal::SampleFormat::I32 => stream::<i32>(device, &config, r, s, c),
        cpal::SampleFormat::I24 => stream::<cpal::I24>(device, &config, r, s, c),
        cpal::SampleFormat::F64 => stream::<f64>(device, &config, r, s, c),
        other => Err(format!("unsupported sample format {other:?}")),
    }?;
    Ok((stream, config))
}

/// Starts the stream with `play`, silent, then retunes the renderer to `rate` for it and lets it
/// sound, unless this open was superseded first: the renderer takes the rate (and plugin copies
/// loaded for it, named the live ones) only for a stream that started and is still wanted. A
/// superseded open's stream is dropped unplayed, and the renderer keeps the rate (and the
/// sounding notes) of the open that replaced it.
fn go_live(renderer: &Mutex<Renderer>, rate: f32, signals: &Signals, cancelled: &AtomicBool, play: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(SUPERSEDED.into());
    }
    play()?;
    loop {
        // Staged with the renderer let go of: loading plugins again at a new rate waits for the
        // interface's thread, which may itself be waiting for the renderer (to call this open off).
        let basis = renderer.lock().unwrap_or_else(PoisonError::into_inner).basis();
        let staged = basis.retune(rate);
        match install_unless_cancelled(renderer, staged, signals, cancelled) {
            Swap::Installed => return Ok(()),
            Swap::Cancelled => return Err(SUPERSEDED.into()),
            // Something else swapped in while the rate was staged (plugins an edit loaded, say):
            // staged again from what the renderer has now.
            Swap::Stale => {}
        }
    }
}

/// How [`install_unless_cancelled`] went.
#[derive(Debug, PartialEq)]
enum Swap {
    Installed,
    /// The open was superseded: nothing was swapped in.
    Cancelled,
    /// What was staged was staged from what the renderer has no longer ([`Renderer::current`]).
    Stale,
}

/// Swaps `staged` into the renderer and lets the stream sound, unless this open was superseded
/// or the renderer changed since it was staged. The checks and the swap share the renderer lock,
/// so they are one step against anything else that changes the renderer.
fn install_unless_cancelled(renderer: &Mutex<Renderer>, staged: loopcraft_audio::Staged, signals: &Signals, cancelled: &AtomicBool) -> Swap {
    let mut held = renderer.lock().unwrap_or_else(PoisonError::into_inner);
    let (swap, replaced) = if cancelled.load(Ordering::Relaxed) {
        (Swap::Cancelled, staged)
    } else if !held.current(&staged) {
        (Swap::Stale, staged)
    } else {
        let replaced = held.install(staged);
        signals.live.store(true, Ordering::Release);
        (Swap::Installed, replaced)
    };
    drop(held);
    drop(replaced);
    swap
}

/// What there is to try, in order: the device asked for, as asked and then with its own settings,
/// and the system default device likewise. `Err`: why a choice is not there to be tried.
fn choices(req: &Request) -> Vec<Result<(cpal::Device, u32, u32), String>> {
    let host = cpal::default_host();
    let mut choices = Vec::new();
    let mut add = |device: cpal::Device| {
        choices.push(Ok((device.clone(), req.rate, req.buffer)));
        if (req.rate, req.buffer) != (0, 0) {
            choices.push(Ok((device, 0, 0)));
        }
    };
    let chosen = named(host.output_devices().ok().into_iter().flatten(), &req.device);
    let missing = chosen.is_none() && !req.device.is_empty();
    chosen.into_iter().chain(host.default_output_device()).for_each(&mut add);
    if missing {
        choices.insert(0, Err(format!("'{}' is not connected", req.device)));
    }
    choices
}

/// What an attempt says, once.
enum Told {
    /// It plays: the device's name and the stream's configuration.
    Playing(String, cpal::StreamConfig),
    Failed(String),
    /// There is no such choice: all were tried.
    NoMore,
}

/// What an attempt works with.
struct Trial {
    /// Which of the [`choices`] to open.
    choice: usize,
    /// Its own, so a stream that hangs as it closes has no say in the next one.
    signals: Arc<Signals>,
    cancelled: Arc<AtomicBool>,
    told: Sender<Told>,
    /// Ends when the stream is to be closed.
    stop: Receiver<()>,
}

/// Opens one of the choices and holds its stream until it is let go of. It says how it went
/// before it closes the stream, as that may hang.
fn attempt(req: &Request, renderer: &Arc<Mutex<Renderer>>, interface: &Interface, clock: &Arc<SongClock>, trial: &Trial) {
    let Trial { signals, cancelled, .. } = trial;
    let tell = |told| drop(trial.told.send(told));
    if cancelled.load(Ordering::Relaxed) {
        return tell(Told::Failed(SUPERSEDED.into()));
    }
    let (device, rate, buffer) = match choices(req).into_iter().nth(trial.choice) {
        Some(Ok(choice)) => choice,
        Some(Err(e)) => return tell(Told::Failed(e)),
        None => return tell(Told::NoMore),
    };
    let (stream, config) = match config_for(&device, rate).and_then(|supported| build(&device, &supported, buffer, renderer, signals, clock)) {
        Ok(built) => built,
        Err(e) => return tell(Told::Failed(e)),
    };
    // One that fails as it starts leaves the renderer as it was, like one that does not start.
    let rate = config.sample_rate as f32;
    let play = || {
        stream.play().map_err(|e| e.to_string())?;
        started(signals, cancelled, FIRST)?;
        interface.awake_for(renderer, rate, signals, cancelled)
    };
    match go_live(renderer, rate, signals, cancelled, play) {
        Ok(()) if signals.failed.load(Ordering::Relaxed) => tell(Told::Failed(STOPPED_EARLY.into())),
        Ok(()) => {
            tell(Told::Playing(device.description().map(|desc| desc.name().to_owned()).unwrap_or_else(|_| "Unnamed device".into()), config));
            // (Nothing is sent: it ends when the other side is dropped.)
            let _ = trial.stop.recv();
        }
        Err(e) => tell(Told::Failed(e)),
    }
}

/// What was opened, for the settings window: the device, then its configuration and the latency
/// of one buffer, then anything that was asked for and not honoured.
fn describe(name: &str, config: &cpal::StreamConfig, block: u32, notes: &[String]) -> String {
    let rate = config.sample_rate;
    let mut text = format!("{name}\n{rate} Hz, {} ch", config.channels);
    if block != 0 {
        text += &format!(", {block} frames = {:.1} ms latency", f64::from(block) * 1000.0 / f64::from(rate.max(1)));
    }
    if !notes.is_empty() {
        text += &format!("\nInstead of what was asked: {}", notes.join("; "));
    }
    text
}

/// Seconds between attempts to open an output that would not open: a sound server that starts
/// after the app (PipeWire at login), a device that went away and comes back.
const REOPEN: Duration = Duration::from_secs(2);

/// How often a playing output looks at whether its device failed.
const WATCH: Duration = Duration::from_millis(50);

/// Waits `time` for the host to let go; whether it did (or the open was superseded).
fn stopped(stop: &Receiver<()>, cancelled: &AtomicBool, time: Duration) -> bool {
    !matches!(stop.recv_timeout(time), Err(RecvTimeoutError::Timeout)) || cancelled.load(Ordering::Relaxed)
}

/// How long a new stream waits for the one before it to let its device go, and how long leaving the
/// app does. Bounded, as a backend can hang (in `snd_pcm_open`, or closing a stream whose server is
/// gone).
const HANDOVER: Duration = Duration::from_secs(2);
const LEAVE: Duration = Duration::from_millis(500);

/// Waits for `thread` to end, for at most `limit`; whether it did.
fn ended(thread: &JoinHandle<()>, limit: Duration) -> bool {
    let since = Instant::now();
    while !thread.is_finished() {
        if since.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Where the output thread says how it went: each outcome goes to the host and wakes the
/// interface. A failure the same as the last is not repeated: a minimised window may take none for
/// as long as the sound server is down.
struct Report<'a> {
    ready: &'a Sender<Outcome>,
    cancelled: &'a AtomicBool,
    waker: Option<&'a Waker>,
    failure: Option<String>,
}

impl Report<'_> {
    /// Whether the host still wants this output.
    fn say(&mut self, outcome: Outcome) -> bool {
        if self.cancelled.load(Ordering::Relaxed) {
            return false;
        }
        let failure = outcome.as_ref().err().cloned();
        if failure.is_some() && failure == self.failure {
            return true;
        }
        self.failure = failure;
        let delivered = self.ready.send(outcome).is_ok();
        if let Some(wake) = self.waker {
            wake();
        }
        delivered
    }
}

/// The most [`choices`] there are: two devices, each as asked and with its own settings, and one
/// that is not connected. No more attempts than that are made without a wait, whatever they say: one
/// whose backend panics says nothing.
const CHOICES: usize = 5;

/// How many streams may hang as they close before no more are opened until one is done.
const STALLED: usize = 8;

/// An attempt under way, on its thread.
struct Open {
    signals: Arc<Signals>,
    told: Receiver<Told>,
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Open {
    fn new(choice: usize, cancelled: &Arc<AtomicBool>, attempt: &Arc<Attempt>) -> Result<Open, String> {
        let signals = Arc::new(Signals::default());
        let ((told_tx, told), (stop, stop_rx)) = (mpsc::channel(), mpsc::channel());
        let trial = Trial { choice, signals: signals.clone(), cancelled: cancelled.clone(), told: told_tx, stop: stop_rx };
        let attempt = attempt.clone();
        let thread = std::thread::Builder::new().name("lc-audio-stream".into()).spawn(move || attempt(&trial)).map_err(|e| e.to_string())?;
        Ok(Open { signals, told, stop, thread })
    }

    /// Has the stream closed, and waits for that at most [`HANDOVER`]. The thread, if it hangs.
    fn close(self) -> Option<JoinHandle<()>> {
        // Whatever it still plays is silence: the renderer is the next stream's.
        self.signals.live.store(false, Ordering::Release);
        drop(self.stop);
        if ended(&self.thread, HANDOVER) {
            return None;
        }
        log::warn!("audio output: a stream hangs as it closes; going on without it");
        Some(self.thread)
    }
}

type Attempt = dyn Fn(&Trial) + Send + Sync;

/// The output thread: keeps the output playing until the host drops `stop`'s sender. An output
/// that will not open is tried again every [`REOPEN`]; one whose device fails is closed and opened
/// again (on the system default device if its own is gone), at once unless it had only just
/// opened. Here, not in the interface, as a minimised window may draw no frame (Wayland sends it
/// none): the sound comes back whether or not the app is looked at.
fn run(attempt: &Arc<Attempt>, cancelled: &Arc<AtomicBool>, ready: &Sender<Outcome>, stop: &Receiver<()>, waker: Option<&Waker>) {
    let mut report = Report { ready, cancelled, waker, failure: None };
    let mut stalled: Vec<JoinHandle<()>> = Vec::new();
    // Which choice is next, and why those before it would not do.
    let (mut choice, mut notes) = (0, Vec::new());
    loop {
        stalled.retain(|thread| !thread.is_finished());
        if stalled.len() >= STALLED {
            if stopped(stop, cancelled, REOPEN) {
                return;
            }
            continue;
        }
        let tried = if choice < CHOICES { Open::new(choice, cancelled, attempt).map(Some) } else { Ok(None) };
        let told = tried.map(|open| {
            let open = open?;
            let told = loop {
                match open.told.recv_timeout(WATCH) {
                    Ok(told) => break Some(told),
                    Err(RecvTimeoutError::Disconnected) => break Some(Told::Failed("the audio output could not be opened".into())),
                    Err(RecvTimeoutError::Timeout) if stopped(stop, cancelled, Duration::ZERO) => break None,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            };
            Some((open, told))
        });
        let (open, name, config) = match told {
            Ok(Some((open, Some(Told::Playing(name, config))))) => (open, name, config),
            Ok(Some((open, None))) => {
                open.close();
                return;
            }
            Ok(Some((open, Some(Told::Failed(e))))) => {
                stalled.extend(open.close());
                if notes.last() != Some(&e) {
                    notes.push(e);
                }
                choice += 1;
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                continue;
            }
            // None of the choices opened (or no thread could be made to try one).
            none => {
                notes.extend(none.err());
                let why = if notes.is_empty() { "no audio output device".into() } else { notes.join("; ") };
                (choice, notes) = (0, Vec::new());
                if !report.say(Err(why)) || stopped(stop, cancelled, REOPEN) {
                    return;
                }
                continue;
            }
        };
        let opened = Instant::now();
        let text = describe(&name, &config, open.signals.block.load(Ordering::Relaxed), &notes);
        (choice, notes) = (0, Vec::new());
        let wanted = report.say(Ok(Opened { text, rate: config.sample_rate, signals: open.signals.clone() }));
        while !open.signals.failed.load(Ordering::Relaxed) {
            if !wanted || stopped(stop, cancelled, WATCH) {
                open.close();
                return;
            }
        }
        let brief = opened.elapsed() < REOPEN;
        // Said before the stream is closed, as that may hang.
        let wanted = report.say(Err("the output stopped; opening it again".into()));
        stalled.extend(open.close());
        // A device that opens and fails each time must not be opened in a tight loop.
        if !wanted || (brief && stopped(stop, cancelled, REOPEN)) {
            return;
        }
    }
}

/// An output that plays: its description and rate, and what its stream says.
#[derive(Clone)]
struct Opened {
    text: String,
    rate: u32,
    signals: Arc<Signals>,
}

/// What the output thread reports: the output it opened, or why there is none.
type Outcome = Result<Opened, String>;

/// The output thread for one request, and what it last reported.
struct Worker {
    request: Request,
    cancelled: Arc<AtomicBool>,
    stop: Sender<()>,
    ready: Receiver<Outcome>,
    thread: JoinHandle<()>,
    /// The latest outcome taken from `ready`; `None` until the first.
    state: Option<Outcome>,
}

impl Worker {
    /// The output, if it is open and playing.
    fn playing(&self) -> Option<&Opened> {
        self.state.as_ref()?.as_ref().ok().filter(|opened| !opened.signals.failed.load(Ordering::Relaxed))
    }
}

pub struct AudioHost {
    renderer: Arc<Mutex<Renderer>>,
    /// The chosen input device's name, read by `audio_in` when a take starts.
    input: Arc<Mutex<String>>,
    interface: Interface,
    clock: Arc<SongClock>,
    worker: Option<Worker>,
    #[cfg(test)]
    test_open: Option<Arc<Attempt>>,
}

impl AudioHost {
    pub fn new(renderer: Arc<Mutex<Renderer>>, input: Arc<Mutex<String>>) -> Self {
        AudioHost {
            renderer,
            input,
            interface: Interface::default(),
            clock: Arc::default(),
            worker: None,
            #[cfg(test)]
            test_open: None,
        }
    }

    /// Notes how far the song is in `clock`, shared with `audio_in`.
    pub fn with_clock(mut self, clock: Arc<SongClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Wakes the UI thread when the output opens, fails or comes back, so Settings and status update.
    pub fn with_waker(mut self, wake: impl Fn() + Send + Sync + 'static) -> Self {
        self.interface.waker = Some(Arc::new(wake));
        self
    }

    /// Lets the output thread go, without waiting for it: whatever it is doing (blocked in
    /// `snd_pcm_open` or a PulseAudio connection, closing a stream whose server is gone) must not
    /// freeze the interface. It sees `cancelled` when it unblocks. Returns the thread, for the next
    /// one to wait for: a device only one stream may hold must be free by then.
    fn close(&mut self) -> Option<JoinHandle<()>> {
        let worker = self.worker.take()?;
        // Under the renderer lock, so an open that is between its check and its install either
        // sees this flag or installed before it: a superseded open never retunes the renderer
        // after the fact.
        let held = self.renderer.lock().unwrap_or_else(PoisonError::into_inner);
        worker.cancelled.store(true, Ordering::Relaxed);
        drop(held);
        // Ends its waits.
        drop(worker.stop);
        Some(worker.thread)
    }
}

impl AudioSettingsHost for AudioHost {
    fn outputs(&self) -> Vec<String> {
        names(cpal::default_host().output_devices().ok())
    }

    fn inputs(&self) -> Vec<String> {
        names(cpal::default_host().input_devices().ok())
    }

    fn start_apply(&mut self, prefs: &Prefs) -> Option<Result<String, String>> {
        *self.input.lock().unwrap_or_else(PoisonError::into_inner) = prefs.input_device.clone();
        let request = Request { device: prefs.output_device.clone(), buffer: prefs.buffer_size, rate: prefs.sample_rate };
        if let Some(worker) = self.worker.as_ref().filter(|w| w.request == request) {
            // Only the input changed, and the output is playing: leave it so.
            if let Some(opened) = worker.playing() {
                return Some(Ok(opened.text.clone()));
            }
            // Still opening: it delivers through `poll`.
            if worker.state.is_none() {
                return self.poll();
            }
        }
        let previous = self.close();
        let (stop, stop_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (req, renderer, stop_flag) = (request.clone(), self.renderer.clone(), cancelled.clone());
        let (interface, waker, clock) = (self.interface.clone(), self.interface.waker.clone(), self.clock.clone());
        let open: Arc<Attempt> = Arc::new(move |trial: &Trial| attempt(&req, &renderer, &interface, &clock, trial));
        #[cfg(test)]
        let open = self.test_open.clone().unwrap_or(open);
        let thread = match std::thread::Builder::new().name("lc-audio-out".into()).spawn(move || {
            // Even when superseded meanwhile: the output after this one waits only for this.
            if previous.is_some_and(|thread| !ended(&thread, HANDOVER)) {
                log::warn!("audio output: the one before is still closing");
            }
            run(&open, &stop_flag, &ready_tx, &stop_rx, waker.as_ref());
        }) {
            Ok(thread) => thread,
            Err(e) => return Some(Err(e.to_string())),
        };
        self.worker = Some(Worker { request, cancelled, stop, ready: ready_rx, thread, state: None });
        None
    }

    /// One outcome at a time, in order: an output that stopped is said before the one that is back.
    fn poll(&mut self) -> Option<Result<String, String>> {
        self.interface.looks.fetch_add(1, Ordering::Relaxed);
        let worker = self.worker.as_mut()?;
        let outcome = match worker.ready.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                let worker = self.worker.take()?;
                let _ = worker.thread.join();
                return Some(Err("the audio output could not be opened".into()));
            }
        };
        worker.state = Some(outcome.clone());
        Some(outcome.map(|opened| opened.text))
    }

    fn apply(&mut self, prefs: &Prefs) -> Result<String, String> {
        if let Some(result) = self.start_apply(prefs) {
            return result;
        }
        let Some(worker) = self.worker.as_mut() else {
            return Err("the audio output could not be opened".into());
        };
        let outcome = loop {
            // (It is here, waiting, not asleep.)
            self.interface.looks.fetch_add(1, Ordering::Relaxed);
            match worker.ready.recv_timeout(WATCH) {
                Err(RecvTimeoutError::Timeout) => {}
                outcome => break outcome,
            }
        };
        let Ok(outcome) = outcome else {
            if let Some(worker) = self.worker.take() {
                let _ = worker.thread.join();
            }
            return Err("the audio output could not be opened".into());
        };
        worker.state = Some(outcome.clone());
        outcome.map(|opened| opened.text)
    }

    fn latency(&self) -> Option<Latency> {
        let opened = self.worker.as_ref()?.playing()?;
        let block = opened.signals.block.load(Ordering::Relaxed);
        let delay = Some(opened.signals.delay.load(Ordering::Relaxed)).filter(|d| *d != 0).unwrap_or(block);
        Some(Latency { frames: delay.saturating_add(block / 2), rate: opened.rate })
    }
}

impl Drop for AudioHost {
    fn drop(&mut self) {
        if let Some(thread) = self.close() {
            ended(&thread, LEAVE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_opened_configuration_reads_as_device_rate_and_latency() {
        let config = cpal::StreamConfig { channels: 2, sample_rate: 48000, buffer_size: cpal::BufferSize::Default };
        let heard = describe("Speakers", &config, 480, &[]);
        assert!(heard.contains("Speakers") && heard.contains("48000") && heard.contains("2 ch"), "{heard}");
        // No callback yet: no latency is claimed. A fallback is said.
        let silent = describe("Speakers", &config, 0, &[]);
        assert!(silent.contains("Speakers") && silent.len() < heard.len(), "{silent} / {heard}");
        let fallen_back = describe("Speakers", &config, 0, &["'DAC' is not connected".into()]);
        assert!(fallen_back.contains("'DAC' is not connected") && !silent.contains("'DAC' is not connected"), "{fallen_back}");
        assert!(named(std::iter::empty(), "").is_none() && named(std::iter::empty(), "DAC").is_none());
    }

    fn renderer_at(rate: f32) -> Mutex<Renderer> {
        Mutex::new(Renderer::new(Arc::new(loopcraft_project::Project::default()), Arc::new(loopcraft_audio::SampleBank::new()), rate))
    }

    fn rate_of(renderer: &Mutex<Renderer>) -> f32 {
        renderer.lock().unwrap_or_else(PoisonError::into_inner).sample_rate()
    }

    #[test]
    fn a_superseded_open_never_retunes_the_renderer() {
        let (renderer, signals) = (renderer_at(32000.0), Signals::default());
        let staged = renderer.lock().unwrap_or_else(PoisonError::into_inner).basis().retune(48000.0);
        let cancelled = AtomicBool::new(true);
        assert_eq!(install_unless_cancelled(&renderer, staged, &signals, &cancelled), Swap::Cancelled, "a superseded open must not install");
        assert_eq!(rate_of(&renderer), 32000.0, "a superseded open retuned the renderer");
        assert!(!signals.live.load(Ordering::Relaxed));

        // The open that is still wanted does install its rate.
        let staged = renderer.lock().unwrap_or_else(PoisonError::into_inner).basis().retune(48000.0);
        assert_eq!(install_unless_cancelled(&renderer, staged, &signals, &AtomicBool::new(false)), Swap::Installed);
        assert_eq!(rate_of(&renderer), 48000.0);
        assert!(signals.live.load(Ordering::Relaxed));
    }

    /// A stand-in installed effect as many frames late as its rate in kHz.
    struct Rated(f32);

    impl loopcraft_audio::hosted::Plugin for Rated {
        fn process(&mut self, _: &[loopcraft_audio::hosted::Note], _: &loopcraft_audio::hosted::Transport, _: &mut [f32], _: &mut [f32]) {}

        fn latency(&self) -> usize {
            (self.0 / 1000.0) as usize
        }
    }

    struct Stand;

    impl loopcraft_audio::hosted::Loader for Stand {
        fn load(&self, entry: &Hosted, _: &[u8], rate: f32, _: usize) -> Result<Box<dyn loopcraft_audio::hosted::Plugin>, String> {
            match entry.id.as_str() {
                "rated" => Ok(Box::new(Rated(rate))),
                "probe" => {
                    // As a plugin host waits for the interface's thread: here another thread that
                    // takes the renderer, and is waited for a while.
                    let renderer = PROBED.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    if let Some(renderer) = renderer {
                        let (took, taken) = mpsc::channel();
                        std::thread::spawn(move || {
                            let held = renderer.lock().unwrap_or_else(PoisonError::into_inner);
                            let _ = took.send(());
                            drop(held);
                        });
                        let free = taken.recv_timeout(Duration::from_secs(2)).is_ok();
                        PROBES.lock().unwrap_or_else(PoisonError::into_inner).push((rate, free));
                    }
                    Ok(Box::new(Rated(rate)))
                }
                _ => Err(format!("no plugin {}", entry.id)),
            }
        }
    }

    /// The renderer the stand-in "probe" takes as it loads, and at each load its rate and whether
    /// the renderer could be taken meanwhile.
    static PROBED: Mutex<Option<Arc<Mutex<Renderer>>>> = Mutex::new(None);
    static PROBES: Mutex<Vec<(f32, bool)>> = Mutex::new(Vec::new());

    #[test]
    fn the_renderer_is_free_while_plugins_are_loaded_again_for_a_device() {
        loopcraft_audio::hosted::set_loader(Box::new(Stand));
        let mut p = Project::default();
        let plugin = Plugin::of_hosted(Hosted { id: "probe".into(), uid: 6, ..Hosted::default() }, false);
        p.mixer[0].effects.push(EffectSlot { plugin, ..EffectSlot::default() });
        let renderer = Arc::new(Mutex::new(Renderer::new(Arc::new(p), Arc::new(loopcraft_audio::SampleBank::new()), 44100.0)));
        *PROBED.lock().unwrap_or_else(PoisonError::into_inner) = Some(renderer.clone());
        let signals = Signals::default();
        assert_eq!(go_live(&renderer, 48000.0, &signals, &AtomicBool::new(false), || Ok(())), Ok(()));
        *PROBED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner).clone();
        assert_eq!(
            probes.iter().filter(|(rate, _)| *rate == 48000.0).collect::<Vec<_>>(),
            [&(48000.0, true)],
            "the plugin was loaded again with the renderer held"
        );
        assert_eq!(rate_of(&renderer), 48000.0);
        assert!(signals.live.load(Ordering::Relaxed));
    }

    use loopcraft_project::{EffectSlot, Hosted, Plugin, Project};

    /// A project whose master holds the stand-in effect `uid` (when `enabled`).
    fn rated(uid: u64, enabled: bool) -> Arc<Project> {
        loopcraft_audio::hosted::set_loader(Box::new(Stand));
        let mut p = Project::default();
        let plugin = Plugin::of_hosted(Hosted { id: "rated".into(), uid, ..Hosted::default() }, false);
        p.mixer[0].effects.push(EffectSlot { plugin, enabled, ..EffectSlot::default() });
        Arc::new(p)
    }

    fn rated_renderer(uid: u64) -> Mutex<Renderer> {
        Mutex::new(Renderer::new(rated(uid, true), Arc::new(loopcraft_audio::SampleBank::new()), 44100.0))
    }

    fn latency_of(renderer: &Mutex<Renderer>) -> usize {
        renderer.lock().unwrap_or_else(PoisonError::into_inner).latency()
    }

    #[test]
    fn a_stream_that_does_not_start_leaves_the_renderer_and_its_plugins_as_they_were() {
        let (renderer, signals) = (rated_renderer(1), Signals::default());
        let hosts = renderer.lock().unwrap_or_else(PoisonError::into_inner).hosts();
        assert_eq!(latency_of(&renderer), 44);
        let failed = go_live(&renderer, 48000.0, &signals, &AtomicBool::new(false), || Err("device busy".into()));
        assert_eq!(failed, Err("device busy".into()));
        let r = renderer.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(r.sample_rate() == 44100.0 && r.latency() == 44 && Arc::ptr_eq(&r.hosts(), &hosts));
        assert!(!signals.live.load(Ordering::Relaxed));
    }

    #[test]
    fn plugins_are_loaded_again_for_another_rate_only_once_the_interface_draws() {
        let (renderer, signals, wanted) = (rated_renderer(7), Signals::default(), AtomicBool::new(false));
        // Asleep: it waits, here until the device fails.
        let woken = Arc::new(AtomicBool::new(false));
        let (flag, failed) = (woken.clone(), Arc::new(Signals::default()));
        let fails = failed.clone();
        let asleep = Interface {
            waker: Some(Arc::new(move || {
                flag.store(true, Ordering::Relaxed);
                fails.failed.store(true, Ordering::Relaxed);
            })),
            ..Interface::default()
        };
        assert!(asleep.awake_for(&renderer, 48000.0, &failed, &wanted).is_err() && woken.load(Ordering::Relaxed));
        // Nothing to load: no frame is waited for.
        assert!(asleep.awake_for(&renderer, 44100.0, &signals, &wanted).is_ok());
        assert!(asleep.awake_for(&renderer_at(44100.0), 48000.0, &signals, &wanted).is_ok());
        // Awake: the frame it is woken for is enough.
        let looks = Arc::new(AtomicUsize::new(0));
        let seen = looks.clone();
        let awake = Interface { waker: Some(Arc::new(move || _ = seen.fetch_add(1, Ordering::Relaxed))), looks };
        assert!(awake.awake_for(&renderer, 48000.0, &signals, &wanted).is_ok());
    }

    #[test]
    fn an_open_called_off_as_its_stream_starts_leaves_the_renderer_and_its_plugins_as_they_were() {
        let (renderer, signals, cancelled) = (rated_renderer(2), Signals::default(), AtomicBool::new(false));
        let hosts = renderer.lock().unwrap_or_else(PoisonError::into_inner).hosts();
        let started = go_live(&renderer, 48000.0, &signals, &cancelled, || {
            cancelled.store(true, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(started, Err(SUPERSEDED.into()));
        let r = renderer.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(r.sample_rate() == 44100.0 && r.latency() == 44 && Arc::ptr_eq(&r.hosts(), &hosts));
        assert!(!signals.live.load(Ordering::Relaxed));
    }

    #[test]
    fn an_open_that_starts_retunes_the_renderer_and_its_plugins_then_sounds() {
        let (renderer, signals) = (rated_renderer(3), Signals::default());
        assert_eq!(go_live(&renderer, 48000.0, &signals, &AtomicBool::new(false), || Ok(())), Ok(()));
        let r = renderer.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(r.sample_rate() == 48000.0 && r.latency() == 48 && r.hosts().rate() == 48000.0);
        assert!(signals.live.load(Ordering::Relaxed));
    }

    #[test]
    fn a_retune_staged_before_a_plugin_edit_landed_is_staged_again() {
        let (renderer, signals, cancelled) = (rated_renderer(4), Signals::default(), AtomicBool::new(false));
        let staged = renderer.lock().unwrap_or_else(PoisonError::into_inner).basis().retune(48000.0);
        // Meanwhile an edit adds a plugin, and the worker finishes loading it.
        let mut edited = (*rated(4, true)).clone();
        edited.mixer[0]
            .effects
            .push(EffectSlot { plugin: Plugin::of_hosted(Hosted { id: "rated".into(), uid: 5, ..Hosted::default() }, false), ..EffectSlot::default() });
        let edited = Arc::new(edited);
        {
            let mut r = renderer.lock().unwrap_or_else(PoisonError::into_inner);
            let loaded = Arc::new(loopcraft_audio::Hosts::build(&edited, 44100.0, &r.hosts()));
            let staged = r.basis().stage_hosted(edited.clone(), loaded);
            drop(r.install(staged));
        }
        // What was staged before is not swapped in over it...
        assert_eq!(install_unless_cancelled(&renderer, staged, &signals, &cancelled), Swap::Stale);
        assert!(renderer.lock().unwrap_or_else(PoisonError::into_inner).hosts().get(5).is_some());
        // ...it is staged again, for the project with the plugin added.
        assert_eq!(go_live(&renderer, 48000.0, &signals, &cancelled, || Ok(())), Ok(()));
        let r = renderer.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(r.hosts().fits(&edited, 48000.0) && Arc::ptr_eq(&r.project(), &edited));
        // Both effects sit on the master one after the other: their delays add up.
        assert_eq!(r.latency(), 96);
    }

    fn opened(text: &str) -> Opened {
        Opened { text: text.into(), rate: 48000, signals: Arc::new(Signals::default()) }
    }

    /// A worker for `request` on `thread`, reporting through `ready`.
    fn worker(request: Request, cancelled: &Arc<AtomicBool>, ready: Receiver<Outcome>, thread: JoinHandle<()>) -> Worker {
        let (stop, _) = mpsc::channel();
        Worker { request, cancelled: cancelled.clone(), stop, ready, thread, state: None }
    }

    #[test]
    fn closing_an_opening_worker_sets_its_flag() {
        let (_ready_tx, ready_rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut host = AudioHost::new(Arc::new(renderer_at(48000.0)), Arc::new(Mutex::new(String::new())));
        host.worker = Some(worker(Request::default(), &cancelled, ready_rx, std::thread::spawn(|| {})));
        host.close();
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(host.worker.is_none());
    }

    #[test]
    fn dropping_a_blocked_worker_does_not_block() {
        let (_ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn(move || {
            let _ = release_rx.recv();
        });
        let mut host = AudioHost::new(Arc::new(renderer_at(48000.0)), Arc::new(Mutex::new(String::new())));
        let mut blocked = worker(Request::default(), &cancelled, ready_rx, thread);
        // The last the interface heard is that it plays, but its device has failed since and it
        // is blocked opening it again.
        blocked.state = Some(Ok(opened("Speakers")));
        host.worker = Some(blocked);
        // If this thread stalls past HANDOVER before drop, the replacement must never try a real device.
        host.test_open = Some(Arc::new(|trial| drop(trial.told.send(Told::NoMore))));
        let started = std::time::Instant::now();
        // Neither a change of settings nor leaving the app waits for it.
        let other = Prefs { output_device: "DAC".into(), ..Prefs::default() };
        assert!(host.start_apply(&other).is_none());
        drop(host);
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(started.elapsed() < Duration::from_secs(1), "drop waited on a hung audio output");
        let _ = release_tx.send(());
    }

    #[test]
    fn only_an_error_that_ends_the_stream_reopens_it() {
        use cpal::ErrorKind::{DeviceChanged, DeviceNotAvailable, RealtimeDenied, StreamInvalidated, Xrun};
        assert!(![Xrun, RealtimeDenied, DeviceChanged].into_iter().any(ends_stream));
        assert!([DeviceNotAvailable, StreamInvalidated].into_iter().all(ends_stream));
    }

    #[test]
    fn a_stream_has_opened_only_once_it_asks_for_frames() {
        let (signals, wanted) = (Signals::default(), AtomicBool::new(false));
        assert!(started(&signals, &wanted, Duration::ZERO).is_err(), "no frame was asked for");
        signals.block.store(256, Ordering::Relaxed);
        assert!(started(&signals, &wanted, Duration::ZERO).is_ok());
        // A failure said during the last wait counts.
        signals.failed.store(true, Ordering::Relaxed);
        assert!(started(&signals, &wanted, Duration::ZERO).is_err());
    }

    /// The output thread over stand-in attempts, and what it reports.
    fn running(attempt: impl Fn(&Trial) + Send + Sync + 'static) -> (Receiver<Outcome>, Sender<()>, JoinHandle<()>) {
        let ((ready, outcomes), (stop, stop_rx)) = (mpsc::channel(), mpsc::channel());
        let attempt: Arc<Attempt> = Arc::new(attempt);
        let thread = std::thread::spawn(move || run(&attempt, &Arc::new(AtomicBool::new(false)), &ready, &stop_rx, None));
        (outcomes, stop, thread)
    }

    fn plays(name: &str, trial: &Trial) {
        let config = cpal::StreamConfig { channels: 2, sample_rate: 48000, buffer_size: cpal::BufferSize::Default };
        let _ = trial.told.send(Told::Playing(name.into(), config));
        let _ = trial.stop.recv();
    }

    #[test]
    fn a_choice_that_fails_gives_way_to_the_next_before_anything_is_reported() {
        let (outcomes, stop, thread) = running(|trial| match trial.choice {
            0 => drop(trial.told.send(Told::Failed("no frames".into()))),
            _ => plays("Default", trial),
        });
        let first = outcomes.recv_timeout(Duration::from_secs(10)).ok().and_then(Result::ok).map(|opened| opened.text);
        assert!(first.is_some_and(|text| text.starts_with("Default") && text.contains("no frames")));
        drop(stop);
        assert!(thread.join().is_ok() && outcomes.try_recv().is_err());
    }

    #[test]
    fn attempts_that_say_nothing_are_reported_and_wait_like_any_other() {
        // As one whose backend panics while it lists the devices.
        let tries = Arc::new(AtomicUsize::new(0));
        let count = tries.clone();
        let (outcomes, stop, thread) = running(move |_| _ = count.fetch_add(1, Ordering::Relaxed));
        let said = outcomes.recv_timeout(Duration::from_secs(10)).ok().and_then(Result::err);
        assert!(said.is_some_and(|why| why.matches("could not be opened").count() == 1));
        std::thread::sleep(REOPEN / 4);
        assert_eq!(tries.load(Ordering::Relaxed), CHOICES, "no more attempts before the wait is over");
        drop(stop);
        assert!(thread.join().is_ok());
    }

    #[test]
    fn a_stream_that_hangs_as_it_closes_is_reported_and_replaced() {
        let opens = AtomicUsize::new(0);
        let (release, hang) = mpsc::channel::<()>();
        let hang = Mutex::new(hang);
        let (outcomes, stop, thread) = running(move |trial| {
            let first = opens.fetch_add(1, Ordering::Relaxed) == 0;
            if first {
                trial.signals.live.store(true, Ordering::Relaxed);
                trial.signals.failed.store(true, Ordering::Relaxed);
            }
            plays(if first { "Gone" } else { "New" }, trial);
            if first {
                let _ = hang.lock().unwrap_or_else(PoisonError::into_inner).recv();
            }
        });
        let next = || outcomes.recv_timeout(Duration::from_secs(20)).ok();
        let gone = next().and_then(Result::ok);
        assert!(gone.as_ref().is_some_and(|opened| opened.text.starts_with("Gone")));
        assert!(matches!(next(), Some(Err(_))), "the outage is said though the stream hangs");
        assert!(next().and_then(Result::ok).is_some_and(|opened| opened.text.starts_with("New")));
        assert!(gone.is_some_and(|opened| !opened.signals.live.load(Ordering::Relaxed)), "the stream that hangs still takes the renderer's sound");
        drop((stop, release));
        assert!(thread.join().is_ok());
    }

    #[test]
    fn a_failure_met_again_is_not_queued_again() {
        let (ready, outcomes) = mpsc::channel();
        let cancelled = AtomicBool::new(false);
        let mut report = Report { ready: &ready, cancelled: &cancelled, waker: None, failure: None };
        let (down, up): (Outcome, Outcome) = (Err("Host is down".into()), Ok(opened("DAC")));
        for outcome in [&down, &down, &down, &up, &down] {
            assert!(report.say(outcome.clone()));
        }
        assert_eq!(outcomes.try_iter().map(|outcome| outcome.is_ok()).collect::<Vec<_>>(), [false, true, false]);
        cancelled.store(true, Ordering::Relaxed);
        assert!(!report.say(down), "superseded");
    }

    #[test]
    fn poll_delivers_every_outcome_in_turn_and_start_apply_leaves_a_playing_output_alone() {
        let renderer = Arc::new(renderer_at(48000.0));
        let mut host = AudioHost::new(renderer.clone(), Arc::new(Mutex::new(String::new())));
        let prefs = Prefs { output_device: "DAC".into(), sample_rate: 48000, buffer_size: 256, ..Prefs::default() };
        let req = Request { device: "DAC".into(), buffer: 256, rate: 48000 };
        let cancelled = Arc::new(AtomicBool::new(false));

        // While a matching request is still opening, start_apply delegates to poll and keeps it.
        let (ready_tx, ready_rx) = mpsc::channel();
        host.worker = Some(worker(req.clone(), &cancelled, ready_rx, std::thread::spawn(|| {})));
        assert!(host.start_apply(&prefs).is_none());
        assert!(host.worker.is_some());

        // The worker reports each outcome as it comes, one per poll: the failure, the output back,
        // a stop, and it back again. It stays: it keeps the output playing.
        for outcome in [Err("device busy".to_string()), Ok(opened("DAC")), Err("stopped".to_string()), Ok(opened("DAC"))] {
            assert!(ready_tx.send(outcome).is_ok());
        }
        assert_eq!(host.poll(), Some(Err("device busy".into())));
        assert_eq!(host.poll(), Some(Ok("DAC".into())));
        assert_eq!(host.poll(), Some(Err("stopped".into())));
        assert_eq!(host.poll(), Some(Ok("DAC".into())));
        assert_eq!(host.poll(), None);
        assert_eq!(host.latency().map(|l| l.rate), Some(48000));
        // Only the input changes: the playing output is left as it is.
        let input = Prefs { input_device: "Mic".into(), ..prefs.clone() };
        assert_eq!(host.start_apply(&input), Some(Ok("DAC".into())));
        assert!(!cancelled.load(Ordering::Relaxed));

        // When the worker disconnects without replying, poll reports failure cleanly.
        let (ready_tx, ready_rx) = mpsc::channel();
        drop(ready_tx);
        host.worker = Some(worker(req, &Arc::new(AtomicBool::new(false)), ready_rx, std::thread::spawn(|| {})));
        assert_eq!(host.poll(), Some(Err("the audio output could not be opened".into())));
        assert!(host.worker.is_none());

        // An open that is already called off ends without opening a stream.
        let ((told, tells), (_stop, stop_rx)) = (mpsc::channel(), mpsc::channel());
        let trial = Trial { choice: 0, signals: Arc::new(Signals::default()), cancelled: Arc::new(AtomicBool::new(true)), told, stop: stop_rx };
        attempt(&Request::default(), &renderer, &Interface::default(), &Arc::default(), &trial);
        assert!(matches!(tells.try_recv(), Ok(Told::Failed(_))));
    }

    #[test]
    fn waiting_ends_when_the_host_lets_go_or_cancels() {
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let flag = AtomicBool::new(false);
        assert!(!stopped(&stop_rx, &flag, Duration::from_millis(1)), "still wanted");
        flag.store(true, Ordering::Relaxed);
        assert!(stopped(&stop_rx, &flag, Duration::from_millis(1)), "superseded");
        drop(stop_tx);
        let started = std::time::Instant::now();
        assert!(stopped(&stop_rx, &AtomicBool::new(false), REOPEN));
        assert!(started.elapsed() < REOPEN, "the host letting go ends the wait between attempts");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod virtual_device_tests {
    use super::*;
    use crate::audio_in::CpalIn;
    use loopcraft_audio::{MonitorRing, SampleBank};
    use loopcraft_project::Project;
    use loopcraft_ui_egui::{AudioRecorder, Monitored};

    #[test]
    fn selected_device_plays_and_captures_at_the_negotiated_rate() -> Result<(), Box<dyn std::error::Error>> {
        let config = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/null-asound.conf");
        if std::env::var_os("ALSA_CONFIG_PATH").as_deref() != Some(config.as_os_str()) {
            // ALSA reads its configuration process-wide. Run the same test alone so changing
            // the default cannot affect other tests or record from the developer's microphone.
            let current = std::thread::current();
            let result = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", current.name().ok_or("missing test name")?, "--nocapture"])
                .env("ALSA_CONFIG_PATH", config)
                .output()?;
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(result.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&result.stderr));
            return Ok(());
        }

        let device = "LoopCraft test PCM";
        let chosen = Arc::new(Mutex::new(String::new()));
        let renderer = Arc::new(Mutex::new(Renderer::new(Arc::new(Project::default()), Arc::new(SampleBank::new()), 32000.0)));
        let woke = Arc::new(AtomicBool::new(false));
        let woke_flag = woke.clone();
        let mut output = AudioHost::new(renderer.clone(), chosen.clone()).with_waker(move || woke_flag.store(true, Ordering::Relaxed));
        let in_woke = Arc::new(AtomicBool::new(false));
        let in_woke_flag = in_woke.clone();
        let mut input = CpalIn::new(chosen).with_waker(move || in_woke_flag.store(true, Ordering::Relaxed));
        assert!(output.outputs().iter().any(|name| name == device));
        assert!(output.inputs().iter().any(|name| name == device));
        let prefs = Prefs { output_device: device.into(), input_device: device.into(), sample_rate: 44100, buffer_size: 256, ..Prefs::default() };
        assert!(output.start_apply(&prefs).is_none(), "opening runs on a background thread");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let description = loop {
            if let Some(result) = output.poll() {
                break result?;
            }
            assert!(std::time::Instant::now() < deadline, "background audio open timed out");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(woke.load(Ordering::Relaxed), "background open must wake the interface");
        assert!(description.starts_with(device), "unexpected output: {description}");
        assert_eq!(output.start_apply(&prefs), Some(Ok(description.clone())));
        assert_eq!(output.apply(&prefs), Ok(description.clone()));
        let latency = output.latency().ok_or("no output stream")?;
        assert_eq!(latency.rate, prefs.sample_rate);
        assert!(latency.frames > 0);
        assert_eq!(renderer.lock().unwrap_or_else(PoisonError::into_inner).sample_rate(), latency.rate as f32);

        // Synchronous `apply` also reopens when output settings change.
        let resized = Prefs { buffer_size: 512, ..prefs.clone() };
        let resized_desc = output.apply(&resized)?;
        assert!(resized_desc.starts_with(device), "unexpected output after sync apply: {resized_desc}");

        // Background input probing returns asynchronously and wakes the UI thread.
        assert!(input.start_input_probe().is_none(), "input probing runs on a background thread");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let info = loop {
            if let Some(result) = input.poll_input() {
                break result.ok_or("no input configuration")?;
            }
            assert!(std::time::Instant::now() < deadline, "background input probe timed out");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(in_woke.load(Ordering::Relaxed), "background input probe must wake the interface");

        let ring = Arc::new(MonitorRing::new(1024));
        input.monitor(Some(Monitored { ring: ring.clone(), channel: 0, stereo: true, rate: info.latency.rate }))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while ring.is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ring.pop().is_some(), "the capture callback never supplied a frame");
        assert_eq!(input.input().ok_or("capture device closed")?.latency.rate, info.latency.rate);
        assert_eq!(input.start_input_probe().flatten().ok_or("open input probe missing")?.latency.rate, info.latency.rate);
        input.monitor(None)?;
        assert_eq!(input.start_input_probe().flatten().ok_or("cached input probe missing")?.latency.rate, info.latency.rate);
        Ok(())
    }
}
