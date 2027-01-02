# Recording

What you can do here: play the selected channel from the computer keyboard, an on-screen keyboard
or a MIDI keyboard; enter notes one step at a time; record what you play into a pattern; record
audio from an input into the playlist; and keep what you just played from the score log.

Read the limits at the end first: the scripted checks behind this manual had no sound card. Note
recording was checked against a scripted clock; what needs a device was not.

## Playing

- **Typing keyboard** (**Options ▸ Typing keyboard to piano**, <kbd>Ctrl</kbd>+<kbd>T</kbd>): the
  computer keyboard plays the channel selected in the rack. The bottom row is one octave from C5
  (<kbd>Z</kbd> <kbd>S</kbd> <kbd>X</kbd> <kbd>D</kbd> <kbd>C</kbd> <kbd>V</kbd> <kbd>G</kbd>
  <kbd>B</kbd> <kbd>H</kbd> <kbd>N</kbd> <kbd>J</kbd> <kbd>M</kbd>), the top row the next
  (<kbd>Q</kbd> <kbd>2</kbd> <kbd>W</kbd> <kbd>3</kbd> <kbd>E</kbd> <kbd>R</kbd> <kbd>5</kbd>
  <kbd>T</kbd> <kbd>6</kbd> <kbd>Y</kbd> <kbd>7</kbd> <kbd>U</kbd> <kbd>I</kbd>). These are
  the keys' places on a US keyboard, not the letters printed on them: on a German (QWERTZ)
  keyboard C5 is the bottom-left key printed <kbd>Y</kbd>, and A6 is the top-row key printed
  <kbd>Z</kbd>. A key the piano plays is the piano's even when your layout prints a shortcut's
  letter on it. Keys with <kbd>Ctrl</kbd>, <kbd>Shift</kbd> or <kbd>Alt</kbd> held stay
  shortcuts, and typing in a text field plays nothing. A note lasts until its key comes up, even
  with one of those down or in a text field by then. It also ends when you go to another window,
  switch the typing keyboard off or start composing text with an input method. A sustain pedal that
  is down holds it on.
- **Touch controller** (**View ▸ Touch controller**): sixteen pads and a two-octave keyboard to
  click. On the keys, lower on the key is harder.

  ![The Touch controller: a four by four grid of pads beside a two-octave piano keyboard](images/touch-controller.png)

