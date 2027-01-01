# Architecture

Engine first, thin UI. Nothing below the UI crate depends on a UI toolkit, a window, a file dialog
or an audio device, so the frontend can be swapped and everything can run headless.

## Layers

`cargo xtask layers` enforces that a crate depends only on lower layers.

| Layer | Crate | What it is |
|---|---|---|
| 0 | `loopcraft-dsp` | Oscillators, envelopes, filters, delay, reverb, dynamics, `AudioBuffer`. No dependencies |
| 1 | `loopcraft-project` | The document as serde data, and the plugin parameter tables |
| 2 | `loopcraft-audio` | Voices, instruments, insert effects, the mixer, the renderer (real-time and offline) |
| 2 | `loopcraft-audiofile` | Decoding (WAV, AIFF, FLAC, MP3, Ogg, AAC, ALAC, CAF) and WAV, FLAC, MP3 and Ogg Vorbis encoding, on bytes |
| 3 | `loopcraft-engine` | `Session`: project, undo history, command registry, parity catalog, demo song |
| 4 | `loopcraft-automation` | The MCP server; headless or bridged to the running app |
| 5 | `loopcraft-ui-egui` | The egui frontend and the control channel |
| apps | `loopcraft`, `loopcraft-cli` | Desktop app (window, audio device, dialogs, control server) and the headless CLI |

## The document

`Project` holds channels (an instrument `Plugin` plus volume, pan, pitch and mixer routing),
patterns (notes per channel id), playlist tracks and clips, and the mixer (inserts with effect
slots; insert 0 is the master). Time is in ticks, 96 per quarter note. A step-sequencer step is just
a note at a sixteenth position on the root key, so the rack and the piano roll edit the same data.

A project holds several arrangements of its song (`Project::arrangements`), each its own playlist
tracks, clips and markers over the patterns, channels, automation clips and mixer they share. The
current one's content is `Project::tracks`, `clips` and `markers`, so everything that works on the
playlist (commands, the renderer, export) works on it as it is; the others are kept in their places
in the list, and `Project::switch_arrangement` swaps one in. What follows a pattern, channel or
automation clip wherever it is played goes over `Project::clip_lists()`, and `sanitise` holds
every arrangement to the same rules.

The project has a time signature of its own (`beats_per_bar`, `beat_unit`), which supplies each arrangement's
default opening meter. Applying `playlist.timeSignature` from tick 0 can give the active arrangement
its own opening signature marker, anchored at tick 0. The range edit preserves existing signature
markers outside the selection and is rejected if rounding or settling would change them. A
marker of the kind `signature` changes it from its tick on, which is a bar line of the signature
before it (`Project::settle_signatures` keeps that so: commands and `sanitise` call it). One
mapping answers every question about a place in the song, `Project::bars()`
(`crates/project/src/bars.rs`): the bar and beat at a tick, the tick of a bar, the bar and beat
length there, the bar lines around it. It is built on each call and kept nowhere in the model; the
playlist builds it once a frame, the renderer once when a project is staged. A pattern is written
in the project's own signature wherever its clips lie, so what is inside a pattern (the channel
rack's steps, the piano roll's bars, a pattern's length) goes by `Project::bar_ticks()` and
`beat_ticks()` instead.

Instruments and effects are `Plugin { kind, params }`. Each kind has a static table of parameter
descriptors (id, name, range, default, choices). The generic editor window, the commands, the CLI
and MCP all address parameters through that table, so adding a parameter is one line. A kind that
plays a file names it in `sample`; the Drum Pads name one per pad in `samples` and lay their pads'
settings out as sixteen rows of one table (`drum_pads::STRIDE`). `Plugin::files` is every file a
plugin plays: what loads the sample bank, packs a project and copies its data goes through it.

A saved project carries the `version` of the format it was written in (`loopcraft_project::VERSION`;
a file from a later one loads with a warning). Every project that enters a session, from a file, a
package, a template or the recovery copy, passes `Project::sanitise`: numbers are brought into
their ranges (one that is no number becomes the default), lists into their limits, and what names a
channel, pattern, track, mixer track, effect or automation clip that is not there is dropped. It
returns what it repaired, which the load commands hand on as warnings. The same pass defines what
every command must leave behind: `crates/engine/tests/fuzz` runs random sequences of every command
with hostile parameters, and damaged files of every format, and after each step holds the session to
it (and to saving and loading as itself, undo and redo meeting, and a render that is finite, inside
full scale and repeatable). `cargo test -p loopcraft-engine --test fuzz -- --ignored` is the long run.

## Commands and undo

Every user-visible action is a `Command` in `crates/engine/src/commands.rs`. `Session::execute`:

1. keeps the current `Arc<Project>`. Before a save with a file to write to (`file.save`,
   `file.saveAs`, `file.saveNewVersion`), it first stores the installed plugins' current state in
   the open project and keeps that project: what a save stores is no edit, so it makes no undo
   step, keeps the redo, and leaves the project saved. A gesture under way and a running script
   start their step from the stored state too;
