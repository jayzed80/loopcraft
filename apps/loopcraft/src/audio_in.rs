//! Audio capture through cpal: takes, input monitoring and the input's meter, from the input
//! device chosen in the settings window, or the system's default one.
//!
//! The device is opened when a take starts or monitoring is switched on, never at start-up:
//! asking for the microphone is the user's act, not something the app does by itself. It is
//! closed again when neither needs it. cpal streams are not `Send` on every platform, so the open
//! stream lives on a small thread that owns it until it is closed. The callback measures the
//! level, pushes the chosen channels into the monitor ring (atomics: it never waits) and, while a
//! take runs, hands its block over a channel; the thread writes the take to its file as it comes
//! (`TakeFile`), so the callback never waits on a lock, a buffer that grows or the disk, and a
//! long take costs no memory. The device's own rate and channel count are opened.
//!
//! Latency (what `input` reports): how long before the callback its first frame was captured,
//! from cpal's timestamps where the backend fills them (ALSA asks the driver; WASAPI and
//! CoreAudio count the buffer), else one buffer; less half a buffer, as a take begins on average
//! half a buffer after the first frame of the block it begins in. Converters and USB transfer are
//! in it only where the driver counts them: the recording offset and Measure round trip are for
//! the rest.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use loopcraft_ui_egui::{AudioRecorder, InputInfo, Latency, Monitored, TakeFile};

use crate::song_clock::SongClock;

type Waker = Arc<dyn Fn() + Send + Sync>;

struct PendingProbe {
    device: String,
    rx: Receiver<Option<InputInfo>>,
}

enum Msg {
    /// Interleaved frames from the device, while a take runs.
    Data(Vec<f32>),
    /// A take begins into its file, and ends: the file goes back over the sender.
    Begin(Box<TakeFile>),
    End(Sender<Option<TakeFile>>),
    Close,
}

/// What the callback tells the rest of the app. Atomics: the callback never waits.
#[derive(Default)]
struct Shared {
    /// The loudest sample since it was last asked for, as the bits of an `f32` (which, for levels,
    /// order as the levels do).
    peak: AtomicU32,
    /// A take runs: blocks are handed over.
    taking: AtomicBool,
    /// Frames in the latest callback, and how many frames before it the first was captured (0: not said).
    block: AtomicU32,
    delay: AtomicU32,
    /// Counts the take's frames against the song.
    clock: Arc<SongClock>,
}

/// Input channel `channel` (and the next, as a stereo pair) goes into `ring`.
struct Tap {
    ring: Arc<loopcraft_audio::MonitorRing>,
    channel: usize,
    stereo: bool,
}

/// The open input: its device and format, and the thread that owns the stream.
struct Open {
    device: String,
    channels: u16,
    rate: u32,
    shared: Arc<Shared>,
    tx: Sender<Msg>,
    thread: JoinHandle<()>,
}

impl Open {
    fn info(&self) -> InputInfo {
        let block = self.shared.block.load(Ordering::Relaxed);
        let delay = Some(self.shared.delay.load(Ordering::Relaxed)).filter(|d| *d != 0).unwrap_or(block);
        InputInfo { channels: self.channels, latency: Latency { frames: delay.saturating_sub(block / 2), rate: self.rate } }
    }
}

pub struct CpalIn {
    /// The chosen device's name, kept current by the audio settings; empty is the system default.
    device: Arc<Mutex<String>>,
    waker: Option<Waker>,
    open: Option<Open>,
    /// A take runs; monitoring is on.
    taking: bool,
    monitoring: bool,
    /// What the input was the last time it was open, by device name: its latency stays known.
    last: Option<(String, InputInfo)>,
    /// An in-flight background format probe so ALSA/PulseAudio never blocks the interface thread.
    probe: Option<PendingProbe>,
    clock: Arc<SongClock>,
}

