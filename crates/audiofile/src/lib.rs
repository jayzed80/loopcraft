//! Audio file I/O. Decoding (WAV, AIFF, FLAC, MP3, Ogg Vorbis, AAC/M4A, ALAC, CAF, MKV/WebM audio)
//! goes through [`craft_audio`]; WAV encoding (from the RIFF/WAVE specification), FLAC encoding
//! ([`encode_flac`]) from RFC 9639, MP3 encoding ([`encode_mp3`]) from ISO/IEC 11172-3, and the
//! stored-only ZIP container ([`zip::write`]) from craft-zip. Ogg Vorbis encoding
//! ([`encode_ogg`]) is the reference libvorbis's, on the desktop only. SoundFont 2 files are read
//! by [`parse_sf2`], from their specification. Works on bytes, so it builds for the web too (except
//! `encode_ogg`, which needs a C compiler).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use craft_audio::{AudioBuffer as CraftAudioBuffer, AudioError as CraftAudioError};
pub use craft_sf2;

use loopcraft_dsp::AudioBuffer;

/// Maximum frames the decoder will produce (about 2.3 hours at 192 kHz stereo, 32-bit float).
pub const MAX_FRAMES: usize = 1 << 28;

/// File extensions the crate can decode.
pub const EXTENSIONS: &[&str] = &["wav", "wave", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "aac", "alac", "caf", "mkv", "webm"];

/// Why decoding or encoding failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file is not recognized as a supported format.
    #[error("unsupported audio: {0}")]
    Unsupported(String),
    /// The file is corrupt or malformed.
    #[error("malformed audio: {0}")]
    Malformed(String),
    /// The decoded output would exceed [`MAX_FRAMES`].
    #[error("audio too large: {0}")]
    TooLarge(String),
    /// Encoding failed (e.g. empty buffer).
    #[error("audio encode failed: {0}")]
    Encode(String),
    /// I/O error.
    #[error("audio I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// SoundFont parsing error.
    #[error("soundfont: {0}")]
    Sf2(#[from] craft_sf2::Error),
    /// ZIP container error.
    #[error("zip: {0}")]
    Zip(String),
    /// Empty audio.
    #[error("empty audio")]
    Empty,
}

impl From<CraftAudioError> for Error {
    fn from(e: CraftAudioError) -> Self {
        match e {
            CraftAudioError::Unsupported(s) => Error::Unsupported(s),
            CraftAudioError::Malformed(s) => Error::Malformed(s),
            CraftAudioError::TooLarge(s) => Error::TooLarge(s),
            CraftAudioError::Encode(s) => Error::Encode(s),
            CraftAudioError::Io(e) => Error::Io(e),
            _ => Error::Malformed(format!("audio error: {e}")),
        }
    }
}

/// Decode audio from `bytes`. If `ext` is provided, it overrides format detection.
pub fn decode(bytes: Vec<u8>, ext: Option<&str>) -> Result<AudioBuffer, Error> {
    decode_capped(&bytes, ext, MAX_FRAMES)
}

/// [`decode`] with a frame limit of `max_frames`.
fn decode_capped(bytes: &[u8], ext: Option<&str>, max_frames: usize) -> Result<AudioBuffer, Error> {
    let mut decoder = craft_audio::Decoder::from_bytes(bytes, ext, &craft_audio::DecodeOptions::default())?;
    if decoder.length_known() {
        let info = decoder.info();
        check_decode_size(info.frames, u64::from(info.channels), max_frames, craft_audio::DEFAULT_MAX_SAMPLES)?;
    }

    let mut channels = Vec::new();
    while let Some(block) = decoder.next_block()? {
        append_block(&mut channels, block, max_frames, craft_audio::DEFAULT_MAX_SAMPLES)?;
    }
    let sample_rate = decoder.info().sample_rate;
    if channels.first().is_none_or(Vec::is_empty) || sample_rate == 0 {
        return Err(Error::Empty);
    }
    Ok(AudioBuffer { sample_rate, channels })
}

fn check_decode_size(frames: u64, channels: u64, max_frames: usize, max_samples: u64) -> Result<usize, Error> {
    if frames > max_frames as u64 {
        return Err(Error::TooLarge(format!("{frames} frames exceeds limit of {max_frames}")));
    }
    let capacity_limit = (max_frames as u64).min(max_samples / channels.max(1));
    if frames > capacity_limit {
        return Err(Error::TooLarge("decoded audio exceeds the sample limit".into()));
    }
    Ok(capacity_limit as usize)
}