2. runs the command, which edits through `Arc::make_mut` (copy-on-write);
3. on error, restores the project as it was before anything was stored, so a failed command,
   a failed save included, changes nothing;
4. on success, if the project changed, pushes the kept project as an undo step. Passing
   `"drag": "<key>"` merges a continuous gesture into one step;
5. hands the new project to the renderer.

## Audio

One `Renderer` serves the audio callback and offline export, so what you hear is what you export.
Per block it advances the playhead in ticks, starts a voice for every note whose start falls in the
block (sample-accurately, wrapping at the loop point), renders voices into their insert's buffer,
runs each insert's effect chain, and sums into the master. Meters are per-insert block peaks.
An effect that keeps time with the song (the volume shaper, the stutter) is told where the playhead
is as the block starts and how fast it moves, and has no clock of its own: a bar is the same on every
pass and in every render.

The master pitch (`Project::master_pitch`, in cents) is a speed every voice's pitch is multiplied
by: generators, samplers, SoundFonts, the Slicer and the Drum Pads alike. It is worked out once a
block (`Project::master_ratio`), and a change of it is a straight line from the last block's speed
to the new one across the block, so held notes bend without a step and nothing is allocated. At 0
the speed is 1 to the bit, and a render is what it was before there was a master pitch
(`tests_master_pitch.rs` holds it to the fingerprint `tests_realtime.rs` pins). An audio clip's
voice keeps the pitch it was recorded at: its pitch is the clip's own (transpose and fine), and so
a frozen track keeps the master pitch it was frozen at.

### Audio clips

An audio clip starts a sampler voice on its channel and shapes it (`Voice::shape`): a gain, and a
fade at each end along one of three curves (`FadeCurve`; the straight one is the ramp it always
was, to the bit). A clip with a pitch of its own is resampled by its voice. One with a stretch of
its own, or repitched with `keep_length`, plays a stretched copy of the sample, which is slow to make, so the renderer never makes
it: `Stretched` (`crates/audio/src/stretch.rs`) holds the copies a project asks for, by sample,
length, pitch and quality, so clips stretched alike share one; whoever owns the renderer builds
them (the session on a worker, an offline render before its first block) and a block only looks
one up. A clip that has none of this starts the voice any note would, and renders as it did before
clips had any of it.

A frozen track (`playlist.freezeTrack`) is serde data like the rest: the rendered audio's clip and
the clips it stands for carry the id of the channel that plays it (`AudioProps::frozen`), the
latter muted, so unfreezing needs no undo history.

### Plugin delay compensation

An effect that looks ahead delays what passes through it, and says by how much for the settings it
has (`fx::latency`; today only the Maximizer's look-ahead does). A mixer track's delay is the sum
over its enabled effects while the chain is active. A bypassed chain contributes zero effect latency.
Where tracks meet (in the master, in the track a send goes to, on a
sidechain bus) the shorter ways there are held back until the longest has arrived
(`crates/audio/src/pdc.rs`): each track gets the delay of what reaches its input, the longest way
there over the sends, and from that follow the delays of what is played straight into it, of each
of its sends and of its route to the master. The plan is worked out and its delay lines are made
when a project is staged, like the effect chains; a block only passes its sound through them, and a
project in which nothing delays has no plan and renders bit for bit as it did before there was one.
The lines keep what they hold while the delays stay the same, and are made anew, empty, when an
edit changes one. The master's own delay is what an offline render cuts from its start (and renders
on for at its end), so an export begins where the song does, and what the metronome and a browser
preview wait before they sound. The playhead on screen is not held back: it runs ahead of what is
heard by that delay. The delays are those of the stored project: automation that switches a
looking-ahead effect, or turns its look-ahead, moves that track against the others while it does.
A sidechain key is lined up with what enters the track it keys, so a looking-ahead effect placed
before the keyed one on that same track makes the key early by its delay.

A Peak Controller is the other thing a block hands on: as a block starts, the level each one
followed up to the end of the block before is written onto its link in the kept copy, the way
automation is (below). So its target moves one block after the sound that moved it, whatever
order the two tracks render in.

The callback and the interface share the renderer behind one lock, and `crates/audio/src/realtime.rs`
keeps that from being heard. The callback never waits: when the renderer is held it plays a fade to
silence and counts the block. So nothing slow happens under the lock: a project or sample-rate change
is staged first (`Renderer::basis`, `Basis::stage`, `Renderer::install`: effect chains, scratch
buffers and the copy automation writes to are made outside, swapped inside, freed outside), and the
interface reads transport, meters and scope with one `Renderer::snapshot` a frame. A warm renderer
allocates nothing per block; what still allocates on the render path is counted, and the performance
monitor shows both counts.