- **MIDI keyboards**: when you plug in a keyboard while LoopCraft is running, choose **Enable** on
  the notification that names it. You can also switch its port on under **Options ▸ MIDI settings**.
  Its notes play the selected channel, and the keyboard plays like an instrument:
  - **Velocity**: beside each port, a curve for how hard its notes play. **Soft** makes light
    touches louder, **Hard** asks for a firmer strike, **Fixed** plays every note at one velocity;
    the percentage is how far the curve bends (or that one velocity). **Custom** follows points you
    place: its **Edit** button opens a graph under the ports, with how hard a key is struck running
    to the right and how hard it plays upwards. Click to add a point (up to 16), drag one to move
    it, right-click one to take it away, and **Straight** takes them all away. Beside the graph the
    same works from the keyboard: pick a point, set its **Struck** and **Plays** velocities with the
    arrow keys, or **Add** and **Remove** points. The last key struck on that port shows where it
    lands. It comes before the channel's own **Vel > vol** and **Fixed vel**.
  - **Sustain pedal**: while it is down, keys you let go keep sounding (keys of the typing keyboard
    and the Touch controller too) until it lifts. A recorded note lasts until then.
  - **Pitch wheel**: bends the selected channel by up to its **Bend range** (a channel setting, two
    semitones unless set) either way; it goes back to the middle when you select another channel.
    A plugin instrument is handed the wheel and bends by its own range. With **Options ▸ Record
    automation** on, Record armed and the song playing in **song mode** (automation is not
    recorded in pattern mode, though notes are), the wheel of a built-in instrument is
    written into the channel's pitch curve ([Recording automation](automation.md#recording-automation));
    a linked mod wheel writes the curve of what it is linked to.
  - The pedal and the wheel can be [linked to a parameter](automation.md#midi-controller-links)
    instead: while **Remote control** is on, a linked one moves its parameter and no longer holds or
    bends the notes. Taking over, it lets go of the keys the pedal held and of the bend.
  - **Aftertouch**: channel and key pressure go to a plugin instrument (CLAP; key pressure only for
    VST3). The built-in instruments do not answer to it.
  - **Rack preview**: pick a MIDI channel under **Rack preview** at the foot of the MIDI settings
    (kept as `midi_rack_preview`, 1–16, in `options.get`; 0 is off). Keys on that channel play the
    channel rack's channels in turn instead of the selected one: C4 (note 48) the first channel the
    rack shows, C#4 the next and so on, each at the pitch its steps play, for as long as the key is
    held (they sound only, and are not recorded). Handy for a kit spread over sampler channels. Keys on any other MIDI channel still play
    the selected channel as usual; the [performance pads' channel](performance.md) comes first
    while performance mode is on. Switching ports on or off, or **Rescan**, connects the ports anew
    and ends the notes the rack preview holds.

## Step entry

1. Put the transport in pattern mode (<kbd>L</kbd>) and arm **Record**
   (<kbd>Shift</kbd>+<kbd>R</kbd>).
2. Switch on **Options ▸ Step edit** (<kbd>Ctrl</kbd>+<kbd>E</kbd>).
3. Play a note: it is written at the step cursor, one snap step long, and the cursor moves on.
   <kbd>.</kbd> (full stop) enters a rest.

A click on the piano roll's ruler places the cursor. Nothing has to be playing.

## Recording notes

1. Pattern mode, select the channel, arm **Record** (<kbd>Shift</kbd>+<kbd>R</kbd>), press Play (with
   **Record starts playback** on, arming Record plays).
2. Play. The notes land in the looping pattern, on the grid. With **Record as steps** off, a note
   that snaps to the pattern's end lands at the start of the next lap, or on the last grid position
   if there is none (Loop record off, or you stop first). With it on, such a note always lands on
   the first step of the next lap.
3. Stop. The take is one undo step. **Tools ▸ Macros ▸ Cancel recording** throws the take away
   instead.

### Recording into the song

In song mode the notes go into the selected pattern, and the pattern goes into the playlist where
playback began, on a free track (chosen as for an audio take: see
[Recording audio](#recording-audio)). To choose the track, place an empty clip of the pattern
there first: the take records into it and the clip grows to fit what you play, with no second clip.
While **Record** is armed, playback can continue past the last clip. An End marker still sets the
song boundary. Stop finishes held and sustained notes. If the song loops back before the take’s
clip, notes played there go in a clip covering that earlier part of the loop. One undo restores
the notes and clips to their state before the take.

The take stays in the pattern selected when recording began, even if you move it in the pattern
list. Removing that pattern, using Undo or Redo, or opening another project ends the active take.
Held notes follow their channel when you reorder the rack. With Blend off, switching channels
before Stop keeps replacement on the channels you played. A pass over the song where you play no
keys (recording only audio or automation, say) leaves the notes as they are. Seeking ends held
notes at the position you left.

A note that snaps to the end of a loop lands at the start of the next lap if recording continues
there. At an End marker, or if you stop before the loop repeats, it lands on the last playable
grid position.

Options that change how a take is made, all in the Options menu:

| Option | What it does |
|---|---|
| Metronome (<kbd>Ctrl</kbd>+<kbd>M</kbd>) | A click on every beat while playing, higher on the first beat of a bar. Right-click the toolbar metronome or open Settings ▸ General ▸ Metronome sound to choose Beep, Wood, Cowbell or Tick for playback and count-in |
| Recording precount | Recording starts after a count-in of one to four bars (right-click the switch in the top bar to choose how many) |
| Start on input | The song waits; the first note or sound starts it. With Record off, the first note starts playback and is not written |
| Blend recorded notes | On: new notes join what the pattern holds. Off: the pass replaces what it plays over |
| Loop record | On: the pattern keeps looping and every lap adds notes. Off: writing stops after the first lap |
| Record as steps | Each note is written as a channel rack step on the step nearest where its key went down (whatever the snap), as the key goes down and however long it is held, with the key and velocity you played (it replaces the step already there). Edit it in the rack's graph editor |
| Record starts playback | Arming Record with the song stopped also starts it: one press begins a take |
| Stop disarms Record | Stop also turns Record off, so the next Play only plays |
| Punch in and out | Audio takes keep only what falls inside the time selection, else the loop region |
| Monitor input | The live audio input is heard through a mixer track (off by default: use headphones) |
| Auto scrolling | The playlist and the piano roll follow the playhead, turning a page when it reaches the edge |
| Smooth scrolling | With Auto scrolling on, they scroll continuously instead, the playhead held in the middle of the window (not with Reduce motion on: they turn pages) |

## Recording audio

1. Choose the input under **Options ▸ Audio settings**.
2. Switch on **Options ▸ Record audio input**, put the transport in song mode, arm **Record** and
   press Play. **Tools ▸ One-click audio recording** does all of that at once.
3. Stop. The take is saved as a WAV file in a `recordings` folder beside the project (in the user
   data folder for a project never saved) and placed in the playlist where the song was, as an
   audio clip with its own sampler channel: on the armed track, else on the first unlocked track
   that plays (neither it nor its track group is muted; a soloed track plays even when its group is muted) and has no clips, else the first unlocked track that plays, else the
   first unlocked track with no clips, else the first unlocked track.

Audio is recorded into the playlist: in pattern mode the hint bar asks you to switch. With no input
device the hint bar says so and nothing is recorded; **Tools ▸ Macros ▸ Cancel recording** throws a
take away without writing a file.

### Where a take goes

- **Arm a track:** the small red light on a playlist track's header. One track at a time. Takes
  land on it and are named after it ("Vocals take 1"); when everything else on that track plays
  through one mixer track, the take's channel does too. A track locked to its content cannot be
  armed. The light follows its track when tracks are inserted, deleted or moved, and goes out when
  the armed track is deleted, or when a step that put tracks elsewhere (a script's included) is
  undone or redone. A script that fails puts the light back where it was, with the tracks.
- **Punch:** with **Options ▸ Punch in and out** on, only what falls inside the time selection (or,
  with none, the loop region) is kept, placed at its start. Start the song before it to hear a
  run-up: that part is not kept.
- **Takes:** with a loop region set and **Loop record** on, every time the song goes round the loop
  makes a take of its own, all on the same track, grouped, and all muted but the last. With no loop
  region or loop marker, a song with an End marker goes round the whole song, and each pass through
  it is a take the same way. A clip's
  menu then has **Use this take**, **Use next take**, **Use previous take** and **Delete other
  takes**; the take that plays is drawn on top. A clip's takes are the clips of its group that lie
  over it on its track, so after cutting the stack each part keeps its own choice of take, and
  neither item touches the other parts or clips grouped with it elsewhere. With Loop record off, a loop region or loop marker
  keeps only its first pass, while going round the whole song keeps the recording whole as one
  clip, as does a song with no End marker, which plays on.
  A sliver of a pass after the last wrap (under a quarter of a second) is not kept; at most the
  last 32 passes are.

### Inputs and channels

**Options ▸ Audio settings** shows the input's channel count, rate and latency under the output.
**Input channels** picks what a take is made of: one channel, or with **Stereo pair** that channel
and the next. With **Mono files** on a single channel is kept as a mono file; off, as a stereo file
with it on both sides. An input that runs at another sample rate than the output is resampled to
the output's rate when the take is kept (a windowed-sinc resampler: some 70 dB down in the stop
band, flat to near the top of the band), so it plays at the right pitch.

**Take format** picks what kept takes are written in: **16-bit integer**, **24-bit integer** (the
default) or **32-bit float** (`record_bits` 16, 24 or 32 in `options.set`). It changes only the
saved file, not the depth the device records at. Integer files clip at full scale; 32-bit float
keeps the input's full range, peaks above full scale included, so it is the one to choose when in
doubt. Either way a sample the driver delivers broken (not a number) becomes silence.

### Latency

What you hear is a little behind the song, and what you play reaches LoopCraft a little later
again. LoopCraft moves every take earlier by the sum: the output's latency and the input's as the
devices report them, the delay of effects on the master that look ahead, and the **Recording
offset** on top. The clip stays where recording began; the sound at its head is trimmed, so a take
that began at the start of the song is corrected too.

Devices often report less than the truth (converters and USB transfer are not always counted). To
find the rest:

1. Join the output to the input: a cable from an output to an input of the interface, or hold the
   microphone to the speaker.
2. Stop the song and press **Measure round trip**. LoopCraft plays a short sweep and listens for it,
   then looks for it in what it heard; the key reads **Measuring…** until it is done.
3. It shows the round trip it measured and how much of it the devices report, and offers **Set
   offset to …**: take it, and takes land where they were played.

Measure two or three times: results can differ by up to a buffer, as where in a buffer recording
begins differs from take to take. A take begun by **Start on input** is not moved: its first sound
is put where the song starts.

### Monitoring

**Options ▸ Monitor input** (also on the Audio tab) passes the live input to the output through the
mixer track chosen beside it, so its effects, fader and meter apply. It is off by default and is
never switched on when LoopCraft starts: a microphone near the speakers feeds back. It adds one
output buffer of latency to what the devices have, and needs the input and the output at the same
sample rate: if the output comes back from an outage at another one, monitoring goes silent,
switches itself off and says why. If the input stops for a moment the monitor goes silent for a moment; if the output
falls behind, the oldest sound is dropped (a click) rather than the monitor drifting later.

The meter beside it shows the input's level while the input is open (monitoring, a take or a
measurement). The red light lights when the input reaches full scale and stays lit until you click
it; a take that clipped says so in the hint bar.

### If the output drops out during a take

The song stands still until the output is back, then goes on from there. The take goes on too: what
the input heard in between is left out, so what you play after it lands where you played it, give or
take a few milliseconds. If the input comes back after the output, the take is silent for as long as
the song played without it. The cut can be heard if something was sounding. If you stop while the output is
still gone, what you played since it went is kept.

### Long takes

A take is written to disk as it is recorded (`Unfinished take 1.wav` in the recordings folder), so
a long one costs no memory while it runs. When you stop it becomes a file of its own and the
unfinished one goes; a cancelled take leaves nothing behind. A take is as long as LoopCraft reads
back of a file at the output's rate, some 93 minutes at 48 kHz: there it stops, the hint bar says
so and the take is kept. If the output comes back from an outage at a higher rate, a take that would
be too long at it is kept at half that rate (or half again). If the disk fills while a take is recorded, what came before is kept and
the hint bar says why. If there is no room to keep it as its own file, the project plays the
unfinished one as it was recorded (each pass of a loop recording a clip of its own part of it); none
of its audio is written again, and the hint bar says so, and where it is. Played that way, a take
starts on a tick (up to a tick early with a negative recording offset), plays only the inputs you
chose, and is not corrected for an output outage. An unfinished file over 2 GB (one of many inputs,
recorded for a long time) is loaded too, also when the project is opened again, if it was recorded
at any rate an input device runs at with no more than 64 inputs. One longer than
LoopCraft loads from a file (over 268,435,456 frames: about 46 minutes at 96 kHz) is brought down to
a lower rate as it is loaded, so it plays as long as it was recorded, at the same pitch, with less
of its highest treble. Where the take cannot be placed at all, the unfinished one stays where it is
and the hint bar says where.

## The score log

LoopCraft remembers the notes you play even when Record is off. **Tools ▸ Dump score log to selected
pattern** offers the last 2, 5, 10, 20 or 30 minutes: the notes played in that time are written into
the selected pattern, on the channels they were played on, the first at the pattern's start.
**Tools ▸ Clear log** forgets them. The log keeps the last 30 minutes (up to 262,144 notes; if it
fills, the hint bar says that the oldest notes of the window are lost). Scripts and agents give
`tools.dumpScoreLog` the window as `minutes`; without it the whole log is written.

## MIDI out and sync

**Options ▸ MIDI settings** also picks an output port. **Options ▸ Enable MIDI output** sends the
notes there, and **Options ▸ Enable MIDI master sync** sends clock, start, continue, stop and the
song position: on Play, and when you move the playhead while it plays (or a jump or skip marker
moves it, after a stop at the marker's sample), a song position and a continue (a start, from
the top) go out at the next sixteenth note, then the clock, 24 to the quarter note, through loops
without a gap. Moving the playhead while stopped sends the song position alone. A note ends where its sound does, also when a cut group or the polyphony limit
cuts it short; a note that ends where the next one on its key starts is let go first. The notes and the clock are placed by the audio
engine at the exact sample they fall on, not at the start of the audio buffer they are in, and
leave as that sample is heard: the app holds each one until its moment (the MIDI library it uses
takes no timestamps, so the system's timer decides how close: well under a millisecond on Linux
and macOS, about one on Windows). With no sound card open (a headless run) they go out once a
screen frame instead. **Options ▸ Send MIDI time code** sends MIDI time code (25 frames a second
unless `options.midiTimecode` is given 24 or 30), with a full frame on every locate, timed on a
thread of its own.

**Program change**, in the same settings, switches the sound of the instrument on the output port:
set its MIDI channel, the bank (**Bank MSB** and **Bank LSB**, controllers 0 and 32, each off
until you set it) and the program, and turning any of them sends a program change at once, with
the bank select first when it is set. Programs are counted from 1 there, as instruments print
them. Scripts send the same with `midi.programChange` (`program` 0–127, `channel?` 0–15, `msb?`
and `lsb?` 0–127), whether or not Enable MIDI output is on. Each change goes to the port selected
when the command ran, in script order; one for another port goes there beside the selected port,
which keeps its notes and sync. If a send to the other port fails, the status names the port
and the rest of that patch is skipped. A failed script discards its pending changes. To send to
hardware from MCP, start the desktop app with `--control <port>` and connect with
`loopcraft-cli mcp --bridge <port>`. A headless session warns and queues nothing. The command
warns if no port is selected or the host has yet to confirm that port opened. If you unplug a
device after it opens, the warning may only appear after you rescan devices.

**Options ▸ Follow external MIDI clock** lets another device lead: its start, continue, stop and
song position move the transport, and its tempo, worked out from its clock, becomes the project's.
It listens on the MIDI inputs switched on in the settings.

## Known limits

- Checked for this manual: the typing keyboard, the Touch controller, arming Record, step entry
  with rests, the score log, each option switching on and off, and, against a scripted clock
  instead of a sound card, notes recorded from the typing keyboard into a playing pattern, the
  precount, and loop recording with Blend off. Audio takes, punch, stacked takes, latency
  compensation, monitoring and the round-trip measurement were checked against scripted devices
  that report known latencies. MIDI sync was checked against a scripted clock. **Not** exercised:
  start on input from the menu, a real sound card, MIDI ports, MIDI output and sync with real devices.
- The project's own roadmap says recording is untested on hardware. The latencies the devices
  report have not been compared with a measurement on real hardware yet.
- A song left to go round at its end (no loop region) makes one long take, not a take per pass.
- MIDI notes, the pedal, the wheel and pressure are taken once a screen frame, so they can sound up
  to a frame late. Controller knobs, and a linked pedal or wheel, are handled by
  [controller links](automation.md#midi-controller-links).
- A VST3 instrument is not handed channel pressure or the pitch wheel.
- MIDI output notes are the song's: notes you play live are not sent on. When the output queue
  is full, note starts and clock ticks are dropped first; a note's end and stop are kept.