fn append_block(channels: &mut Vec<Vec<f32>>, block: CraftAudioBuffer, max_frames: usize, max_samples: u64) -> Result<(), Error> {
    let block_frames = block.frames();
    let frames = channels.first().map_or(0, Vec::len).saturating_add(block_frames);
    let channel_count = if channels.is_empty() { block.channels.len() } else { channels.len() };
    let capacity_limit = check_decode_size(frames as u64, channel_count as u64, max_frames, max_samples)?;
    if block.channels.iter().any(|ch| ch.len() != block_frames) {
        return Err(Error::Malformed("decoded channels have different lengths".into()));
    }
    if channels.is_empty() {
        if block.channels.iter().all(|ch| ch.capacity() <= capacity_limit) {
            *channels = block.channels;
            return Ok(());
        }
        channels.resize_with(channel_count, Vec::new);
    }
    // Match the decoder's concealment of a packet whose channel count changes.
    let conceal = block.channels.len() != channel_count;
    for (i, dst) in channels.iter_mut().enumerate() {
        if frames > dst.capacity() {
            let capacity = dst.capacity().saturating_mul(2).max(frames).min(capacity_limit);
            dst.try_reserve_exact(capacity - dst.len()).map_err(|_| Error::TooLarge("cannot allocate decoded audio".into()))?;
        }
        if conceal {
            dst.resize(frames, 0.0);
        } else {
            dst.extend_from_slice(&block.channels[i]);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WavFormat {
    Pcm16,
    #[default]
    Pcm24,
    Float32,
}

impl WavFormat {
    pub fn from_bits(bits: u64) -> Option<Self> {
        match bits {
            16 => Some(WavFormat::Pcm16),
            24 => Some(WavFormat::Pcm24),
            32 => Some(WavFormat::Float32),
            _ => None,
        }
    }

    fn to_bit_depth(self) -> craft_audio::BitDepth {
        match self {
            WavFormat::Pcm16 => craft_audio::BitDepth::Int16,
            WavFormat::Pcm24 => craft_audio::BitDepth::Int24,
            WavFormat::Float32 => craft_audio::BitDepth::Float32,
        }
    }
}

/// Encodes a RIFF/WAVE file using craft-libs. PCM samples are clipped to full scale.
pub fn encode_wav(buf: &AudioBuffer, format: WavFormat) -> Vec<u8> {
    try_encode_wav(buf, format).unwrap_or_default()
}

/// [`encode_wav`], saying why there is no file (an empty buffer, an encoder that failed) instead
/// of giving none.
pub fn try_encode_wav(buf: &AudioBuffer, format: WavFormat) -> Result<Vec<u8>, Error> {
    let craft_buf = CraftAudioBuffer { sample_rate: buf.sample_rate, channels: buf.channels.clone() };
    let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(format.to_bit_depth()).with_dither(false);
    let bytes = craft_audio::encode(&craft_buf, &opts)?;
    if bytes.is_empty() {
        return Err(Error::Encode("the encoder gave no file".into()));
    }
    Ok(bytes)
}

/// Encodes audio as FLAC using craft-libs. `bits` is the bit depth (16 or 24).
pub fn encode_flac(buf: &AudioBuffer, bits: u64) -> Vec<u8> {
    let craft_buf = CraftAudioBuffer { sample_rate: buf.sample_rate, channels: buf.channels.clone() };
    let depth = match bits {
        16 => craft_audio::BitDepth::Int16,
        24 => craft_audio::BitDepth::Int24,
        _ => craft_audio::BitDepth::Int16,
    };
    let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac).with_bit_depth(depth);
    craft_audio::encode(&craft_buf, &opts).unwrap_or_default()
}

/// Encodes audio as MP3 at approximately `kbps`. Returns an error if the sample rate is not one
/// of 44100, 48000, or 32000.
pub mod mp3;

/// The bitrates of MPEG-1 Layer III in kbit/s, in the order of the frame header's code (from 1).
pub use mp3::MP3_BITRATES;
/// How many samples a decoder's output lags what was encoded.
pub use mp3::MP3_DELAY;
/// The sample rates [`encode_mp3`] takes, in the order of the frame header's code.
pub use mp3::MP3_RATES;

/// Encodes audio as MP3 at approximately `kbps`. Returns an error if the sample rate is not one
/// of 44100, 48000, or 32000.
pub fn encode_mp3(audio: &AudioBuffer, kbps: u32) -> Result<Vec<u8>, String> {
    mp3::encode_mp3(audio, kbps)
}

/// Encodes audio as an Ogg Vorbis stream. The reference libvorbis encoder, built from its C
/// sources by `vorbis_rs`. Not on the web, which has no C compiler for that build.
#[cfg(not(target_arch = "wasm32"))]
pub use craft_audio::OGG_BITRATES;

/// The bitrates an Ogg Vorbis export is asked for, in kbit/s (matches `craft_audio::OGG_BITRATES`).
#[cfg(target_arch = "wasm32")]
pub const OGG_BITRATES: (u32, u32) = (64, 500);

/// Encodes audio as an Ogg Vorbis stream at about `kbps` (variable, as Vorbis is): stereo, or
/// mono for a mono buffer. A bitrate the encoder has no setup for at that rate and channel
/// count falls back to a quality that suits it. `Err` says why there is nothing.
#[cfg(not(target_arch = "wasm32"))]
pub fn encode_ogg(audio: &AudioBuffer, kbps: u32) -> Result<Vec<u8>, String> {
    let craft_buf = CraftAudioBuffer { sample_rate: audio.sample_rate, channels: audio.channels.clone() };
    craft_audio::encode_ogg(&craft_buf, kbps).map_err(|e| e.to_string())
}

/// On the web: exporting Ogg Vorbis files is not supported (no C compiler for libvorbis).
#[cfg(target_arch = "wasm32")]
pub fn encode_ogg(_audio: &AudioBuffer, _kbps: u32) -> Result<Vec<u8>, String> {
    Err("Ogg Vorbis files are exported by the desktop app".into())
}

/// Adds triangular (TPDF) dither of up to one least significant bit at `bits` per sample; apply it
/// before encoding at that depth. The rounding error then is steady noise rather than distortion
/// that follows the signal. The noise is the same on every run, so exports are reproducible.
pub fn dither(buf: &mut AudioBuffer, bits: u8) {
    let lsb = 1.0 / ((1u32 << (u32::from(bits).clamp(2, 24) - 1)) - 1) as f32;
    let mut noise = loopcraft_dsp::Noise::default();
    for s in buf.channels.iter_mut().flatten() {
        *s += (noise.next() + noise.next()) * 0.5 * lsb;
    }
}

/// Parses a SoundFont 2 file using craft-sf2, converting to LoopCraft's SoundFont type.
pub fn parse_sf2(bytes: &[u8]) -> Result<loopcraft_dsp::SoundFont, Error> {
    let font = craft_sf2::read(bytes)?;

    // Convert craft-sf2 SoundFont to loopcraft_dsp::SoundFont.
    let pool = AudioBuffer {
        sample_rate: 44100, // Default; actual rates vary by region.
        channels: vec![font.pool],
    };

    let presets = font
        .presets
        .into_iter()
        .map(|p| loopcraft_dsp::Preset {
            name: p.name,
            bank: p.bank,
            program: p.program,
            regions: p
                .regions
                .into_iter()
                .map(|r| loopcraft_dsp::Region {
                    keys: r.keys,
                    velocities: r.velocities,
                    span: r.span,
                    looped: r.looped,
                    sample_rate: r.sample_rate,
                    root: r.root,
                    pan: r.pan,
                    gain: r.gain,
                    envelope: loopcraft_dsp::Adsr {
                        attack: r.envelope.attack,
                        decay: r.envelope.decay,
                        sustain: r.envelope.sustain,
                        release: r.envelope.release,
                    },
                })
                .collect(),
        })
        .collect();

    Ok(loopcraft_dsp::SoundFont { name: font.name, pool: std::sync::Arc::new(pool), presets })
}

/// Cue points of WAV files: the markers a file holds ([`wav_markers`]), and a file with markers
/// written in ([`mark_wav`]).
pub mod cue;

pub use cue::{mark_wav, wav_markers};

/// A minimal ZIP container reader/writer, delegated to [`craft_zip`]. The reader treats every byte
/// as hostile: offsets and sizes are checked against the file, checksums are verified, and an entry
/// whose name could leave the folder it is unpacked into (`..`, an absolute path, a drive letter,
/// a backslash) makes the whole archive an error.
pub mod zip;

/// Reads a single entry from a ZIP archive by name. Returns the entry's data, or an error if not found.
pub fn zip_read_entry(archive: &[u8], name: &str) -> Result<Vec<u8>, Error> {
    let entries = zip::read(archive)?;
    entries.into_iter().find(|(n, _)| n == name).map(|(_, data)| data).ok_or_else(|| Error::Zip(format!("entry '{}' not found", name)))
}

#[cfg(test)]
mod sf2_fixture;

#[cfg(test)]
mod tests {
    use super::*;

    fn tone() -> AudioBuffer {
        let ch = |phase: f32| (0..2000).map(|i| ((i as f32 * 0.05) + phase).sin() * 0.8).collect::<Vec<f32>>();
        AudioBuffer { sample_rate: 22050, channels: vec![ch(0.0), ch(1.0)] }
    }

    #[test]
    fn wav_round_trips_in_every_format() {
        let src = tone();
        for (format, tolerance) in [(WavFormat::Pcm16, 1e-4), (WavFormat::Pcm24, 1e-6), (WavFormat::Float32, 0.0)] {
            let back = decode(encode_wav(&src, format), Some("wav")).unwrap();
            assert_eq!((back.sample_rate, back.channels.len(), back.frames()), (22050, 2, 2000));
            let worst = src.channels.iter().flatten().zip(back.channels.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst <= tolerance, "{format:?}: {worst}");
        }
    }

    #[test]
    fn audio_over_the_frame_limit_is_too_large() {
        let stereo = encode_wav(&tone(), WavFormat::Pcm16);
        let mono = encode_wav(&AudioBuffer { sample_rate: 22050, channels: vec![tone().channels[0].clone()] }, WavFormat::Pcm16);
        assert!(matches!(decode_capped(&stereo, Some("wav"), 1999), Err(Error::TooLarge(_))));
        assert!(matches!(decode_capped(&mono, None, 1500), Err(Error::TooLarge(_))));
        assert_eq!(decode_capped(&stereo, Some("wav"), 2000).map(|b| (b.channels.len(), b.frames())).ok(), Some((2, 2000)));
        assert_eq!(decode_capped(&mono, None, 2000).map(|b| (b.channels.len(), b.frames())).ok(), Some((1, 2000)));
    }

    #[test]
    fn four_channels_can_reach_the_frame_limit() {
        let audio = AudioBuffer { sample_rate: 22050, channels: vec![vec![0.25; 16]; 4] };
        let back = decode_capped(&encode_wav(&audio, WavFormat::Float32), None, 16).unwrap();
        assert_eq!(back.channels, audio.channels);
    }

    #[test]
    fn mono_block_crossing_the_limit_is_rejected_before_append() {
        let mut channels = vec![vec![0.25; 3]];
        let block = CraftAudioBuffer::new(22050, 1, 2);
        assert!(matches!(append_block(&mut channels, block, 4, craft_audio::DEFAULT_MAX_SAMPLES), Err(Error::TooLarge(_))));
        assert_eq!(channels, [vec![0.25; 3]]);
    }

    #[test]
    fn sample_budget_applies_even_when_frames_fit() {
        let frames = craft_audio::DEFAULT_MAX_SAMPLES / 4;
        assert!(check_decode_size(frames, 4, MAX_FRAMES, craft_audio::DEFAULT_MAX_SAMPLES).is_ok());
        assert!(matches!(check_decode_size(frames, 5, MAX_FRAMES, craft_audio::DEFAULT_MAX_SAMPLES), Err(Error::TooLarge(_))));
    }

    #[test]
    fn channel_capacity_stays_within_both_decode_limits() {
        for (max_frames, max_samples) in [(16, 73), (12, 96)] {
            let mut channels = Vec::new();
            for frames in [4, 8, 12] {
                append_block(&mut channels, CraftAudioBuffer::new(22050, 6, 4), max_frames, max_samples).unwrap();
                assert_eq!(channels.len(), 6);
                assert!(channels.iter().all(|ch| ch.len() == frames && ch.capacity() <= 12));
            }
        }
    }

    #[test]
    fn spare_capacity_in_the_first_block_is_not_retained_over_budget() {
        let mut samples = Vec::with_capacity(32);
        samples.push(0.25);
        let block = CraftAudioBuffer { sample_rate: 22050, channels: vec![samples] };
        let mut channels = Vec::new();
        append_block(&mut channels, block, 8, 8).unwrap();
        assert_eq!(channels, [vec![0.25]]);
        assert!(channels[0].capacity() <= 8);
    }

    #[test]
    fn channel_count_change_keeps_the_block_duration_as_silence() {
        let mut channels = vec![vec![0.25]; 2];
        let block = CraftAudioBuffer { sample_rate: 22050, channels: vec![vec![0.5; 2]] };
        append_block(&mut channels, block, 3, craft_audio::DEFAULT_MAX_SAMPLES).unwrap();
        assert_eq!(channels, vec![vec![0.25, 0.0, 0.0]; 2]);
    }

    #[test]
    fn the_fallible_encoder_says_why_there_is_no_file() {
        assert_eq!(try_encode_wav(&tone(), WavFormat::Float32).ok(), Some(encode_wav(&tone(), WavFormat::Float32)));
        assert!(try_encode_wav(&AudioBuffer::default(), WavFormat::Float32).is_err());
    }

    #[test]
    fn dithered_silence_flickers_within_one_bit() {
        let mut silence = AudioBuffer { sample_rate: 8000, channels: vec![vec![0.0; 4000]; 2] };
        dither(&mut silence, 16);
        let back = decode(encode_wav(&silence, WavFormat::Pcm16), Some("wav")).unwrap();
        let steps: Vec<i32> = back.channels.iter().flatten().map(|s| (s * 32768.0).round() as i32).collect();
        assert!(steps.iter().all(|s| s.abs() <= 1), "never more than one step");
        let moved = steps.iter().filter(|s| **s != 0).count();
        assert!(moved > steps.len() / 10 && moved < steps.len() / 2, "{moved} of {} samples moved", steps.len());
        assert!(steps.iter().sum::<i32>().abs() < 200, "and it averages out");
    }

    #[test]
    fn garbage_truncated_and_empty_input_are_errors_not_panics() {
        assert!(decode(Vec::new(), None).is_err());
        assert!(decode(vec![0xFF; 4096], Some("mp3")).is_err());
        assert!(decode(b"RIFF\xff\xff\xff\xffWAVEfmt ".to_vec(), Some("wav")).is_err());
        let wav = encode_wav(&tone(), WavFormat::Pcm16);
        for cut in [12, 44, 45, 1000] {
            let _ = decode(wav[..cut].to_vec(), Some("wav"));
        }
        assert!(decode(encode_wav(&AudioBuffer::default(), WavFormat::Pcm16), Some("wav")).is_err());
    }

    #[test]
    fn encoder_clips_and_survives_ragged_channels() {
        let buf = AudioBuffer { sample_rate: 8000, channels: vec![vec![2.0, -2.0, f32::NAN], vec![0.5]] };
        let back = decode(encode_wav(&buf, WavFormat::Pcm16), None).unwrap();
        // Craft-libs encodes only the shortest channel: one frame.
        assert_eq!(back.channels[0].len(), 1);
        assert!((back.channels[0][0] - 1.0).abs() < 1e-3);
    }

    #[test]
    fn flac_round_trips() {
        let src = tone();
        let encoded = encode_flac(&src, 16);
        assert!(!encoded.is_empty());
        let back = decode(encoded, Some("flac")).unwrap();
        assert_eq!((back.sample_rate, back.channels.len(), back.frames()), (22050, 2, 2000));
    }

    #[test]
    fn mp3_round_trips() {
        let src = AudioBuffer {
            sample_rate: 44100,
            channels: vec![(0..2000).map(|i| (i as f32 * 0.05).sin() * 0.8).collect(), (0..2000).map(|i| (i as f32 * 0.05 + 1.0).sin() * 0.8).collect()],
        };
        let encoded = encode_mp3(&src, 128).unwrap();
        assert!(!encoded.is_empty());
        let back = decode(encoded, Some("mp3")).unwrap();
        assert_eq!((back.sample_rate, back.channels.len()), (44100, 2));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ogg_round_trips() {
        let src = tone();
        let encoded = encode_ogg(&src, 128).unwrap();
        assert!(!encoded.is_empty());
        let back = decode(encoded, Some("ogg")).unwrap();
        assert_eq!((back.sample_rate, back.channels.len()), (22050, 2));
    }

    #[test]
    fn soundfont_parse_works() {
        let bytes = sf2_fixture::tiny();
        let result = parse_sf2(&bytes);
        assert!(result.is_ok());
        let font = result.unwrap();
        assert!(!font.presets.is_empty());
    }

    #[test]
    fn zip_round_trips() {
        let entries: &[(&str, &[u8])] = &[("hello.txt", b"Hello, World!")];
        let archive = zip::write(entries).unwrap();
        assert!(!archive.is_empty());

        let names: Vec<String> = zip::entry_names(&archive).unwrap();
        assert_eq!(names, vec!["hello.txt"]);

        let data = zip_read_entry(&archive, "hello.txt").unwrap();
        assert_eq!(data, b"Hello, World!");
    }

    #[test]
    fn zip_rejects_hostile_names() {
        // The writer refuses hostile names, so the archive is laid out by hand; the reader rejects it too.
        let archive = zip::write_unchecked(&[("../../../etc/passwd", b"hostile")]);
        assert!(zip::read(&archive).is_err());
    }
}