Automation is read once where a block starts: every automation clip playing there gives its value
(`AutomationClip::value_at`: the drawn curve, shaped stretch by stretch, with the clip's LFO on it; a
function of the position inside the clip and nothing else, so a bounce and the live output agree and
the random LFO is the same on every pass) and `Project::apply_automation` writes it onto its target in
that kept copy, after what the block before wrote has been put back. A new target is one more arm
there, in `Project::automation_scale` (how 0..1 maps onto it) and in `Live::restore`. A target names
a channel by its id and a mixer track, an effect slot or a send by its place (a send by the two
tracks it joins): what moves or removes one of those renumbers every target through
`routing::retarget`, which automation clips, controller links and Peak Controller links all pass.

### What a block costs

A block works out once what its frames share: an effect's coefficients, rates and gains are made
before its frames by the expression that would make them inside (`Svf::coefs`, `follow_kept`,
`Squeeze`), and what a block would only make again the same is kept (an equalizer band and a
vocoder's bands by the bits of what they were made for, a voice's tone by the bits of its
channel's parameters). Every effect runs in the one loop of `more::run`, compiled into it. None of
this changes a sample: `tests_exact.rs` pins every instrument and effect bit for bit, beside the
songs `tests_realtime.rs` pins.

Input monitoring (`crates/audio/src/monitor.rs`) meets a second callback, the input's. The two
share a ring of atomics, one per sample, with a count each side alone moves: neither waits for the
other, nothing is allocated, and no `unsafe` is needed. The renderer starts playing it once two of
its blocks wait (so it is one buffer late) and mixes it into the chosen mixer track ahead of its
effects; an overflow drops the oldest sound, an underrun a moment of it.

An effect that is handed nothing at all (zeros to the bit, on its sidechain bus too) has its memory
looked through now and then, and what has died away under `fx::FAINT` (300 dB below full scale) is
let go (`loopcraft_dsp::settle`): a tail otherwise ends in denormal numbers, which cost many times
what others do, so a silent track cost more than a loud one. Once nothing is left in it, an effect
that makes nothing of nothing (`State::restful`: no oscillator of its own, no noise, no counter) is
passed by until sound comes back, which leaves every sample as it would have been.

A test has no clock, so it counts instead (`cost.rs`, compiled into tests only): coefficients worked
out, frames handed to effects. A song that stands still works its coefficients out once; a silent
project hands its effects nothing; twenty seconds after its input stops no effect has anything
dying away. The clock is for people: `cargo test --release -p loopcraft-audio bench -- --ignored
--nocapture --test-threads=1` (each instrument, each effect, the busy song and a stress project,
at three rates and three block sizes) and the same in `loopcraft-engine` for the demo songs.

### Performance mode

Performing (`crates/audio/src/perform.rs`), each playlist track is a lane that plays one of its
clips at a time. The lanes are plain values, one per track, made when a project is staged and
carried over to the next one while their clips are still on their tracks; a launch writes one in
place (`Renderer::launch`), so a block reads them and allocates nothing. A launched clip goes round
from its own start, its passes laid end to end from the line it was launched at, and the transport,
which runs on past the song's end while performing, is the one clock. A block is cut where a lane
switches: the notes the clip before started (voices carry their lane) are let go on that frame, and
the next clip's first notes start on it. With performance mode off nothing of this runs, and a render
is what it was to the bit. What was performed is written down as it ends (a fixed list the session
swaps for a fresh one), for a take to become clips.

### Render jobs

An export or a bounce is a `RenderJob` (`crates/engine/src/jobs.rs`): it owns a copy of the project,
the sample bank and the places its files go, and is advanced a slice at a time. Under it is
`loopcraft_audio::Offline`, the offline render as a state that makes the same blocks in the same
order however often it is put down, so a file is the same to the byte whether its command ran the
job to the end before answering (the default), a worker thread did (`"background": true`), or
`Session::poll_jobs` did a slice a frame (the web, which has no threads, and the snapshot harness).
Files are written under temporary names and renamed in the job's last step; a job that is dropped
before that removes them. A bounce hands its audio back to the session, which runs the command once
more to place it: the undo step is made then, by `Session::execute`, like any other.

Anything else that takes long rides the same queue as a `jobs::Job` (a step and a progress): the
audio editor's effect over a selection (`loopcraft_audio::FxRender`, one insert's `FxChain` run over
a buffer offline, placed by `audio.op` when it is done) and the batch processing of a folder.

### The audio editor's chain

The editor's edits (`crates/engine/src/audiochain.rs`) are pure functions of
`loopcraft_dsp::edit` kept as a chain with its own undo and redo, outside the project and its
history; each step keeps the audio it left while all of it stays under a memory budget, and is made
again from the nearest kept one when an undo needs it. Applying the chain writes one file and
repoints the channel as one project undo step.

## UI and automation

The UI reads the session and dispatches commands; it owns only view state (zoom, scroll, the drag in
progress). Every control is a framework component: the framework registers its automation key
(`Props::automation_key`) and its access node (role, name, value, rectangle) each frame. The control
channel exposes commands, state, `ui.widgets` (the projection of that access tree) and the
framework's synthetic pointer and keyboard input, so an agent can do anything a person can, and verify it
with `engine.inspect` or a screenshot. See [agents.md](agents.md).