fn stream<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    tap: Option<Tap>,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let (channels, rate) = (usize::from(config.channels).max(1), f64::from(config.sample_rate));
    device
        .build_input_stream(
            *config,
            move |data: &[T], info: &cpal::InputCallbackInfo| {
                let stamp = info.timestamp();
                shared.block.store(u32::try_from(data.len() / channels).unwrap_or(u32::MAX), Ordering::Relaxed);
                if let Some(late) = stamp.callback.checked_duration_since(stamp.capture) {
                    shared.delay.store((late.as_secs_f64() * rate) as u32, Ordering::Relaxed);
                }
                let mut peak = 0.0f32;
                for frame in data.chunks(channels) {
                    let at = |c: usize| frame.get(c).map(|s| f32::from_sample(*s));
                    peak = frame.iter().fold(peak, |peak, s| peak.max(f32::from_sample(*s).abs()));
                    if let Some(tap) = &tap {
                        let left = at(tap.channel).unwrap_or(0.0);
                        tap.ring.push(left, if tap.stereo { at(tap.channel + 1).unwrap_or(left) } else { left });
                    }
                }
                shared.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
                if shared.taking.load(Ordering::Relaxed) {
                    // The receiver is gone once the input has closed: nothing left to do with the block.
                    let _ = tx.send(Msg::Data(data.iter().map(|s| f32::from_sample(*s)).collect()));
                    shared.clock.capture(shared.clock.now(), data.len() / channels, rate);
                }
            },
            |e| log::error!("audio input: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

/// The input device called `name`, or the default one when it is empty or not connected.
fn device(name: &str) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    crate::audio_out::named(host.input_devices().ok().into_iter().flatten(), name)
        .or_else(|| host.default_input_device())
        .ok_or_else(|| "no audio input device".into())
}

/// Opens the input at its own rate and channel count and starts it.
fn start_stream(tx: Sender<Msg>, name: &str, shared: &Arc<Shared>, tap: Option<Tap>) -> Result<(cpal::Stream, cpal::StreamConfig), String> {
    use cpal::SampleFormat as F;
    let device = device(name)?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let config: cpal::StreamConfig = supported.config();
    let s = shared.clone();
    let stream = match supported.sample_format() {
        F::F32 => stream::<f32>(&device, &config, tx, s, tap),
        F::F64 => stream::<f64>(&device, &config, tx, s, tap),
        F::I8 => stream::<i8>(&device, &config, tx, s, tap),
        F::I16 => stream::<i16>(&device, &config, tx, s, tap),
        F::I24 => stream::<cpal::I24>(&device, &config, tx, s, tap),
        F::I32 => stream::<i32>(&device, &config, tx, s, tap),
        F::I64 => stream::<i64>(&device, &config, tx, s, tap),
        F::U8 => stream::<u8>(&device, &config, tx, s, tap),
        F::U16 => stream::<u16>(&device, &config, tx, s, tap),
        F::U32 => stream::<u32>(&device, &config, tx, s, tap),
        F::U64 => stream::<u64>(&device, &config, tx, s, tap),
        other => Err(format!("unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, config))
}

/// The input thread: owns the stream, collects the takes, until told to close.
fn run(tx: Sender<Msg>, rx: &Receiver<Msg>, ready: &Sender<Result<(u16, u32), String>>, name: &str, shared: &Arc<Shared>, tap: Option<Tap>) {
    let (stream, config) = match start_stream(tx, name, shared, tap) {
        Ok(opened) => opened,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    // From the first callback on the input runs, and a take begins when it is asked to: wait briefly for it.
    for _ in 0..25 {
        if shared.block.load(Ordering::Relaxed) != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (channels, rate) = (config.channels.max(1), config.sample_rate);
    let _ = ready.send(Ok((channels, rate)));
    // (The file stops growing at the longest a take is, and says why.)
    let mut take: Option<TakeFile> = None;
    // Ends at `Close`, or when the recorder itself is gone.
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Data(block) => {
                if let Some(take) = take.as_mut() {
                    take.write(&block);
                }
            }
            Msg::Begin(mut file) => {
                file.begin(channels, rate);
                take = Some(*file);
            }
            Msg::End(reply) => drop(reply.send(take.take())),
            Msg::Close => break,
        }
    }
    drop(stream);
}

impl CpalIn {
    pub fn new(device: Arc<Mutex<String>>) -> Self {
        CpalIn { device, waker: None, open: None, taking: false, monitoring: false, last: None, probe: None, clock: Arc::default() }
    }

    /// Leaves out of a take what it captured while the song stood still, and puts silence where the song
    /// played on without it: the output notes in `clock` how far the song is.
    pub fn with_clock(mut self, clock: Arc<SongClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Wakes the UI thread when a background format probe finishes.
    pub fn with_waker(mut self, wake: impl Fn() + Send + Sync + 'static) -> Self {
        self.waker = Some(Arc::new(wake));
        self
    }

    fn chosen(&self) -> String {
        self.device.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Opens the chosen input, passing it on to `tap`.
    fn open(&mut self, tap: Option<Tap>) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (data_tx, device, shared) = (tx.clone(), self.chosen(), Arc::new(Shared { clock: self.clock.clone(), ..Shared::default() }));
        let (name, held) = (device.clone(), shared.clone());
        let thread =
            std::thread::Builder::new().name("lc-audio-in".into()).spawn(move || run(data_tx, &rx, &ready_tx, &name, &held, tap)).map_err(|e| e.to_string())?;
        // A thread that ended without answering failed to open the device.
        let (channels, rate) = ready_rx.recv().map_err(|_| "the audio input could not be opened".to_string())??;
        self.open = Some(Open { device, channels, rate, shared, tx, thread });
        Ok(())
    }

    fn close(&mut self) {
        if let Some(open) = self.open.take() {
            self.last = Some((open.device.clone(), open.info()));
            let _ = open.tx.send(Msg::Close);
            let _ = open.thread.join();
        }
    }
}

impl AudioRecorder for CpalIn {
    fn start(&mut self, file: TakeFile) -> Result<(), String> {
        if self.taking {
            return Err("a take is already being recorded".into());
        }
        if self.open.is_none() {
            self.open(None)?;
        }
        let open = self.open.as_ref().ok_or("the audio input could not be opened")?;
        open.tx.send(Msg::Begin(Box::new(file))).map_err(|_| "the audio input stopped unexpectedly".to_string())?;
        // Each take is heard afresh.
        open.shared.peak.store(0, Ordering::Relaxed);
        self.clock.begin(self.clock.now());
        open.shared.taking.store(true, Ordering::Relaxed);
        self.taking = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<TakeFile, String> {
        if !std::mem::take(&mut self.taking) {
            return Err("no take is being recorded".into());
        }
        let open = self.open.as_ref().ok_or("the audio input stopped unexpectedly")?;
        open.shared.taking.store(false, Ordering::Relaxed);
        let gaps = self.clock.end(open.rate);
        let (reply, taken) = mpsc::channel();
        let sent = open.tx.send(Msg::End(reply)).is_ok();
        // (The thread writes what is still queued before it answers.)
        let mut file = taken.recv_timeout(Duration::from_secs(5)).ok().filter(|_| sent).flatten();
        if let Some(file) = file.as_mut() {
            gaps.into_iter().for_each(|gap| file.leave_out(gap.frames, gap.silence));
        }
        if !self.monitoring {
            self.close();
        }
        file.ok_or_else(|| "the audio input stopped unexpectedly".to_string())
    }

    fn level(&mut self) -> f32 {
        self.open.as_ref().map_or(0.0, |open| f32::from_bits(open.shared.peak.swap(0, Ordering::Relaxed)))
    }

    fn input(&mut self) -> Option<InputInfo> {
        let chosen = self.chosen();
        if let Some(open) = self.open.as_ref() {
            return Some(open.info());
        }
        if let Some((_, info)) = self.last.as_ref().filter(|(device, _)| *device == chosen) {
            return Some(*info);
        }
        probe_device(&chosen)
    }

    fn start_input_probe(&mut self) -> Option<Option<InputInfo>> {
        let chosen = self.chosen();
        if let Some(open) = self.open.as_ref() {
            self.probe = None;
            return Some(Some(open.info()));
        }
        if let Some((_, info)) = self.last.as_ref().filter(|(device, _)| *device == chosen) {
            self.probe = None;
            return Some(Some(*info));
        }
        if self.probe.as_ref().is_some_and(|p| p.device == chosen) {
            return self.poll_input();
        }
        let (tx, rx) = mpsc::channel();
        let (name, waker) = (chosen.clone(), self.waker.clone());
        let spawned = std::thread::Builder::new().name("lc-audio-in-probe".into()).spawn(move || {
            let info = probe_device(&name);
            let _ = tx.send(info);
            if let Some(wake) = waker {
                wake();
            }
        });
        if spawned.is_err() {
            return Some(None);
        }
        self.probe = Some(PendingProbe { device: chosen, rx });
        None
    }

    fn poll_input(&mut self) -> Option<Option<InputInfo>> {
        let probe = self.probe.take()?;
        match probe.rx.try_recv() {
            Ok(info) => (probe.device == self.chosen()).then_some(info),
            Err(TryRecvError::Empty) => {
                self.probe = Some(probe);
                None
            }
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }

    fn monitor(&mut self, to: Option<Monitored>) -> Result<(), String> {
        if self.taking {
            return Err("not while a take is being recorded".into());
        }
        self.close();
        self.monitoring = false;
        let Some(to) = to else { return Ok(()) };
        if let Some(info) = self.input().filter(|info| info.latency.rate != 0 && info.latency.rate != to.rate) {
            return Err(format!("the input runs at {} Hz and the output at {} Hz: monitoring needs both at one rate", info.latency.rate, to.rate));
        }
        self.open(Some(Tap { ring: to.ring, channel: to.channel, stereo: to.stereo }))?;
        self.monitoring = true;
        Ok(())
    }
}

/// Queries the default capture format for `name`. On Linux/ALSA this calls `snd_pcm_open`, so the
/// UI path runs it on a background thread through `CpalIn::start_input_probe`.
fn probe_device(name: &str) -> Option<InputInfo> {
    let config = device(name).ok()?.default_input_config().ok()?;
    Some(InputInfo { channels: config.channels(), latency: Latency { frames: 0, rate: config.sample_rate() } })
}

impl Drop for CpalIn {
    /// Never leaves the microphone open behind a closed app.
    fn drop(&mut self) {
        self.monitoring = false;
        let _ = self.stop();
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_probe_tracks_pending_stale_and_disconnected_probes() {
        let chosen = Arc::new(Mutex::new("Mic A".to_string()));
        let mut rec = CpalIn::new(chosen.clone());

        // Pending probe for the current device returns None without spawning a duplicate.
        let (tx, rx) = mpsc::channel();
        rec.probe = Some(PendingProbe { device: "Mic A".into(), rx });
        assert_eq!(rec.start_input_probe(), None);
        assert_eq!(rec.poll_input(), None);

        // A result that arrives after the user switched devices is ignored as stale.
        *chosen.lock().unwrap_or_else(PoisonError::into_inner) = "Mic B".into();
        let info = InputInfo { channels: 2, latency: Latency { frames: 0, rate: 48000 } };
        assert!(tx.send(Some(info)).is_ok());
        assert_eq!(rec.poll_input(), None);

        // A probe whose worker exited without sending reports no device cleanly.
        let (tx, rx) = mpsc::channel::<Option<InputInfo>>();
        drop(tx);
        rec.probe = Some(PendingProbe { device: "Mic B".into(), rx });
        assert_eq!(rec.poll_input(), Some(None));
    }
}
