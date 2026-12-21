//! The realtime path: what a render is bit for bit, that a warm renderer allocates nothing, and
//! what the audio callback plays while the interface holds the renderer.

use std::sync::Mutex;

use super::tests::biggest_step;
use super::*;
use loopcraft_project::{AutoPoint, AutomationClip, Channel, Clip, EffectSlot, Note, Plugin, PluginKind, STEP, convolution as cv, sampler};

/// Two bars with everything the realtime path has a special case for: a kick, a plucked chord
/// through an arpeggio with echoes, a stretched audio clip, a delay and a convolution reverb, and
/// automation of a level, an effect, an instrument and the tempo that ends after the first bar.
pub(super) fn busy() -> (Arc<Project>, Arc<SampleBank>) {
    let mut p = Project { tempo: 140.0, swing: 0.3, ..Project::default() };
    let kick = p.channels[0].id;
    p.patterns[0].notes.insert(kick, (0..8).map(|b| Note { start: b * 4 * STEP, ..Note::default() }).collect());
    let mut pluck = Channel { plugin: Plugin::new(PluginKind::Pluck), insert: 1, ..Channel::default() };
    for (id, value) in [("arp", 1.0), ("arp_range", 2.0), ("echoes", 2.0), ("echo_pan", 0.5)] {
        assert!(pluck.settings.set(id, value), "{id}");
    }
    let pluck = p.add_channel(pluck).unwrap();
    let chord = |start: u32| [57, 60, 64].map(|key| Note { key, start, len: 192, ..Note::default() });
    p.patterns[0].notes.insert(p.channels[pluck].id, chord(0).into_iter().chain(chord(384)).collect());
    let osc = p.add_channel(Channel { plugin: Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
    p.patterns[0].notes.insert(p.channels[osc].id, (0..8).map(|b| Note { key: 45, start: b * 96, len: 48, ..Note::default() }).collect());
    let mut plugin = Plugin { sample: "tone".into(), ..Plugin::new(PluginKind::Sampler) };
    plugin.set(sampler::STRETCH, 1.0);
    plugin.set(sampler::TEMPO, 120.0);
    let audio = p.add_channel(Channel { plugin, insert: 2, ..Channel::default() }).unwrap();
    let mut reverb = Plugin::new(PluginKind::Convolution);
    reverb.set(cv::DECAY, 0.4);
    p.mixer[1].effects =
        vec![EffectSlot { plugin: Plugin::new(PluginKind::Delay), ..EffectSlot::default() }, EffectSlot { plugin: reverb, ..EffectSlot::default() }];
    let targets = [
        Target::ChannelVolume { channel: kick },
        Target::InsertPan { insert: 1 },
        Target::EffectMix { insert: 1, slot: 1 },
        Target::EffectParam { insert: 1, slot: 0, param: 1 },
        Target::ChannelParam { channel: p.channels[osc].id, param: loopcraft_project::osc3::CUTOFF },
        Target::Tempo,
    ];
    let clip = |track: usize, start: u32, len: u32, source: ClipSource| Clip {
        track,
        start,
        len,
        offset: 0,
        source,
        muted: false,
        group: 0,
        audio: Default::default(),
    };
    p.clips.push(clip(0, 0, 768, ClipSource::Pattern { index: 0 }));
    p.clips.push(clip(1, 96, 480, ClipSource::Audio { channel: p.channels[audio].id }));
    for (index, target) in targets.into_iter().enumerate() {
        let points = vec![AutoPoint::at(0, 0.2), AutoPoint::at(384, 0.7)];
        p.automation.push(AutomationClip { target, points, ..AutomationClip::default() });
        p.clips.push(clip(2 + index, 0, 384, ClipSource::Automation { index }));
    }
    let tone = (0..12000).map(|i| (i as f32 * 330.0 * std::f32::consts::TAU / 24000.0).sin() * 0.4).collect();
    let mut bank = SampleBank::new();
    bank.insert("tone".into(), Arc::new(AudioBuffer { sample_rate: 24000, channels: vec![tone] }));
    (Arc::new(p), Arc::new(bank))
}

const SR: u32 = 24000;

/// A renderer looping the busy song, as the app plays it.
fn looping() -> Renderer {
    let (project, bank) = busy();
    let mut r = Renderer::new(project, bank, SR as f32);
    r.mode = PlayMode::Song;
    r.play();
    r
}

/// The next `frames` of `r`, in blocks of `block` frames as an audio device asks for them.
fn played(r: &mut Renderer, block: usize, frames: usize) -> AudioBuffer {
    let mut out = AudioBuffer { sample_rate: SR, channels: vec![Vec::new(), Vec::new()] };
    let mut buf = vec![0.0f32; block * 2];
    for _ in 0..frames / block {
        r.render(&mut buf);
        for f in buf.as_chunks::<2>().0 {
            out.channels[0].push(f[0]);
            out.channels[1].push(f[1]);
        }
    }
    out
}

/// Fingerprints of the offline render, then of four seconds of looping playback per block size.
/// They held through the realtime rework and were re-taken when held notes began to follow their
/// instrument (the song sweeps the Triple Osc's cutoff under its notes); with that one call left out
/// the values before it still held. They were last re-taken for two things this song has: its
/// stretched clip lies under its tempo curve and now follows it (`Voice::play_copy` in the clip
/// trigger), and its convolution reverb takes its mix where the sound goes in, not where it comes
/// out (`sent` in the reverb's arm of the effect chain). With those two left as they were, the
/// values before still held: 0x5cd5_00f1_3bf1_b4b8 offline, 0xd790_5486_34b9_fea9,
/// 0x89d7_d067_5f42_af7b and 0x2462_ef14_6298_1110 looping. The looping ones were re-taken once
/// more when a wrap inside a block began to end the block there (`Renderer::turn`), so that what
/// plays after it reads its automation and tempo where the loop starts: the offline render, which
/// does not loop, still held, and so did 0xc2cb_b066_a0b4_9bad, 0x9015_2b26_9fe0_1610 and
/// 0x59ae_1712_be93_c5e3 looping with the block left whole. All were re-taken when the Delay's
/// line grew from 8 s to 16 s for half speed (the song has a Delay): where it reads between two
/// samples is rounded to a longer line. With the 8 s line, 0xbab3_8349_f743_db98 offline and
/// 0xc062_0f48_4bd9_c4b6, 0x9dec_cc72_d073_a93f and 0x3127_d875_9e41_cdb2 looping still hold.
pub(super) const OFFLINE: u64 = 0x863c_bad4_64b5_3e80;
const LOOPING: [(usize, u64); 3] = [(64, 0xe59b_b090_9efc_3c50), (256, 0xe135_ea4d_5916_29ae), (1024, 0x055a_9599_3f6c_f1b6)];
/// Sines, exponentials and powers come from the platform's maths library, so the last bit is
/// only the same where the fingerprints were taken.
pub(super) const PINNED: bool = cfg!(all(target_os = "windows", target_arch = "x86_64"));

#[test]
fn a_render_is_what_it_was_bit_for_bit() {
    let (project, bank) = busy();
    let out = render_offline(project, bank, SR, PlayMode::Song, 1.0);
    assert!(out.peak() > 0.05 && out.frames() > SR as usize && out.channels.iter().flatten().all(|s| s.is_finite()));
    assert!(!PINNED || fingerprint(&out) == OFFLINE, "offline: {:#018x}", fingerprint(&out));
    for (block, was) in LOOPING {
        let now = fingerprint(&played(&mut looping(), block, 4 * SR as usize));
        assert!(!PINNED || now == was, "{block} frames a block: {now:#018x}");
    }
}

/// Everything automation can write, as the engine reads it.
fn written(p: &Project) -> Vec<f32> {
    let params = |plugin: &Plugin| (0..plugin.kind.params().len()).map(|i| plugin.get(i)).collect::<Vec<_>>();
    let channels = p.channels.iter().flat_map(|ch| [vec![ch.volume, ch.pan], params(&ch.plugin)].concat());
    let slots = |insert: &loopcraft_project::Insert| insert.effects.iter().flat_map(|slot| [vec![slot.mix], params(&slot.plugin)].concat()).collect::<Vec<_>>();
    let mixer = p.mixer.iter().flat_map(|insert| [vec![insert.volume, insert.pan], slots(insert)].concat());
    std::iter::once(p.tempo).chain(channels).chain(mixer).collect()
}

#[test]
fn automation_written_in_place_reads_as_a_copy_of_the_project_per_block_did() {
    let (mut project, _) = busy();
    // A plugin from a file with parameters missing, one of them automated.
    let p = Arc::make_mut(&mut project);
    p.channels.iter_mut().find(|ch| ch.plugin.kind == PluginKind::TripleOsc).unwrap().plugin.params.truncate(1);
    let mut live = realtime::Live::of(&project).unwrap();
    let room = |live: &realtime::Live| live.project.channels.iter().map(|ch| ch.plugin.params.capacity()).sum::<usize>();
    let before = room(&live);
    // Into the automation, along it, past its end (the stored values are back), into it again, and out.
    for pos in [0.0, 100.0, 383.0, 384.0, 600.0, 50.0, 700.0] {
        let (mut copy, mut playing) = ((*project).clone(), 0);
        for (target, value) in automation_at(&project, pos) {
            copy.apply_automation(target, value);
            playing += 1;
        }
        assert_eq!((playing, live.automate(&project, Some(pos), &[])), (if pos < 384.0 { 6 } else { 0 }, pos < 384.0), "at {pos}");
        assert_eq!(written(&live.project), written(&copy), "at {pos}");
    }
    assert_eq!(room(&live), before, "nothing was allocated to write it");
    assert!(realtime::Live::of(&Project::default()).is_none(), "a project without automation plays as it is stored");
}

#[test]
fn a_warm_renderer_allocates_nothing() {
    for block in [64, 256, 1024] {
        let mut r = looping();
        // Twice round the song and more: every note has had its turn over the tail of the round
        // before, and the pluck's strings are made.
        played(&mut r, block, 8 * SR as usize);
        let warm = (r.load.allocations, r.held());
        assert!(warm.0 > 0, "the strings of the first plucked notes were counted");
        let out = played(&mut r, block, 8 * SR as usize);
        assert!(out.peak() > 0.05);
        assert_eq!((r.load.allocations, r.held()), warm, "{block} frames a block");
        // Neither does reading it for the interface, the second time.
        let mut heard = Snapshot::default();
        r.snapshot(&mut heard);
        let room = (heard.peaks.capacity(), heard.scope.capacity());
        r.snapshot(&mut heard);
        assert_eq!((heard.peaks.capacity(), heard.scope.capacity(), heard.voices, heard.playing), (room.0, room.1, r.voice_count(), true));
    }
    // What does allocate is counted: a block longer than any the scratch was made for.
    let mut r = droning().into_inner().unwrap();
    r.render(&mut [0.0; 256]);
    let before = r.load.allocations;
    r.render(&mut vec![0.0; 2 * 8192]);
    r.render(&mut vec![0.0; 2 * 8192]);
    assert_eq!(r.load.allocations, before + 1, "the scratch grew once");
}

#[test]
fn a_staged_project_swaps_in_without_the_render_making_anything() {
    let (project, bank) = busy();
    let start = || {
        let mut r = Renderer::new(project.clone(), bank.clone(), SR as f32);
        r.mode = PlayMode::Song;
        r.play();
        (played(&mut r, 256, 8 * SR as usize), r)
    };
    let ((mut same, mut plain), (mut swapped, mut r)) = (start(), start());
    // An effect on a mixer track nothing plays through, a channel and a clip more: other effect
    // chains, more scratch, another copy for automation.
    let mut edited = (*project).clone();
    edited.mixer[5].effects.push(EffectSlot { plugin: Plugin::new(PluginKind::Delay), ..EffectSlot::default() });
    edited.mixer.push(Default::default());
    edited.add_channel(Channel { insert: 5, ..Channel::default() }).unwrap();
    edited.clips.extend((0..40).map(|track| Clip {
        track,
        start: 0,
        len: 96,
        offset: 0,
        source: ClipSource::Pattern { index: 9 },
        muted: false,
        group: 0,
        audio: Default::default(),
    }));
    let (staged, before) = (r.basis().stage(Arc::new(edited)), r.load.allocations);
    let replaced = r.install(staged);
    drop(replaced);
    for (out, r) in [(&mut same, &mut plain), (&mut swapped, &mut r)] {
        let more = played(r, 256, SR as usize);
        out.channels.iter_mut().zip(more.channels).for_each(|(all, more)| all.extend(more));
    }
    assert_eq!(r.load.allocations, before, "the new chain and scratch came staged");
    assert_eq!((r.peaks.len(), fingerprint(&swapped)), (project.mixer.len() + 1, fingerprint(&same)), "the delay and the reverb kept what they held");
    // An output at another rate is staged the same way, and the notes of the old one are dropped.
    let (staged, voices) = (r.basis().retune(48000.0), r.voice_count());
    drop(r.install(staged));
    assert!(voices > 0 && r.voice_count() == 0 && r.sample_rate() == 48000.0 && r.impulses().rate() == 48000.0);
    played(&mut r, 256, 4800);
    assert_eq!(r.load.allocations, before);
}

/// A sustained tone, loud and low: any step in what the callback plays shows.
fn droning() -> Mutex<Renderer> {
    let mut p = Project::default();
    // FM with no modulation: a sine.
    let mut plugin = Plugin::new(PluginKind::Fm);
    plugin.set(1, 0.0);
    let ch = p.add_channel(Channel { plugin, volume: 1.0, ..Channel::default() }).unwrap();
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 48000.0);
    r.note_on(ch, 33, 1.0);
    Mutex::new(r)
}

#[test]
fn a_callback_that_cannot_have_the_renderer_fades_instead_of_waiting_or_clicking() {
    for frames in [16, 64, 480] {
        let renderer = droning();
        let (mut callback, mut out, mut clock) = (Callback::default(), Vec::new(), 0.0);
        let mut block = |callback: &mut Callback, out: &mut Vec<f32>| {
            let mut buf = vec![f32::NAN; frames * 2];
            callback.fill(&renderer, &mut buf, || {
                clock += 0.001;
                clock
            });
            out.extend(buf.as_chunks::<2>().0.iter().map(|f| f[0]));
        };
        // Free for a tenth of a second, then held by someone else for three blocks (never waited
        // for), then free again.
        let free = 4800 / frames;
        let peak = |x: &[f32]| x.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        (0..free).for_each(|_| block(&mut callback, &mut out));
        let step = biggest_step(&out);
        assert!(peak(&out) > 0.1 && step < 0.01, "the tone peaks at {} and moves by {step} a frame", peak(&out));
        {
            let held = renderer.lock().unwrap();
            (0..3).for_each(|_| block(&mut callback, &mut out));
            assert_eq!((held.load.contended, out.len()), (0, (free + 3) * frames), "it did not wait, and has not reported yet");
        }
        assert!(out[(free + 1) * frames..].iter().all(|s| *s == 0.0), "silence once the fade is through");
        (0..free).for_each(|_| block(&mut callback, &mut out));
        let load = renderer.lock().unwrap().load;
        assert_eq!((load.contended, load.block), (3, frames));
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0) && peak(&out[(free + 4) * frames..]) > 0.1, "the tone is back");
        // Down to silence and back up, no step is more than the fade's own slope on top of the tone's.
        let bound = step * 1.5 + 1.0 / frames.min(64) as f32;
        assert!(biggest_step(&out) <= bound, "{frames} frames: {} > {bound}", biggest_step(&out));
    }
    // A renderer poisoned by a panic elsewhere still plays.
    let renderer = droning();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _held = renderer.lock().unwrap();
        panic!("elsewhere");
    }));
    let mut buf = [0.0; 512];
    Callback::default().fill(&renderer, &mut buf, || 0.0);
    assert!(renderer.is_poisoned() && buf.iter().any(|s| *s != 0.0));
}
